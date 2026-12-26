# Schema language, extensions and migrations

The schema is written once, in a `.prisma` file, and every language uses it:

```
schema.prisma ──▶ monorm-core (Rust) ──▶ schema IR (JSON) ──▶ Python: monorm.load() / generated schema.py + .pyi
   ▲                 │                                └──▶ TypeScript: loads() / generated schema.ts
extension files      │
  postgres/*.toml    │
                     ├──▶ migrations/NNNN_name.json
                     └──▶ PostgreSQL / SQLite DDL (create_tables)
```

The file uses Prisma's schema syntax, so Prisma's VS Code extension highlights,
formats and completes it. What Prisma has no syntax for (checks, exclusions,
triggers, functions, ...) is written as our own attributes and blocks; the editor
marks those lines as errors, which is expected. Nothing calls Prisma's CLI or
engines: our parser, migrator and code generators do the work. The reasoning, and
the mapping from the old `.orm` syntax, is in [`prisma-syntax.md`](prisma-syntax.md).

No Python, Rust or JS class describes the schema. The parser, the extension catalog,
the migration generator and the code generators live in the binding-free `crates/core/` crate,
so each language binding only loads the result. The `monorm` command-line tool (`crates/cli/`,
crate `monorm-cli`) uses the same crate and needs no Python.

| Path | What |
|---|---|
| `crates/syntax/` | lexer, syntax tree and expression parser |
| `crates/core/src/dsl/` | lowering to the IR (`lower.rs`) |
| `crates/core/src/ext.rs`, `crates/core/extensions/postgres/*.toml` | extension files and the catalog built from them |
| `crates/core/src/migrate/` | logical state, operations, replay, differ, lowering, PostgreSQL / SQLite renderers, migration files |
| `crates/core/src/codegen/python.rs`, `typescript.rs` | `schema.py` / `schema.pyi` and `schema.ts` generators |
| `crates/cli/src/` | the `monorm` CLI |
| `languages/python/monorm/model.py` | `monorm.load()` / `monorm.loads()` / `monorm.define()`: model classes from the IR |
| `languages/python/monorm/migrations.py`, `__main__.py` | migration runner and `python -m monorm` |

## SQLite

Set the provider in the settings file; omitting `[database]` keeps PostgreSQL as the
default. See [the SQLite example](../../examples/sqlite/monorm.toml).

```toml
# monorm.toml
[database]
provider = "sqlite"

[apps]
main = "schema.prisma"
```

```prisma
enum Status {
  draft
  published
  @@storage(text)
}
```

Use `sqlite://:memory:` for an in-memory database or
`sqlite:///absolute/path.db` for a persistent file. Load or generate the models
from that SQLite schema, then pass the URL to Python's `monorm.connect()` or
TypeScript's `connect()`. A registry accepts schemas for one dialect; connecting
it to another dialect fails before queries run.

Each client owns one serialized connection on a dedicated worker thread.
`max_connections` / `maxConnections` does not create a SQLite pool. Transactions
hold that connection until commit or rollback; nested transactions use savepoints.
Foreign key enforcement is enabled. Separate clients using `:memory:` have
separate databases.

Enums must choose `@@storage(text)` or `@@storage(int)` explicitly. JSON and UUID
values use text storage; `Uuid` retains UUID conversion. Dates use
`Date`, and timestamps round-trip in UTC. `now()` uses SQLite's
`CURRENT_TIMESTAMP`.
In a `Date` or `Time` field, as the default or as a value that a query writes, it stores only the date or the time.
AUTOINCREMENT requires an integer primary key. Aggregates,
windows, CTEs, sliced prefetch, bulk updates and `union()` / `union_all()` of
`select()` queries use the shared query APIs.

Unsupported features fail schema validation: exact Decimal, arrays,
PostgreSQL extensions and declared SQL functions, native type overrides and SQL
conversion templates, comments, exclusion constraints, covering indexes, non-btree
index methods, operator classes, explicit NULL ordering in indexes, index storage
parameters, deferrable uniqueness and NULLS NOT DISTINCT. SQLite supports inline
row triggers with one INSERT, UPDATE or DELETE event. Statement triggers, TRUNCATE,
INSTEAD OF on tables, trigger functions, languages and arguments are unsupported.
Row/advisory locks and DISTINCT ON fail query validation. Raw SQL expressions and
trigger bodies must use SQLite syntax. Generated columns (`@generated`) work on both
databases. SQL views (`view` blocks) work on both; a materialized view needs PostgreSQL.

A schema change rebuilds each table that it changes, in one transaction. Other tables stay as they are.
Rebuilds copy rows, apply table/column rename hints, preserve AUTOINCREMENT high
water marks, recreate managed indexes/triggers, and validate foreign keys before
commit. A failure rolls back the schema, data and migration record.

The migration checks each table that it changes before it copies a row, and it stops when the database differs from the migration history:

- An unmanaged index or trigger on a table that the migration changes or drops: `monorm_unmanaged_index_or_trigger`. Add it to the schema or remove it.
- A column that only the database has: `monorm_unmanaged_column in table <table>`. Add it to the schema or drop it. `monorm drift` shows its name.
- A column that the database does not have: `table <table> has no column <column>, add it again:` and the `ALTER TABLE ... ADD COLUMN` line. Run the line, then `migrate` again. The values of a lost column come back only from a backup.

The stopped migration changes nothing. The migrations that ran before it stay applied.

Review generated up/down SQL before applying it:
dropped columns cannot recover their old values on downgrade. Avoid rebuilding
large databases without planning for the copy cost.

SQLite snapshots use version 2 and record their dialect. PostgreSQL snapshots
retain version 1 for compatibility. Cross-dialect snapshots are rejected; use a
separate migrations directory for each target.

## A schema

```prisma
// examples/blog/schema.prisma (excerpt)
model Post {
  id         BigInt    @id @default(autoincrement())
  author_id  BigInt
  title      String    @db.VarChar(200)
  body       String    @db.Text
  views      Int       @default(0)
  published  Boolean   @default(false)
  created_at DateTime  @default(now())
  author     User      @relation(fields: [author_id], references: [id], onDelete: Cascade)
  comments   Comment[]

  @@index([author_id])
  @@index([author_id, created_at(sort: Desc)], where: raw("published"))
  @@index([title(ops: raw("gin_trgm_ops"))], type: Gin) // pulls in pg_trgm
  @@map("posts")
  @@check(raw("views >= 0"), name: "posts_views_not_negative")
}
```

Using it from Python:

```python
models = monorm.load("schema.prisma")       # compile at runtime; models["Post"] ...
# or generate a module (typed, autocompletes):  python -m monorm generate
from blog.models import Post, User
```

## Language reference

As in Prisma, each field and each attribute is on its own line. Comments are `// ...`.
Strings are `"..."` (escapes `\" \\ \n \t`) or `"""..."""`, taken verbatim with common
indentation removed, which suits SQL bodies. Raw SQL (predicates, expressions,
bodies) is written as it appears in the DDL, using column names.

Two rules keep a file intact when the Prisma formatter runs on save, and the parser
enforces both:

1. **Each attribute is on one line.** The formatter would tear a split `@@trigger(...)`
   apart. Put a long trigger body in a `function` block.
2. **`"""` strings only appear in top-level blocks** (`function`), never
   inside a model. Inside a model, write `"...\n..."` on one line.

The parser doesn't depend on the order of `@@` attributes (the formatter puts Prisma's
own first and ours after them).

### Top level

```prisma
import "extensions/acme.toml" // an extension file (path relative to this file)

function audit_row {
returns  = trigger
args     = ""
language = plpgsql
body     = """
BEGIN
INSERT INTO audit_log (tbl) VALUES (TG_TABLE_NAME);
RETURN NULL;
END;
"""
}
```

* A `datasource` block is an error: "datasource is not a schema block; put provider and the other keys under [database] in <settings file>".
  The keys live under `[database]` in the settings file:
  `provider` (`postgresql` by default, or `sqlite`), `url_env` (the variable that holds the URL, `MONORM_DATABASE_URL` by default),
  and `extensions = [postgis(schema: "ext", version: "3.4"), uuid_ossp(map: "uuid-ossp")]`.
  `extensions` pins where an extension goes and which version; extensions the schema
  uses are added anyway. `map:` gives the real name of one that isn't an identifier.
* The scope extension reads three more `[database]` keys: `scope_prefix = "tenant"`,
  `scope_bypass = { setting = "tenant.bypass", value = "on" }`
  and `scope_role_check = true`. See [Scope](../extensions/scope.md).
* The soft-delete extension reads one more `[database]` key: `hard_delete_setting = "rules.hard_deletion"`,
  a non-empty string. See [The hard delete setting](../extensions/schema-extensions.md#the-hard-delete-setting).
* `function name { ... }` is a stand-alone SQL function: `returns` (default `trigger`),
  `args` (the SQL argument list, e.g. `"a integer, b text"`), `language` (default
  `plpgsql`), `volatility` (`immutable` / `stable` / `volatile`), `security_definer`,
  `body`. The formatter removes the indentation inside it, which SQL doesn't mind.
* `generator` blocks (Prisma Client's) are read, and only `extensions = ["id", ...]` has an effect:
  it selects installed extension libraries by id (see [Installed extension libraries](#installed-extension-libraries)). `type`
  isn't supported yet; `enum` is below and `view` is in [SQL views](#sql-views).

A model's table is the model name in lower case, or `@@map("name")`.
`@@comment("...")` and `@@renamed_from("old_table")` set its comment and previous name.
`@@label("Name")` sets a short human name for the admin (the model name in the menu and the page title); it changes no table.
`generate` writes `@@label` and `@@comment` as the docstring of the class in `models.pyi` and as the JSDoc of the interface in TypeScript. Field labels and comments also appear in the generated documentation.

Nested `type` blocks accept `@@label` and their fields accept `@label`. A model field that uses the type takes the type label by default and can set its own `@label`. For a stored subfield with both labels, the admin joins them as “Address › City”. Relation fields accept `@label` for the foreign-key title or the inline title. These labels become generated documentation and have no effect on SQL or migrations.

### Unmanaged models

Add `@@managed(false)` to a model whose table another service or tool owns.
The model is available for queries, writes, relations and client generation.
A managed model can declare a foreign key to it. monorm creates the constraint
on the managed table, and the referenced table needs to exist first.
`@@managed(true)` equals the default. Give `@@managed` once per model.

Migrations keep the model's shape in the snapshot. Adding or removing
`@@managed(false)` records a change of ownership without running table SQL.
`makemigrations` writes no SQL for an unmanaged model, but it still writes a
step that holds only a comment, so the snapshot records the change.
While the model is unmanaged, schema changes update the snapshot. Once you
take ownership again, later migrations start from the shape recorded there.
Database objects contributed by an extension, such as triggers or policies,
cause a schema error that names the extension and the unmanaged model. Disable
the database behavior for that model. Runtime query defaults and filters work
with unmanaged models.

### Part files

An app is one entry file listed in `[apps]`, plus the part files that it imports.
A part file adds models, enums and functions to the app of its importer.
See [Apps](../guides/apps.md) for the whole model: labels, identities, prefixes, moves and splits.

```prisma
// orders.prisma: the entry file of app orders
import "orders_lines.prisma"
```

Import paths resolve relative to the file containing them. Only `.prisma` imports
load schemas; `.toml` imports still load extension definitions. A part file cannot
import an extension definition or hold an `app settings` block: put those in the
entry file. The part files compile with the entry file into one app, with one
migration history. Relations can reference models in another file directly.
Cycles and repeated imports, including the same file through different paths, are errors.

Three old forms are errors:

| Old form | Error |
|---|---|
| `datasource db { ... }` | `datasource is not a schema block; put provider and the other keys under [database] in monorm.toml` |
| `import "x.prisma" (prefix: "x_", managed: false)` | ``import options prefix: and managed: are gone; set `prefix` or `managed` in the [apps] entry or in the app settings block of the entry file`` |
| `import "app:monorm-auth"` | ``import "app:monorm-auth": an import only adds a part file of this app; list the app in [apps], e.g. monorm-auth = "app:monorm-auth"`` |
| `schema = "schema.prisma"` in the settings file | ``monorm.toml: `schema` is not a setting; list the schema file under [apps], e.g. main = "schema.prisma"`` |

Set `prefix` and `managed` in the `[apps]` entry or in the `app settings` block (see [App settings](../guides/apps.md#app-settings)).
A table prefix is prepended to default table names, explicit `@@map` names and
`@@renamed_from` table names. Enum type names, explicit constraint/index names and
raw SQL are preserved; write raw SQL with the final table names.

#### Installed apps

An installed Python or npm package lists its schema as an app: `auth = "app:monorm-auth"` under `[apps]`.
The value after `app:` is the entry point name in Python (`monorm-auth` for the auth app of the `monorm` wheel) and the bundled name or the package name in Node (`auth` for the auth app of the `monorm` package).
The Python and Node names of the auth app differ, so one settings file does not serve both languages.

```toml
[apps]
auth = "app:monorm-auth"
```

* The app declares its schema in its package metadata. Without it, the entry is an error that names the missing metadata. There is no default file name.
  * Python: an entry point in the group `monorm.apps`, named like the distribution. The value is `<package>:<schema file>`, for example
    `monorm-auth = "monorm_auth:schema.prisma"` under `[project.entry-points."monorm.apps"]` in `pyproject.toml`.
    `pyproject.toml` accepts only this form and rejects a `/` path. A subpackage is `monorm_auth.db:schema.prisma`.
  * npm: `"monorm": {"app": "./schema.prisma"}` in `package.json`.
* The entry file of an installed app holds `app settings { label = "<label>" }`. The `[apps]` key must equal the label, and the tables take the prefix `<label>_`.
* Resolution happens when you run `monorm generate`, `monorm makemigrations` and `monorm migrate`, and in `load(path)` and `Migrations(path)`. It reads package metadata and imports no app code.
  `loads(source)` has no file, so it cannot find an installed app: use `load(path)` or generate the models.
  * Python: `importlib.metadata` finds the entry point, and `importlib.util.find_spec` finds the package directory. It works for an editable install (`uv pip install -e`).
  * Node: from the directory of the settings file (its real path), it goes up through `node_modules/<name>/package.json`. This resolves an app that only another app depends on under pnpm's strict layout.
  * The standalone `monorm` binary does not look for packages. Give it the file: `monorm generate --app monorm-auth=path/to/schema.prisma`. `--app` can repeat; the Python and Node commands add it themselves.
* An app that is not installed is an error: ``[apps]: app `auth` is `app:monorm-auth`, which is not installed; install the `monorm-auth` package``. There is no version lock.
* The module lookup of `@@query_set` and `@@model_methods` starts from the resolved schema file (see [Query set and model methods](#query-set-and-instance-methods-query_set-model_methods)).

Python generation writes `<schema file name>.py` and `.pyi` beside each schema (`schema.py` for `schema.prisma`; with `[apps]`, the module of each app is named like its entry file). Keep
schema modules in separate directories. Use a shared Python package tree, or put
the main schema in an importable package when importing an external library. Each
public module exports its own models, enums and generated typing helpers. A private
`_orm_models.py` / `.pyi` beside the main output holds the complete compiled schema
and shared classes, allowing either public module to be imported first:

```python
from myproject.models import User
from myproject.billing.models import Invoice
```

`-o` relocates the main module and its private shared module; imported modules stay
beside their schema files. Generate from the main schema so every module receives
the same database settings and prefixes. TypeScript generation currently writes
one combined module from the same compiled schema.

#### Apps

An installed app is a schema file plus a language package.
The schema holds the models.
The package holds the code that works with them (model methods, query sets, helper functions).
The package declares where its schema is, so `auth = "app:monorm-auth"` under `[apps]` needs no path.
An app has no native code.
The Python package and the npm package of an app each hold a copy of the schema file.
Keep the copies equal. The tests of `monorm-auth` check this.
An app that uses `@@inherit.abstract` needs a build with the `monorm.inherit` extension.

The first app is [`monorm-auth`](../apps/auth.md): users, roles, permissions and passwords.

### Fields

`name Type[?] @attr...`, where `?` makes the column nullable.

| Type | SQL | Python value |
|---|---|---|
| `BigInt`, `Int` | `bigint`, `integer` | `int` |
| `Float` | `double precision` | `float` |
| `Boolean` | `boolean` | `bool` |
| `String`, `String @db.VarChar(n)` | `varchar`, `varchar(n)` | `str` |
| `String @db.Text` | `text` | `str` |
| `Uuid` | `uuid` | `uuid.UUID` (strings accepted) |
| `DateTime` | `timestamp with time zone` | `datetime` (aware) |
| `Date` | `date` | `date` |
| `DateTime @db.Timestamp(p)` | `timestamp(p)` (UTC wall clock) | `datetime` (aware, UTC) |
| `Time`, `Time @db.Timetz` (also with a precision: `Time @db.Time(3)`) | `time`, `timetz` | naive `datetime.time` |
| `Duration` | `interval` (SQLite: `INTEGER`, whole microseconds) | `datetime.timedelta` |
| `Json` | `jsonb` | dicts, lists, scalars |
| `Decimal`, `Decimal @db.Decimal(p, s)` | `numeric`, `numeric(p, s)` | `decimal.Decimal` (exact; `int`, `float`, `"12.50"` accepted) |
| `Bytes` | `bytea` (SQLite: `BLOB`) | `bytes` (`bytearray` and `memoryview` accepted) |
| an enum (below) | a Postgres enum type, `text` or `integer` | members of a generated `StrEnum` / `IntEnum` |
| `Type[]`, e.g. `String[]`, `Int[]`, `Role[]` | `text[]`, `integer[]`, `"role"[]`, ... | `list` of the element type |
| `String @db.Citext` | `citext` (the extension type) | `str` |
| `Unsupported("vector(384)")`, `Unsupported("geography(Point, 4326)")` | an extension type, from its extension file | from the file's `value` |

`Date`, `Time` and `Uuid` are short names for `DateTime @db.Date`, `DateTime @db.Time` and `String @db.Uuid`, which stay valid.
Both forms give the same column and the same values, so a change from one to the other needs no migration.
The only `@db.*` types that they take are their own: `@db.Date`; `@db.Time(n)` and `@db.Timetz(n)`; `@db.Uuid`.
An enum, a `type` or a model named `Date`, `Time` or `Uuid` wins over the built-in type in every app of the project, as for `DateTime` and `Json`.
The declaration of the own app comes first, then the declaration of another app.
When two other apps declare the name, a field with it is an error that names both.
`pull` writes the short names.

`Bytes` takes `=`, `!=`, `IN`, `NOT IN` and null checks. An order, a range, `LIKE` and an aggregate other than `count` raise `QueryError`.
A `Bytes` field has no list form, no `@default` other than null, and is not allowed in a nested `type`. In JSON (admin, nested JSON) it is base64 text.
`pull` reads `bytea` and `BLOB` as `Bytes`; `String @db.ByteA` still makes a `bytea` column, but is deprecated: use `Bytes`.

Time fields preserve microseconds. TypeScript uses a `Date` anchored to 1970-01-01
UTC, with hidden microsecond metadata as for DateTime fields; the input's UTC clock
is stored. Python accepts naive `datetime.time` values. `Time` preserves the stored
clock; `Timetz` normalizes offsets to UTC modulo 24 hours and writes an explicit
zero offset, independent of the session timezone. PostgreSQL `24:00:00` raises a
range error because the native values cannot represent it. SQLite stores time text
(`HH:MM:SS[.ffffff]`); nested JSON uses the same time-only text.

A `Duration` field holds a signed whole number of microseconds, from -2^63 to 2^63 - 1.
It has no `@db.*` variant and no literal `@default`; a `Duration[]` field and a `Duration` field in a `type` block are errors.
Python uses `datetime.timedelta`; a value that does not fit in 64 bits of microseconds raises `OverflowError`.
TypeScript uses the immutable `Duration` class (a `bigint` of microseconds), with the text form `[-][D ]HH:MM:SS[.ffffff]`; `Duration.parse` also reads `PT1H30M`.
Rust uses `chrono::TimeDelta`; an out-of-range value saturates.
The admin shows and edits a `Duration` as that text, in a plain text input.
A `Duration` takes `=`, `!=`, `<`, `<=`, `>`, `>=`, `between`, `in` and `order_by`, and `sum`, `avg`, `min` and `max` return a `Duration`.
On SQLite `avg` is the mean rounded to the nearest microsecond, half away from zero.
On PostgreSQL a write sends only microseconds, so the column never holds months or days. A value that another writer put in has a fixed length on read: a month is 30 days and a year is 360 days (`'1 year'` reads as 360 days).
On PostgreSQL a `Duration` parameter is an `interval` value (binary on the engine's own connection), so `in_(param())`, the `unnest` insert and `insert_many(copy=True)` take a `Duration` column. A list of `Duration` values cannot hold `None`.
A hook cannot compute a `Duration` field: that read is an error.

Arithmetic on a `DateTime` and a `Duration` uses `+ - * /` in Python and `add`, `sub`, `mul` and `div` in TypeScript.
A result is `NULL` when an operand is `NULL`.

| Left | Operator | Right | Result |
| --- | --- | --- | --- |
| `DateTime` | `+` `-` | `Duration` | `DateTime` |
| `Duration` | `+` | `DateTime` | `DateTime` |
| `DateTime` | `-` | `DateTime` | `Duration` |
| `Duration` | `+` `-` | `Duration` | `Duration` |
| `Duration` | `*` `/` | number | `Duration` |
| number | `*` | `Duration` | `Duration` |

Any other pair is a plan error ("… is not defined"): `DateTime + DateTime`, `Duration * Duration`, `Duration / Duration`, `Duration - DateTime`, `n / Duration`, and `DateTime * n`.
A `Duration` times or divided by a number that is not whole rounds to the nearest microsecond.
A tie can round differently: PostgreSQL rounds half to even, SQLite half away from zero.
A step whose result is outside the 64-bit range of microseconds, and a division by zero, are errors on both databases; a `NULL` operand gives `NULL`.
A float factor or a divisor is exact only below 2^53 microseconds (about 285 years), on both databases, because the step is done in double precision.
A `Date` column (also `DateTime @db.Date`) is not a `DateTime`: `Date + Duration` with a `Duration` column or a `Duration` parameter is a plan error, because PostgreSQL would give a timestamp and SQLite an integer.
A `param()` operand takes the type that the table allows for its partner: `at + param()` takes a `Duration`, `span * param()` takes a number.
Apart from a tie, both databases give the same microseconds. On SQLite the work is done by the functions `monorm_dt_add`, `monorm_dt_diff` and `monorm_dur_add`, `monorm_dur_sub`, `monorm_dur_mul`, `monorm_dur_div`, which MonOrm registers on each connection. They are `DIRECTONLY`: a trigger, a view or an index cannot call them, and a query copied into the `sqlite3` tool fails with "no such function".
`pull` reads `interval` and `interval(p)` as `Duration`; the precision is dropped, and a gap note says so. It leaves out an `interval` whose field list holds `year` or `month`, because a month is not a fixed number of microseconds. A migration between `Duration` and another type is an error that asks for a manual migration.
The schema contract is 5.5; the IR is stamped 5.5 only when it has a `Duration` field.

A `@db.Timestamp` column stores the UTC wall clock. Every write and filter binds the value typed `timestamp`, so the session `TimeZone` has no effect. Reads return the same UTC instant. Raw `db.fetch` parameters have no column type and stay `timestamptz`.

Prisma's other `@db.*` types (`@db.SmallInt`, `@db.VarChar(n)`, `@db.Char(2)`,
`@db.Inet`, ...) set the column's SQL type; values convert as the field type's.

On Postgres, `char(n)` pads its values with spaces. Equality compares as `bpchar`, which ignores the padding.
`like`, `ilike`, `startswith`, `endswith`, `contains` (and their `i`-variants and `~` forms) compare `CAST(col AS text)`,
so `endswith("b")` finds `'ab'` and `contains(" ")` does not match the padding.
A pattern that contains the padding does not match it.
A prefix search on a `char(n)` column uses an index only with an expression index: `CREATE INDEX ON t ((col::text) text_pattern_ops)`.
SQLite does not pad.

Decimals travel in Postgres' binary `numeric` format, digit for digit, so money never
goes through a float: `SUM` of a decimal column is a `Decimal`, and so is `AVG` (other
averages are floats).

Arrays (`Type[]`) work for every scalar type and enum, but not for extension types or
primary keys. `@default([])` / `@default(["a", "b"])` give list defaults (`[member]`
for enum arrays). `String[]` is `text[]`; `String[] @db.VarChar(20)` is
`varchar(20)[]`, and values are cast to it. `Type[]?` makes the array itself nullable;
elements can always be `NULL` (`None`).

### Enums

```prisma
enum Role {            // a Postgres enum type: CREATE TYPE "role" AS ENUM (...)
  member
  editor
  admin  @map("ADMIN") // stored as 'ADMIN'
  @@map("user_role")   // the type's name (default: the enum name in lower case)
}

enum Color {           // a text column with CHECK ("color" IN ('red', 'green'))
  red
  green
  @@storage(text)
}

enum Priority {        // an integer column with CHECK ("priority" IN (1, 2, 3))
  low    @value(1)
  normal @value(2)
  high   @value(3)
  @@storage(int)
}

model Tag {
  id       BigInt   @id
  role     Role     @default(member)
  priority Priority @default(normal)
  colors   Color[]  @default([red])
}
```

`@@storage` picks how values are stored: `native` (the default, Prisma's behaviour)
uses the database's enum type where the dialect has one; `text` and `int` work on any
database and are kept to the enum's values by a `CHECK` constraint named
`<table>_<column>_enum_check`. Integer enums give each value with `@value(n)` (there is
no implicit numbering, so reordering the schema never changes stored data).

`@@storage(text, check: false)` and `@@storage(int, check: false)` leave out that `CHECK`, on every column of the enum.
A member that you add, remove or move then needs no migration.
The default is `check: true`, and a `native` enum does not take the flag, on SQLite too.

```prisma
enum Channel {         // a text column with no CHECK
  web
  phone
  @@storage(text, check: false)
}
```

- The database accepts each value of the column type, and MonOrm adds no check of its own at run time. Only the generated types limit a write.
- A row can hold a value that is not a member, for example after you remove a member. It reads back as the plain value: a `str` or an `int` in Python, and the string or the number in TypeScript. The generated type does not show this.
- These changes still need a migration: the `@default` of a field, the column type (`@db.VarChar(n)`), the storage and the flag.
- A new stored value of a member also needs a migration when a `@default`, a check, an index or a filter names that member.
- A change from `check: false` to a check adds the `CHECK`. It fails when a row holds a value that is not a member, and `makemigrations` prints a warning.
- The build still checks that each member fits the column type and that a `@default` is a member.
- `pull` cannot see an enum with no `CHECK`: the column becomes `String` or `Int`.

`@label("Name")` on a member and `@@label("Name")` on the enum give a short human name (one string, not empty, once each); they change no type, no `CHECK` and no migration. The admin shows the member label wherever it shows the value; the stored value and the member name stay the same in every write and filter. `@comment("...")` on a member is a longer note and changes no type, no `CHECK` and no migration either. `generate` writes the labels, the `@@comment` of the enum and the `@comment` of each member as the docstring of the class and of each member in `models.pyi` (Python) and as the JSDoc of the object and of each member (TypeScript). The admin shows a member `@comment` as the tooltip of the option or the radio where it shows the label. The admin shows the `@@label` of an enum only as the title of a list filter on a field of that enum, when the field has no `@label` and the config gives no label; a field `@label` or a config label wins. The runtime `Grade` class has no label lookup.

In Python each enum is a class of the generated module: a `StrEnum` whose values are the
stored labels, or an `IntEnum`. Columns read back as members (`profile.role is
Role.member`); writes and filters take members or the stored values (`"admin"`, `3`).

Migrations create the type before the tables using it and drop it after them. Values
added to a native enum become `ALTER TYPE ... ADD VALUE ... [BEFORE ...]`, which keeps
their place; Postgres can't use a new value in the transaction that added it, so the
step carries a warning. A removed or reordered value recreates the type: the old one is
renamed, the new one created, every column using it converted through text (defaults
dropped and restored), and the old type dropped. That fails if rows still hold a removed
value, and says so in a warning.
On SQLite a native enum is a text column with the same `CHECK` constraint, so one history serves both dialects.

| Attribute | Meaning |
|---|---|
| `@id` | primary key |
| `@default(autoincrement())` | `GENERATED BY DEFAULT AS IDENTITY` |
| `@unique` | single-column unique constraint |
| `@default(0)` `@default("x")` `@default(true)` | literal default |
| `@default("{\"a\": 1}")` on `Json` | JSON default, written as JSON text |
| `@default(now())` | `now()` |
| `@default(dbgenerated("gen_random_uuid()"))` | any SQL default |
| `@client_default(...)` | ORM insert default (below); not in the DDL |
| `@map("db_name")` | column name, if different from the field name |
| `@db.*` | the SQL type (above) |
| `@check("views >= 0")` | column check constraint |
| `@generated(quantity * price)` | generated column (below) |
| `@comment("...")` | column comment; the admin shows it as the help text of the field; `generate` writes it as the docstring (Python stub) or JSDoc (TypeScript) of the field |
| `@label("Name")` | a short human name of the field: the admin shows it as the column header and the field label; no effect on the table (one string, not empty, once per field) |
| `@renamed_from("old")` | previous column name: the migration renames it instead of dropping |
| `@deprecated` | the field leaves the model, the generated types and every query; its column stays in the table (see [Backward-compatible rollouts](#backward-compatible-rollouts)) |

### Generated columns

`@generated(expr)` makes the database compute the column: `GENERATED ALWAYS AS (expr) STORED`.
`@generated(expr, stored: false)` gives `VIRTUAL`.
Postgres supports `VIRTUAL` from version 18.
The expression is native (field names, operators, immutable functions) or `raw("...")`.
It can use other fields of the same model, but not a generated field.
`@generated(now())` is a compile error: the expression must be immutable.
A generated field cannot have `@id`, `@default`, `@client_default` or `@check`.

```prisma
model Line {
  id       Int @id
  quantity Int
  price    Int
  total    Int @generated(quantity * price)
}
```

The ORM never writes a generated column.
A value for it in `insert`, `insert_many`, `update`, `update_many` or `upsert` raises before any SQL runs (Python `TypeError`, TypeScript `Error`).
The generated `{Model}Insert`, `{Model}Update` and `{Model}UpdateRow` types leave the field out.
An insert returns the computed value.
SQLite cannot add a STORED generated column with `ADD COLUMN`, so the migration rebuilds the table and the copy step leaves the column out.
A changed expression drops and adds the column on Postgres (the stored values are computed again) and rebuilds the table on SQLite.
`pull` writes `@generated(raw("..."))` with the text that the database keeps, and `drift` right after it reports no difference.

### SQL views

A `view` block declares a read-only model over a SQL `SELECT`. It uses model syntax: fields, `@id`, `@map`, `@@map`.
The `SELECT` lives in a sidecar file, `views/<db schema>/<Name>.sql`, next to the schema file (`public` on PostgreSQL, `main` on SQLite).
The directory name only finds the file: it does not set the database schema. The view goes to the first schema of the search path.
The file holds the `SELECT` only: no `CREATE VIEW`. A trailing `;` is ignored.

```prisma
view ActiveUser {
  id    Int    @id
  email String

  @@materialized
  @@depends_on([Account])
  @@index([id], unique: true)
}
```

* The view needs an `@id` field: it names the row for the client, the database has no key.
* `@@materialized` makes a PostgreSQL materialized view. `@@index` and `@@index(unique: true)` are valid only on a materialized view.
  A view takes no relation constraint, `@unique` or `@@unique`.
* `@@depends_on([Other])` names the views this view reads. It orders the migration: a view drops first and comes back last.
  Tables need no `@@depends_on`.
  A materialized view that reads a plain view must name it in `@@depends_on`: without it, PostgreSQL refuses to drop the plain view with "cannot drop view ... because other objects depend on it".
* A view refuses every write (`insert`, `update`, `delete`, `save`, copy) with `ReadOnlyModel`. The generated types have no write inputs.
* `db.refresh(Model, concurrently=...)` (TypeScript: `db.refresh(Model, { concurrently })`) runs `REFRESH MATERIALIZED VIEW`.
  `concurrently` needs a unique index on the view. A plain view and SQLite refuse it.
* A migration drops and creates a view when its `SELECT` or its `@@materialized` flag changes.
  A plain view also drops and comes back around every migration that has a table step, for any table, so a view always sees the new table.
  A materialized view is recreated only when its `SELECT` or flag changes; it keeps its data when only its indexes change.
  **A drop loses the grants and the comment of the view**, so after any migration with a table step set the grants of a plain view again.
  A `DROP VIEW` in a migration has no `IF EXISTS`: a missing view fails the step.
* `pull` writes each view as a `view` block and a sidecar file. The database has no key for a view, so the column `id` is the `@id`,
  or the first column, with a gap line. A materialized view that is not filled (`WITH NO DATA`) also gets a gap line: it is pulled as a filled view. `drift` compares the view `SELECT` in the form PostgreSQL prints, so a reformatted `SELECT` is not drift.
  View comments are not tracked. SQLite `pull` writes no `@@depends_on`.

### Nested types

A `type` block declares a value with named subfields.
A model field of that type holds the value.

```prisma
type Geo {
  lat Float
  lng Float?
}

type Address {
  city   String
  floor  Int @default(7)
  opened DateTime
  geo    Geo?
}

model Shop {
  id       Int      @id
  address  Address?
  snapshot Address  @storage(json)
}
```

* A type holds scalars, enums, other types and lists.
  A type cannot contain itself, and it holds no `@id`, no relation and no `autoincrement()` default.
* `@storage(columns)` is the default: one column per leaf, named `<field>_<subfield>`.
  `@storage(json)` stores the field as one JSON value.
  `@@storage(...)` on a type sets the default for every field of that type, and `@storage(...)` on a field overrides it.
* A nullable field in `columns` storage gets a database `CHECK`, so a half-set value never reaches the table.
  The type needs at least one required subfield for that rule.
* A JSON field refuses a dynamic default (`@default(now())`, `@client_default(...)`), `@check`, `@unique` and `@index` on a subfield of its type.
  Use `@storage(columns)` for such a type.
* `makemigrations` handles a change of a nested type:
  * A new required subfield of a `columns` type adds a column. Under a nullable field it adds the column without `DEFAULT`, fills the `@default` in the rows where the field is set, and then extends the `CHECK`.
  * A new required subfield of a `json` type runs one `UPDATE` that sets the `@default` where the key is missing or holds a JSON `null`, and its parent object exists. A subfield that changes from nullable to required runs the same `UPDATE`. Without a `@default`, `makemigrations` fails: add one, or make the subfield nullable.
    A new required subfield inside a list of a type fills every element of the list, in order. A `T[]` group that is new and required is filled with `[]`.
  * The snapshot keeps the shape of each `json` field for this. A snapshot from an older version has none: then every required subfield with a `@default` gets the same guarded `UPDATE`, which changes no row that already has the key.
  * `down` does not remove the key from the rows.
  * `@renamed_from("old")` on a model field of a type, or on a subfield, renames the columns of a `columns` field. On a model field with `@storage(json)` it renames the one column. A subfield of a `json` type renames the key in the stored value, at every level and in every element of a list (`up` and `down`). A row that holds both the old and the new key is skipped, so no value is lost, and the migration prints no warning. A snapshot from an older version has no shape for the column: then `makemigrations` fails, because it cannot tell the old key from a new one. Rename the key in the rows by hand and remove the `@renamed_from`; the next migration records the shape.
  * A `@default` of a `Decimal` subfield in a `json` type keeps the digits as written (`@default(1.50)` fills `"1.50"`).
  * A change that only alters the shape of a `json` field (a subfield that becomes optional, a new `@default` text) runs no SQL, and `makemigrations` writes a migration that records the shape in the snapshot.
  * The snapshot keeps the `@default` fills of a `columns` type, so `down` fills a required subfield that it adds back.
* `@@index([address.city])` and `@@unique([address.street, address.city])` name a subfield by its dotted path.

The language API is in [python-api.md](../api/python-api.md#nested-types) and [typescript-api.md](../api/typescript-api.md#nested-types).

### Client defaults

`@default(...)` is the database default.
It goes into the DDL and the migrations, and it applies to every writer.
`@client_default(...)` is the ORM default.
It fills an omitted insert value before native transforms and validators, in Python and TypeScript.
It is not in the DDL or in a migration snapshot.

```
id      Uuid     @id @client_default(uuid7())
token   String   @client_default(uuid())
status  Status   @default(OLD) @client_default(ACTIVE)
created DateTime @default(now())
```

* `@client_default` takes a literal, `uuid()`, `uuid7()` or `now()`.
  A literal has the form of a `@default` literal: an enum member name, a list, or JSON text on a `Json` field.
  `"null"` on a `Json` field is the JSON value null, like `@default("null")`.
  A `Decimal` takes a number or text (`1.5` or `"1.5"`) and keeps every digit, and a `DateTime` takes an RFC 3339 timestamp with an offset.
  An enum field takes the member name, not a string.
* A field takes one client default; `@default(uuid())` counts as one.
* `uuid()` and `uuid7()` fit a `Uuid` field and a `String` field.
  `now()` fits a `DateTime` field and a `Date` field (the UTC date).
* `autoincrement()` and `dbgenerated(...)` fail, because only the database can make them.
* A field can have both defaults.
  The client default fills ORM inserts, and the database default covers other writers.
* An explicit value, also `NULL`, wins over both.
* `insert`, bulk insert and upsert make a new `uuid()`, `uuid7()` or `now()` value for each row.
* A field with either default is optional in the generated insert types.

### Relations

```
author   User      @relation(fields: [author_id], references: [id])  // to-one: holds the key
author   User?     @relation(fields: [author_id], references: [id], onDelete: SetNull)
posts    Post[]                                                         // to-many: the other side
```

To-one relations name their key field in `fields:` and the target field in
`references:`, and create the foreign key. Their options are `onDelete:` / `onUpdate:`
(`Cascade`, `SetNull`, `SetDefault`, `Restrict`, `NoAction`; the default is the
database's, no action), `deferrable: immediate | deferred`, and `map: "name"`, the
foreign key's name (default `<table>_<column>_fkey`). The relation is
optional (`User?`) exactly when the key field is nullable; the compiler checks this.
A to-many relation (`Post[]`) is paired with the to-one relation on the other model.
When two models have more than one relation between them, name both sides:
`@relation("author", fields: ...)` and `@relation("author")`.
A composite foreign key names several fields:
`item Item @relation(fields: [shop, item_id], references: [shop, id])`.
Its `references:` are the target's primary key or a unique constraint, in that order.
Its default name is `<table>_<columns>_fkey`, such as `lines_shop_item_id_fkey`.
A generic relation can't point at a model with a composite key.

```
profile  Profile?                                   // one-to-one: Profile.user_id is @unique
tags     Tag[]    @relation(through: PostTag)       // many-to-many through a join model
followers User[]  @relation(through: Follow, through_fields: [followee, follower])
```

* **One-to-one** is a to-one relation (`user User @relation(fields: [user_id], ...)`)
  whose key is unique (`@unique`, `@id` or a one-field `@@unique`), and its other side
  without `fields:`, which must be optional (`Profile?`): a user may have no profile.
* **Many-to-many** goes through an explicit join model with a to-one relation to each
  side (`PostTag.post`, `PostTag.tag`). `through:` names it; the relations are found by
  their targets, or named with `through_fields: [<to this model>, <to the target>]`
  (needed when both point at the same model, as in followers). The join model is an
  ordinary model: give it a `@@unique([post_id, tag_id])` and any extra columns, and
  query it directly too. Filters, aggregates and `load()` go through it in one
  hop (see [`python-api.md`](../api/python-api.md)). Prisma's implicit many-to-many (no join
  model) isn't supported.
  A join model gets a back relation for each key like any foreign key. When both keys point at
  one model (followers), name a back relation for each, such as `follows_out Follow[] @relation("follower")`:
  two default back names (`follow_set`) clash and the build fails.

#### Linked relations

```
commenters  User[]   @relation(path: [posts, comments, author])   // to-many: a hop is to-many
country     Country? @relation(path: [address, city, country])      // to-one: every hop is to-one
```

`path:` follows relations that already exist.
The first hop is a relation of this model, and each next hop is a relation of the model the hop before reaches.
The last hop reaches the target.
A hop can be a linked relation or a many-to-many relation.
The relation is `Target?` when every hop is to-one, and `Target[]` when one hop is to-many.
A linked relation has no keys, no foreign key and no back side, and it can be on a model of any dialect.

* It is read-only. Assignment, `add()`, `remove()` and `set()` raise, and an `insert` or `update` that names it raises an error that names the relation.
  Before `load()` the generated type raises `NotLoaded`.
* It is its own path. `filter(User.commenters.name == x)` does not share a join with `User.posts`.
* `filter` is one `EXISTS` over the flat hops. A to-one chain loads in one query with `LEFT JOIN`s and sorts with `order_by`.
  A to-many chain loads with one extra query: a `DISTINCT` list of (parent key, target key) pairs joined to the target.
  Each target appears once per parent. `order_by` over a to-many chain is an error, as for any to-many path.
* `count()` over a to-many chain counts each target once (`COUNT(DISTINCT key)`).
  `sum()` and the other aggregates do not remove duplicates: a target that two paths reach counts twice.
* The read default of the model of every hop applies, so a soft-deleted middle row hides the path.
  The scope policy of every table on the path applies.
* The database needs an index on the key of every hop. The core does not add one for a linked relation.
* A linked relation is not in the Rust client. `generate rust` refuses a schema that has one.

The compiler refuses a linked relation that:

* has an unknown hop, a hop that is not a relation of the model before it, or a path that comes back to itself;
* ends on a model other than its target;
* is `Target?` over a to-many hop;
* has `fields:`, `references:`, `through:`, `onDelete:`, `onUpdate:`, `deferrable:`, `map:` or `owns:`.

The IR carries `path` on the relation (schema contract 5.7).

#### Relations without a constraint

```
author  User  @relation(fields: [author_id], references: [id], constraint: false)
```

`constraint: false` on a to-one relation with `fields:` keeps the key field and the join, and creates no `FOREIGN KEY`.
Reads, `load()`, filters and writes work as for any relation.
A migration that sets or drops `constraint: false` adds or drops the foreign key.
The compiler refuses `onDelete:`, `onUpdate:`, `deferrable:`, `map:` and `owns: true` with it, because each needs the constraint.
The soft-delete check for a lost cascade ignores the relation.
A key that no target row has reads as `NotLoaded`, as for any relation whose key is set and has no row.
The IR carries `constraint` (schema contract 5.7).

#### Owning relations

```
spec     Spec?    @relation(fields: [spec_id], references: [id], onDelete: NoAction, owns: true)
```

`owns: true` marks a to-one relation as owning.
The owner is the model that holds the key.
The target is owned: the database deletes the target row when its last owner row goes.
`onDelete:` acts on the owner when the target goes. `owns:` acts on the target when the owner goes.
The two do not conflict. We recommend `onDelete: NoAction`, because the target is never deleted while an owner still names it.

* The core adds an index on the owning columns, unless a primary key, a unique constraint or a plain btree index already starts with them.
  The index is named `<table>_<columns>_idx`, or `<table>_<columns>_owns_idx` when a user index has that name.
* The core adds one `AFTER DELETE` trigger to each owner table, on PostgreSQL and on SQLite. It runs for a delete from the ORM and for raw SQL.
  It deletes the target row only when no other foreign key row names it.
  Owners that go in one statement delete the shared target once. A null key deletes nothing.
* A chain of owning relations deletes every level. A cycle of owning relations deletes every row of the cycle on PostgreSQL. SQLite does not fire a trigger again while it runs, so a cycle of owning relations is a schema error there.
* On PostgreSQL the trigger first locks the target row (`FOR NO KEY UPDATE`). Two transactions that delete two owners of one target wait for each other, so the last one deletes the target.
* The guard counts the foreign keys that a relation declares. A foreign key that no relation declares is not seen, and under row level security the delete runs as the invoker, so the guard cannot see an owner row that the invoker may not read.
* When the target is a composed model, the trigger deletes the root row. The level rows go with it, through their level-key foreign keys.
* A new foreign key into an owned table changes the trigger of every owner. A migration replaces the trigger function.
* Reads and `load()` do not change.

The compiler refuses an owning relation that:

* has no `fields:` (the list side), or whose `references:` is not the primary key;
* has a different scope key on the owner and on the target;
* is on a composed level below the root;
* points at a level of a composed model with more than one column in `fields:`;
* is part of a cycle of owning relations on SQLite (a model that owns itself is the shortest cycle).

A target with soft delete is soft-deleted, not deleted, when its last owner is soft-deleted. The soft-delete extension handles it: see [Schema extensions](../extensions/schema-extensions.md) and its `sweep_owned()`.

The IR carries `owns` on the relation. The schema contract is 5.6; the IR is stamped 5.6 only when a relation has `owns`.

### Model attributes (`@@`)

```
@@id([shop, id], name: "items_pkey")
@@index([author_id])
@@index([author_id, created_at(sort: Desc, nulls: last)], where: raw("published"), name: "x")
@@index([author_id, -created_at(nulls: last)])   // -field is sort: Desc
@@index([title(ops: raw("gin_trgm_ops"))], type: Gin)
@@index([sql("lower(email)", collate: "C")], unique: true)
@@index([floor], include: [name], nulls_not_distinct: true)
@@index([embedding(ops: vector_cosine_ops)], type: hnsw, with: { m: 16, ef_construction: 64 })

@@unique([author_id, slug], nulls_not_distinct: true, deferrable: deferred)
@@check(raw("starts_at < ends_at"), name: "bookings_order")
@@exclude([room_id(op: "="), sql("tstzrange(starts_at, ends_at)", op: "&&")], where: "not cancelled")

@@trigger(touch, when: before, operation: [update_of(title)], condition: any_change(title), func: "BEGIN NEW.updated_at := now(); RETURN NEW; END;")
@@trigger(audit, when: after, operation: [insert, update, delete], level: statement, func: audit_row, args: ["posts"])
@@trigger(copy_rows, referencing(old: o, new: n), when: after, operation: [update], level: statement, func: copy_rows)
@@trigger(balanced, when: after, operation: [insert, update], deferrable: deferred, func: check_balance)
```

* `@@id([a, b])` is a composite primary key, in that column order.
  A model has `@id` or `@@id`, never both.
  A field in `@@id` can take `@default(autoincrement())`.
  `name:` or `map:` names the constraint; the default is `<table>_pkey`.
  A changed key migrates as a drop and an add of the constraint:
  the foreign keys that reference it drop first and come back after it.
* Index keys are field names or `sql("expression")`, with options `sort: Asc|Desc`,
  `nulls: first|last`, `ops: <operator class>` (a name or `raw("...")`),
  `collate: "..."`, and `op: "..."` in `@@exclude`.
* `-field` is the short form of `field(sort: Desc)`, and gives the same migration.
  An expression key keeps `sort: Desc`.
  `@@unique` takes no order, because a unique constraint has none:
  use `@@index([a, -b], unique: true)`.
* `@@index([field])` with one plain key is that column's index.
* `type:` is the access method (default btree for indexes, gist for exclusions):
  Prisma's `BTree`, `Hash`, `Gist`, `Gin`, `SpGist`, `Brin`, or any other method
  (`hnsw`, `ivfflat`, `bloom`). `with:` sets storage parameters. `where:` takes
  `raw("...")` or a string. The database name is `name:` or `map:`.
* For a unique *expression* or a partial unique rule, use `@@index(..., unique: true)`.
* `@@exclude` with `=` on a plain column under GiST pulls in `btree_gist` by itself.
* `@@trigger(name, ...)` takes these arguments:

  | Argument | Meaning |
  |---|---|
  | `when:` | `before`, `after` or `instead_of`: one firing time. |
  | `operation:` | A list of `insert`, `update`, `update_of(a, b)`, `delete`, `truncate`. `update_of` is the `update` event with a column list. |
  | `level:` | `row` (default) or `statement`. |
  | `condition:` | A SQL test (`WHEN (...)`), a change helper, or a list of them joined with `AND`. |
  | `referencing(old: o, new: n)` | The transition tables of an `after` statement trigger. Write it right after the name: the grammar takes a call value before the named arguments. |
  | `deferrable:` | `deferred` or `immediate`: a constraint trigger that runs at commit (or after `SET CONSTRAINTS`). |
  | `func:` | A one-line body string, or the name of a `function` block. |
  | `args:`, `declare:` | The arguments of a `func:` function; the `DECLARE` part of a body. |
  | `skippable: true` | `skip_triggers("<trigger name>")` turns the trigger off for a block. |

  A body string generates the function `<table>_<name>()` and replaces it in place when the body changes.
  `declare:` goes with a body string, not with a function name.
* The change helpers are `any_change(a, b)`, `all_change(...)`, `any_dont_change(...)` and `all_dont_change(...)`.
  They expand to `OLD.a IS DISTINCT FROM NEW.a` joined with `OR` (`any_*`) or `AND` (`all_*`);
  the `dont_change` forms use `IS NOT DISTINCT FROM`.
  With no field they cover every stored field.
  `exclude: [a]` removes fields, and `exclude_auto: true` removes the fields that a write assignment sets on every update (such as `updated_at`).
  `any_change(exclude_auto: true)` therefore ignores an update that only touched `updated_at`.
  A helper needs `level: row` and `update` as the only event.
* `skippable: true` adds a skip test to `WHEN`.
  The trigger name is the skip name, and only a role in `bypass_roles` can skip.
  With no `bypass_roles`, no role can skip.
  On SQLite, `skip_triggers()` with the name raises.
* The old arguments `before:`, `after:`, `instead_of:`, `for_each:`, `update_of:`, `body:`, `function:` and a string `when:` fail with an error that names the new argument.
* These combinations are schema errors:
  `referencing` needs `when: after`, one event, no `update_of(...)`, no `deferrable:`;
  `old:` needs an `update` or `delete` event, and `new:` an `update` or `insert` event.
  `deferrable:` needs `when: after` and `level: row`.
  `instead_of` needs `level: row`, and takes no `condition:`, no `update_of(...)` and no `skippable: true`.
  `truncate` needs `level: statement`.
  A statement-level `condition:` cannot read `OLD` or `NEW`, an `insert` condition cannot read `OLD`, and a `delete` condition cannot read `NEW`.
  On SQLite, `referencing`, `deferrable:` and `declare:` are schema errors, with the trigger rules of SQLite (one event, an inline body, `level: row`).
* `monorm audit` on PostgreSQL lists each trigger of the schema with its state in the database:
  `installed`, `disabled`, `outdated` (the definition text differs), `missing` or `unknown` (a trigger in the database that the schema does not name).
  `audit` exits `1` for a trigger that is `disabled`, `outdated` or `missing`; an `unknown` trigger is listed and does not change the exit code.

Mistakes are reported with file, line and column:

```
schema.prisma:22:14: Post.title: unknown type Strin; expected a model or BigInt, Int, Float, Boolean, String, DateTime, Date, Time, ...
schema.prisma:30:24: Post: @@index: unknown argument `wher`
schema.prisma:44:14: relation Comment.author: author_id is not nullable, so the relation type is `User`
schema.prisma:34:3: model Post: an attribute must be on one line (put a long trigger body in a `function` block)
```

### Query set and model methods (`@@query_set`, `@@model_methods`)

```prisma
model User {
  id       Int    @id @default(autoincrement())
  password String
  @@query_set("UserQueries")
  @@model_methods("UserMethods")
}
```

* `@@query_set("UserQueries")` names a query set class. Codegen finds its module `queries`, as `Post.objects` uses it.
* `@@model_methods("UserMethods")` names a class whose methods go on each instance of the model, for example `user.check_password(raw)`. Codegen finds its module `methods`.
* Each takes one string, the class name. It is the same in Python and TypeScript.
* Module lookup. The schema file is in the same package as its code. For `auth = "app:monorm-auth"` in `[apps]` the schema file is the resolved one in the installed package, so the lookup finds `monorm_auth` and `monorm/auth`, not your project.
  * Python: codegen finds the import root above the schema file.
    The import root is the nearest directory that has a `pyproject.toml`, `setup.py` or `setup.cfg` (or `src/` under it, when the schema is there), or a `site-packages` / `dist-packages` directory.
    The module is the dotted path from the import root to the schema directory, then `queries` or `methods`: `monorm_auth.queries:UserQueries` and `monorm_auth.methods:UserMethods`.
    This also works for a namespace package (`acme.auth.queries:UserQueries` for `src/acme/auth/`) and for a directory without an `__init__.py`.
    A schema directly in the import root gives `queries:UserQueries`.
    With no import root, codegen fails and tells you to give the full path with `--query-set` / `--model-methods`.
  * TypeScript, an installed package (the schema path has a `node_modules` directory): codegen reads `name` from the nearest `package.json`. It writes `monorm/auth/queries.js#UserQueries` and `monorm/auth/methods.js#UserMethods`.
    The `package.json` of the package must list `"./schema.prisma"`, `"./queries.js"` and `"./methods.js"` in `exports`.
  * TypeScript, your own project (the nearest `package.json` of the schema also holds the generated file), or no `package.json`: the import is relative to the generated models file (`./queries.js#UserQueries`).
    `generateTypescript(schema)` of the tooling addon assumes `schema.ts` is next to the schema file.
* With several apps, a key of `--query-set`, `--model-methods`, `query_sets` and `model_methods` is the identity (`crm.Order`) or a plain name that only one app declares. A plain name that two apps declare is an error that lists the identities. `@@query_set` in a schema file always names the model of its own app.
* A consumer replaces the schema class: `--query-set User=...` and `--model-methods User=...` (or `query_sets` / `model_methods` in the settings file: a table in `monorm.toml`, `[tool.monorm.query_sets]` / `[tool.monorm.model_methods]`, `"monorm": {"querySets"}` / `{"modelMethods"}`).
  The order is flag, then config, then the attribute.
* The attributes create no DDL. Migrations ignore them. The model IR keeps both names.
* A method name that is also a model member (a field, a relation, a member of the model or an extension member) is an error when the model is prepared, in both languages: `User.delete: model method collision`.
  The display members `__str__` and `__repr__` (Python) and `toString` (TypeScript) are not collisions: a methods class may override them.
* A proxy model takes the `@@model_methods` of its root model, as it takes the `@@query_set`. Name the class on the proxy to replace it.
* An inherited attribute resolves in the package of the schema that declared it (the IR field `classes_from`).

### Write protection

Use the [write-rules extension](../extensions/write-rules.md) to protect a model, an operation, or a field in the ORM and database.

### Raw SQL in a schema

`raw("...")`, a quoted SQL text, `@db.*` of a type that the compiler does not know, `@@trigger` bodies, `@@policy` conditions, view bodies and function bodies are SQL that the author wrote for one database.
`{{Model}}` in such a text gives the quoted final table name, and `{{Model.field}}` the quoted final column name.
The name follows the rule of a model name in a schema: a plain name finds a model of the app of the text first, then the one other app that has it; `{{label.Model}}` names the app, and an ambiguous plain name is an error.
The table has the prefix of its app.
`generate` and `migrate` replace the placeholder once, after the last pass, so an extension that adds a raw fragment (for example `@@history.track(when: ...)`) can use it.
The logical migration state keeps the `{{...}}` text, so a change of `table_prefix` or `@@map` changes the name and not the migration file.
A native expression (`@@check(views > 0)`) is not raw: its `{{` inside a string literal stays as it is.
A name that no model has gives an error that names the model and the attribute, for example `model Post, trigger touch body`.

The logical state tags each such fragment with the dialect of the compile.
The tag is no part of a difference: the same schema on SQLite and on PostgreSQL gives no operation.
Lowering for another dialect fails before any change, and the error names the model, the attribute and both dialects.
SQL that the compiler or an extension made (a generated column, a soft-delete index, a history trigger) has no tag: it lowers for every dialect.
This holds for a schema file and for the first `load()` or `loads()` into an empty `Registry`.
A `Registry` from `define()`, from generated models, or from a second `loads()` into the same `Registry` has no logical stage: its compiler-made SQL carries the tag of the compile dialect.
`migrate`, `makemigrations` and `makemigrations --check` refuse a `{{...}}` that no model has, in every migration file.
To stay portable, use native expressions, or move the SQL into a `run_sql` operation with an entry for each dialect.
`@@trigger` with its own body has no portable form: a PostgreSQL body is a `plpgsql` block and a SQLite body is a statement list.

### Names

Generated names follow what Postgres itself would choose: `posts_pkey`,
`users_email_key`, `posts_author_id_fkey`, `posts_author_id_created_at_idx`,
`posts_views_check`, `bookings_room_id_expr…_excl`. Expressions contribute a stable hash.
Names over 63 bytes are cut and get a hash suffix. Indexes and constraints share one
namespace. Two objects that would get the same name (a btree and a trigram index on
one column, say) are an error, so give one an explicit `name:`.

## Extensions

An extension is a TOML file saying what it adds to the schema language:

```toml
# crates/core/extensions/postgres/vector.toml (excerpt)
name = "vector"                                   # the CREATE EXTENSION name
index_methods = ["hnsw", "ivfflat"]
opclasses = ["vector_l2_ops", "vector_cosine_ops"]
functions = ["cosine_distance"]

[types.vector]                                    # a field type: Unsupported("vector(384)")
sql = "vector({dims})"                            # {arg} placeholders come from `args`
args = ["dims"]
# defaults = { dims = "3" }                       # optional default per argument
value = "json"                                    # how values travel: text, json, big_int, uuid, ...
read = "CAST(CAST({} AS text) AS jsonb)"          # optional: SQL around the column when read
write = "CAST(CAST({} AS text) AS vector({dims}))" # optional: SQL around each bound value
python = "list[float]"                            # optional type hints for generated code
typescript = "number[]"
```

Built in (`crates/core/extensions/postgres/`, compiled into the core):

| file | adds |
|---|---|
| `citext` | type `citext`, written `String @db.Citext` (str; values are cast, so comparisons, `in_()` and `ON CONFLICT` ignore case) |
| `pg_trgm` | opclasses `gin_trgm_ops`, `gist_trgm_ops`; `similarity()`, ... |
| `vector` (pgvector) | types `vector(dims)`, `halfvec(dims)` (`list[float]`); methods `hnsw`, `ivfflat`; `*_ops` opclasses |
| `postgis` | types `geometry(shape, srid)`, `geography(shape, srid)` (EWKT strings); GiST opclasses; `ST_*` functions |
| `btree_gist`, `btree_gin`, `hstore` | operator classes |
| `bloom` | method `bloom` |
| `pgcrypto`, `uuid-ossp`, `unaccent` | functions (`crypt()`, `uuid_generate_v4()`, ...) |

Anything an extension provides pulls it in: a column of its type, an index using its
method or operator class, or a call to one of its functions in a default, check or
predicate. The next migration then starts with `CREATE EXTENSION IF NOT EXISTS`, and
the down migration drops it last (with a warning). `extensions = [name(schema:, version:)]`
under `[database]` in the settings file only pins where it goes and which version. Your own extensions are
files next to the schema, loaded with `import "extensions/acme.toml"`; their types are used
as `Unsupported("money(12)")`. Unknown keys in a file are an error.

The planner applies `read` / `write` in `SELECT`, `RETURNING`, `INSERT`, `UPDATE` and
comparisons, so queries on extension-typed columns look like any other.

These catalog files add database types and functions only.
Behavior (new attributes, proxies, defaults) comes from build-time extensions, below.

### Build-time extension attributes

A namespaced attribute belongs to a build-time extension crate.
The extension package must be installed ([optional-packaging.md](../contracts/optional-packaging.md#installable-packages));
otherwise definition fails with `@<name>: not compiled into this artifact and no installed extension owns it; install its package or rebuild with its extension (namespace @@<prefix>.*, see docs/README.md)`.

| Attribute | Extension | Doc |
|---|---|---|
| `@@proxy.of(Model)`, `@@proxy.fields(include: [...] \| exclude: [...])` | proxy | [proxy-models.md](../extensions/proxy-models.md) |
| `@@query.defaults(filter:, fields:, related:, parent:, order:)`, `@@query.filter`, `@@query.fields`, `@@query.related`, `@@query.order`, `@@query.parent`, `@query.selectOut` | query-defaults | [selection-and-defaults.md](selection-and-defaults.md) |
| `@@composition.model(parent:, parentRef:, childRef:)` | model-composition | [model-composition.md](../extensions/model-composition.md) |
| `@storage.file(storage:)` | file-storage | [file-storage.md](../extensions/file-storage.md) |
| `x Taggable? @generic.relation` with `type Taggable = Post \| Photo`, `@@generic.relation(...)`, `@generic.reverse` | generic | [generic-identities.md](generic-identities.md) |

`@client_default` and enum subsets in proxies (`Status(ACTIVE)`) are core syntax.

### Installed extension libraries

An extension can also ship as a native library that the loader opens at run time, so the ORM needs no rebuild.
The package has a `monorm-extension.toml` with `abi` and `library` (fields: [optional-packaging.md](../contracts/optional-packaging.md#extension-contracts)).
A schema selects a library by the namespace of an attribute it uses, or by `generator client { extensions = ["acme.outside"] }`.
An extension that the schema does not use is not loaded and adds no stamp.

* Python: a `monorm.extensions` entry point named like the extension id; its value is the package that holds the manifest.
* Node and Bun: a direct dependency whose `package.json` has `"monorm": {"extension": "<id>"}`; the manifest is in the package root.
  The lookup starts at the project of the schema file, or at the working directory when there is no file (`loads(source)`).
  Python reads the interpreter environment.
* The standalone `monorm` binary does not look for packages: `monorm generate typescript --extension acme.outside=path/to/monorm-extension.toml --extension-module acme.outside=acme-outside`. Both flags can repeat; use the Python import name for Python generation. The Python and Node commands add them automatically.
* `load(path)` and `loads(source)` resolve extensions the same way and import each selected package's runtime module, as generated models do. Definition loads no package native library or pass; changed or missing runtime manifest hashes emit `OrmStaleModelsWarning` and advise running `monorm generate` ([runtime contract](../contracts/optional-packaging.md#installed-libraries)).
* The loader reads the id, versions and attribute names of every installed manifest, and reads the rest of a manifest only when the schema selects its package.
  A manifest that does not parse fails a schema only when that schema can need it: the schema selects it by id, or uses an attribute namespace that no other package owns.
* The loader opens each library file once for each process and keeps it by its canonical path. A change to the file on disk has no effect until the process restarts.
  The manifest must still agree with the `abi` that the library reports, on every load.
* An extension that is not installed is an error that names the id and `--extension`. An ABI major that differs, or a library minor above the engine minor, is an error that names both versions.

## Code generation

```bash
python -m monorm generate                   # schema.py + schema.pyi next to the schema (or -o path)
npx monorm generate                         # schema.ts next to the schema (or -o path)
monorm generate python -o app/models.py     # the standalone binary: say which language
```

The generated `.py` module embeds the compiled IR and builds the classes with `monorm.define()`, so no
schema detail is restated in Python. The `.pyi` file gives editors and type checkers the
typed classes, relation paths (`User.posts.created_at` is `ColumnRef[datetime]`),
insert / update `TypedDict`s and query sets (see [`python-api.md`](../api/python-api.md)).
`languages/python/tests/test_migrations.py` and `languages/js/test/migrations.test.ts` check that the committed blog modules are up to date.
Without generation, `monorm.load("schema.prisma")` returns the same classes at runtime.
TypeScript: see [`typescript-api.md`](../api/typescript-api.md).

## Migrations

```bash
python -m monorm makemigrations [name]          # migrations/NNNN_name.json
python -m monorm makemigrations --check         # exit 1 if the schema changed without a migration (CI)
python -m monorm makemigrations --empty data    # an empty migration for hand-written SQL or code
python -m monorm makemigrations <app label> --empty [--name data]   # with [apps]: the empty file goes into the history of that app; the argument is the label, and --name sets the name
python -m monorm sqlmigrate 2 [--down] [--dialect postgres|sqlite]   # the SQL of one migration, for one dialect
python -m monorm migrate [target] [--allow-destructive] [--ops A-B]   # apply pending migrations
python -m monorm rollback [--steps N | --to 0002_x | --to zero] [--force] [--allow-destructive]
python -m monorm rollback 0002_x --ops A-B      # revert some operations of one migration
python -m monorm showmigrations
python -m monorm squashmigrations --to 0005 [--name X]   # fold migrations 1..5 into one file
python -m monorm pull [-o schema.prisma] [--force] [--unmanaged]   # the schema file from a live database
python -m monorm baseline                       # mark the first migration applied (after pull)
python -m monorm fmt --native                   # convert supported SQL expressions offline
python -m monorm drift                          # exit 1 if the database differs from the replayed migrations
python -m monorm drift --unmanaged [--strict]   # warn where an unmanaged model differs from its live table
python -m monorm audit                          # exit 1 if the row-level security or a trigger differs from the schema
```

There is one command line, written in Rust (`crates/cli/`): `python -m monorm`, `npx monorm` and the
standalone `monorm` binary (`cargo install --path cli`) all run it, through the Python
extension, the Node addon or on their own, so they take the same arguments, write the
same files and apply migrations the same way. A migration with a `run_code` operation is the
exception: only the host of its language applies it (see "Code operations"). The bindings only change the defaults:
the name in `--help` and the language `generate`
writes (the binary needs `python` / `typescript`, or an `-o` path that tells).

Settings come from flags (`--schema`, `--dir`, `--url`), else from the first settings file:
`monorm.toml`, then `[tool.monorm]` in `pyproject.toml`, then the `"monorm"` key of `package.json`, as ruff does.
The files are not merged: the first file that holds settings wins.
The keys are `[database]` (`provider`, `url_env`, `extensions` and the extension keys), `[apps]` (the label and the entry file of each app), `migrations`, and `query_sets` and `model_methods` for `generate`
(`querySets` and `modelMethods` in `package.json`; the other spelling is an error).
Other sections, such as `[admin]`, belong to their owner and use the same lookup.
A wrong key type is an error that names the file and the key.
The `query_sets` and `model_methods` tables come from the winning file for every language, so a project with Python and TypeScript code keeps one settings file per language directory.
The lookup reads the working directory only.
The URL comes from the variable that `url_env` names (`MONORM_DATABASE_URL` by default).
A `schema` key is an error: list the schema file under `[apps]`. `--schema FILE` makes a project of that one file.
`monorm init` writes a `monorm.toml` with `[database]`, `[apps]` and `migrations`.
`monorm pull` prints the `[database]` table of the database it read; put it in the settings file.
`migrations` is a directory name, or a table `{ dir = "migrations", online = true, name = "{number}_{slug}" }`.
Exit codes: 0 success, 1 failure (including
`makemigrations --check` finding changes and `drift` finding differences), 2 bad usage. This
repository's `pyproject.toml` points at the blog example; its first migration is
[`examples/blog/migrations/0001_initial.json`](../../examples/blog/migrations/0001_initial.json).

From Python: `Migrations("migrations", "schema.prisma")` (or a `Registry`) has
`.plan()`, `.make(name)`, `.all()` and `.squash(to=...)`.
`.make(name)` returns the `Migration` it wrote, or `None` when nothing changed.
`.all()` lists every migration in the directory, in order, except the ones that a squash file replaces.
A `Migration` has `.name`, `.path`, `.operations` (a list of dicts), `.up_sql`, `.down_sql` and `.checksum`.
`Migrator(db, migrations)` has `.upgrade()`,
`.downgrade()`, `.status()`, `.baseline()` and `.drift()`; `await monorm.migrations.pull(db)`
reads a live database.
TypeScript has the same names in camel case.

### The migration file

One migration is one file, `migrations/NNNN_name.json`:

```json
{
  "version": 2,
  "operations": [
    { "create_model": { "model": { "name": "Shop", "table": "shop", "fields": [{ "name": "id", "column": "id", "type": "big_int", "primary_key": true }] } } },
    { "add_field": { "model": "Shop", "field": { "name": "note", "column": "note", "type": "text", "nullable": true } } },
    { "run_sql": { "sql": "UPDATE {{Shop}} SET {{Shop.note}} = ''", "portable": true, "reverse_sql": "noop" } }
  ]
}
```

* **`version`** is `2`. A file with another version is refused.
  A version 1 file (physical operations such as `create_table`) gets this error: delete the migrations folder, run `makemigrations` for a new first migration, and run `baseline` on each existing database.
  There is no converter.
* A schema operation is **logical**: it names a model and a field, not a table and a column. `migrate` lowers it for the dialect of the database, so one file serves PostgreSQL and SQLite.
* **`history`** (optional) is the history name of the folder. The first file of a folder in a project with `[apps]` has it, and every record name of the folder starts with it. Later files do not have it. A new app that uses the folder, or a change of app order, does not change the name (see "Apps and histories").
* **`replaces`** (optional) lists the migrations that a squash file replaces (see "Squash").
* **`dependencies`** (optional) lists the migrations of other histories that this file needs, as `<history>/<file>` records (see "Apps and histories"). A file with no key has none. A name that no history holds is an error. A dependency on a replaced file means the squash file.
* **`operations`** is an ordered list. Each entry is an object with one key, the operation, and an optional `"atomic": false`.
* A folder in the old format (`NNNN_name/up.sql`, `down.sql`, `snapshot.json`) is an error that says to delete the migration history and run `baseline`. There is no converter and no second reader.
* A `.sql` file that an operation names sits next to the JSON file, in the migrations directory.

**The name** of a new file comes from the `name` setting. The default is `{number}_{slug}`.
The placeholders are `{number}` (four digits), `{timestamp}` (`YYYYMMDDHHMMSS`) and `{slug}`
(the label that you give, or the first operation). A template must start with `{number}` or `{timestamp}` and hold exactly one of the two. The order of the files is the numeric value of the leading digits, so
`0009_x` sorts before `0010_y` and a timestamp name sorts after a number. A second file with
the same number is refused, unless a squash file lists the other one in `replaces`.

**The operations** are:

| Operation | What it does |
|---|---|
| `create_model`, `delete_model`, `rename_model`, `move_model`, `alter_model`, `add_field`, `remove_field`, `rename_field`, `alter_field`, `create_enum`, `alter_enum`, `delete_enum`, `add_index`, `remove_index`, `rename_index`, `add_constraint`, `remove_constraint`, `rename_constraint`, `add_trigger`, `alter_trigger`, `remove_trigger`, `add_policy`, `alter_policy`, `remove_policy`, `create_function`, `alter_function`, `delete_function`, `add_attribute`, `alter_attribute`, `remove_attribute`, `create_extension`, `drop_extension`, `set_identities`, `set_extension_state` | The schema operations that `makemigrations` writes. Each one has a rule that changes the logical state. `move_model` changes the state only and runs no SQL. A model keeps `table` in the state when the schema writes `@@map`, even when the name equals the default. A migration names a model by its identity, `label.Model` (`orders.Invoice`), and a model that no app owns by its plain name. The state holds no app table prefix: the prefix of an app joins the table when the schema is built for a database. |
| `run_sql` | `sql` (inline) or `file`, and `reverse_sql` or `reverse_file`. `"elidable": true` lets a squash drop the step. See "SQL operations". |
| `run_code` | `python` and/or `typescript` as `file:function`, `reverse`, `elidable`. See "Code operations". |
| `separate` | `{ "database": [...], "state": [...] }`: the database list runs, the state list only changes the logical state. An empty `database` list records state with no SQL. |
| `commit` | Ends the transaction group (see "Applying"). |

### What the generator does

The generator **replays** the logical operations of the existing files to get the state after the
last migration, then diffs the schema against that state. It reads no snapshot file and no
live database, so it works offline and gives the same files everywhere.

* **A model that changes app** (same name, other app, same table in the database) gives one `move_model` with no SQL, not a drop and a create. The prefix of the new app applies to its tables, so a move keeps the table only when both apps have the same prefix, or the table of the new model does not start with its prefix. Otherwise the table changes and the generator writes a drop and a create.
* **Models and fields** are matched by name first, then by `@renamed_from` /
  `@@renamed_from` (a model name, a field name). A hint applies only when the current name is not in the replayed state
  and the hinted name is, on Postgres and on SQLite. Two hints that name the same old
  table, or the same old column of one table, are a schema error when the schema
  loads, not only when a migration is planned. The state stores only the new name,
  so the hint is safe to remove after the migration is generated; a kept hint does
  nothing in later migrations. Without a hint, a table or column that comes from the same
  model or field is a rename when `@@map`, `@map` or a storage prefix changes its name. New tables are created
  in foreign-key order with their keys and constraints inline; a foreign-key cycle is
  closed with `add_constraint`. Changed columns are altered in place
  (`TYPE ... USING`, `SET / DROP NOT NULL`, `SET / DROP DEFAULT`, identity).
* **Indexes and constraints** are matched by name, then by definition. If only the name
  changed (a renamed table or column), the object is renamed. If its definition
  changed, it is dropped and recreated.
* **Triggers** are recreated when they change. A changed trigger body only replaces its
  function.
* **Order**: extensions, functions, then drops (triggers, foreign keys, indexes,
  constraints), renames, dropped tables, new tables, column changes, new constraints
  (keys before foreign keys), indexes, triggers, comments, unused functions, and
  unused extensions last.
* **Lowering.** `migrate` and `sqlmigrate` turn the logical operations of a run into SQL for the dialect of the database.
  A run is the operations between two barriers (`run_sql`, `run_code`, `separate`, `commit`, or an `"atomic": false` operation).
  The SQL is the diff of the physical schema before the run and after it.
  `migrate` lowers every pending run first, and it fails before it changes anything when one does not lower.
  An extension that the history needs and the project does not load is such a failure: the error names the extension and the migration.
  `makemigrations` lowers the new file for each dialect and warns for a dialect where it does not lower, for example a raw `@@check` written for PostgreSQL.
* **One state for every dialect.** The project compiles for each dialect, and the logical states must be equal.
  A difference is an error that names the model and the part. A dialect where the project does not compile is skipped with a warning.
* **Down** is the operations in reverse, bottom to top, each one reversed. `rollback` lowers the run in the other direction. A `run_sql`
  needs `reverse_sql` or `reverse_file`, and a `run_code` needs `reverse`. `"noop"` is
  allowed for both and says that the step has no reverse. `rollback` refuses a migration with a step that has
  no reverse.
* **Warnings** (CLI output) flag operations that can lose data or
  fail on existing rows: drops, type changes, `SET NOT NULL`, a `NOT NULL` column
  without a default, new unique / check / exclusion / foreign-key constraints,
  dropping an extension.
* **The destructive gate** comes from the operation, not from a marker. An operation that drops a table,
  drops a column, or changes a column type so that values can be lost is destructive.
  A widening change is not, for example `varchar(20)` to
  `varchar(40)` or `int4` to `int8`. `migrate` and `rollback` refuse a migration with such an operation when the table
  exists and has rows. A missing or empty table passes. The error names the
  migration, the operation, the table and the flag. Pass `--allow-destructive` (Python:
  `allow_destructive=True`, TypeScript: `{ allowDestructive: true }`) to run it anyway.
  The first check reads the database as it is before the run. A later migration of the
  same run can therefore be refused after an earlier one has committed, for example when
  the earlier one renames the table.
  A second check runs in the migration lock and the transaction. On PostgreSQL it locks
  the table first, so a concurrent insert cannot pass it.
  `--force` for a baselined row does not lift the gate. Each operation in a plan has a
  `destructive` field with the same information.

### Applying

Each migration runs in one transaction together with its `monorm_migrations` row (name,
SHA-256 checksum, time), under an advisory lock. A failing migration leaves the
database at the previous one, and concurrent deploys don't apply one twice. The runner
stops if the checksum of an applied migration changed, if migrations were applied out of order, if one
recorded in the database is missing from the directory, or if two migrations share a
number. The checksum covers the canonical JSON of the file and the `.sql` files that it names; it does not cover a `run_code` script.
`create_tables()` / `drop_tables()` remain as development helpers (idempotent
DDL of the whole schema; drop with `CASCADE`).

**Groups.** A `commit` operation ends a transaction group: the runner commits what ran so far, then opens a new transaction for the rest. An operation with `"atomic": false` runs alone, outside a transaction, and the runner records it as it finishes. A migration with no `commit` and no `atomic: false` is one group, as before.

**The dirty record.** The row of a migration that stopped between groups holds `ops_done`, `ops_total` and `started`. `status` reports it as partly applied. The next `migrate` continues at operation `ops_done + 1`, or you pick the slice: `migrate 0004_x --ops 3-5` runs operations 3 to 5 of that migration, and it must start at `ops_done + 1`. `rollback 0004_x --ops 3-5` reverts the operations of a slice, bottom to top, and the slice must end at `ops_done`. In Python the `ops` argument is a string such as `"3-5"`.

**Reverse.** `rollback` reverts a migration from its last operation to its first. It checks every operation first and refuses the migration if a `run_sql` or `run_code` has no reverse.

**The applied state and the refresh.** The table `monorm_migration_state` holds one row: the physical state that the database has after the last run, as a schema snapshot. It is the lowering of the applied operations. Each group stores it in the transaction that records its progress.
The lowering of a migration depends on more than the file: the dialect, the project settings (the `[database]` table), the app prefixes and the extension code. A change of one of them changes the lowering of the applied migrations, and the stored state then differs from it. That difference is a refresh.

- `migrate` computes the refresh and lowers and checks every pending migration first, so a failing migration leaves the database unchanged. Then it prints the refresh steps, runs the refresh in a transaction of its own under the migration lock, and applies the pending migrations. The destructive gate applies to a refresh. A refresh that drops a table or a column with rows needs `--allow-destructive`.
- The first `migrate` on a database with no stored state (a database that an older version migrated) stores the lowering of the applied migrations and runs no refresh.
- `rollback` refuses to start while a refresh is pending. The error says to run `migrate` for the refresh first. After a rollback, the stored state is the lowering of the migrations that remain.
- `drift` also reports a pending refresh and exits 1 for it.
- The Python and TypeScript `migrate` runs the refresh too, with no output.

### Online migrations

With `online = true` on PostgreSQL, `makemigrations` writes **one file** for a change to an existing table.
The operations that lock a table with rows for a long time get `"atomic": false` and run alone:

* a `remove_index` of an existing index runs first as `DROP INDEX CONCURRENTLY IF EXISTS`;
* the main operations follow, in one group;
* each new non-unique index on an existing table is an `add_index` with `"atomic": false`, built by `CREATE INDEX CONCURRENTLY IF NOT EXISTS`.

New tables, unique indexes and constraints stay in the main group. An index of a partitioned table also stays there, because PostgreSQL refuses `CREATE INDEX CONCURRENTLY` on it.
To add a constraint `NOT VALID`, write a `run_sql` pair by hand: the `ALTER TABLE ... ADD CONSTRAINT ... NOT VALID`, then `VALIDATE CONSTRAINT`, each with its `reverse_sql`. On SQLite an `"atomic": false` operation runs in its own transaction.
The default is `false`; the Python and TypeScript `Migrations` take `online=True` / `{ online: true }`.

**An operation outside a transaction:**

* The runner holds the migration advisory lock on a session of its own, so other migrators wait.
  It records the operation after it ran.
* A failed `CREATE INDEX CONCURRENTLY` leaves an invalid index. The next run drops an invalid index of that name and builds it again.
* A crash between the SQL and the record leaves the index without a record. Write `IF NOT EXISTS` (`IF EXISTS` in a reverse), so the next run passes.
* A `run_code` operation cannot be `"atomic": false`. The file is refused.
* A scoped block (`monorm.scope(...)`) sets transaction settings, which need a transaction,
  so `CONCURRENTLY` fails there. Run a `Migrator` outside a scope block.
* A normal migrator that waits for such a run polls the lock every 100 ms.
  A blocked wait would hold a snapshot that the index build waits for, and the two would hang.
* The destructive gate applies as for other operations, but its check takes no table lock:
  it does not wait for a concurrent writer.

### SQL operations

The text of a `run_sql` (`sql`, `file`, `reverse_sql`, `reverse_file`) is one of:

* an object keyed by dialect: `"sql": { "postgres": "…", "sqlite": "…" }`;
* one string, with `"portable": true` on the operation, when the text is valid on every dialect;
* the value `"noop"`, which runs nothing for that dialect (`"sqlite": "noop"`, or `"reverse_sql": "noop"`).

One string without `"portable": true` is an error, and so is a dialect other than `postgres` and `sqlite`.
`"portable": true` with an object keyed by dialect is an error too.
An object that has no entry for the dialect of the database fails before any change, in `migrate`, `rollback` and `sqlmigrate`.
The check runs when `migrate` renders every pending migration, before the first one runs.

`{{Model}}` in the text gives the quoted final table name, and `{{Model.field}}` the quoted final column name.
A file of the history of one app finds a plain name in that app first, then in the one other app that has it; write `{{label.Model}}` to name a model of another app when two have the name.
A file in the project history, in a history that several apps share, or in a project without apps belongs to no app, so a plain name there must be unique across the apps.
The name is the name of the model in the logical state at that operation, so a model that a later migration deletes still resolves.
Text with `{{` that is not a placeholder (for example `{{ x }}` or `{{a.b.c.d}}`) stays as it is.
A name that no model has gives an error that names the placeholder.
The placeholder works inside string literals, comments and dollar-quoted bodies.

### Code operations

A `run_code` operation runs a function of your own. `python` is `file:function` (a path next to
the JSON file, then the function name), and `typescript` is the same for a `.ts` file:

```json
{ "run_code": { "python": "0002_slug.py:run", "reverse": "noop" } }
```

```python
# migrations/0002_slug.py
async def run(db):
    await db.execute("UPDATE author SET slug = lower(name)")
```

The function runs in the transaction of its group, under the same advisory lock, before the `monorm_migrations` row.
Queries on `db` inside it, and ORM queries
on that database, go into that transaction, so they see the new columns. A
`db.transaction()` block in the function is a savepoint that inherits the migration's transaction (an explicit `isolation` or `timeout` there raises `QueryError`), and `db.on_commit()` callbacks run
after the migration commits. An error rolls back the group and drops the callbacks. `makemigrations --empty name` writes a file with no operations, for hand-written steps.

`db.table_name("Author")` (TypeScript: `db.tableName("Author")`) gives the final table name of a model at this operation,
as the history names it, so one step runs on both dialects: `await db.execute(f"UPDATE {db.table_name('Author')} SET ...")`.
It gives the name unquoted, and it raises for a model that does not exist at this operation, or when it runs outside a `run_code` operation.

The models are the current ones, not the models at the time of the migration. Model
queries in a code operation also pick up today's query defaults and extensions. A later model
change can make an old step fail on a new database (a column that the migration did not
add yet), or silently read fewer rows (a later default filter or soft delete on an
existing column). There are no historical models. Use `db.execute` and `db.fetch` in a
step; use model queries only in a step that you delete later.

* Python applies `python` operations: `Migrator.upgrade()`, or `python -m monorm migrate`, which then
  runs through `Migrator` instead of the Rust runner. It imports the modules of the
  pending migrations before it connects, so the models they import are in the default
  registry. Without a schema file, it connects with no models.
* TypeScript applies `typescript` operations the same way: `Migrator.upgrade()` or `npx monorm migrate`.
  Node 22.18 and later strip the types of a `.ts` file; Bun runs it.
* An operation can name both languages; each host runs its own. An operation with one language is refused by the other host, and the standalone `monorm` binary refuses both, before it applies anything.
* `reverse` is `"noop"`, or `file:function` for a function that undoes the step, or `{ "python": ..., "typescript": ... }`.
* A module is a single file: it cannot import a sibling file with a relative import.
  Put shared code in your package.
* Await every query in the function. A query that runs after it returns fails, because the
  transaction is closed.
* The checksum does not cover the script, so a change to it after it ran is not detected.
* SQLite runs a migration with foreign keys off (`PRAGMA foreign_keys` has no effect in
  a transaction), so `ON DELETE CASCADE` does not fire in a code operation. A second migrator
  waits 5 seconds for the database lock, then fails with `database is locked`.

### Backward-compatible rollouts

A rollout runs old and new code against one database. A column must stay in the table until no old code reads it.
`@deprecated` on a field removes it from the logical model and keeps its column in the physical schema.

* The class, the generated types, reads, inserts and updates do not know the field. No SQL names its column.
* DDL, the replayed state of the migrations and `drift` still have the column.
* Adding or removing the attribute makes no migration, so `makemigrations --check` passes.
* Deleting the field line later makes the normal `DROP COLUMN`, with the destructive marker and gate.
* An index, a unique constraint, an exclusion constraint or a trigger `update_of` list over the column stays in the table. The model does not know it, so such a unique is not an upsert conflict target. An index or exclusion constraint whose `where` SQL names the column or the field as a whole word stays in the table too.
* An extension attribute that names the field, such as `@locking.version`, fails with `unknown field`, because the logical model no longer has the field.
* A raw SQL `@check` expression stays in the model, because it is not parsed.

`@deprecated` takes no arguments. It goes on a scalar, enum or nested field of a table model. These cases are schema errors:

* a relation field, a view field, or a field of a `type` block;
* `@client_default` or `@renamed_from` on the same field (a hidden field is never written, and its column cannot be renamed);
* a primary key field (also one member of a composite key), or a partition key field;
* a `NOT NULL` field without a database `@default` (an insert would fail). A generated column needs no `@default`, because an insert never writes it;
* a field that a relation of the model uses as its key, unless the relation is removed first;
* a field that a relation of another model references.

The same rules decide which fields a [proxy model](../extensions/proxy-models.md) may omit.

#### Add a column

1. Add the field as nullable (`String?`) or with a `@default`. Old code does not name it, so its inserts still work.
2. Run `makemigrations` and `migrate`, then deploy the new code.
3. Make the field required in a later migration, after a backfill, if you need `NOT NULL`.

#### Remove a field

1. Add `@deprecated` to the field and deploy. No migration is made. The new code does not read or write the column.
2. When no old code runs, delete the field line, run `makemigrations`, and review the `DROP COLUMN`. It is destructive, so it needs the destructive gate.

The column must be nullable or have a database `@default`. Before step 1, add the default in a migration if it has none.

#### Rename a field

`@renamed_from` renames the column in one step, so old code that names the old column fails during the rollout. Use these steps for a rename without downtime:

1. Add the new field as nullable, with no `@default`. Add a `@@trigger` on `insert` and on `update_of(old)` that copies the value to the new column only when `NEW.old IS DISTINCT FROM OLD.old`, so a write that new code makes to the new column stays. Run `makemigrations`.
2. In the same migration file, add a `run_sql` operation (or a `run_code` operation) that copies the existing values: `UPDATE t SET new = old WHERE new IS NULL`. See [Code operations](#code-operations).
3. Deploy code that reads and writes the new field. Old code reads the old column, so it does not see these writes. If old code must see them, add a second trigger that copies the new column back to the old one.
4. Add `@deprecated` to the old field and deploy. No migration is made.
5. Delete the old field line and the trigger, and run `makemigrations`. It drops the column.

### Apps and histories

A project with `[apps]` in the settings file keeps one **history** (a folder of migration files) for each folder of an app.
The apps that name one folder share one history.
The default folders are:

* A local app: the `dir` of its entry file, as before.
* An installed app (`app:<package>`) that ships a `migrations` folder beside its entry schema file: that folder. `makemigrations` writes no file there and warns when the app has a change to record. Put the change in the project history, or ship it with the package.
* An installed app with no such folder: `<migrations dir>/<label>` beside the settings file.
* The project history, `<migrations dir>/project`: the objects that no app owns (extensions, identities, extension state, a function that no trigger of a table uses, and the residue that no model owns: types, the catalog and the behavior keys).
  A partition table and the residue of a partitioned model (`partitions:<root>`) belong to the history of that model.

The label `project` is reserved. A project with no `[apps]`, or a run with `--dir`, has one history and bare record names, as before.

The **history name** is the label of the app that uses the folder (the first one in app order, when apps share a folder), and `project` for the project history.
`makemigrations` writes the name into the first file of a folder as `history` and reads it from there afterwards, so app order and later apps do not change it. A folder with files from an older version has no key: its name is the label of the first app.
The folder path is not part of any name, so moving a folder breaks no record and no dependency.
A **record name** is `<history name>/<file stem>` (`orders/0001_initial`).
`monorm_migrations` stores record names.
A database from an older version holds bare names. Prefix each one once with the history name of the folder that holds the file, and `migrate` works on it:

```sql
UPDATE monorm_migrations SET name = 'orders/' || name;
```

`showmigrations` lists the history names.
There is no upgrade command. A project with many folders runs one `UPDATE` for each folder, with `WHERE name IN (...)` for the files of that folder.

An object belongs to the history of its app: a model, its indexes, constraints, triggers and policies, and an enum goes to the app that declares it.
A model that overrides a model of another app (`@@inherit.override`) keeps the table of its base, so its table belongs to the history of the base app.
That is schema contract 5.19: `ModelIr.table_app` names the app of the base, and an IR with a non-empty `table_app` is stamped 5.19.
`makemigrations` writes a dependency on the latest file of each other history whose object the new operations name (a foreign key to a model of another app).
A file that changes an enum needs the files of the tables of other apps that use the enum, and a new column of the enum needs that file.
The files form a graph. `migrate` applies a file after the file before it in its history and after its dependencies, in the order of the histories (the project history first), then of the files.
A cycle is an error that names it.
When two models of two apps point at each other, `makemigrations` writes the closing relation as an `add_field` in a second file of its history, so the graph has no cycle. The `create_model` of the split model and every object that it needs (an enum, for example) come before the `add_field`. Each index, constraint and check that needs a field of the second file goes with that field, and a new foreign key goes with the changes of its target model. The changes of a table that exists stay together in one file. The removal of another object goes to the second file only when a table changed there used the object, or when an operation there takes its name. A second run writes nothing.

```bash
python -m monorm migrate [<app label>] [target]   # apply the pending files; with a label, only what that app needs
python -m monorm rollback <app label> [--steps N | --to <file>]   # revert in that app's history
python -m monorm showmigrations [<app label>]     # one block for each history
python -m monorm sqlmigrate <history>/<file> [--down]
```

`rollback` refuses to revert a file that a file outside the run needs (`orders/0002 needs common/0001, which this run reverts; roll back orders/0002 first`).
`drift` and `audit` compare the database with the replay of all histories.
`baseline` and `pull` work on one folder and are an error in a project with `[apps]`.
The Python and TypeScript `Migrator` read the histories from the engine, as the command line does, so both hosts store the same record names.
The engine reads the settings file in the working directory. A `Migrator` with `[apps]` needs a schema file path and the directory `migrations.dir`; with another directory, or a registry as schema, it has one folder and bare names.
`Migrations.make`, `plan`, `squash` and `sqlmigrate` and `Migrator.baseline` are an error with `[apps]`: use the command line.

**Move an app, or split it.**
A model that changes app gives one `move_model` operation with no SQL (see "What the generator does").
Its file goes to the history of the new app and depends on the file that creates the model.
A dependency names a file by its history name, which is the label, so moving the folder of an app breaks nothing.
To move a model in a project that has no identity file, run `identities --rename orders.Invoice=billing.Invoice`: it creates the file.

**The shipped histories.** The `auth` and `admin` apps ship `migrations/0001_initial.json` in the Python package and in the npm package (a bundled app finds `migrations/` beside its schema file).
They use the tables `auth_*` and `admin_*`.
`migrate` applies them like any other history.

### Pull, baseline and drift: a live database under migrations

`monorm pull` reads the database the URL names and writes the schema file (`--schema`, or
`-o FILE`; `--force` overwrites one). Postgres is read from `pg_catalog` for the current
schema, SQLite from `sqlite_master` and its `PRAGMA`s. It reads tables, columns,
defaults, comments, primary keys, unique, check, exclusion and foreign-key constraints,
indexes, enum types, extensions, SQL functions and triggers. Database names are kept:
an index or constraint whose name differs from the generated one gets `name:` / `map:`,
and a foreign key gets `@relation(..., map: "name")`. Model names are the tables in
PascalCase with `@@map`, a relation field is its key column without `_id`, and the other
side is `<table>_set` (or `<table>` for a one-to-one).

Use `monorm pull --unmanaged` when another tool runs migrations for the database
tables. It writes `@@managed(false)` on each pulled table model. Plain `pull`
omits the attribute. A pulled `view` block stays managed, so `migrate` still
creates and drops that view; delete the block if another tool owns the view.
`pull --unmanaged` does not turn a database rule or object into an attribute of an
installed extension, so a rule that an extension would claim is listed as a `// gap:` line.
`baseline` records unmanaged models in the migration
replayed state without running table SQL for them, and `drift` ignores their tables.
Constraints on managed tables still take part in drift checks.

Then `pull` checks its own result: it creates the pulled schema in a shadow and compares
it with the database. It prints `The schema reproduces the database.`, or the steps a
migration from the schema would still run. What the schema language cannot say is left
out, printed, and listed at the end of the file as `// gap:` lines:

* rules (`CREATE RULE`; a gap that changes behaviour: a database made from the schema
  runs the statement that a rule rewrote). A rule that an extension claims is not a gap:
  a soft-delete rule becomes `@@soft_delete.deleted_at(..., rule: "<name>")`, and the first
  migration after `baseline` drops it
  ([moving from guitars](../extensions/schema-extensions.md#moving-from-guitars)).
  Row-level security policies, domains, composite and
  range types, column collations;
* tables without a primary key, columns of a type
  without a schema type (`tstzrange`, `interval`, ...);
* a `serial` column (a `nextval` default on a sequence that the column owns) is read as
  an identity column (`@default(autoincrement())`) with a gap note, so a baselined
  Django database has no drift for it; the sequence keeps its name and its value. A
  default on a shared or unowned sequence stays a default: the schema makes it an
  identity, and drift reports `drop default` and `make ... an identity column`. The
  SQL for that conversion reseeds the new identity above the largest existing key
  (`setval(pg_get_serial_sequence(...))`), so the next insert does not collide;
* on PostgreSQL: an enum type with the name of a type of PostgreSQL (`date`, `text`, ...), and its columns;
* a primary key not named `<table>_pkey`; `GENERATED ALWAYS` identities (read as
  `BY DEFAULT`); constraint triggers that are not deferrable, and triggers that call a function of another schema;
* row-level security, `UNLOGGED` tables, table storage options, `INCLUDE` columns of a
  unique constraint, foreign keys to a table of another schema;
* on SQLite: triggers. A declared type becomes the type of its storage class
  (`INTEGER`, `REAL`, `TEXT`), except `BOOL...` (Boolean), `DATE...` and `TIME...`
  (DateTime), and `DECIMAL` / `NUMERIC` (Float).
  MonOrm makes `Date`, `Time` and `Uuid` columns as `TEXT`, so `pull` gives `String` for them;
  a column that other SQL declares as `DATE` or `TIME` gives `DateTime`.
  Write the short type in the pulled file by hand.
  Drift reports the declared type as a
  difference.

If the shadow check cannot run (no right to create a schema, or too few locks for a
large schema), `pull` writes the file anyway and lists the failed check as a gap.

The pulled schema starts a new migrations directory. Its text is the database's
(`(views >= 0)`), so `makemigrations --check` against migrations that a schema file made
reports changes.

`monorm baseline` writes the first migration from the schema when the directory has none.
It records that migration in `monorm_migrations` and does not run it. The next
`makemigrations` then holds only new changes. Baseline fails if the database already has
an applied migration. It warns when the database differs from the migration, or when it
cannot compare them.
When the database holds a rule that a trigger replaces, `baseline` also writes a second migration. It holds a `run_sql` that drops the rule and creates the trigger, and `migrate` applies it.

`baseline` sets `baseline = true` on that row of `monorm_migrations`. `rollback` refuses to
revert a baselined row, names it, and reverts nothing; `--force` (`downgrade(force=True)`,
`downgrade({ force: true })`) reverts it, and the reverse operations then drop the tables that
were in the database before, with their rows. The column is added to an older
`monorm_migrations` table the first time a migration command runs. A binary from before this
change ignores the marker and still reverts a baselined row.

`monorm drift` compares the database with the state that the replay of all migrations gives. It exits 1
when they differ and prints the steps that bring the database to that state. A
pending migration is part of the replayed state, so it shows as drift until it is
applied. A pending refresh is listed as well (see [the applied state](#applying)). Rules and the other gaps above are listed as not compared. Views are compared (see [SQL views](#sql-views)).

Postgres prints expressions in its own form (`CHECK ((views >= 0))`,
`'x'::character varying`, `role = ANY (ARRAY[...])`), so the replayed state is never compared
as text. Drift and `pull` run the DDL of the replayed state in a shadow and read the shadow back
the same way as the database. On Postgres the shadow is a schema `monorm_shadow_<backend
id>` in a transaction that is rolled back; on SQLite it is an in-memory database. The
live schema is re-created in a second shadow too. An object that both shadows agree on
counts as equal, because Postgres does not always print a parsed expression back the
same way. So drift needs the right to create a schema, and the extensions that the
replayed state uses must be installed.

### Squash

`monorm squashmigrations --to N [--name X]` (`Migrations.squash(to=N)`, `migrations.squash({ to: N })`)
folds the migrations 1..N into one file. The default name is `{number}_squashed_{last}` with the number of the first migration and the name of migration N; `--name` sets the slug.
It reads no database.
The new file lists the replaced migrations (the sorted union) in `replaces`.
The replaced files stay on disk, and `makemigrations`, `migrate` and `status` ignore them.
Keep them until every database has passed them, and delete them after that.

The first run of schema operations, before any barrier, becomes the logical operations of one diff from an empty state, extensions included.
The barriers are `run_sql`, `run_code`, `separate` and `commit`.
A `run_sql` or `run_code` with `"elidable": true` is dropped from the squash, and the run goes on.
One without `elidable` stops the squash with "…which is not elidable…", and nothing is written.
`separate` and `commit` stay as they are.
Every operation after the first barrier stays as written, so a rename after a data step stays a rename.
Squash folds at least two migrations.

A database that applied all the replaced migrations adopts the squash file: `migrate` records one row and runs no SQL.
The row is baselined when any replaced row was. Two migrators that adopt at the same time leave one row.
A database that applied none of them runs the squash file.
A database that applied some of them is refused, and nothing is written: "the database applied {n} of the {N} migrations that {name} replaces; migrate it with a release before the squash".
The checksum of each replaced row must still equal the checksum of its file, as for any applied migration.
When a replaced file is gone, its row is not checked.

Adoption is one-way for code.
After a database adopts the file, a checkout from before the squash (or a revert of the squash commit) fails every command with "the database has migrations missing from the directory".
So deploy the squash only after every environment applied 1..N, and do not revert it.
To undo an adoption by hand, delete the squash row from `monorm_migrations` and insert one row per name in `replaces`, with its name and checksum.

`rollback` of an adopted file reverses its operations from the last to the first, which drops the whole schema of migrations 1..N.
It needs a reverse for every operation, so a kept `run_sql` without `reverse_sql` refuses it.
`rollback --steps 1` does this when the squash is the newest applied migration.
A rollback of a baselined row needs `--force`.
A name of a replaced migration is refused: "migration {name} is replaced by the squash file {file}".

### Why not SeaORM's or Refinery's tooling

`sea-orm-migration` and Refinery are runners for hand-written migrations. Refinery
has no down migrations and doesn't use sqlx. SeaORM's entity schema sync only adds
missing tables and columns. None has triggers, exclusion constraints, extensions,
renames or snapshot diffs, and using them would tie the migration IR to one engine.
The runner is in Rust (`crates/engine/src/migrate.rs`), shared by every binding.

## Declarative partitions (PostgreSQL)

Declare a parent with `@@partition(list: [kind])`, `@@partition(range: [created_at])`,
or `@@partition(hash: [shop_id])`. Every parent primary key and unique rule must
include every partition key column. Put a rule that omits that key on each partition
for uniqueness within that partition.

```prisma
model Event {
  id Int @default(autoincrement())
  created_at DateTime
  @@id([id, created_at])
  @@partition(range: [created_at])
}

partition event_2026 {
of = Event
from = ["2026-01-01"]
to = ["2027-01-01"]
}

partition event_rest {
of = Event
default = true
}
```

PostgreSQL routes inserts and moves rows when their partition key changes.
SQLite rejects partition declarations.

A partitioned parent with `autoincrement()` works on PostgreSQL 16: the migration
creates it, and inserts through the parent model fill the key. A direct insert
into a partition table needs PostgreSQL 17 or newer, because PostgreSQL 16 does not
give a partition the identity of its parent. Writes through a proxy that owns a
partition are direct inserts (see the proxy models guide), so on PostgreSQL 16
they fail with `null value in column "id" ... violates not-null constraint`.
The ORM tests run on PostgreSQL 18.

A partition block's name is its table name. List bounds use `values = [A, B]`
(enum members or literals); range bounds use `from` and `to` lists, with
`MINVALUE` and `MAXVALUE` allowed; hash bounds use `modulus` and `remainder`.
A default partition uses `default = true` (list or range). Every partitioned
parent needs at least one partition. List values cannot overlap; PostgreSQL checks
range overlap. Uncovered enum members produce a warning unless a default exists.

Blocks accept `@@check`, `@@unique`, `@@index`, `@@exclude`, `@@trigger`,
`@@comment`, `@@renamed_from`, and `@@partition` for subpartitioning. A
subpartition's `of` names its partitioned parent block. Parent rules are inherited;
local rules apply only to the block's table. Removal detaches and drops the table
and warns about data loss; a changed bound detaches and reattaches it, validating
existing rows. A changed parent strategy or key rebuilds its table and descendants
and warns about data loss. `pull` reproduces keys, bounds and local objects;
inherited copies are excluded from drift comparisons.

A proxy can own a list partition with `@@partition.values([A, B])`; `@@map` names
its table. Its local checks and indexes belong to that table, and its permanent
key predicate survives `without_defaults()`. A single bound value is filled on
insert. See [proxy-models.md](../extensions/proxy-models.md#owning-a-list-partition-postgresql)
for the syntax and interaction with composite identity and default filters.

## Not done yet

* Domains, row-level security, multiple
  database schemas.
* Renaming a native enum value in place (`ALTER TYPE ... RENAME VALUE`): a renamed
  value is a removal plus an addition today.

For offline SQL-to-native adoption and its supported subset, see
[native expression conversion](native-conversion.md).
