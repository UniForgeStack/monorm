<?php
// A proof of concept, not a benchmark suite: 3 read cases, 1 connection, no writes.
// Run only against a disposable PostgreSQL database: this creates and drops `poc_post`.
//
//   POC_DATABASE_URL=postgres://user:pass@localhost/db \
//   php -d extension=target/release/libmonorm_php_poc.so bench.php

declare(strict_types=1);

require __DIR__ . '/vendor/autoload.php';

use Illuminate\Database\Capsule\Manager as Capsule;
use Illuminate\Database\Eloquent\Model;

const WARMUP = 30;
const BATCHES = 10;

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

// --- contenders ----------------------------------------------------------------------------
$pdo = new PDO("pgsql:host=$host;port=$port;dbname=$dbname", $user, $pass, [
    PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
    PDO::ATTR_EMULATE_PREPARES => false, // server-side prepared statements
]);

$capsule = new Capsule();
$capsule->addConnection([
    'driver' => 'pgsql', 'host' => $host, 'port' => $port, 'database' => $dbname,
    'username' => $user, 'password' => $pass, 'charset' => 'utf8', 'prefix' => '', 'schema' => 'public',
]);
$capsule->setAsGlobal();
$capsule->bootEloquent();
$capsule->getConnection()->getPdo(); // connect outside the timed code

monorm_connect($url);

// --- table and seed (1,000 rows: 2 ints, a title, a 200-byte body) -----------------------------
$pdo->exec('DROP TABLE IF EXISTS poc_post');
$pdo->exec('CREATE TABLE poc_post (id integer PRIMARY KEY, title text NOT NULL, body text NOT NULL, views integer NOT NULL)');
$pdo->exec("INSERT INTO poc_post SELECT i, 'post ' || i, repeat('x', 200), i FROM generate_series(1, 1000) i");
$pdo->exec('VACUUM ANALYZE poc_post');

// --- cases: IR for the engine, SQL for PDO, the query builder for Eloquent -----------------------
$col = static fn(string $n): string => '{"t":"col","path":[],"name":"' . $n . '"}';
$cases = [
    [
        'name' => 'get by pk', 'inner' => 150, 'rows' => 1,
        'ir' => '{"op":"select","model":"Post","filters":[{"t":"cmp","op":"eq","l":' . $col('id') . ',"r":{"t":"param","i":0}}]}',
        'params' => [500],
        'sql' => 'SELECT id, title, body, views FROM poc_post WHERE id = ?', 'bind' => [500],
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

// PDO: statements are prepared once, outside the timed code (the floor of native PHP).
foreach ($cases as &$c) {
    $c['stmt'] = $pdo->prepare($c['sql']);
}
unset($c);

const NAMES = ['rust', 'pdo', 'eloquent'];

function run(string $who, array $c): mixed
{
    switch ($who) {
        case 'rust':
            return monorm_query($c['ir'], $c['params']);
        case 'pdo':
            $c['stmt']->execute($c['bind']);
            return $c['stmt']->fetchAll(PDO::FETCH_ASSOC);
        default:
            return ($c['eloquent'])(); // a Collection of Post models, as an ORM user gets it
    }
}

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
    $ref = plain(run('pdo', $c));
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
    foreach (['rust', 'eloquent'] as $who) {
        if (plain(run($who, $c)) !== $ref) {
            fwrite(STDERR, "{$c['name']}: $who differs from pdo\n");
            exit(1);
        }
    }
}
fwrite(STDERR, "equal results: rust, pdo and eloquent, all 3 cases\n");

// --- timing: warm up 30 times, then 10 batches per case, contender order rotated ---------------
$results = [];
foreach ($cases as $c) {
    for ($i = 0; $i < WARMUP; $i++) {
        foreach (NAMES as $who) {
            run($who, $c);
        }
    }
    $samples = ['rust' => [], 'pdo' => [], 'eloquent' => []];
    for ($b = 0; $b < BATCHES; $b++) {
        for ($k = 0; $k < count(NAMES); $k++) {
            $who = NAMES[($b + $k) % count(NAMES)];
            $t = hrtime(true);
            for ($i = 0; $i < $c['inner']; $i++) {
                run($who, $c);
            }
            $samples[$who][] = (hrtime(true) - $t) / 1e3 / $c['inner'];
        }
    }
    $row = ['case' => $c['name'], 'inner' => $c['inner']];
    foreach ($samples as $who => $v) {
        sort($v);
        $row[$who] = ($v[BATCHES / 2 - 1] + $v[BATCHES / 2]) / 2;
        $row["{$who}_batches_us"] = $v;
    }
    $results[] = $row;
}

$pdo->exec('DROP TABLE poc_post');

printf("| case | rust (us/op) | pdo (us/op) | eloquent (us/op) | pdo / rust | eloquent / rust |\n");
printf("|---|---:|---:|---:|---:|---:|\n");
foreach ($results as $r) {
    printf(
        "| %s | %.1f | %.1f | %.1f | %.2fx | %.2fx |\n",
        $r['case'], $r['rust'], $r['pdo'], $r['eloquent'], $r['pdo'] / $r['rust'], $r['eloquent'] / $r['rust'],
    );
}
$out = getenv('POC_OUT');
if ($out) {
    file_put_contents($out, json_encode(['php' => PHP_VERSION, 'warmup' => WARMUP, 'batches' => BATCHES, 'cases' => $results], JSON_PRETTY_PRINT) . "\n");
}
