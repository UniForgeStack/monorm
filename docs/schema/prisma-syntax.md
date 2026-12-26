# Prisma-compatible schema syntax (design)

Status: implemented in `crates/core/src/dsl/`, which reads only `.prisma` files; the `.orm`
syntax is gone. The language reference is [`schema.md`](schema.md). This document
records why the syntax looks the way it does and how the `.orm` syntax maps onto it.

## Decisions

* **The schema is a `.prisma` file.** Models and our constraints, triggers and
  Postgres features live together in it. Prisma's VS Code extension then gives
  highlighting, formatting, completion, go-to-definition and rename for the parts it
  knows. Prisma's language server only loads files whose extension is `.prisma`
  (`@prisma/schema-files-loader`: `extname(path) !== ".prisma"` is skipped), so a
  `.orm` file mapped to the Prisma language gets highlighting but no diagnostics,
  completion or formatting.
* **When Prisma has a syntax for something, we use it** (`@id`, `@default`,
  `@relation`, `@@index(type:, where: raw())`, `@db.*`, `@map`, `@@map`). Those lines show no IDE error.
* **What Prisma lacks is a normal attribute or block with our name**, e.g.
  `@check(...)`, `@@trigger(...)`, `function name { ... }`. The IDE marks these lines
  as errors. That is accepted. Comments are never used to carry schema.
* **Our features follow our design, not Prisma's.** Where Prisma has no support, the
  syntax, argument names and semantics are ours and may differ from how Prisma would
  do it. The only constraint is the formatter rules below, so format-on-save never
  breaks a file. This includes extra arguments on Prisma's own attributes (e.g.
  `type: hnsw` or `include:` on `@@index`).
* **We are independent of Prisma at runtime.** Our parser reads the file, our Rust
  migrator diffs and applies it, our code generators emit the models. Nothing calls the
  Prisma CLI, engines or generators. We use what Prisma publishes for free: the
  syntax, the editor extension, and the Apache-2.0 engine source as a reference.
* **No `generator monorm { }` block.** Prisma accepts generator blocks without error, but
  `provider = "monorm"` makes `prisma generate` look for a `monorm` generator program and
  fail. We don't need a marker: the `monorm` CLI is given the schema path (`--schema` or the `[apps]` table in `monorm.toml`, `[tool.monorm]` in `pyproject.toml` or `"monorm"` in `package.json`).

## Formatter rules (tested)

Tested with `@prisma/prisma-schema-wasm` 8.1.0 (the formatter and linter inside the
Prisma VS Code extension) on the two schemas below:

* Formatting never drops or rewrites a line, including our unknown attributes and
  blocks, and a second format changes nothing.
* Unknown attributes are kept and aligned with the rest.
* Inside a model, the formatter puts Prisma's own `@@` attributes (`@@unique`,
  `@@index`, `@@map`, ...) first and ours after them, each group in its own order. Our
  parser must not depend on `@@` order.
* Inside an unknown top-level block (`function x { }`), the formatter removes
  indentation. Content is kept; SQL doesn't care.

Two rules follow, and the parser enforces them so a format can't break a file:

1. **Each attribute is on one line.** The formatter treats a `@@trigger(...)` split
   across lines as two unknown lines and can move them away from the other `@@`
   attributes. A long trigger body goes in a `function` block instead.
2. **Multi-line text (`"""..."""`) only appears in top-level blocks.**

A type from another app is written `label.Name` (`orders.Order`), with no space around the `.`.
The parser rejects `orders . Order`, so a format cannot split the name.
A plain `Order` finds a model of its own app first, then the one model that only one other app has.
If two other apps have it, the build fails and the error names both `label.Name` choices.

## Mapping from the `.orm` syntax

`native` means Prisma syntax with no IDE error; `ours` means an IDE error is expected.

### Top level

| `.orm` | `.prisma` | |
|---|---|---|
| (implicit Postgres) | `[database] provider = "postgresql"` in the settings file (the default) | settings |
| `extension postgis(schema: "ext", version: "3.4")` | `extensions = [postgis(schema: "ext", version: "3.4")]` under `[database]` in the settings file | settings |
| `extension "uuid-ossp"` | `extensions = [uuid_ossp(map: "uuid-ossp")]` under `[database]` | settings |
| `import "extensions/acme.toml"` | `import "extensions/acme.toml"` | ours |
| `function audit_row { returns: trigger ... }` | `function audit_row { returns = trigger ... }` (`key = value`) | ours |
| `model Post @table("posts")` | `model Post { ... @@map("posts") }` | native |

### Fields

Fields are `name Type @attr...` with no colon. `Type?` is nullable, as before.

| `.orm` | `.prisma` | |
|---|---|---|
| `BigInt`, `Int`, `Float` | `BigInt`, `Int`, `Float` | native |
| `Bool` | `Boolean` | native |
| `String`, `String(n)` | `String`, `String @db.VarChar(n)` | native |
| `Text` | `String @db.Text` | native |
| `DateTime` | `DateTime` | native |
| `Date`, `Time`, `Uuid` | `Date`, `Time`, `Uuid`; also `DateTime @db.Date`, `DateTime @db.Time`, `String @db.Uuid` | the first forms are ours, the second native |
| `Json` | `Json` (jsonb) | native |
| `@db_type("numeric(10, 2)")` | `Decimal @db.Decimal(10, 2)` (any `@db.*` Prisma has) | native |
| extension type `citext` | `String @db.Citext` | native |
| extension type `vector(384)`, `geography(Point, 4326)` | `Unsupported("vector(384)")` | native; the string is resolved through the extension catalog |
| `@primary @auto` | `@id @default(autoincrement())` | native; our migrator emits `GENERATED BY DEFAULT AS IDENTITY` |
| `@unique` | `@unique` | native |
| `@index` (one column) | `@@index([col])` on the model | native |
| `@default(0)`, `@default("x")`, `@default(true)` | same | native |
| `@default(now)` | `@default(now())` | native |
| `@default(sql("gen_random_uuid()"))` | `@default(dbgenerated("gen_random_uuid()"))` | native |
| `@default({"a": 1})` | `@default("{\"a\": 1}")` on a `Json` field | native |
| client-made `uuid` | `@client_default(uuid())`, `@client_default(uuid7())` | ours |
| `@column("db_name")` | `@map("db_name")` | native |
| `@check("views >= 0")` | `@check("views >= 0")` | ours |
| `@comment("...")` | `@comment("...")` | ours |
| `@label("Name")` | `@label("Name")` | ours: a short human name for a field, including to-one and to-many relations. It takes one nonblank string and has no database effect. |
| `@renamed_from("old")` | `@renamed_from("old")` | ours |
| (none: the column is dropped with the field) | `@deprecated` | ours |

### Nested types

`type Name { ... }` is Prisma's composite type block, and it is valid Prisma syntax.
Its fields use the same syntax as model fields: `name Type[?] @attr...`.

```prisma
type Geo {
  lat Float
  lng Float?
}

type Address {
  city String
  geo  Geo?
}

model Shop {
  id       Int      @id
  address  Address?
  snapshot Address  @storage(json)
}
```

* `@@storage(columns | json)` on a type (ours) sets the default storage of every field of that type.
  `@storage(columns | json)` (ours) on a field overrides it.
  The default is `columns`: one column per leaf, named `<field>_<subfield>`.
* A subfield takes `@map`, `@default`, `@db.*`, `@check`, `@renamed_from` and `@label("Name")`.
  `@@label("Name")` on the type supplies its display name. A model field of that type can override it with `@label("Name")`.
  `@renamed_from` on a model field of a nested type names the old field: the old columns had the default joined names under it.
  The hint of each level (field, nested subfield, leaf) builds the old column name, so one rename of a parent renames every column below it.
  On a model field with `@storage(json)`, it renames the one column.
  A subfield of a `json` type takes no `@renamed_from`: a migration cannot rename a key yet, so the schema is refused.
* A type holds no `@id`, no relation and no `autoincrement()` default, and it cannot contain itself.

### Unions of models

`type Name = A | B` (ours) names a union of models.

```prisma
// (excerpt)
type Taggable = Post | Photo

model Tag {
  id     Int       @id
  target Taggable? @generic.relation
}
```

* The declaration is on one line. A member is a model name, or `label.Name` for a model of another app.
* The order of the members has no effect, and one member is allowed.
* `null` is not a member: write `Taggable?` on the field.
* A field of a union type needs an attribute that takes a union, such as [`@generic.relation`](generic-identities.md).
* A string literal is not a member and not a field type: declare an `enum`.
* A union of types, enums or scalars is not supported yet. A mix of a model and a type is always an error.
* A field cannot hold the union itself: `target Post | Photo` is an error that shows the `type` line to write.

### Spreads of models

`...Name` or `...label.Name` on its own line in a model (ours) copies an abstract model into it.
The extension that owns spreads gives the line its meaning: see [the inherit extension](../extensions/inherit.md).

```prisma
// (excerpt)
model User {
  ...Timestamped
  ...common.Audited
  id Int @id
}
```

* A spread takes no arguments and no attributes.
* The place of a spread has no effect on the column order.
* A spread of a `type`, and a spread in a `type`, a `view` or an enum, are not supported yet.

### Relations

Prisma requires both sides of a relation to be declared, which the blog example
already does.

| `.orm` | `.prisma` | |
|---|---|---|
| `author: User @relation(via: author_id)` | `author User @relation(fields: [author_id], references: [id])` | native |
| `on_delete: cascade / set_null / set_default / restrict / no_action` | `onDelete: Cascade / SetNull / SetDefault / Restrict / NoAction` (same for `onUpdate`) | native |
| `posts: Post[] @relation(via: Post.author_id)` | `posts Post[]` | native |
| two relations between the same models | `@relation("name", ...)` on both sides | native |
| `deferrable: deferred` | `@relation(..., deferrable: deferred)` | ours |
| `owns: true` | `@relation(..., owns: true)` | ours |
| a path through relations | `@relation(path: [posts, author])` | ours |
| no foreign key | `@relation(..., constraint: false)` | ours |
| foreign-key name | `@relation(..., map: "fk_name")` | native |

### Model attributes

| `.orm` | `.prisma` | |
|---|---|---|
| `@@index([a, b(sort: desc)])` | `@@index([a, b(sort: Desc)])` | native |
| `@@index([a, b(sort: desc)])` | `@@index([a, -b])` (short form) | ours |
| `where: "published"` | `where: raw("published")` | native |
| `type: gin` (gist, brin, hash) | `type: Gin` | native |
| `ops: gin_trgm_ops` | `ops: raw("gin_trgm_ops")` | native |
| `@@unique([a, b])` | `@@unique([a, b])` | native |
| `type: hnsw` / `ivfflat` / `bloom`, `include:`, `with:`, `sql("expr")` keys; key options `nulls: last`, `collate:` | same arguments in `@@index` | ours (Prisma flags the argument) |
| `nulls_not_distinct:`, `deferrable:` | same arguments in `@@unique` (no key order) | ours |
| `@@check(raw("..."), name: "...")` | same | ours |
| `@@exclude([...], where: "...")` | same | ours |
| `@@trigger(name, when: before, operation: [update_of(a)], level: row, condition: any_change(a), func: f, args: [...])`; also `referencing(old: o, new: n)` (right after the name), `deferrable:`, `declare:`, `skippable:` | same, on one line | ours |
| `@@comment("...")`, `@@renamed_from("old")` | same | ours |
| `@@label("Name")` | same | ours: a short human name of the model for the admin; one string, not empty, once per model; no database effect |
| `@label("Name")` on an enum member, `@@label("Name")` on an enum | same | ours: a short human name of the member or the enum for the admin and the generated models; one string, not empty, once each; no database effect. `@comment("...")` on a member and `@@comment("...")` on an enum are a note, once each; a member comment is a docstring or JSDoc in the generated models and a tooltip in the admin |

## The blog example

[`examples/blog/schema.prisma`](../../examples/blog/schema.prisma), as the formatter
leaves it. The IDE errors are the `@@check` line, the `through:` arguments of the
many-to-many relations (with Prisma's complaint that they have no opposite side), and
the `@value` / `@@storage` lines of the `Priority` enum. It has no
datasource block: the settings file holds the provider and the extensions, and the
trigram index pulls `pg_trgm` in.

```prisma
model User {
  id         BigInt    @id @default(autoincrement())
  email      String    @unique @db.VarChar(254)
  name       String    @db.VarChar(100)
  created_at DateTime  @default(now())
  posts      Post[]
  comments   Comment[]
  profile    Profile?

  @@map("users")
}

// One-to-one: the key is on Profile (unique), User.profile is the other side.
model Profile {
  id         BigInt   @id @default(autoincrement())
  user_id    BigInt   @unique
  role       Role     @default(member)
  balance    Decimal  @default(0) @db.Decimal(12, 2)
  links      String[] @default([])
  user       User     @relation(fields: [user_id], references: [id], onDelete: Cascade)

  @@map("profiles")
}

// A Postgres enum type (the default storage).
enum Role {
  member
  editor
  admin
}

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
  tags       Tag[]     @relation(through: PostTag)
  post_tags  PostTag[]

  @@index([author_id])
  @@index([author_id, created_at(sort: Desc)], where: raw("published"))
  @@index([title(ops: raw("gin_trgm_ops"))], type: Gin) // pulls in the pg_trgm extension
  @@map("posts")
  @@check(raw("views >= 0"), name: "posts_views_not_negative")
}

model Comment {
  id         BigInt   @id @default(autoincrement())
  post_id    BigInt
  author_id  BigInt?
  body       String   @db.Text
  created_at DateTime @default(now())
  post       Post     @relation(fields: [post_id], references: [id], onDelete: Cascade)
  author     User?    @relation(fields: [author_id], references: [id], onDelete: SetNull)

  @@index([post_id])
  @@index([author_id])
  @@map("comments")
}

// Many-to-many: Post.tags and Tag.posts go through the PostTag join model.
model Tag {
  id        BigInt    @id @default(autoincrement())
  name      String    @unique @db.VarChar(50)
  priority  Priority  @default(normal)
  posts     Post[]    @relation(through: PostTag)
  post_tags PostTag[]

  @@map("tags")
}

model PostTag {
  id      BigInt @id @default(autoincrement())
  post_id BigInt
  tag_id  BigInt
  position Int?  // set by post.tags.add(..., through_defaults={"position": n})
  post    Post   @relation(fields: [post_id], references: [id], onDelete: Cascade)
  tag     Tag    @relation(fields: [tag_id], references: [id], onDelete: Cascade)

  @@unique([post_id, tag_id])
  @@index([tag_id])
  @@map("post_tags")
}

// An enum stored as integers, limited to these values by a CHECK constraint.
enum Priority {
  low    @value(1)
  normal @value(2)
  high   @value(3)

  @@storage(int)
}
```

## Every feature

```prisma
import "extensions/acme.toml"

function audit_row {
returns  = trigger
language = plpgsql
body     = """
BEGIN
INSERT INTO audit_log (tbl) VALUES (TG_TABLE_NAME);
RETURN NULL;
END;
"""
}

model Account {
  id         String                                 @id @default(dbgenerated("gen_random_uuid()")) @db.Uuid
  email      String                                 @unique @db.Citext
  price      Decimal                                @db.Decimal(10, 2)
  embedding  Unsupported("vector(384)")?
  location   Unsupported("geography(Point, 4326)")?
  born_on    DateTime?                              @db.Date
  meta       Json                                   @default("{\"a\": 1}")
  nick       String                                 @map("nickname") @renamed_from("handle") @comment("shown publicly")
  views      Int                                    @default(0) @check("views >= 0")
  updated_at DateTime                               @default(now())

  @@unique([email, nick], nulls_not_distinct: true, deferrable: deferred)
  @@index([email(sort: Desc, nulls: last)], include: [nick], name: "x")
  @@index([sql("lower(email)", collate: "C")], unique: true)
  @@index([embedding(ops: vector_cosine_ops)], type: hnsw, with: { m: 16, ef_construction: 64 })
  @@map("accounts")
  @@check(raw("char_length(nick) > 0"))
  @@exclude([id(op: "="), sql("tstzrange(updated_at, updated_at)", op: "&&")], where: "views > 0")
  @@trigger(touch, when: before, operation: [update_of(nick)], condition: any_change(nick), func: "BEGIN NEW.updated_at := now(); RETURN NEW; END;")
  @@trigger(audit, when: after, operation: [insert, update, delete], level: statement, func: audit_row, args: ["accounts"])
  @@comment("customer accounts")
  @@renamed_from("customers")
}
```

This is the formatter's output, so it is stable under format-on-save. IDE errors:
`import`, the lines of `function audit_row`, and our attributes and arguments in
`Account`. Everything else is native Prisma.

## Choices made in the parser

Where the mapping above leaves something open:

* `@@index([col])` with a single plain key is the column's own index, as `@index` was,
  so the IR doesn't change.
* `where:` takes `raw("...")` or a plain string, in `@@index` and `@@exclude` alike;
  `ops:` takes `raw("...")` or a bare name. `name:` and Prisma's `map:` both set the
  database name of an index or unique constraint.
* Extension types are written `Unsupported("...")` (or `String @db.Citext`), never as
  bare type names, so Prisma's editor reads them.
* `Date`, `Time` and `Uuid` are short names for `DateTime @db.Date`, `DateTime @db.Time` and `String @db.Uuid`.
  Both forms give the same column, so a change from one to the other needs no migration.
  Prisma's editor does not know the short names; write the native form where that matters.
  An enum, a `type` or a model with one of these names, in any app, wins over the built-in type.
  Two of them in two other apps are an error that names both.
* `Decimal` is `numeric`; values travel in Postgres' binary `numeric` format and become
  Python `Decimal`s, so no precision is lost.
* `enum` blocks are Prisma's, and by default a Postgres enum type as in Prisma.
  A name that PostgreSQL uses for its own type (`Date`, `Text`, `Point`, ...) is an error for such an enum:
  give the type another name with `@@map("...")`, or use `@@storage(text)`.
  `@@storage(text)` / `@@storage(int)` (ours) store them in a text or integer column
  with a `CHECK` instead, and `check: false` (`@@storage(text, check: false)`) leaves the
  `CHECK` out; integer values are given with `@value(n)` (ours), labels with
  Prisma's `@map("...")`.
* A `@@storage(text)` enum field may carry `@db.VarChar(n)`, `@db.Char(n)` or `@db.Text`,
  and a `@@storage(int)` enum field `@db.SmallInt`, `@db.Integer` or `@db.BigInt`, so a
  column that exists already (a Django `choices` column) keeps its type.
  A type of the other family, and a `@db.*` type on a native enum, fail at build.
  The build also checks that every value fits: the `VarChar(n)` length and the `SmallInt`
  and `Integer` range. A `Char(n)` column pads a shorter value, so with `@db.Char(n)`
  (`@db.Char` alone means 1) every value must have exactly `n` characters.
  The DDL, `drift` and the read use that type. SQLite accepts the names and ignores them.
  An int enum field reads as the enum's number in TypeScript on every width, `@db.BigInt` too.
  A `@value` outside ±(2^53 − 1) fails at build, because a TypeScript number holds only that range exactly.
  In `@check`, an int enum compares with an int literal and a text enum with a text
  literal, through the stored value (`level == 10`, `tier == "free"`).
* `Type[]` on a scalar type is an array column (Prisma's scalar lists), `text[]` for
  `String[]`. Unlike Prisma, `Type[]?` (a nullable array) is allowed.
* A one-to-one back relation is `Profile?` without `fields:`, as in Prisma; the key on
  the other side must be unique.
* Many-to-many relations go through an explicit join model:
  `tags Tag[] @relation(through: PostTag)` (ours), with
  `through_fields: [post, tag]` when the join model has several relations to a side.
  Prisma's implicit many-to-many (`Tag[]` on both sides, no join model) isn't
  supported: name the join model.
* Prisma's other `@db.*` types set the column's SQL type, like `@db_type` did.
* A to-many relation finds its key through the to-one relation on the other model,
  including composite foreign keys that reference a composite `@@id`.
* A `datasource` block is an error: the provider, the extensions and the URL variable
  are `[database]` keys in the settings file. `generator` blocks are read and ignored,
  so a file can also drive Prisma Client.
* Comments are `//` only, as in Prisma.
* Prisma Client makes `uuid()` and `cuid()`, not the database. So an imported
  `@default(uuid())` (also `uuid(4)`) becomes `@client_default(uuid())`, and
  `@default(uuid(7))` becomes `@client_default(uuid7())`: no DDL default, and the ORM
  fills the value on insert. `cuid()`, `nanoid()` and `ulid()` fail with a hint to
  use `uuid()` or `uuid7()`.

## Migrations

The migrator stays ours, in Rust (`crates/core/src/migrate/`), and reads only our IR, so it
handles triggers, checks, exclusions and functions like any other object. Prisma's
engine code is a reference, not a dependency:

* Live-database introspection (`monorm pull`, drift detection) is ours too, in
  `crates/engine/src/introspect.rs`: it reads `pg_catalog`, including `pg_trigger` and
  `pg_proc`. `schema-engine/sql-schema-describer/src/postgres.rs` in
  `prisma/prisma-engines` (Apache-2.0) shows the catalog queries, but the crate itself
  depends on Prisma's `psl` and `quaint`, does not read triggers, and keeps only the
  names of check constraints.
* Prisma's differ compares Prisma datamodels, so it can't diff our objects.

The migration file layout, the `monorm_migrations` table and down migrations stay as
described in [`schema.md`](schema.md#migrations). A database migrated with Prisma's
CLI and one migrated with ours are not interchangeable: Prisma doesn't know about our
triggers and checks and would report drift.
