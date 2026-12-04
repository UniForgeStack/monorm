# PHP proof of concept on the Rust engine

**This is a PoC, not a benchmark.** It has 3 read cases, 1 connection, no writes, no
concurrency, no codegen, no models and no PHP package. It answers one question: is
PostgreSQL access from PHP through the Rust engine faster than native PHP?

It is a standalone Cargo workspace (like `bench/rust-compare`), not a member of the root
workspace. Nothing else in the repository depends on it.

## What it is

- `src/lib.rs`: a PHP extension (`cdylib`, [`ext-php-rs`](https://crates.io/crates/ext-php-rs)
  0.17) with one tokio runtime (current-thread) and one engine `Driver` (pool of 1). It
  exposes:
  - `monorm_connect(string $url)`
  - `monorm_query(string $json_ir, ?array $params = null): array`: parses the JSON query IR,
    plans it and runs it like `ours(.., json = true)` in `bench/rust-compare/src/main.rs`,
    and returns the rows as PHP arrays. `$params` is the list of integer values of the IR's
    `param` slots (the engine binds values rather than writing them into the SQL); the
    optional argument is the only addition to the two-function surface.
  - The `Post` model (`poc_post`) is fixed in the extension.
- `bench.php`: 3 contenders on one table (`id`, `title`, 200-byte `body`, `views`; 1,000
  seeded rows):
  - `rust`: `monorm_query` (the engine),
  - `pdo`: raw PDO pgsql, server-side prepared statements, prepared once outside the timed
    code (the floor of native PHP),
  - `eloquent`: Laravel's ORM standalone (`illuminate/database` 12.75.0, `Capsule`), a
    `Post` model, `->get()` (a Collection of hydrated models).
- Cases: primary-key lookup (150 ops per batch), ordered read of 50 rows (100 ops), ordered
  read of 1,000 rows (20 ops).
- Before timing, all 3 contenders must return equal results (and the seeded rows). Then 30
  warm-up calls per contender, then 10 batches per case with the contender order rotated each
  batch. The table shows the median batch average in µs per operation.

What is timed: for `rust`, JSON parse, planning, execution and building the PHP arrays; for
`pdo`, execute and `fetchAll(FETCH_ASSOC)`; for `eloquent`, query building, SQL generation,
execution and model hydration. Connections, the `Capsule` setup, the JSON strings and PDO
`prepare` are outside the timing. The three contenders use three different drivers (the
engine's `tokio-postgres`, libpq through PDO, libpq through PDO under Eloquent), so this
does not isolate the planner.

## Build and run

Needs PHP 8.2+ with the dev headers (`php-config`) and `pdo_pgsql`, Composer, a Rust
toolchain, libclang (for `ext-php-rs`'s bindgen) and PostgreSQL 16+ with a **disposable**
database (`bench.php` creates and drops `poc_post`).

```bash
service postgresql start
su postgres -c "psql -c \"CREATE ROLE poc LOGIN PASSWORD 'poc'\" -c 'CREATE DATABASE monorm_php_poc OWNER poc'"
```

```bash
cd poc/php
composer install
LIBCLANG_PATH=/usr/lib/llvm-18/lib cargo build --release   # target/release/libmonorm_php_poc.so
```

```bash
./machine.sh machine.txt   # on an idle machine: facts and the label (about 30 s)
POC_DATABASE_URL=postgres://poc:poc@localhost/monorm_php_poc POC_OUT=results.json \
  php -d extension=$PWD/target/release/libmonorm_php_poc.so bench.php
```

`results.json` holds the median and every batch average. `target/` and `vendor/` are not
committed.

## Machine

From `machine.txt` (`machine.sh`, run right before the bench):

| | |
|---|---|
| nproc | 4 |
| CPU | Intel(R) Xeon(R) Processor @ 2.30GHz |
| PHP | 8.3.6 (cli, NTS, no opcache) |
| PostgreSQL | 16.15 (Ubuntu), local, default settings, over TCP on localhost |
| uptime | load average 0.06 (1 min) after `vmstat`; mean steal 0.00% over `vmstat 1 30` |

The rule: steal above 1% or an idle load above 0.5 means "loaded machine". Here both are
below, so all numbers below are **measured, quiet machine**. The machine is a cloud VM
(Firecracker), and the batch spread below is wide all the same.

## Result (measured, quiet machine)

Median µs per operation; ratios are the contender divided by `rust` (above 1.00x: slower
than `rust`).

| case | rust | pdo | eloquent | pdo / rust | eloquent / rust |
|---|---:|---:|---:|---:|---:|
| get by pk | 68.3 | 55.9 | 246.9 | 0.82x | 3.61x |
| read 50 | 119.2 | 104.6 | 401.5 | 0.88x | 3.37x |
| read 1000 | 1072.6 | 1015.3 | 2856.5 | 0.95x | 2.66x |

## Reading the result

- Through the Rust engine, PostgreSQL access from PHP is **not faster than raw PDO**: PDO with
  prepared statements was 5-18% faster in every case, and the gap shrinks as the rows grow
  (the fixed cost of JSON parsing and planning matters less).
- It is about **2.7-3.6x faster than Eloquent** on the same table.
- The comparison to PDO is against the best case for native PHP: statements prepared once, no
  ORM layer. The engine parses and plans on each call and then pays the Rust-to-PHP array
  build. A PHP user who wants an ORM does not use raw PDO; the Eloquent row is that case.
- The batch spread is wide even with no steal: the slowest batch is up to 2x the fastest
  (see `results.json`), and an earlier smoke run on the same machine, right after a build,
  gave `rust` 57.0 / `pdo` 53.2 µs for the primary-key lookup. The ordering (pdo ahead of
  rust, eloquent far behind) held in both runs. The size of the gap between `rust` and `pdo`
  (5-18%) is within what this spread can hide, so read it as "about equal, PDO slightly
  ahead", not as a precise number.
- Not covered: writes, joins, prefetching, concurrency or more than 1 connection, a remote
  database, a PHP-FPM process model (each request would need its own runtime and connection,
  or a worker model), generated models, and memory use.
