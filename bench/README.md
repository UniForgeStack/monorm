# Benchmark results

The verdict of each benchmark, from its latest run.
Every number is **measured** on the machine its detail file names.
Each section links to the detail: per-case tables, method, machine and raw data.
Older runs are not kept; `git log -- bench/` finds them.
How to run each benchmark: [`RUNNING.md`](RUNNING.md).

| Benchmark | Scenarios | Latest run (date, `main` commit, machine) | Results |
|---|---|---|---|
| [Our scenarios](#speed-up-summary) | 20 cases of our own, Python and TypeScript, against Django, SQLAlchemy, Prisma, Drizzle and `pg` | 2026-10-28, `d428e01`, cloud VM | [`summary.md`](compare/results/2026-10-28-d428e01/summary.md) |
| [IMDBench scenarios](#imdbench-scenarios) | The 3 IMDBench queries, Python and Node, against Django, SQLAlchemy, TypeORM, Prisma and the raw drivers | 2026-10-30, `5e1379d` (MonOrm 0.1.1), cloud VM | [`results.md`](imdbench/results/2026-10-30-5e1379d/results.md) |
| [Where a call spends its time](#where-a-call-spends-its-time) | 6 cases through 3 call paths, and 2 admin cases, Python and Node, PostgreSQL and SQLite | 2026-11-16, `e4abb284`, Apple M5 (macOS arm64) | [`summary.md`](internal/results/2026-11-16-e4abb284-postgresql/summary.md) (PostgreSQL), [`summary.md`](internal/results/2026-11-16-e4abb284-sqlite/summary.md) (SQLite) |
| [Rust engine only](#rust-engine-only) | 5 cases and 9 read paths, against SeaORM, Diesel and raw SQLx | 2026-10-03, `7b7538e` (inferred), macOS arm64 | [`results.md`](rust-compare/results/2026-10-03-7b7538e/results.md) |
| [The validator](#the-validator) | 4 operations of `vali` on 15 cases, 1 and 1,000 items, against Pydantic and msgspec (Python) and Zod (Node, Bun) | 2026-12-28, `e85110e` with faster hooks and `dump_json`, Apple M5 (macOS arm64) | [`results.md`](vali/results/2026-12-28-e85110e/results.md) |

## Speed-up summary

Our own 20 cases ([`compare/`](compare/README.md)), end to end with the database round trip.
Speed-up is contender time / `monorm` time: `2.3×` means `monorm` is 2.3 times faster.
Geometric mean over the cases; the range names the slowest and fastest case.

| `monorm` on | vs | Geometric mean | Range | Cases |
|---|---|---:|---|---:|
| Python | `django-sync` | 1.59× | 1.03× (tx-5) to 3.36× (concurrent) | 20 |
| Python | `django-async` | 1.97× | 1.10× (tx-5) to 3.55× (m2m) | 20 |
| Python | `sqlalchemy-sync` | 2.25× | 0.92×, slower (tx-5) to 11.57× (bulk-insert-1000) | 20 |
| Python | `sqlalchemy-async` | 2.56× | 1.19× (tx-5) to 13.23× (bulk-insert-1000) | 20 |
| Node | `prisma` | 1.90× | 1.03× (delete-100) to 11.68× (upsert-100) | 20 |
| Node | `drizzle` | 1.50× | 0.97×, slower (tx-5) to 3.95× (m2m) | 20 |
| Bun | `prisma` | 2.48× | 1.61× (read-1000) to 3.61× (bulk-insert-1000) | 3 |
| Bun | `drizzle` | 1.46× | 1.24× (read-1000) to 1.63× (bulk-insert-1000) | 3 |

```mermaid
xychart-beta
    title "Our scenarios: monorm speed-up, geometric mean (×)"
    x-axis ["py/django-sync", "py/django-async", "py/sqla-sync", "py/sqla-async", "node/prisma", "node/drizzle", "bun/prisma", "bun/drizzle"]
    y-axis "× faster" 0 --> 3
    bar [1.59, 1.97, 2.25, 2.56, 1.90, 1.50, 2.48, 1.46]
```

- `monorm` is faster on average than every ORM contender; it is slower only on `tx-5`, against `sqlalchemy-sync` and `drizzle`, by 8% and 3%.
- Without the database (query build plus SQL, approximate), Python `monorm` is 4.1× Django and 10.2× SQLAlchemy, and Node `monorm` is 2.4× Drizzle.
- The build with every extension (`monorm-all`) costs no measurable time in most cases: its interval includes 1.00×.
- The machine is a shared cloud VM (1-minute load 1.14 to 1.97): read a speed-up whose interval includes 1.00× as no difference.

## IMDBench scenarios

The upstream [IMDBench](https://github.com/geldata/imdbench) queries, run by us on one VM ([`imdbench/`](imdbench/RUNNING.md)), requests/s, geometric mean of 3 queries.

| Language | MonOrm | vs ORMs | Raw driver (floor) |
|---|---:|---|---|
| Python | 282.5 | 1.41× SQLAlchemy (199.8), 2.85× Django (99.1) | `asyncpg` 1,083.3: 3.8× MonOrm |
| Node | 383.0 | 1.65× Prisma (232.5), 2.18× TypeORM (175.6) | `pg` 431.0: 1.13× MonOrm |

MonOrm leads every ORM on every query, except Python `get_user`, where it ties SQLAlchemy inside the run spread.

## Where a call spends its time

[`internal/`](internal/README.md) splits one MonOrm call into layers.

- Building model instances (hop + instances) is the largest MonOrm layer for 1,000 rows: 1,397 µs of 3,460 µs in Python on PostgreSQL.
- The Python query builder is 42% of a primary-key get there.
- Value binding is small; the engine layer is negative on PostgreSQL (the Rust driver is faster than `psycopg` and `pg`).
- Admin list route: 1,072 µs against 240 µs for the driver query alone (Python, PostgreSQL). Admin CSV export: 4,868 µs through the route, 14,045 µs when the host language reads the rows as model instances and encodes them.

## Rust engine only

[`rust-compare/`](rust-compare/README.md), with matched pool checkout settings.

- Our engine is faster than SeaORM in all 5 cases (about 1.5× on a primary-key get).
- Diesel async is faster for 1,000-row reads (263 vs 303 µs); a streamed-rows prototype closes that gap (248 µs).

## The validator

[`vali/`](vali/README.md) times `parse_json`, `parse`, `dump_json` and `dump` of the validator.
A ratio is `vali` time / contender time: below 1 means that `vali` is faster.

| Cases (Python) | vs Pydantic | vs msgspec |
|---|---|---|
| Fast path: users, 8 threads, defaults, unknown key | 0.21 to 0.60 | 0.55 to 1.96 |
| Fast path: long texts | 0.26 to 0.97 | 0.66 to 1.67 |
| Fast path: dates | 0.35 to 0.77 | 0.90 to 2.19 |
| Fast path: union, type check, now, map | 0.13 to 0.66 | 0.24 to 4.06 |
| Fast path: extra keys | 0.37 to 0.72 | cannot keep them |
| Fast path: hook, type hook, list hook | 0.22 to 0.92 | 0.75 to 3.47 |
| Full check: one issue | 1.78 to 2.86, slower | 3.40 to 8.53, slower |

- `dump` and `dump_json` of `vali` check the types and not the rules. Zod does the same checks here; Pydantic and msgspec do not check the types.
- On Node and Bun, `vali` is slower than Zod in every case: 2.7 to 32.2 times on Node and 2.1 to 29.1 times on Bun, and 82 to 167 times for `parse` and `dump` of long texts.
- Other jobs used the machine (1-minute load 3.8 at the start): read the ratios, not the times. The Python run took 180 seconds (`run.sh --seconds 180`).
