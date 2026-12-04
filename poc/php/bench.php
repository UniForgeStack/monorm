<?php
// A proof of concept, not a benchmark suite: 3 read cases, 1 connection each, no writes.
// Run only against a disposable PostgreSQL database: this creates and drops `poc_post`.
//
//   POC_DATABASE_URL='postgres://user:pass@localhost/db?sslmode=disable' \
//   php -d extension=target/release/libmonorm_php_poc.so bench.php

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use Illuminate\Database\Capsule\Manager as Capsule;
use Illuminate\Database\Eloquent\Model;

const WARMUP = 30;
const BATCHES = 30;
// Contenders, in table order.
const NAMES = ['rust-orm', 'rust-raw', 'rust', 'pdo', 'eloquent'];

final class Post extends Model
{
    protected $table = 'poc_post';
    public $timestamps = false;
    protected $guarded = [];
}

$url = getenv('POC_DATABASE_URL') ?: exit("set POC_DATABASE_URL to a disposable PostgreSQL database\n");
$u = parse_url($url);
$host = $u['host'] ?? 'localhost';
$port = $u['port'] ?? 5432;
$dbname = ltrim($u['path'] ?? '', '/');
$user = urldecode($u['user'] ?? '');
$pass = urldecode($u['pass'] ?? '');
parse_str($u['query'] ?? '', $query);
$sslmode = $query['sslmode'] ?? 'prefer';

// --- connections: one each (the engine's pool is 1) ----------------------------------------------
$pdo = new PDO("pgsql:host=$host;port=$port;dbname=$dbname;sslmode=$sslmode", $user, $pass, [
    PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    PDO::ATTR_EMULATE_PREPARES => false, // server-side prepared statements
]);

$capsule = new Capsule();
$capsule->addConnection([
    'driver' => 'pgsql', 'host' => $host, 'port' => $port, 'database' => $dbname,
    'username' => $user, 'password' => $pass, 'charset' => 'utf8', 'prefix' => '', 'schema' => 'public',
    'sslmode' => $sslmode,
]);
$capsule->setAsGlobal();
$capsule->bootEloquent();
$capsule->getConnection()->getPdo(); // connect outside the timed code

monorm_connect($url);      // the engine: one runtime, one Driver, pool of 1
monorm_raw_connect($url);  // raw tokio-postgres on the same runtime

// All 4 connections must use the same transport, or the comparison measures TLS.
$ssl = $pdo->query(
    "SELECT s.ssl FROM pg_stat_activity a JOIN pg_stat_ssl s USING (pid) WHERE a.datname = current_database()"
)->fetchAll(PDO::FETCH_COLUMN);
fwrite(STDERR, sprintf("connections: %d, using TLS: %d (sslmode=%s)\n", count($ssl), count(array_filter($ssl)), $sslmode));
if (count($ssl) !== 4 || count(array_unique($ssl)) !== 1) {
    fwrite(STDERR, "the 4 connections do not all use the same transport: use ?sslmode=disable\n");
    exit(1);
}

// --- table and seed (1,000 rows: 2 ints, a title, a 200-byte body) -----------------------------
$pdo->exec('DROP TABLE IF EXISTS poc_post');
$pdo->exec('CREATE TABLE poc_post (id integer PRIMARY KEY, title text NOT NULL, body text NOT NULL, views integer NOT NULL)');
$pdo->exec("INSERT INTO poc_post SELECT i, 'post ' || i, repeat('x', 200), i FROM generate_series(1, 1000) i");
$pdo->exec('VACUUM ANALYZE poc_post');

// --- cases: IR for the engine, SQL for PDO and raw, the query builder for Eloquent ---------------
$col = static fn(string $n): string => '{"t":"col","path":[],"name":"' . $n . '"}';
$cases = [
    [
        'name' => 'get by pk', 'inner' => 150, 'rows' => 1,
        'ir' => '{"op":"select","model":"Post","filters":[{"t":"cmp","op":"eq","l":' . $col('id') . ',"r":{"t":"param","i":0}}]}',
        'params' => [500],
        'sql' => 'SELECT id, title, body, views FROM poc_post WHERE id = %s', 'bind' => [500],
        'eloquent' => static fn() => Post::where('id', 500)->get(),
    ],
    [
        'name' => 'read 50', 'inner' => 100, 'rows' => 50,
        'ir' => '{"op":"select","model":"Post","order":[{"expr":' . $col('id') . '}],"limit":50}',
        'params' => [],
        'sql' => 'SELECT id, title, body, views FROM poc_post ORDER BY id LIMIT 50', 'bind' => [],
        'eloquent' => static fn() => Post::orderBy('id')->limit(50)->get(),
    ],
    [
        'name' => 'read 1000', 'inner' => 20, 'rows' => 1000,
        'ir' => '{"op":"select","model":"Post","order":[{"expr":' . $col('id') . '}],"limit":1000}',
        'params' => [],
        'sql' => 'SELECT id, title, body, views FROM poc_post ORDER BY id LIMIT 1000', 'bind' => [],
        'eloquent' => static fn() => Post::orderBy('id')->limit(1000)->get(),
    ],
];

// Statements are prepared once per contender, outside the timed code: PDO's `prepare`, the
// engine's `monorm_prepare` (rust-orm) and tokio-postgres' `prepare` (rust-raw). `rust` is the
// first PoC path: it parses and plans on every call.
foreach ($cases as &$c) {
    $stmt = $pdo->prepare(sprintf($c['sql'], '?'));
    $engine_stmt = monorm_prepare($c['ir']);
    $raw = monorm_raw_prepare(sprintf($c['sql'], '$1'));
    $c['run'] = [
        'rust-orm' => static fn() => monorm_execute($engine_stmt, $c['params']),
        'rust-raw' => static fn() => monorm_raw_execute($raw, $c['params']),
        'rust' => static fn() => monorm_query($c['ir'], $c['params']),
        'pdo' => static function () use ($stmt, $c) {
            $stmt->execute($c['bind']);
            return $stmt->fetchAll(PDO::FETCH_ASSOC);
        },
        'eloquent' => $c['eloquent'], // a Collection of Post models, as an ORM user gets it
    ];
    $c['engine_handle'] = $engine_stmt;
    $c['raw_handle'] = $raw;
}
unset($c);

/** Rows as plain PHP lists of arrays, for the equality check. */
function plain(mixed $r): array
{
    if ($r instanceof Illuminate\Support\Collection) {
        return $r->map(static fn($m) => $m->getAttributes())->all();
    }
    return $r;
}

// --- equality before timing -------------------------------------------------------------------
foreach ($cases as $c) {
    $ref = plain(($c['run']['pdo'])());
    if (count($ref) !== $c['rows']) {
        fwrite(STDERR, "{$c['name']}: expected {$c['rows']} rows, got " . count($ref) . "\n");
        exit(1);
    }
    foreach ($ref as $i => $row) {
        $id = $c['name'] === 'get by pk' ? 500 : $i + 1;
        $want = ['id' => $id, 'title' => "post $id", 'body' => str_repeat('x', 200), 'views' => $id];
        if ($row !== $want) {
            fwrite(STDERR, "{$c['name']}: pdo row $i is not the seeded row\n");
            exit(1);
        }
    }
    foreach (NAMES as $who) {
        if (plain(($c['run'][$who])()) !== $ref) {
            fwrite(STDERR, "{$c['name']}: $who differs from pdo\n");
            exit(1);
        }
    }
}
fwrite(STDERR, "equal results: " . implode(', ', NAMES) . "; all 3 cases\n");

// --- statistics: median and the p25-p75 range -------------------------------------------------
function quantile(array $sorted, float $q): float
{
    $pos = $q * (count($sorted) - 1);
    $lo = (int) floor($pos);
    $hi = (int) ceil($pos);
    return $sorted[$lo] + ($sorted[$hi] - $sorted[$lo]) * ($pos - $lo);
}

// --- timing: warm up 30 times, then 30 batches per case, contender order rotated ---------------
$results = [];
foreach ($cases as $c) {
    for ($i = 0; $i < WARMUP; $i++) {
        foreach (NAMES as $who) {
            ($c['run'][$who])();
        }
    }
    $samples = array_fill_keys(NAMES, []);
    $n = count(NAMES);
    for ($b = 0; $b < BATCHES; $b++) {
        for ($k = 0; $k < $n; $k++) {
            $who = NAMES[($b + $k) % $n];
            $f = $c['run'][$who];
            $t = hrtime(true);
            for ($i = 0; $i < $c['inner']; $i++) {
                $f();
            }
            $samples[$who][] = (hrtime(true) - $t) / 1e3 / $c['inner'];
        }
    }
    $row = ['case' => $c['name'], 'inner' => $c['inner'], 'contenders' => []];
    foreach ($samples as $who => $v) {
        sort($v);
        $row['contenders'][$who] = [
            'median' => quantile($v, 0.5), 'p25' => quantile($v, 0.25), 'p75' => quantile($v, 0.75),
            'min' => $v[0], 'max' => $v[count($v) - 1], 'batches_us' => $v,
        ];
    }
    $results[] = $row;
}

// A difference is real only when the p25-p75 ranges do not overlap.
function verdict(array $x, array $pdo): string
{
    if ($x['p75'] < $pdo['p25']) {
        return 'faster (real)';
    }
    if ($x['p25'] > $pdo['p75']) {
        return 'slower (real)';
    }
    return 'level (ranges overlap)';
}

printf("| case | contender | median us/op | p25-p75 us/op | x pdo (median) | vs pdo |\n");
printf("|---|---|---:|---:|---:|---|\n");
foreach ($results as $r) {
    $pdoStats = $r['contenders']['pdo'];
    foreach (NAMES as $who) {
        $x = $r['contenders'][$who];
        printf(
            "| %s | %s | %.1f | %.1f-%.1f | %.2f | %s |\n",
            $r['case'], $who, $x['median'], $x['p25'], $x['p75'], $x['median'] / $pdoStats['median'],
            $who === 'pdo' ? '-' : verdict($x, $pdoStats),
        );
    }
}

// --- one diagnostic run, not timed with the contenders -----------------------------------------
// One call split into layers (medians over many calls), for get by pk and read 1000.
$diag = [];
foreach ([['get by pk', 500], ['read 1000', 100]] as [$name, $reps]) {
    $c = array_values(array_filter($cases, static fn($x) => $x['name'] === $name))[0];
    $diag[$name] = [
        'engine' => monorm_diag_orm($c['engine_handle'], $c['params'], $reps),
        'raw' => monorm_diag_raw($c['raw_handle'], $c['params'], $reps),
        'plan' => monorm_diag_plan($c['ir'], $c['params'], $reps),
    ];
}
echo "\n| case | layer | rust-orm us | rust-raw us |\n|---|---|---:|---:|\n";
foreach ($diag as $name => $d) {
    printf("| %s | bind (PreparedRead::call) | %.2f | - |\n", $name, $d['engine']['bind']);
    printf("| %s | execute (one block_on) | %.2f | %.2f |\n", $name, $d['engine']['execute'], $d['raw']['execute']);
    printf("| %s | decode into PHP arrays | %.2f | %.2f |\n", $name, $d['engine']['decode_new'], $d['raw']['decode']);
    printf("| %s | (a separate pass: read the cells only, no PHP values) | %.2f | %.2f |\n", $name, $d['engine']['cells'], $d['raw']['cells']);
    printf("| %s | free the PHP arrays | %.2f | %.2f |\n", $name, $d['engine']['free_new'], $d['raw']['free']);
    printf("| %s | (first PoC decode, per-cell keys) | %.2f | - |\n", $name, $d['engine']['decode_old']);
    printf("| %s | (unprepared adds per call: parse + plan) | %.2f + %.2f | - |\n", $name, $d['plan']['parse'], $d['plan']['plan']);
}

$pdo->exec('DROP TABLE poc_post');

$out = getenv('POC_OUT');
if ($out) {
    file_put_contents($out, json_encode([
        'php' => PHP_VERSION, 'warmup' => WARMUP, 'batches' => BATCHES, 'sslmode' => $sslmode,
        'cases' => $results, 'diagnostic' => $diag,
    ], JSON_PRETTY_PRINT) . "\n");
}
