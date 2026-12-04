# PHP proof of concept on the Rust engine

**This is a PoC, not a benchmark.** It has 3 read cases, 1 connection per contender, no
writes, no concurrency, no codegen, no models and no PHP package. It asks one question: is
PostgreSQL access from PHP through the Rust engine faster than native PHP (PDO)?

It is a standalone Cargo workspace (like `bench/rust-compare`), not a member of the root
workspace. Nothing else in the repository depends on it, and it does not change the engine.

## What it is

- `src/lib.rs`: a PHP extension (`cdylib`, [`ext-php-rs`](https://crates.io/crates/ext-php-rs)
  0.17) with one tokio runtime (current-thread) and one engine `Driver` (pool of 1). Every
  PHP call does its whole fetch (convert the parameters, run, build the PHP rows) with one
  `block_on`; nothing crosses the bridge per row or per field. The `Post` model (`poc_post`)
  is fixed in the extension.
  - `monorm_connect($url)`, `monorm_query($json_ir, ?array $params)`: the first PoC path,
    unchanged: every call parses the JSON IR, plans, builds the SQL and runs it.
  - `monorm_prepare($json_ir): int`, `monorm_execute($handle, ?array $params)`: the IR is
    parsed and planned once with the engine's public `PreparedRead::prepare` (what Python's
    `prepare()` uses, `languages/python/native/src/lib.rs`); a call converts the parameters,
    runs the held statement and builds the rows.
  - `monorm_raw_connect($url)`, `monorm_raw_prepare($sql): int`,
    `monorm_raw_execute($handle, ?array $params)`: raw tokio-postgres on the same runtime, a
    statement prepared once, rows decoded straight into PHP arrays.
  - `monorm_diag_orm`, `monorm_diag_raw`, `monorm_diag_plan`: the diagnostic split below.
    They are not contenders.
- `bench.php`: 5 contenders on one table (`id`, `title`, 200-byte `body`, `views`; 1,000
  seeded rows). Every statement is prepared once, outside the timed code, except in `rust`:
  - `rust-orm`: the engine, prepared (`monorm_prepare` / `monorm_execute`),
  - `rust-raw`: raw tokio-postgres, prepared (the Rust counterpart of PDO: driver plus
    prepared statement, no ORM),
  - `rust`: the engine, unprepared (`monorm_query`, the first PoC path, kept for the gain),
  - `pdo`: raw PDO pgsql, server-side prepared statements (the floor of native PHP),
  - `eloquent`: Laravel's ORM standalone (`illuminate/database` 12.75.0, `Capsule`), a `Post`
    model, `->get()` (a Collection of hydrated models).
- Cases: primary-key lookup (150 ops per batch), ordered read of 50 rows (100 ops), ordered
  read of 1,000 rows (20 ops).
- Before timing, all 5 must return results equal to PDO's (and to the seeded rows). Then 30
  warm-up calls per contender, then **30 batches** per case with the contender order rotated
  each batch. The tables show the median batch average in µs per operation and the p25-p75
  range of the batch averages. **A difference is called real only when the p25-p75 ranges do
  not overlap.** "x pdo" is the contender's median divided by PDO's (below 1.00: faster).
- All 4 connections use `sslmode=disable`, and `bench.php` refuses to run if they do not all
  use the same transport (it reads `pg_stat_ssl`). The first PoC ran with the default
  `sslmode=prefer`, which on this server meant TLS on localhost for PDO and for the engine.

What is timed: for the Rust contenders, the parameter conversion, the `block_on` fetch and
building the PHP arrays; for `pdo`, `execute` and `fetchAll(FETCH_ASSOC)`; for `eloquent`,
query building, SQL generation, execution and model hydration. Connections, `Capsule` setup,
the JSON strings and every `prepare` are outside the timing. The contenders use different
drivers (the engine and `rust-raw`: tokio-postgres; `pdo` and `eloquent`: libpq).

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
POC_DATABASE_URL='postgres://poc:poc@localhost/monorm_php_poc?sslmode=disable' POC_OUT=results.json \
  php -d extension=$PWD/target/release/libmonorm_php_poc.so bench.php
```

`results-run*.json` hold the median, the quartiles and every batch average (the diagnostic key
`orm` of these two files was renamed `engine` by hand after the runs, for the repository's rename
check; the values are as recorded). `target/`, `vendor/` and `composer.lock` are not committed:
`composer.json` pins `illuminate/database` to 12.75.0.

## Machine

`machine-run1.txt` and `machine-run2.txt` (`machine.sh`, run on the idle machine right before
each bench run): 4 cores (nproc 4), Intel Xeon @ 2.30GHz, PHP 8.3.6 (cli, NTS, no opcache),
PostgreSQL 16.15 (Ubuntu, default settings, TCP on localhost), a cloud VM.

| | run 1 | run 2 |
|---|---|---|
| mean steal, `vmstat 1 30`, idle | 0.00% | 0.00% |
| idle load (1 min) | 0.06 | 0.09 |
| label | measured, quiet machine | measured, quiet machine |

The rule: steal above 1% or an idle load above 0.5 means "loaded machine". Both runs pass,
so the numbers are **measured, quiet machine**. One caveat: a `vmstat 1` running next to the
bench in run 2 (an 8-second capture) showed about 1% steal while the bench ran, which the idle
check cannot see. The batch spread is wider than on an idle desktop and it is why some
differences below are "level".

## Result (measured, quiet machine)

Median µs per operation; p25-p75 of the 30 batch averages; "vs pdo": real only when the
ranges do not overlap, otherwise "level".

### Run 1

| case | contender | median µs/op | p25-p75 µs/op | x pdo | vs pdo |
|---|---|---:|---:|---:|---|
| get by pk | rust-orm | 48.1 | 44.9-61.6 | 1.15 | level |
| get by pk | rust-raw | 43.4 | 41.5-47.4 | 1.04 | level |
| get by pk | rust | 54.1 | 51.8-57.9 | 1.29 | slower (real) |
| get by pk | pdo | 41.8 | 40.7-45.3 | 1.00 | - |
| get by pk | eloquent | 181.7 | 175.1-205.5 | 4.34 | slower (real) |
| read 50 | rust-orm | 75.1 | 73.6-84.6 | 1.00 | level |
| read 50 | rust-raw | 67.9 | 67.3-74.3 | 0.90 | level |
| read 50 | rust | 82.5 | 80.9-84.9 | 1.09 | level |
| read 50 | pdo | 75.5 | 74.1-84.2 | 1.00 | - |
| read 50 | eloquent | 260.7 | 257.0-274.2 | 3.45 | slower (real) |
| read 1000 | rust-orm | 676.2 | 662.8-689.7 | 0.95 | level |
| read 1000 | rust-raw | 671.0 | 636.9-840.2 | 0.94 | level |
| read 1000 | rust | 732.7 | 724.4-766.9 | 1.03 | level |
| read 1000 | pdo | 711.5 | 687.5-742.1 | 1.00 | - |
| read 1000 | eloquent | 2240.1 | 2109.7-2330.4 | 3.15 | slower (real) |

### Run 2

| case | contender | median µs/op | p25-p75 µs/op | x pdo | vs pdo |
|---|---|---:|---:|---:|---|
| get by pk | rust-orm | 44.5 | 43.6-47.1 | 1.08 | slower (real) |
| get by pk | rust-raw | 41.3 | 40.6-42.1 | 1.01 | level |
| get by pk | rust | 51.4 | 50.9-53.4 | 1.25 | slower (real) |
| get by pk | pdo | 41.0 | 40.4-42.9 | 1.00 | - |
| get by pk | eloquent | 172.9 | 169.2-178.0 | 4.21 | slower (real) |
| read 50 | rust-orm | 78.0 | 74.4-87.9 | 1.00 | level |
| read 50 | rust-raw | 69.8 | 67.4-83.6 | 0.89 | level |
| read 50 | rust | 83.5 | 82.2-95.7 | 1.07 | slower (real) |
| read 50 | pdo | 78.0 | 74.5-81.4 | 1.00 | - |
| read 50 | eloquent | 265.2 | 261.7-287.5 | 3.40 | slower (real) |
| read 1000 | rust-orm | 711.7 | 705.7-776.7 | 1.02 | level |
| read 1000 | rust-raw | 668.2 | 649.9-691.6 | 0.96 | level |
| read 1000 | rust | 763.2 | 749.4-799.4 | 1.09 | slower (real) |
| read 1000 | pdo | 697.5 | 687.5-738.3 | 1.00 | - |
| read 1000 | eloquent | 2195.4 | 2125.3-2302.7 | 3.15 | slower (real) |

## Diagnostic split of one call

One separate run (`monorm_diag_*`, run 2; run 1 agrees within a few percent), not timed with
the contenders: medians over 500 calls (get by pk) or 100 calls (read 1000) after 50 warm-up
calls, in µs.

| case | layer | rust-orm | rust-raw |
|---|---|---:|---:|
| get by pk | bind (`PreparedRead::call`) | 0.08 | - |
| get by pk | execute (the one `block_on`) | 39.52 | 37.30 |
| get by pk | decode into PHP arrays | 0.51 | 0.36 |
| get by pk | (a separate pass: read the cells only, no PHP values) | 0.41 | 0.11 |
| get by pk | free the PHP arrays | 0.10 | 0.10 |
| get by pk | (first PoC decode, per-cell keys) | 0.60 | - |
| get by pk | (the unprepared path adds per call: parse + plan) | 1.06 + 1.29 | - |
| read 1000 | bind (`PreparedRead::call`) | 0.08 | - |
| read 1000 | execute (the one `block_on`) | 521.29 | 507.57 |
| read 1000 | decode into PHP arrays | 126.27 | 87.68 |
| read 1000 | (a separate pass: read the cells only, no PHP values) | 72.16 | 40.45 |
| read 1000 | free the PHP arrays | 10.86 | 10.97 |
| read 1000 | (first PoC decode, per-cell keys) | 162.00 | - |
| read 1000 | (the unprepared path adds per call: parse + plan) | 0.68 + 1.11 | - |

## Reading the result

- **Eloquent is 3.1-4.3x slower than PDO** in every case, so the engine is 3-4x faster than
  the PHP ORM on the same table.
- **Preparing once is the main gain.** `rust` to `rust-orm`: pk 51-54 to 45-48 µs, read 50
  83 to 75-78, read 1000 733-763 to 676-712. Parse and plan cost only about 2.4 µs per call
  (the diagnostic), the rest of the gain is the key reuse in the decode (read 1000: 162 to
  126 µs).
- **`rust-orm` does not beat PDO.** It is level on the two read cases (0.95-1.02 x pdo) and
  8-15% slower on the primary-key lookup (real in run 2, a wide range in run 1).
- **`rust-raw` is level with PDO**, not clearly faster: 1.01-1.04 on pk and 0.89-0.96 on the
  reads. The reads lean faster (4-11%) in both runs, but the ranges overlap, so by the rule
  that is not a real difference. The bridge plus tokio-postgres is as fast as libpq.
- **Which layer loses (`rust-orm` against `rust-raw`)**: about 90% of a call is `execute`
  (network and PostgreSQL) and is the same for every contender. The engine adds, per call:
  about 2 µs in `execute` at pk (by the code: the statement text is cloned into an owned
  `String`, a pooled client is taken, the statement cache and its LRU are looked up under a
  lock, and the binds are typed again; the 14 µs it shows at read 1000 is inside the noise)
  and a slower decode: about 0.15 µs at pk, and at read 1000 126 against 88 µs, of which
  reading the 4,000 cells alone costs 72 µs through `RowSet::cell` against 40 µs through
  tokio-postgres' `try_get` (about 8 ns more per cell). Together that is 5-6% of a call, the
  size of the gap to `rust-raw`.
- **One copy per string was already the case.** The first PoC passed the `&str` of
  `Cell::Text`, which borrows the row buffer, to the PHP string; there was no `String` in
  between. Arrays were pre-sized too. The one new saving in the decode is the reused key
  strings (interned once, a refcount per cell instead of a new key string).

### Engine change that would be needed to close the gap

Not done here (the engine is out of scope). Both points come from reading the code and the
split above; neither was tried.

1. `RowSet::cell(row, col, ty)` (`crates/engine/src/db/postgres.rs`) looks up the wire type
   (`raw_type`) for every cell. A column-wise accessor, or typed reads such as
   `get_i32` and `get_str(row, col)`, would do that once per column: the cell pass is 32 of
   the 39 µs by which the decode of `rust-orm` trails `rust-raw` at read 1000 (the cause
   is read from the code; the split measures the size, it does not isolate `raw_type`).
2. `Executor::query(sql: String, args: Vec<Value>)` takes owned arguments and does the pool
   checkout, the type mapping, the statement-cache hash and the LRU `touch` on every call. A
   held-statement path (a handle that owns the prepared `Statement`, called with the binds
   only) would remove that: this is the roughly 2 µs of `execute`.

If both removed their share, `rust-orm` would gain about 2 µs (pk) to 30 µs (read 1000) and
come to where `rust-raw` is now: level with PDO, or a few percent ahead. That is an estimate
from the split, not a measurement of a changed engine.

## Not covered

Writes, joins, prefetching, concurrency or more than 1 connection per contender, a remote
database, TLS (all connections are plain here), a PHP-FPM process model (the column keys are
request strings, so this is for `php-cli`), generated models, and memory use. The first
PoC's numbers (commit 8760fca, TLS on the engine and PDO connections) are not comparable
with these.
