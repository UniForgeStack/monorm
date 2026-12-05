# TypeScript API

The `monorm` package in `languages/js/` is the TypeScript counterpart of the Python package. It uses the
same schema file, the same Rust engine (`crates/engine/`, via the N-API addon in `languages/js/native`),
the same SQL and the same migrations. Its types are meant to catch as much as possible at
compile time: a column of the wrong model, a value of the wrong type, a relation that
wasn't loaded, a missing `param()` value, or an `outer()` reference with no enclosing
query all fail to type-check.

```ts
import { connect, exists, func, outer } from "monorm";
import { Post, User } from "./schema.js";

await connect("postgres://postgres:postgres@localhost/orm_test");
const yesterday = new Date(Date.now() - 86_400_000);

const users = await User.objects.filter(User.posts.createdAt.lt(yesterday));
const rows = await User.objects
  .select({ name: User.name, posts: func.count(User.posts), popular: exists(Post.objects.filter(Post.authorId.eq(outer(User.id)), Post.published)) });
// { name: string; posts: bigint; popular: boolean }[]
```

[`examples/blog/demo.ts`](../../examples/blog/demo.ts) is a runnable tour, and it mirrors `demo.py`.
Samples use the blog models (`examples/blog/schema.prisma`); a sample that starts with
`// sketch` uses other models and is not run. Feature extensions (proxies, query
defaults, composition, file fields, generic relations) have their own docs: see
[README.md](../../README.md). They add no TypeScript exports: their models come from the
schema, and `attach()` is a query set method.

## Layout

| Path | What |
|---|---|
| `languages/js/src/` | The package: `expr.ts` (expressions, `func`, `outer` / `exists`, windows), `model.ts` (`define()`, `loads()`, `Registry`, instances), `query.ts` (`QuerySet`, related sets, `load()`, `Prepared`), `select.ts` (`select()`), `cte.ts`, `write.ts`, `build.ts` (rows → instances), `pagination.ts`, `references.ts` (reference loaders), `protection.ts` (`allowWrites`), `debug.ts` (N+1 finder), `db.ts` (pools, transactions, locks), `errors.ts`, `meta.ts`, `decimal.ts`, `native.ts` (addon loading), `migrations.ts`, `cli.ts` |
| `languages/js/native/` | Rust crate `monorm-node` (napi-rs) on top of `monorm-engine`: `convert.rs` (JS ↔ values, strict), `js.rs`, `lib.rs` |
| `crates/core/src/codegen/typescript.rs` | `monorm generate typescript`: `schema.ts` from the schema |
| `languages/js/test/` | End-to-end tests (Node and Bun), SQL shape tests, `typing/check.ts` (compile-time checks) |

Node 20+ or Bun. Build and test:

```bash
cd languages/js && npm install
npm run build:native        # cargo build of languages/js/native → languages/js/monorm.node (--release, --profile, --features)
npm test                    # Node (node:test), against ORM_TEST_DATABASE_URL
npm run test:bun            # the same suites under Bun
npm run typecheck           # tsc over the package, the typing checks and the example
```

`MONORM_NATIVE=/path/monorm.node` loads another addon, for example a dev build.

To start a project, run `npm create monorm my-app` (or `bun create monorm my-app`).
It runs `npx monorm init my-app --lang typescript` with the package manager of the caller.
The command asks for the database (SQLite or PostgreSQL) and the built-in extensions.
`create-monorm` sets the language and the tool, so it never asks for them.
Flags answer each question: `--tool pnpm --db sqlite --ext timestamps,locking --yes`.
It writes `schema.prisma`, `monorm.toml`, `index.ts`, `package.json`, `.gitignore` and `README.md`, and prints the next commands, for example `npm install` and `npm start`.
`npm start` runs `node index.ts`, which needs Node 22.18 or newer; with Bun, it runs `bun index.ts`.

## Models: the generated module

`npx monorm generate [-o schema.ts] [--import monorm]` (or `monorm generate typescript ...`)
writes one module with the compiled schema and a type for everything:

* `User`: the row type (an instance). Its fields are read-only and camelCase
  (`created_at` → `createdAt`; the column name stays the same).
* `User` (the value): the model, with `User.objects` (a `QuerySet<User>`), the columns
  (`User.email`, a `Column<string, "User">`), relation paths (`User.posts.views`),
  `User._meta`, `User.DoesNotExist` and `User.MultipleObjectsReturned`.
  The member `Column.label` is now `Column.text` (and `CteColumn.label` is `CteColumn.text`); `label(name)` on an expression is unchanged.
* `UserInsert`, `UserUpdate`, `UserUpdateRow`: the shapes `insert()`, `update()` and
  `updateMany()` take. A composed model also gets `UserAttach`
  ([`model-composition.md`](../extensions/model-composition.md)). `UserData`, `UserFields`, `UserPath`,
  `UserSpec` and `UserModel` are the building blocks of these types.
* Enums are string literal unions (`Role = "member" | "editor" | "admin"`) with a value
  object of the same name (`Role.admin`).

Scalar types follow Prisma's choices:

| Schema | TypeScript |
|---|---|
| `Int`, `Float` | `number` |
| `BigInt` | `bigint` (filters also take a `number`) |
| `Decimal` | `Decimal` from decimal.js, re-exported by `monorm` (filters also take a `number` or a string) |
| `DateTime` | `Date`, with millisecond precision; the microseconds below it stay in a hidden property (see below) |
| `Date` | `Date` at 00:00 UTC |
| `Bytes` | `Uint8Array` (a `Buffer` is accepted, and read back as a `Uint8Array`) |
| `Duration` | `Duration` (an immutable class on a `bigint` of microseconds; `toString()` is `[-][D ]HH:MM:SS[.ffffff]`, `Duration.parse` also reads `PT1H30M`) |
| `Json` | `JsonValue` |
| `Uuid` | `string` |
| `String[]`, ... | `string[]`, ... |

Field names that would clash with the instance API are rejected by the generator.
The reserved names are `objects`, `_meta`, `DoesNotExist`, `MultipleObjectsReturned`,
`pk`, `update`, `delete`, `refresh`, `load`, `qs`, `toJSON`, `constructor`, `toString` and `then`.

Without code generation, `define(schemaIR)`, `load(path)` or `loads(schemaText)` builds the
same models at runtime, but untyped. Each takes `{ registry }`: models join the default
`registry` unless you pass a `new Registry()`, and `connect(url, { registry })` uses it.
`camel(name)` gives the TypeScript name of a schema field.

`load(path, options)` and `loads(text, options)` take `LoadOptions`:

```ts
interface LoadOptions {
  readonly registry?: Registry;                           // default: the shared `registry`
  readonly database?: Readonly<Record<string, unknown>>;  // the keys of [database]
}
```

`database` replaces the whole `[database]` table of the settings file. The keys of the file are not merged in, so give every key you need (`provider` first).

A generated app module carries `AppInfo`, the project it came from. Every module of one project holds the same `hash`, `modules`, `models` and `names`:

```ts
interface AppInfo {
  readonly label: string;                                       // the app label of this module
  readonly hash: string;                                        // the hash of the whole project; modules of two states do not mix
  readonly modules: Readonly<Record<string, () => Promise<unknown>>>;  // the module of each app label, as an import thunk; `connect()` imports each
  readonly models: Readonly<Record<string, string>>;            // the app label of each model identity (`label.Model`)
  readonly names: Readonly<Record<string, string>>;             // the identity of each model name that the project resolved
}
```

## Custom query-set methods

Named filters (Django's custom managers) go in a subclass of `QuerySet`, in your own module:

```ts
// queries.ts
import { QuerySet } from "monorm";
import { Post, type PostSpec } from "./schema.js";

export class PostQueries extends QuerySet<PostSpec> {
  published(): this {
    return this.filter(Post.published.eq(true)) as this;
  }

  popular(views = 100): this {
    return this.filter(Post.views.gte(views)) as this;
  }
}
```

Generate the models with the class, as `specifier#Export` (the specifier is relative to `schema.ts`):

```bash
npx monorm generate --query-set Post=./queries.js#PostQueries
```

or in `monorm.toml` (`[query_sets]`, `Post = "./queries.js#PostQueries"`), or in `package.json`: `"monorm": { "querySets": { "Post": "./queries.js#PostQueries" } }` when the project has no `monorm.toml`.

The tooling native addon's `generateTypescript` function also accepts the mapping
as its optional third argument:

```ts
const source = addon.generateTypescript(
  "schema.prisma", "monorm", { Post: "./queries.js#PostQueries" }
);
```

The second argument selects the runtime import (default `"monorm"`). Omitting the
mapping, passing `null`, or passing `{}` keeps the default query-set classes.
This native call uses only the supplied mapping; it does not read the CLI configuration.

Then `Post.objects` is a `PostQueries`, and the methods chain with every builder method in both orders:
`await Post.objects.published().filter(Post.authorId.eq(1n)).popular()`.
`PostSpec` gets `queries: PostQueries`, and builder methods return `QuerySetOf<PostSpec, ...>`, a query set with those methods.

* `schema.ts` imports the module as a namespace and calls `useQuerySet(Post, () => _q0.PostQueries)`.
  The class is read on the first use of `Post.objects`, so `queries.ts` can import `schema.ts` without an error from the import cycle.
  `useQuerySet(Model, cls)` also takes the class itself, for models from `define()` or `loads()`.
* Relation sets have the methods too: `user.posts.published()`, `post.tags.<method>()`, typed in the generated row type.
* `User.posts.objects.published()` uses them for related rows in `load()`.
* A method returns `this` with a cast. TypeScript can not change the type arguments of `this`, so a custom method gives the class's own row type:
  call custom methods before `load()`, `label()` or `asPrefetch()`, whose row and relation types they would drop.
* A proxy model (`@@proxy.of`) takes the class of its root model, or of its nearest ancestor with a class, unless the proxy names its own.
  `Draft.objects.published()` works for a `Draft` proxy of `Post`.
  The row type of an inherited method is the row type of the root model today: `Draft.objects.published().all()` is typed `Post[]`, and the rows are `Draft` at run time.
  `schema.ts` calls `useQuerySet(Draft, (() => _q0.PostQueries) as never)`: the class extends `QuerySet<PostSpec>`, which `useQuerySet` does not accept for the `Draft` spec.

## Model methods

`@@model_methods("UserMethods")` in the schema, or `--model-methods User=monorm/auth/methods.js#UserMethods`, puts the methods of a class on every `User` row:

```ts
// methods.ts
import type { User } from "./schema.js";

export class UserMethods {
  checkPassword(this: User, raw: string): boolean {
    return verify(raw, this.password);
  }
}
```

* `schema.ts` calls `useModelMethods(User, () => _m0.UserMethods)`, and the row interface extends the class.
  The class is read on the first use of the model, so `methods.ts` can import `schema.ts` (use `import type`) without an import cycle.
  `useModelMethods(Model, cls)` also takes the class itself, for models from `define()` or `loads()`. A second call throws once a class is applied (a class is applied at once, a function that gives the class at the first row).
  A function is replaced by a second call until the first row.
* A consumer replaces the class with `--model-methods User=specifier#Export`, `model_methods` in `monorm.toml`, `"monorm": { "modelMethods": { "User": "..." } }` in `package.json`, or the fourth argument of the tooling addon's `generateTypescript`.
* A method name that is a field, a relation, or a member of the row (for example `delete`) throws `TypeError: User.delete: model method collision`.
  A class passed directly is checked at the call. A function that returns the class is checked on the first row, not when the model is prepared: the function must stay lazy for the import cycle.
  A methods class may override `toString`. `valueOf` and the other members of the row still collide.
* `@@query_set("UserQueries")` in the schema names the query set class of the section above. For an installed schema (a `node_modules` path), codegen reads `name` from the nearest `package.json` and writes `monorm/auth/queries.js#UserQueries`.
  A schema in your own project (its `package.json` also holds `schema.ts`) or outside a package gives `./queries.js#UserQueries`, relative to `schema.ts`. `generateTypescript(schema)` assumes `schema.ts` is next to the schema file.
  An installed package must list `"./schema.prisma"`, `"./queries.js"` and `"./methods.js"` in `exports`.

## Queries

Query sets are lazy and immutable: building one never touches the database. Awaiting
one runs it (a query set is a *thenable*, like Prisma's and Drizzle's queries, and like
`await qs` in Python), and so do the terminal methods:

| Method | Gives |
|---|---|
| `await qs` / `for await (const u of qs)` | `R[]`, cached per query set (below) |
| `.all()` | a new query set (or `select()`) with an empty cache; `await qs.all()` always queries afresh |
| `.first()` / `.last()` | `OneRowQuery<R \| null>`, awaited for the row; `.last()` throws `QueryError` at the call on a query set with a limit, offset or slice |
| `.at(n)` | `OneRowQuery<R \| null>`: the row at position `n` of the order; `at(-1)` is `last()`, another negative `n` throws; `n` may be `param()` |
| `.get(...conditions)` | `OneRowQuery<R \| null>`; throws `User.MultipleObjectsReturned` for multiple matches |
| `.require().get(...)` | `OneRowQuery<R>`; throws on zero or multiple matches |
| `.require().first()` / `.require().last()` / `.require().at(n)` | `OneRowQuery<R>`; throws on zero matches |
| `.require().all()` | a new query set that throws on await if the result is empty |
| `.count()` / `.exists()` | `Promise<number>` / `Promise<boolean>` |
| `.inBulk(keys?, { field })` | `Promise<Map<key, R>>`; a model with a composite key needs `field` |
| `.batches(size)` / `.iterate(size)` | async generators that walk the primary key (keyset pagination) |
| `.paginate({ first, after })` / `.paginate({ last, before })` | one page by keyset: `{ items, hasNext, hasPrevious, nextCursor, previousCursor }` |
| `.sql()` / `.toString()` | the SQL with values inlined, for reading |

A `OneRowQuery` is a query, not a result: `qs.first()` starts no query until `then`, `catch` or `finally` (an `await`) runs on it, and each await runs the SQL again, as in Python. The object caches no row.
Before this, `first()`, `last()` and `get()` started the query at the call; code that calls one and never awaits it no longer queries.
It has `.prepare()` (the prepared query's `.run(values)` gives the row), `.inspect()` and `.sql()`.
`first()`, `last()`, `at(n)`, `get()` and prepared `first()` / `get()` throw `QueryError` at the call on a query set with any `limit()`, `offset()` or `slice()`, literal or `param()`: read the n-th row with `at(n)`. `at(param("n"))` gives `OFFSET $n LIMIT 1`.
A query set takes one `slice()`, or one `limit()` and one `offset()` in either order; any other combination throws `QueryError`.
A one-row relation load needs `.at(n).label(name)`; `.get().label(name)` throws `TypeError`.

`.require()` clones the query and rejects absent row results with
`Model.DoesNotExist`. Builders retain the modifier, which also applies when awaiting
the query or iterating it. Prepared queries support it before or after `.prepare()`.
`.get()` always rejects multiple matches, including without `.require()`.
Counts and existence checks keep their normal zero/false results.

**The result cache.** A query set runs on its first `await`; awaiting the same query set
again gives the same rows (a new array each time) without another query, and concurrent
awaits share one run, as with Django's result cache. Every builder returns a new query
set with an empty cache, and so does `.all()`, so `await qs.all()` is the way to
re-read. A failed run isn't cached. `User.objects` itself lives as long as the model, so
`await User.objects` queries every time. Writes don't clear caches: re-read with a new
query set or `.all()`. `select()` caches the same way.

Awaiting a query set that can't run on its own (`param()` placeholders, `outer()`
references) is a type error. One thing to keep in mind with thenables: an `async` function
that *returns* a query set resolves it, so its caller gets rows. Return it from a plain
function to pass the query on.

The builders are `filter(...)`, `exclude(...)`, `orderBy(...)`, `limit(n)`, `offset(n)`,
`slice(start, end)`, `load(...)`, `lock(...)`,
`using(db)`, `select({...})`, `join(cte, on)`, `from(cte)` and `cte(name)`.

Comparisons are methods: `.eq .ne .lt .lte .gt .gte .between .in .notIn .isNull
.isNotNull`. String columns also have `.contains .icontains .startsWith .endsWith .like
.ilike .concat` (in a raw `.like` / `.ilike` pattern `\` escapes `%` and `_` on both PostgreSQL and SQLite), and arrays have `.has .hasAll .hasAny .containedBy .element`.
`.like`, `.contains`, `.startsWith` and `.endsWith` match case-sensitively on both databases (SQLite runs with `PRAGMA case_sensitive_like = ON`); `.icontains` ignores case. Arithmetic
is `.add .sub .mul .div`, and orderings are `.asc() / .desc()` (`ordering.reversed()` flips one). `.asc({ nulls: "first" })` and `.desc({ nulls: "last" })` place NULLs. `orderBy` also takes field names, with
`-` for descending: `orderBy("-createdAt", "id")`. A name that is not a field of the
model is a type error and a `TypeError`. Conditions combine with `and()`,
`or()`, `not()`, or the methods of the same names. A boolean column is a condition by
itself (`filter(Post.published)`).

A comparison of a nullable column is false for a NULL row, and so is its negation.
`.orNull()` adds `OR column IS NULL` and `.andNotNull()` adds `AND column IS NOT NULL`:
`Comment.authorId.gt(20n).orNull()` keeps the NULL rows.
Call the method on one comparison (`eq ne lt gt in like between`), before `.not()`:
`x.gt(20).orNull().not()` is `NOT (x > 20 OR x IS NULL)`.
A composite key gets one `IS NULL` per key column.
A combined condition or `.not()` of a condition throws `TypeError`.
A NOT NULL column, or a computed value the ORM can prove non-null, throws `QueryError`.

**The strict null rule.**
A comparison on a nullable plain column needs `.orNull()` or `.andNotNull()` in two cases:
under `not()`, `.not()` or `exclude()`, and as `ne` or `notIn` in any `filter()`, `get()` or `having()`.
Without one the call throws `QueryError` when the query is built.
`orNull()` drops NULL rows under negation and `andNotNull()` keeps them (it is the reverse for a positive `ne` or `notIn`).
For example, `exclude(x.eq(1).orNull())` or `exclude(x.eq(1).andNotNull())`.
The rule applies only when the column itself is nullable.
A NOT NULL column, an `isNull()` test and a default filter are not checked.
A sibling test handles a comparison only in the shape the methods build: an `or` with `IS NULL`, or an `and` with `IS NOT NULL`.
`not()` checks when it runs: `not(x.gt(1n)).or(x.isNull())` throws, so write `x.gt(1n).orNull().not()` or `not(x.gt(1n).or(x.isNull()))`.
`exclude()` stays and follows the rule of `not()`.
`having()`, a join `on` and an aggregate `filter` run the same check for a positive `ne` or `notIn`.
`func.case` and `select(...)` do not.

**Computed values.**
A computed value is nullable unless the ORM can prove it non-null.
These are non-null: `count()`, `now()`, the ranking window functions, a `coalesce` with a non-null argument, a `case` with a default and non-null branches, a call of a function from the list below on non-null arguments, a literal, a `param()` and an object value of a nested field.
These are nullable: `max()`, `min()`, `sum()`, `avg()`, `arrayAgg()`, `lag()`, `lead()`, a scalar subquery, a `case` without a default, an array index, a division, a function of a nullable argument, and a value over a to-one path.
These functions return NULL only when an argument is NULL: `lower`, `upper`, `length`, `concat`, `trim`, `ltrim`, `rtrim`, `replace`, `substr`, `splitPart`, `strpos`, `cardinality`, `abs`, the text search functions and `ts_rank`.
Any other function or value is nullable.
The strict rule and the methods run on a function, an aggregate, a window function, a scalar subquery and a `case` the way they run on a column:
`func.max(Post.views).ne(3n)` throws in `having()`, and `func.lower(User.nick).ne("a").orNull()` keeps the rows where `nick` is NULL.
`func.coalesce(x, 0n).ne(3n)` and `func.count().ne(0n)` need nothing, and the methods throw `QueryError` on them.
A JSON path (`Reading.meta.get("k").ne(1n)`), `outer()` and `excluded` are checked by the strict rule as a column is.
Arithmetic (`x.add(1n)`) is not checked by the strict rule, but the methods work on it.
A value over a to-one path keeps the rows with no related row, as the path column does.
`func.lower(Comment.author.name).ne("x")` keeps the comments with no author.
`.orNull()` on a computed comparison tests each nullable operand: `func.lower(x).eq("a").orNull()` adds `lower(x) IS NULL`.
A path null rule on a column inside a function applies to the whole value: `func.lower(Comment.author.orNull().name).eq("x")` keeps the comments with no author.
A path null rule does not reach a column inside an aggregate or a subquery.
A path null rule reaches a condition that sits inside another expression: `func.coalesce(Post.author.orNull().nick.eq("n"), false)` applies the rule without a check, as in `func.case`.

**Relation paths.**
A to-one relation `ne` is `not(eq)` on the path and never throws: `Comment.author.ne(alice)` keeps the comments with no author.
The same flip applies to `not()`, `.not()`, `notIn` and a composite key.
`Comment.authorId.ne(1n)` is a column comparison and keeps the column rule, so it throws without `orNull()` or `andNotNull()`.
A NOT NULL column behind a to-one path is not a nullable value: `Comment.author.email.ne("x")` keeps the comments with no author.
A nullable column behind a to-one path takes the strict rule and the methods.
`Post.author.nick.ne("n").orNull()` keeps the posts with no author and the authors with no nick.
On a to-many path the methods apply to each related row inside the `EXISTS`.
`.orNull()` or `.andNotNull()` on the path itself (`Post.author.andNotNull()`) covers the missing related row and every nullable column behind it.
A method on one comparison wins over the method on the path.

The types check the following:

* A condition reads only the query's model: `Post.objects.filter(User.email.eq("x"))`
  is an error.
* Values must have the column's type. `null` is accepted only by nullable columns, and
  enum values must be members.
* A to-many column (`User.posts.views`) works in filters, where it becomes `EXISTS`, but
  not in `orderBy()` or as a plain `select()` column, because those would repeat rows.
  Aggregates over it are fine.

### Partial rows, OR of query sets, column paths

* `load(Comment.body, Comment.post.title)`: partial comments (`Pick` of `body`, with `pk` and the methods) whose `post` is joined and has only `title`; see "Loading related objects".
* `qs1.or(qs2)`: one query set with the filter `(filters of qs1) OR (filters of qs2)`. `qs2` sets nothing but filters, neither is sliced, and each side has at most one `filter()`/`exclude()` call. A relation set on the left gives a plain query set. A custom class takes its state from the left side.
* `load(User.posts.objects.orderBy("-views").at(0).label("best"))` stores the first related row, or `null`, in `user.best` (typed `Post | null`). Positions are per parent; `at(-1)` reverses the order. A label and a to-many relation are required. An unlabeled one-row query in `load()` throws `TypeError`, as does awaiting a relation query outside `load()`.
* `column(Bundle, "items.product.title")` is the column a dotted path of TypeScript names gives, for adapters that map request names to columns. An unknown name throws `TypeError`.

### Cursor pagination

```ts
const page = await Post.objects.orderBy("-createdAt").paginate({ first: 20 });
const next = await Post.objects.orderBy("-createdAt").paginate({ first: 20, after: page.nextCursor });
const back = await Post.objects.orderBy("-createdAt").paginate({ last: 20, before: page.previousCursor });
```

The rules are the same as Python's `paginate()` (see [`python-api.md`](python-api.md)).
A nullable order column needs `{ nulls }`: `Comment.authorId.desc({ nulls: "last" })`.
A cursor from Python works in TypeScript for the same schema and order, and the other way.
A `Date` holds milliseconds. A `DateTime` value read from the database keeps its microseconds in a hidden property, so its cursor and `filter(Post.createdAt.eq(row.createdAt))` find the exact row. `new Date(row.createdAt)` drops them, and so does a change of the `Date` (`setTime()`, `setUTCHours()`, ...).
`{ first, before: null }` and `{ last, after: null }` are accepted, as in Python.

### Relation filters

A to-many hop becomes a correlated `EXISTS`, with no duplicate rows.
`exclude()` is `NOT EXISTS`.

**One path is one related row.**
In one query, all the top-level `AND` conditions on one to-many path must hold for the same related row.
It does not matter whether they are in one `filter()` call or in several calls: `filter(a, b)` is `filter(a).filter(b)`.
Reuse of a path is not an error.
Conditions in a deeper path follow the same rule inside the shared `EXISTS`.

**`alias()` is another related row.**
`User.posts.alias()` is the same path, but it asks for a different related row.
Each alias is one `EXISTS`.
All the conditions that use one alias object share the row, in one call or across calls.
`alias()` tags only the last hop: `User.posts.comments.alias()` shares the post and asks for another comment.
Two aliases can match the same row.
You cannot use an alias in an aggregate, `orderBy()`, `load()` or `outer()`.
These throw `QueryError`.

```ts
// some post has views > 10, and some other post is published
User.objects.filter(User.posts.views.gt(10), User.posts.alias().published);
```

**`or` and `not` are barriers.**
A condition inside `or(...)` or `not(...)` never shares a row with the conditions outside it.
`filter(User.posts.views.gt(100)).exclude(User.posts.published.eq(true))` means: some post has more than 100 views, and no post is published.
The query-defaults filter never merges with your conditions.

**A reusable helper calls `alias()` itself.**
A helper that means "some post such that ..." must call `User.posts.alias()` and use the result in all its conditions.
Then it asks for its own post, and it does not narrow the posts of the other conditions in the query.
Two helpers that use `User.posts` directly share one post, so both narrow to the same post.
This is the accepted trade-off of the rule.

**Meaning change.**
Before this rule, two `filter()` calls on one to-many path were two independent `EXISTS`.
They are now one `EXISTS`.
A query such as `filter(User.posts.views.gt(10)).filter(User.posts.published)` can now return fewer rows.
No error tells you about the change.
To keep the old meaning, write `User.posts.alias()` in one of the conditions.

An `or()` in one call changed in the other direction.
`filter(User.posts.views.gt(10), or(User.posts.published, User.posts.title.eq("a")))` was one `EXISTS`.
The `or()` term is now a barrier, so it asks for its own post, and the query can return more rows.
To keep the old meaning, use the same `alias()` object in the conditions that must share a post.

A `belongsTo` relation compares with an instance of its target:
`Post.author.eq(alice)` is `Post.authorId.eq(alice.id)` (no join), `.ne(alice)` the
opposite, and `.eq(null)` is `IS NULL`. The types allow `eq` / `ne` only on to-one
relations and only with the target's row type. At runtime, other relation kinds, other
objects and an instance without a key throw `TypeError`. Other objects, including
objects without a prototype, get a message naming the expected target model.

### Loading related objects

`load(...)` takes columns, relation paths, relation query sets and labeled expressions, with the rules of Python's `load()` (see [`python-api.md`](python-api.md)); calls add up.
A relation query set can lock (`load(User.posts.objects.lock())`) or select (`load(User.posts.objects.select({ id: Post.id }).label("titles"))`, typed as `readonly Row[]` per parent), with the rules of Python's `load()`.

* `load(func.count(Post.comments).label("n"))` stores the expression in `post.n`, typed as its value (`bigint` for `count`); `load(Post.views.mul(2).label("doubleViews"))` works the same, and a window expression keeps one row per instance.
  A window expression on a bound set runs over the given objects only.
  `Expression.label(name)` takes an identifier that does not start with `_`.
  A label that names a field, relation or member of the model, or is used twice, throws `QueryError`, as does an aggregate that merges rows; an expression without a label throws `TypeError`.
* `join(cte, on, { outer })` on a query set or a bound set filters and annotates instances.
  A bound set keeps one row per object: a primary key that comes back twice throws `QueryError` that names the join.
  An `outer` join with no match gives `null`.

* `load(Comment.post.author, Comment.author)` follows to-one relations with
  LEFT JOINs. The row type gains the loaded objects: `c.post.author.name` is a `string`,
  and `c.author` is `User | null` because the key is nullable. Reading an unloaded
  relation is a type error, and at runtime it throws `NotLoaded`.
* A linked relation (`@relation(path: [...])`) has `kind` `"linkedOne"` or `"linkedMany"` in the relation meta, and the hop kind `"list"` (to-many) or `"opt"` (to-one) in the generated path types. It is read-only. See [Linked relations](../schema/schema.md#linked-relations).
* `load(User.posts.comments)` runs one extra `IN` query per relation level from the first to-many hop.
  To-many results are in `u.posts.cached`, and to-one results are on the attribute.
* Columns narrow the row type to the loaded fields: `load(Post.title)` gives `Omit<Post, ...>` with `title`, `pk` and the methods; a later `load(Post.views)` adds `views`, and `load()` without items gives whole rows again.
  `load(Post.author.name)` keeps whole posts and gives a partial `author`; `load(Post.author.name, Post.author)` gives a whole `author`. `load(User.posts.title)` gives partial posts in `u.posts.cached`.
  Reading an unloaded field is a type error, and past a cast it throws `NotLoaded`.
  `delete row.title` on a loaded field removes its value, and the field then reads `undefined` (as on a whole instance); it is not `NotLoaded`.
* `User.posts.objects` is the relation query set: `Post.objects` bound to `User.posts`.
  Use it inside `load()` (including instance loading and prefetching). Running it on its own, preparing it, writing through it, or using it in a projection, CTE or subquery raises `TypeError`; use `Post.objects` for standalone queries.
  A column or path through the relation combined with an unlabeled query set that filters, orders, slices or bypasses defaults raises `QueryError`: put the columns in the set's own `.load()`, or label the set to request a separate result. A plain set or one that only adds `.load()` can share the path.
  A bare path or plain set gives the normal selection united with the columns named beside it. A column beside a set with its own columns is added to that set's columns.
  `load(User.posts.objects.filter(...).orderBy(...).limit(2))` gives the related rows their own query (filtered, nested with `.load()`, or sliced per parent); they fill `u.posts.cached`.
  `.label("top")` puts them in a typed plain array attribute (`u.top: Post[]`) instead; `at(n).label("top")` stores one row or `null`.
  `Comment.post.objects.asPrefetch()` loads a to-one relation with an `IN` query instead of a join.
  A label that is a field, relation or member of the model throws `QueryError`; `label()` and `asPrefetch()` on a query set that is not a relation query set throw `TypeError`.

* `const loaded = await post.load(Post.body, Post.author, Post.comments)` fills the existing
  instance and returns it with a type that includes the requested fields and relations.
  It preserves loaded values; a trailing `{ reload: true }` refreshes requested values.
  `await post.load({ reload: true })` with no items reads all scalar fields, so a partial object becomes full.
  A reload does not clear a to-one cache, except a hasOne cache.
  `await post.load()` fills the scalar fields that are missing. Nested paths and filtered relation querysets
  work as on querysets, and collection values remain in `.cached`.
* [loading-instances.md](../guides/loading-instances.md) has the cache and the shared queries.
* `post.load()`, `post.update()` and `post.delete()` run through `post.qs()`: they apply no query default to the row itself, but a relation or aggregate they load keeps the defaults of its target.
* `await of([bundle]).load(...items)` loads relations onto instances you already have, with the items of `load()`.
  A bound load of relations only runs no query for the objects themselves: the keys come from the instances, and every relation loads with an `IN` query.
  A filter or a lock reads the keys first.
  Each of those queries gives a query event.
  The returned array has the loaded type; the variables you hold keep their type.
  See "Bound query sets".

#### Bound query sets

`of(objs)`, `Model.objects.of(objs)` and `post.qs()` give a bound query set: a query set filtered to the primary keys of objects you already hold.
Awaiting it reads those rows, fills the objects in place, and gives the matched objects in input order.
An object whose row is missing stays unchanged.
The objects are of one model and one database; `using(db)` names the database to read.

```ts
await of(posts).load(Post.author, Post.comments);       // relations only: no query for the posts
await Post.objects.of(posts).filter(Post.views.gte(10)); // a read of the rows, with a filter
await post.qs().lock();                                 // reload and lock, in a transaction
await post.qs().using("primary").load(Post.views);      // read the primary
await post.qs().update({ title: "New" });               // UPDATE ... RETURNING, fills `post`
await of(posts).updateMany([{ id: 1, views: 3 }, { id: 2, views: 5 }]); // one value per row, fills each post
await post.qs().delete();
```

* A bound set keeps the rule "at most one row per bound object": `filter()`, `exclude()`, `load()`, `lock()`, `using()`, `withoutDefaults()`, `withoutRelated()`, `update()`, `updateMany()`, `delete()`, `count()`, `exists()`, `sql()`, `inspect()` and `explain()` are allowed, and so are the extension members `hardDelete()` and `undelete()`.
  Ordering, slices, `first()`, `get()` and other shape-changing methods do not exist on it.
* `updateMany(rows)` takes a row for each object to change: its primary key and the fields to set, as `QuerySet.updateMany()`.
  A row whose key is not the key of a bound object throws `TypeError`.
* A bound set applies no query default of the model to its own rows, for every read and write: `of(objs)` and `post.qs()` see a soft-deleted post, and `update()` and `delete()` write it.
  `filter()` still narrows.
  A relation query set inside a bound `load()` keeps the defaults of its target model, also in an aggregate.
  `withoutDefaults()` stays allowed: on the bound set it changes only the targets.
  The same holds for `lock()`: `post.qs().lock()` locks a soft-deleted row.
  This is the same rule as for the shortcuts `post.load()`, `post.update()` and `post.delete()`.
* A plain `await post.qs()` with no `load()` reads the normal selection of the model, so a partial object gets those fields.
* A read of more than 500 keys runs in chunks of at most 500 keys, one statement for each chunk.
  The chunks are not one snapshot unless you hold a transaction: use `db.transaction()` when you need one.
  `sql()` and `inspect()` describe the first chunk.
* A bound write (`update()`, `delete()`) is one statement: above the parameter cap of the database (32,766 on SQLite, 65,535 on PostgreSQL) it raises `QueryError` before it runs, so split a very large set. An update that assigns a key field of 2 or more distinct objects raises `TypeError` before it runs: the rows cannot be matched back to the objects. One object may change its key.
* `await post.load({ reload: true })` does not reload a label such as `func.count(Post.comments).label("n")`: the instance does not know the label's expression.
* The version enters writes only: reads and `lock()` refresh a stale object.
  A bound write (`update()`, `delete()`, `undelete()`, `hardDelete()`) on a model with locking matches the loaded version of each object.
  The write throws `VersionConflict` when a row has another version.
  A write of several objects runs in a transaction (a savepoint inside one transaction).
  A conflict rolls the transaction back, changes no row and restores the objects.
  An object that a filter hides, or whose row is gone from the table, is not a conflict.
  A soft delete by another writer changes the version, so it is a conflict.
  The host `IN` list binds the key of each object.
  The pair filter binds the key and the version again: three parameters for each object.
  An update of one field binds `3 × objects + 2` parameters, so it takes up to 10,921 objects on SQLite and 21,844 on PostgreSQL.
* `post.delete()` always reads `RETURNING`.

`refresh()` is removed from instances. Migrate as follows:

| Before | After |
| --- | --- |
| `await post.refresh()` | `await post.load({ reload: true })` |
| `await post.refresh(Post.views)` | `await post.load(Post.views, { reload: true })` |
| `await post.refresh({ lock: true })` | `await post.qs().lock()` |
| `await job.refresh({ lock: true, skipLocked: true })` gives `false` | `await job.qs().lock({ skipLocked: true })` gives `[]` |
| `await prefetch(posts, Post.author)` | `await of(posts).load(Post.author)` |
| `await qs.offset(i).first()` | `await qs.at(i)`, or `qs.at(param("i"))` in a prepared query |

`refresh()` threw `DoesNotExist` for a row that is not found; `qs().lock()` and the other bound reads give `[]`.

`prefetch()` is removed.

Related sets: `await user.posts`, `.filter()`, `.count()`, and `.insert({...})`, where the
key is filled in. Many-to-many sets also have `post.tags.add(tag, ...)`, `.remove()`,
`.clear()` and `.set([...])`. An options object as the last argument of `add()` (or
the second argument of `set()`) gives other fields of the new join rows:
`post.tags.add(tag, { throughDefaults: { position: 1 } })`. Existing links keep their
values; an unknown field or option throws. `set()` runs in one transaction: when it
fails, the old links stay.

### Prepared queries

`param("name")` is a placeholder. A query set with placeholders can't run directly (it
is a type error). `.prepare()` plans it once, and each call passes the values, which are
typed from the columns they meet:

```ts
const q = Post.objects.filter(Post.authorId.eq(param("author"))).limit(param("n")).prepare();
await q.all({ author: 1n, n: 10 }); // { author: bigint | number; n: number | bigint }
```

A prepared query also has `.get(values)`, `.first(values)`, `.count(values)`,
`.exists(values)`, `.sql(values)` and `.inspect(values)`. The engine keeps the planned
statement, and every one of these uses it.

* `Post.id.in(param("ids"))` and `notIn(param("ids"))` take an array of any length
  (`= ANY($1)` on PostgreSQL, `json_each` on SQLite). `null` elements and `[]` are allowed.
* `param("x", "float")` declares the value type by its engine type name (`"int"`,
  `"big_int[]"`); a `case()` made only of params needs it.
* A shape that can't become a slot throws at `prepare()`.
* Scope values come from `{ scope: { shop } }` in the values object, which wins over
  `withScope()`. `scope` is not a valid `param()` name.

#### Prepared writes

`.prepare()` works on `insert`, `insertMany`, `update`, `updateMany`, `delete` and an
upsert. The call is `.run(values)`:

```ts
const add = Author.objects.insert({ name: param("n") }).prepare();
await add.run({ n: "Ada" });                                    // the new instance

const rename = Author.objects.filter(Author.id.eq(param("id"))).update({ name: param("n") }).prepare();
await rename.run({ id: 1n, n: "Grace" });                       // the row count

const addMany = Post.objects.insertMany(param("rows", { fields: [Post.authorId, Post.title] })).returning().prepare();
await addMany.run({ rows: [{ authorId: 1n, title: "a" }] });    // the row type comes from the fields

const edit = Post.objects.updateMany(param("rows", { fields: [Post.id, Post.title] })).prepare();
```

`null` in a set or insert value writes `NULL` and in a filter throws. A row with a missing
or an extra key throws before any SQL. `returning(cols)` is fixed when you prepare;
without it a call gives the row count, and `insert` gives the instance. Scope, hooks and
the write guard run on each call. The batch form is the same as in Python: on PostgreSQL,
32 rows or more bind one array for each column; a filter or scope slot in the statement,
an array column, a `write_sql` field, an enum or a row that omits a field keeps `VALUES`.
`.sql(values)` is not available on a prepared `insertMany` or `updateMany`, and their
`.inspect(values)` is the plan of the same unprepared write (the first chunk). In 0.x,
`prepare()` throws for a hook that gives a value at plan time, for a single `insert` or `update` on a
model with change-set hooks, and for a multi-table `update` or `delete`. `RelatedSet.insertMany(param(...))` throws
`TypeError`; the class is exported as `PreparedWriteStatement`.

## Nested types

A `type` block declares a value with named subfields.
A model field of that type uses columns (the default: one column per leaf, named `<field>_<subfield>`) or one JSON value (`@storage(json)`).
Both storages read and write the same way.
`examples/nested/schema.prisma` has both.
The generated module exports the value classes (`Address`, `Geo`) beside the models.
It also exports the types `Address` (the value), `AddressInput` (what `insert()` and the constructor take) and `AddressPatch`.

```ts
const address = new Address({ city: "Oslo", big: 1n, opened: new Date(), geo: new Geo({ lat: 1.5 }) }); // immutable, address.equals(other)
await Shop.objects.insert({ id: 1, address, snapshot: { city: "Rome", big: 2, opened: new Date() } });  // an object is checked like the class
await Shop.objects.filter(Shop.address.geo.lat.gt(1)).orderBy(Shop.address.city);
await Shop.objects.filter(Shop.address.isNull());                // Shop.address.eq(address) compares whole values
await Shop.objects.select({ city: Shop.address.city, whole: Shop.address });
await Shop.objects.filter(...).update({ address: { city: "Bergen", geo: { lng: 4 } } });  // patch: only these subfields
await Shop.objects.filter(...).update({ address });              // replace: the whole value
await Shop.objects.filter(...).update({ address: null });
```

* A value class applies the defaults of its subfields.
  A replace therefore resets an omitted subfield.
  `insert()` checks an object against the type.
  A missing, unknown or mistyped subfield raises `TypeError`.
* A patch (an object in `update()`) changes only the named subfields, at any depth.
  A patch needs at least one subfield.
  A patch cannot set a non-nullable subfield to `null`, and it cannot name a list subfield.
  To fill a null field, replace it with a whole value.
  A partial patch on a null field keeps both behaviours.
  On `json` storage it writes a partial object, and each read of that row raises `DecodeError`.
  On `columns` storage the write raises `IntegrityError`, and the field stays null.
* `updateMany()` only replaces.
  An object for a nested field raises `TypeError`: pass a value class, or use `update()` to patch.
  `getOrInsert()` refuses a nested field as a lookup key.
* The leaf columns of a `columns` field are not public.
  Rows, `toJSON()`, the types, `insert()` and `update()` know `address`, never `addressCity`.
  `load()` of a subfield loads the whole value.
* A subfield compares as its scalar type (a `DateTime` subfield as a timestamp).
  An omitted subfield in a whole-value comparison equals `null`.
  `ne()` on a whole field is three-valued: a null field matches neither `eq()` nor `ne()`.
  A `param()` in a whole-field comparison is an error, and so is `orderBy()` of a whole field.
  A null middle level reads as null in every subfield below it.
* Reach a subfield whose name `Expression` already uses (`text`, `eq`, ...) with `Shop.address.child("text")`.
* The engine checks a JSON value when it reads the value.
  A `BigInt` subfield goes in JSON as text, a `Decimal` as text, and a `DateTime` as UTC text.
  A JSON number above `2 ** 53` from the database raises `DecodeError`, because the native layer reads JSON numbers as `f64`.
  The engine accepts 1 to 6 fraction digits of a `DateTime` back, and the read value has millisecond precision.
  A stored value that does not fit the type raises `DecodeError` with `model`, `field` and `path` (`Shop.snapshot.geo.lat: expected a number, got "x"`).
* In a `columns` field a nullable level has a database `CHECK` and no column `DEFAULT` below it.
  The engine applies the default when it sets the group.

## Columns and aggregates: `select()`

`select({ alias: expr | Model })` gives object rows typed per key. `func` has `count sum
avg min max coalesce lower upper length abs now cardinality unnest concat trim ltrim rtrim
replace substr splitPart strpos random` plus the window functions. `func.concat(a, " ", b)` reads a `null`
part as an empty string; `a.concat(b)` (`a || b`) is `null` when either side is `null`.
`func.count(col, { distinct: true })` and `func.sum(col, { distinct: true })` count or add distinct values.
`Profile.links.element(1)` is SQL's 1-based element access (`null` out of range), and
`func.unnest(...)` is valid only as a `select()` column; SQLite has no array columns.
`func.case([cond, value], ..., { default })` is `CASE WHEN ... END`: the value of the
first true condition, else `default` (`null` without one). It works in `select()`,
`filter()`, `orderBy()` and `update()`, for example
`func.sum(func.case([Post.published, 1], { default: 0 }))` for a conditional count.
Plain values take the type of the other side of a comparison only when the `CASE` is on the
right of it, else the type of the first branch that is not a plain value.
Aggregates take `{ filter: cond }` (`FILTER (WHERE cond)`), for example
`func.count({ filter: Post.published })` or
`func.count(User.posts, { filter: User.posts.published })`. Over a relation the filter follows
Django's rule: a condition on the aggregate's own relation is inside the subquery (`FILTER`);
a condition that reads only to-one hops (`User.profile.role.eq(x)`) is an `EXISTS` at the
outer level and keeps all posts of a matching user; a condition that reads no column of the
relation filters the parent row.
`func.arrayAgg(expr, { orderBy, distinct, filter })` is `ARRAY_AGG`: an array with the `null`
values kept, `null` (not `[]`) over no rows; `orderBy` fixes the element order (with `distinct`
it must use the same expression). The columns of `orderBy` must be on the relation path of
the argument; a key that is constant there, a window function, or an aggregate on that path
throws `QueryError`. It works over a relation, takes no array column, is not a
window function, and is PostgreSQL only. Other aggregates take no `orderBy`.
In a `select()` without `groupBy()`, `having()`, `distinct()`, `lock()`, a limit or an offset,
and with no window function, local aggregate or CTE, two or
more aggregates over the same relation path share one `LEFT JOIN LATERAL` subquery (same results: `0n` empty counts,
`null` empty sums, per-aggregate `filter` and `distinct`); SQLite keeps scalar subqueries.
An aggregate whose `filter` reads only the parent's own columns also stays a scalar subquery.
Queries with a limit or offset also keep scalar subqueries, so an unindexed parent sort
can run before computing the selected aggregates.
An aggregate whose arguments, `orderBy` keys and `filter` follow to-one hops only
(`func.sum(Post.author.id)`) reads a `LEFT JOIN` of the query instead of a subquery: one value per group,
not one per row, and a `NULL` foreign key keeps its row. This holds at the query root of a read, not in an `update()`.
The `filter` stays an `EXISTS`.
A nested scope (a subquery) keeps the scalar subquery.
Like the same aggregate over a local column, `select({ t: Post.title, s: func.sum(Post.author.id) })`
without `groupBy` and `orderBy(func.max(Post.author.name))` give Postgres error 42803;
write a per-row value without the aggregate.
JSON columns: `Doc.meta.get("author", "name").eq("Ann")` (`meta -> 'author' -> 'name'`,
compared as JSON; `.eq(null)` is `IS NULL`; `> 3` also matches `true`, `{}` and `[1]`),
`.asText()` for the last step as text (`->>`, no step can follow),
a string key is an escaped `E'...'` literal in the SQL (NUL is a `QueryError`), so the same path in `groupBy`, `select`, `having` and `orderBy` has equal text,
`Doc.meta.jsonContains({ kind: "post" })` (`@>`), `.jsonContainedBy(...)` (`<@`),
`.hasKey("tags")` (`?`), `.hasKeys(["a", "b"])` (every key) and `.hasAnyKeys(["a", "b"])` (at least one key), and `update({ meta: Doc.meta.jsonMerge({ seen: true }) })` (`||`: a
scalar merged with an object or array makes an array; `NULL` stays `NULL`).
A GIN index serves containment and `hasKey` on the column, not on a path.
`hasKeys` and `hasAnyKeys` take an array of strings (a plain string is a `TypeError`); both are an `AND` or an `OR` of `hasKey` tests, and an empty array is true for `hasKeys` and false for `hasAnyKeys`.
On SQLite, `hasKey`, `hasKeys`, `hasAnyKeys`, `jsonContains` and `jsonContainedBy` work on a `Json` column and give the PostgreSQL result:
`hasKey` follows `?` (an object matches a key; an array or a string matches an equal string element; a `NULL` column gives `NULL`),
and `jsonContains` follows `@>` exactly, also for nested values, through the function `monorm_json_contains` that MonOrm registers on each connection.
A number matches by value, but an integer beyond 2^53 compares as a float with a float. `jsonContains`,
`jsonContainedBy` and `matches` take a `param()`.
Keys are strings, indexes 0-based integers (a `String[]` column indexes from 1).
A path (also as the left side of `jsonContains` or `hasKey`) and `jsonMerge` are PostgreSQL only: a `QueryError` on SQLite.
Full-text search (PostgreSQL only): `func.toTsvector("english", Post.body).matches("running dogs")`
(`@@`, a plain string is `plainto_tsquery` with the vector's configuration),
`func.toTsquery`, `func.plaintoTsquery`, `func.websearchToTsquery` and `func.tsRank(vector, query)`
(`tsRank` takes no plain string; a vector that is not `toTsvector(config, ...)` uses the server
default configuration). The configuration is written into the SQL as `'english'::regconfig`,
so a GIN index on the same expression is used (a bound document is not covered): `@@index([sql("to_tsvector('english', body)")], type: Gin)`.
The result types follow the SQL: `count` is a `bigint`, `sum(Int)` is `number | null`,
`sum(Decimal)` is `Decimal | null`, and `avg` is `number | null`. A column read through a
nullable relation becomes nullable.

Other `Select` methods:

* `.filter(...)`, `.exclude(...)`, `.groupBy(...)`, `.having(...)`, `.orderBy(...)`,
  `.limit(n)`, `.offset(n)`, `.slice(start, end)`, `.using(db)` and `.cte(name)`.
* `.distinct()`, and `.distinct(Post.authorId)` for `DISTINCT ON` (Postgres).
* `await sel` (cached, like a query set) and the terminals `.all()`, `.first()`, `.get()`,
  `.scalar()` and `.scalars()`.
  `get(...conditions)` returns the single row or `null`, throwing
  `MultipleObjectsReturned` for multiple matches; `first()` returns the first row or `null`.
  `.require()` rejects queries returning no rows with `DoesNotExist`, including
  `.all()`, `.get()`, `.first()`, awaiting the selection, `.scalar()` and `.scalars()`.
  NULL column values are valid results, so a required scalar can still return `null`.
  `scalar()` and `scalars()` type-check only for one column.
* `await sel.count()`: `SELECT count(*) FROM (<select>)`, so groups, `having()`, `distinct()` and
  slices decide the rows counted. `await sel.exists()` is `SELECT EXISTS (<select>)`.
* `sel.prepare()`: a `PreparedSelect` with `.all(values)`, `.first(values)`, `.get(values)`,
  `.scalar(values)`, `.scalars(values)`, `.count(values)`, `.exists(values)` and `.require()`.
  `sel.first().prepare()` and the other one-row queries work too (`.run(values)`).
* `await sel.explain()`, `sel.join(cte, on, { outer })` and `sel.from(cte)`. The columns of a CTE
  (`cte.c.n`) work in `groupBy()`, `having()` and `orderBy()`; to select them, call `join()` on the
  query set before `select()`.
* `first()`, `get()`, `last()` and `at(n)` are lazy one-row queries that run again on each await (`at(-1)` is `last()`).
  `last()` and `at(n)` need `orderBy()` on a grouped or distinct select (else `TypeError`).
* `paginate()`, `batches()` and `iterate()`: the order must be unique. The `groupBy()` columns (or the
  `distinct(on)` columns) are added to the key; otherwise the primary key is. Every key column must be a
  column of the model itself and in the select list. `distinct()` without columns, and aggregate order
  terms, are rejected; `paginate({ last })` over a `distinct(on)` with more order terms is rejected.
* There is no `lock()`: to lock rows, use `QuerySet.lock()` with `load()`.

### Set operations: `union()` and `unionAll()`

`select({...}).union(other)` and `.unionAll(other)` give the rows of two `select()` queries
in one SQL statement. `union()` removes duplicate rows; `unionAll()` keeps them.
The result is a `CompoundSelect<Row>`, not a `Select`.

```ts
const authors = User.objects.select({ id: User.id, label: User.name });
const tags = Tag.objects.select({ id: Tag.id, label: Tag.name });
const rows = await authors.union(tags).orderBy("label", "-id").slice(0, 20);   // { id: bigint; label: string }[]
await authors.unionAll(tags).count();
await User.objects.select({ id: User.id }).union(Comment.objects.select({ id: Comment.authorId })).scalars();  // (bigint | null)[]
```

* Both sides select the same keys in the same order, with the same types. The only
  difference allowed is nullability: `bigint` and `bigint | null` give `bigint | null`.
  `String` and `Text` columns count as one type. Different key sets or value types are a
  type error; a different order or type is a `QueryError` that names the branches.
* Each side keeps its own filters, `orderBy()`, slice and defaults. A side that has a slice
  is cut before the set operation. A side with `orderBy()` and no slice does not
  order the result: only the final `orderBy()` does.
* The final `orderBy()` takes output names only: `"id"`, or `"-id"` for descending.
  It replaces the earlier final order. `limit()`, `offset()` and `slice()` apply to the whole
  result and can be set once. A negative slice is a `RangeError`.
* `union()` and `unionAll()` chain: `a.unionAll(b).union(c)` groups left to right, and
  `a.unionAll(b.union(c))` groups the right side.
* A `CompoundSelect` has `all()`, `require()`, `first()`, `get()` (no condition; multiple
  rows throw `MultipleObjectsReturned`), `count()`, `exists()`, `scalar()` and
  `scalars()` (one column only), `sql()`, `inspect()` and `explain()`. It can be awaited and
  iterated with `for await`. It has no `filter()`, `select()`, `groupBy()`, `lock()`,
  `last()` or `at()`: set the final order and slice instead.
* A `CompoundSelect` is lazy and immutable. Awaiting it caches the rows; `all()` gives a fresh lazy copy.
  `require()` applies to the final result only. A side that is already `require()`d is
  rejected.
* A side cannot have a CTE, an unbound `param()` or `outer()`, a model in the select list,
  a nested, array, JSON or custom-converted column, a write or a lock.
* Both sides use the same database. Mixed `using(...)` choices throw `QueryError`.
  In a transaction, the statement runs on the transaction connection.

## Subqueries

* `exists(qs)`.
* `qs.select({ t: Post.title }).limit(1).asScalar()` for a scalar value.
* `col.in(select)` for a one-column select.
* `outer(User.id)` refers to the nearest enclosing `User` query. It can sit two or more
  levels down. `outer(Post.author.name)` reads a related row through to-one relations;
  a to-many hop is a type error and a `QueryError`.

A query set that holds an `outer()` reference can't run on its own. Trying to is a type
error, and also a `QueryError` at runtime.

## Window functions

`func.rowNumber().over({ partitionBy, orderBy, rows })`, and the other window functions:
`rank denseRank percentRank cumeDist ntile lag lead firstValue lastValue nthValue`.
Aggregates also take `.over(...)`. `window({...})` defines a named window that queries
can share. A window function that has no `.over()` is a type error.

## CTEs: `WITH`

```ts
const totals = Post.objects.select({ authorId: Post.authorId, n: func.count() }).groupBy(Post.authorId).cte("totals");
await User.objects.join(totals, totals.c.authorId.eq(User.id)).select({ name: User.name, n: totals.c.n });

const ranked = Post.objects.select({ post: Post, rank: func.rowNumber().over({ orderBy: Post.views }) }).cte("ranked");
await Post.objects.from(ranked).filter(ranked.c.rank.lte(3));

const chain = User.objects.filter(User.id.eq(1)).cte("chain", { recursive: (c) => User.objects.filter(User.id.eq(c.c.id.add(1))) });
```

`cte(name, { recursive, distinct, materialized })`: `distinct` makes a recursive CTE a
`UNION` instead of `UNION ALL`, and `materialized` sets `MATERIALIZED` / `NOT MATERIALIZED`.
`cte.c.<column>` is typed. Using a CTE column in a query that doesn't read the CTE is a
type error. `from()` accepts only a CTE that has the model's columns.

## Writes

`insert()` and `insertMany()` give a statement that runs when it is awaited, once, in
the async context where it is first awaited (its transaction, `allowWrites` and `scope`).
A write runs in the transaction where it is awaited.
Query-set `update`, `updateMany`, `delete`, `hardDelete` and `undelete` return inspectable statements. They execute once when first awaited (or when `then`, `catch` or `finally` is called), as inserts do. Instance writes still return a `Promise`.

* `insert(row)` gives the stored row, with the default selection (see below). A field left out gets its `@client_default`
  (filled natively, as in Python), else the database default; an explicit value, also
  `null`, wins.
* `insertMany(rows)` and every `.onConflict(...)` give the number of rows inserted or
  updated (no `RETURNING` in the SQL); `.returning()` gives the rows. One row with
  `{ update: true }` gives the row; with `{ update: false }` (or a `boolean` that is not
  a literal) the row or `null`. Many rows give an array in input order, without the
  rows that `{ update: false }` skipped.

  ```ts
  const n = await Post.objects.insertMany(rows);
  const keys = await Post.objects.insertMany(rows).returning(Post.id);
  const posts = await Post.objects.insertMany(rows).returning();
  const bob = await User.objects.insert(row).onConflict(User.email, { update: true }).returning();
  const maybe = await User.objects.insert(row).onConflict(User.email, { update: false }).returning(); // null if it existed
  const rows = await Post.objects.insertMany(rs).returning(Post.id);
  await of(rows).load(Post.author);
  await Post.objects.insertMany(rows).onConflict(Post.slug, {
    update: true,
    updateFields: [Post.title],
    updateValues: { views: Post.views.add(excluded(Post.views)) },
  });
  ```
* `onConflict(columns, { update, updateFields, updateValues, index })`: `columns` are
  the column(s) of one unique constraint. `update` is required. `update: false` keeps
  the existing row (`DO NOTHING`). `update: true` updates it: `updateFields` copy the
  proposed values, `updateValues` set plain values or expressions (keys are field
  names). Both together update the union; a field in both throws. The fields you don't
  name keep their values. With neither option, every field given to the insert except
  the conflict columns is overwritten. An empty `updateFields` or `updateValues`, and
  either one with `update: false`, throw `TypeError`.
* `onConflict(columns, { index: Model.indexes.name, update })` names a unique index of the
  model on exactly these columns: `{ index: Task.indexes.task_one_open, update: false }`.
  `index` also takes an array (Postgres only; SQLite takes one index).
  `Model.indexes.<name>` has one entry per `@@index([...], unique: true)` of the schema,
  named by its `map:` name, or else `<table>_<columns>_idx`. The predicate comes from the
  schema only: `ON CONFLICT (...) WHERE <predicate>`, written as in the schema, never from
  a call value. An array gives `WHERE (a) AND (b)`. A name that is not a unique index of
  the model on exactly the conflict columns rejects with `QueryError` before the
  database. A reference to another model's index throws `TypeError`. `index` supplies a
  predicate; it is not an exclusive selector: the conflict still fires for every unique
  index that the target covers. Without `index`, the one unique index on exactly these
  plain columns (no expression, no sort) gives the predicate, so `insert`, `insertMany`
  and `getOrInsert` use it. If any matching index has no predicate, no predicate
  is sent. When two or more matching indexes are all partial, the call rejects with
  `QueryError` and lists the candidates: pass `index`. `index` can name only an index
  that the schema declares. To name an index that you made by hand in the database,
  declare it in the schema first. The next migration then emits `CREATE UNIQUE INDEX`
  without `IF NOT EXISTS`, so drop the old index first. `monorm pull` writes such an index
  into the schema as `where: raw(...)`.
* `insertMany(rows, { copy: true })` loads the rows with Postgres `COPY` (binary) and
  gives the row count. A duplicate key stops the whole load. A field must be set in
  every row or in none. Values fit the column's type (`Int` on a `smallint` column).
  `onConflict`, `batchSize` and SQLite are rejected. COPY fails when row-level
  security applies to the role (a non-owner without `BYPASSRLS`, or the owner with
  `FORCE ROW LEVEL SECURITY`); use `insertMany(rows)` without `copy: true` there.
* `getOrInsert(lookup, { defaults })` gives `[row, created]`: the row that matches
  `lookup`, or a new row of `lookup` and `defaults`. The insert is
  `ON CONFLICT (lookup) DO NOTHING`, so concurrent calls give one row. The reads go
  to the primary and see the query set's filters, but not its limit and offset; when
  the filters hide the row that has the key, `QueryError` says so. On a related set
  the link field is part of the lookup. The lookup fields must be the fields of one
  unique constraint or index; a `null` lookup value throws. With a partial unique
  index, the lookup must be unique among the rows the query set sees: the reads do
  not carry the index predicate, so a row outside the index can come back
  (`created` false), or `MultipleObjectsReturned` throws.
* `insertMany` splits the rows so that no statement has more parameters than the
  database accepts (65,535 on Postgres, 32,766 on SQLite). `{ batchSize: n }` sets a
  lower number of rows for each statement. All the statements run in one transaction.
  An upsert sees one batch at a time: two rows with the same conflict key throw in one
  statement, but in two batches the second one updates the row of the first.
* `qs.update({...})` gives a count; `qs.update({...}).returning()` gives the rows.
* `qs.delete()` gives a count; `qs.delete().returning()` gives the deleted rows.
* `update()` and `delete()` on a query set with no caller filter throw `UnfilteredWriteError`, before any SQL and on `.inspect()`.
  `hardDelete()` is guarded too.
  `filter()`, `exclude()` and a related set (`author.posts`) count as a filter; query defaults, soft-delete, the scope and a filter that is always true (`and()`) do not.
  `Post.objects.all().update({...})` and `.all().delete()` mark "every row" and pass, on every kind of query set.
  `connect(url, { allowUnfilteredWrites: true })` turns the guard off for that database.
  Instance writes, `insert()`, `updateMany()` and raw SQL are not guarded.
What a write returns:

| Call | No `.returning()` | `.returning()` | `.returning(cols)` |
| --- | --- | --- | --- |
| `insert(row)` | the row, default selection | the row, default selection | the row with `cols` |
| `insertMany(rows)` | the count | the rows, in input order | the rows with `cols` |
| `insert(row).onConflict(...)` | the count | the row (`null` if skipped) | the row with `cols` |
| `update(values)`, `delete()` | the count | the rows, default selection | the rows with `cols` |
| `updateMany(rows)` | the count | the rows, default selection | the rows with `cols` |
| `insertMany(rows, { copy: true })` | the count | not available | not available |

The default selection is the read default of the model, minus what `withoutDefaults(...)` bypasses.
A field that a default hides is `NotLoaded` after a write, also when the caller supplied it.
`withoutDefaults()` on a write restores it. `cols` always bring the primary key (every key field of a composite key).

* `.returning(...columns)` on every write (`insert`, `insertMany`, `update`, `updateMany`, `delete`) picks the returned fields.
  The row has those columns, the primary key and the helper fields; any other field is `NotLoaded`.
  A relation, a labeled set or a path in `returning()` throws `TypeError`: load it afterwards with `of(rows).load(...)`.
  `load()` on a write throws `TypeError` too. `{ returning: true }` is removed.
* `updateMany(rows, { batchSize })` does a bulk update by primary key with
  `UPDATE ... FROM (VALUES ...)`, falling back to `CASE`. All its batches run in one
  transaction.
  A row value may be an expression over the model's own columns (`{ id: 1, views: Post.views.add(1) }`),
  and `updateMany(rows, { updateValues: { views: Post.views.add(excluded(Post.views)) } })` sets a fixed expression map
  (`excluded(F)` reads the `VALUES` column, so `F` must be in the rows).
  A prepared `updateMany(param("rows", { fields }), { updateValues })` keeps plain rows, and an expression row at call time throws.
  The key that matches the rows, a generated field, and a field that a hook assigns refuse an expression, and `updateValues` cannot set the key.
  A duplicate key throws before any SQL runs.
* `update()` takes `join(cte, on, { outer })`: `UPDATE ... FROM <cte> WHERE <on>`.
  The `SET` values and the filters may read `cte.c.<name>` or a to-one path.
  An inner join counts as a filter for the unfiltered-write guard, an outer join does not.
  A to-many path outside an aggregate, `from()` with `update()` or `delete()`, and a join on a multi-table model throw `QueryError`.
  When several rows of a joined source match one target row, the database picks one and the result is not predictable: give a CTE with one row per key (`groupBy`).
* On an instance: `post.update({...})` (refreshed from `RETURNING`) and `post.delete()`.
  To reload an instance, use `post.load({ reload: true })`.
* A model with a composite primary key (`@@id([shop, id])`) has an object `pk` keyed by field name, `{ shop: 1, id: 7 }`.
  Writes, `load({ reload: true })`, `updateMany()`, `batches()` and `paginate()` use the whole key.
* The column-role extensions change these writes (`schema-extensions.md`).
  Each update sets the `@@timestamps.updated_at` and `@@locking.version` fields.
  On a `@@soft_delete.deleted_at` model, `delete()` soft-deletes, and `hardDelete()`, `undelete()`, `allWithDeleted()` and `deletedOnly()` exist (from the soft-delete extension's generated code).
  The function `await sweepOwned({ repair, models })` (from `monorm/extensions/soft-delete`) lists the live rows of an owned model that every owner has left, as `{ [model name]: key[] }` (`{}` when clean).
  `repair: true` stamps them with the current time, in one transaction, one pass for each level of a chain.
  It rejects with `Error` and rolls back all passes when it needs more than the number of owning relations plus one.
  On PostgreSQL it needs a superuser or a role of `bypass_roles` (it rejects with `Error`) and takes no lock.
  Plain reads hide deleted rows (the `"deleted"` default); those methods bypass only that default.
  On a query set, `withoutDefaults("deleted")` bypasses only it: a bare `withoutDefaults()` drops all defaults, a tenant filter too.
  An instance `hardDelete()` bypasses only `"deleted"` too; it deletes the row it holds, and no scope check applies to it.
  A to-one reference to the model is `opt` (`T | null`).
  A stale versioned instance write throws `VersionConflict`.
* `Composed.objects.attach(parentId, values)` adds a composed child to an existing parent, and `attachMany([[parentId, values], ...])` adds the children of many parents with one `INSERT` for each level
  ([`model-composition.md`](../extensions/model-composition.md)).

Values in `update()` can be expressions over the same model (`Post.views.add(1)`).
`excluded(col)` reads the proposed row in an upsert. A related row can stand in for its
key (`{ author: alice }`); passing both the row and the key is a type error.

### Connections

```ts
const db = await connect("postgres://user:pw@host/db", { maxConnections: 10 }); // also sqlite:///path, sqlite://:memory:
const other = await connect(url, { default: false, registry });  // not the default database
getDatabase();               // the default database; throws NotConnected before connect()
await db.execute("VACUUM");  // raw SQL, gives the row count; no ORM checks apply
await db.createTables(); await db.dropTables();
await db.close();
```

`disable: ["ilike", ...]` switches dialect capabilities off for tests, as Python's `_disable`.

#### Behind a transaction pooler (PgBouncer)

Add `pgbouncer=true` to a PostgreSQL URL (`postgres://user:pw@host:6432/db?pgbouncer=true`).
The default is off. Only `true` and `false` are valid. A `sqlite:` URL refuses the flag.

* Without the flag, the engine keeps named prepared statements on each connection.
  PgBouncer in transaction mode can give the connection to another server in the next transaction.
  Then a statement fails with `26000` (`prepared statement "sN" does not exist`) or `42P05`.
* With the flag, every query, write, raw read and `prepare()` call runs as an unnamed statement.
  The engine keeps no statement cache, so a call costs one more parse on the server.
* PgBouncer 1.20 or later is the supported minimum.
  The connect probe reads `SHOW TimeZone`. A value other than `UTC` is a connect error that names `ignore_startup_parameters`.
* From PgBouncer 1.24, `max_prepared_statements` is 200 by default.
  There the flag is not needed, and you keep the statement cache.
* PgBouncer 1.21 or later can track named statements when `max_prepared_statements` is more than 0.
  There, drop the flag: the `DEALLOCATE ALL` of the type lookup can make that tracking wrong on 1.21.
* The flag covers any transaction pooler, not only PgBouncer.
  The `SHOW TimeZone` probe and the `DEALLOCATE ALL` step assume the PgBouncer behaviour.
* A client without the flag leaves named statements on the pooler servers.
  A connection with the flag can then fail one time with `42P05` while it reads the types.
  Use the flag in every client of the same pooler, or restart the pooler.
* List every enum and composite type in the schema.
  The engine looks them up once for each pool connection, then sends `DEALLOCATE ALL`.
  A type that the schema does not list fails with an error that names the lost statement (`sN`).
  The pool then discards that connection.
  A write that returns such a type can have run before the error: check before you repeat it.
  After a migration that adds a type, restart the app: the type list is read when the pool connects.
* `options` in the URL can hold only parameters that PgBouncer tracks (it refuses `-c statement_timeout=…` unless `ignore_startup_parameters` lists it).
  The engine adds `-c TimeZone=UTC` itself.
* `db.lock(..., { session: true })` and a no-transaction migration need a session lock, so both fail with an error before any SQL.
  Transaction locks, `set_config(..., true)` and `SET LOCAL` still work.
* A raw `SET` in your own SQL is not detected, and it is not safe behind a pooler.
  Use `SET LOCAL` inside a transaction.
* Run `monorm migrate` with a direct URL: set `MONORM_DATABASE_URL`.

### Transactions

`db.transaction(async () => {...})` commits when the callback resolves, and rolls back
when it throws. The current transaction follows the async call chain through
`AsyncLocalStorage`, so queries inside it need no handle. Nested calls are savepoints.
A transaction that is never finished is rolled back when it is garbage-collected.

Nested transactions must run in stack order on their shared connection. Overlapping
siblings (for example, `Promise.all`), or statements on an enclosing
transaction while a child savepoint is open, raise `QueryError`. Run siblings one after
the other or give each task its own outer transaction. Ordinary nesting remains allowed.

`await db.onCommit(fn)` calls `fn()` after the outermost transaction on `db` commits, and awaits a promise result.
A rollback drops the callback. A rolled-back savepoint drops only the callbacks registered inside it.
Outside a transaction, `fn()` runs at once.
Callbacks run in registration order, outside the transaction.
An error in a callback rejects the `transaction()` promise, and the later callbacks do not run; the transaction is already committed.
Transactions and callbacks are kept for each database: a callback on `a` inside a transaction on `b` inside a transaction on `a` waits for `a`'s commit.
A call that the transaction started and that calls `onCommit` after the transaction ended throws `TransactionRequired`.

#### Isolation and timeout

```ts
await db.transaction(async () => { ... }, { isolation: "serializable", timeout: 5 });
```

`isolation` is `"read_committed"`, `"repeatable_read"` or `"serializable"`.
Omit it to use the database default.
Postgres starts the transaction with `BEGIN ISOLATION LEVEL ...`, before the transaction settings.
SQLite accepts each level and runs every transaction as serializable (`BEGIN IMMEDIATE`).
The ORM does not retry a serialization failure (`40001`).

`timeout` is a number of seconds, greater than zero and finite.
It is one deadline for the whole outermost transaction.
The deadline starts when `transaction()` is called, before the wait for a pool connection (or for the SQLite connection).
It covers the setup, each statement (raw SQL, `COPY` and locks too), the time the callback is idle, and the commit.
It is a client-side deadline kept by the Rust engine, not a Postgres `statement_timeout`.
Without `timeout`, the ORM sets no deadline and the server limits stay as they are.
Your JavaScript code is not stopped: the engine stops the database work and rolls back, and the next statement of the callback throws the error.

When the deadline passes, the engine cancels the statement that runs, rolls back, and gives the connection back only after the rollback is confirmed.
No statement and no `COMMIT` starts after the deadline.
Statements and `transaction()` calls that run later in the same transaction throw the error too, also when the callback caught the first one.
A savepoint does not survive a timeout: it ends the whole transaction.
`onCommit` callbacks run only after a confirmed commit, and outside the deadline.

Only the outermost `transaction()` takes options.
A nested call with an explicit `isolation` or `timeout` (also with `savepoint: false`) throws `QueryError` before it sends any SQL, and it uses the options of the outermost transaction.
An outermost `savepoint: false` accepts the options.
A bad value (a boolean or string `timeout`, zero, a negative number, `NaN`, `Infinity`, a value too large for a duration, an unknown isolation name) throws `QueryError` before the ORM takes a connection or sends SQL.
A migration data step runs inside a transaction of the migrator, so a `db.transaction()` call there takes no options.

`TransactionTimeoutError` is a `DatabaseError`.
Its `outcome` is `"rolled_back"` after a confirmed rollback, or when the deadline passed before a transaction began; the database holds none of the changes.
It is `"unknown"` when the deadline passed while a sent `COMMIT` was in flight: the commit may have happened.
The engine does not wait for that `COMMIT` past the deadline: the error comes at the deadline, no cancel goes to the `COMMIT`, the connection is closed in the background, and the engine does not retry.
After `"unknown"`, read the data to learn the result.
If the callback or the database threw another error first, that error stays the one you get.
`sqlstate` is the SQLSTATE of the server if it sent one, otherwise `null`.
A `57014` that the server sent for another reason (an administrator's cancel, a server `statement_timeout`) stays a `DatabaseError`.

#### Failed statements

A statement that fails marks its transaction (or savepoint) failed, also when the callback catches the error.
This is the same on Postgres and SQLite.
Later statements throw `TransactionAborted`, a `DatabaseError` whose `cause` is the first error.
A callback that resolves after a failure rolls back, drops the `onCommit` callbacks, and rejects with `TransactionAborted`.
Catch errors only around a savepoint:

```ts
await db.transaction(async () => {
  await Order.objects.insert({ ... });
  try {
    await db.transaction(() => Order.objects.insert({ ... }));  // savepoint: its rollback clears the failed mark
  } catch (e) {
    if (!(e instanceof IntegrityError)) throw e;
  }
  await Audit.objects.insert({ ... });  // the outer transaction still works
});
```

`db.transaction(fn, { savepoint: false })` joins the enclosing transaction with no savepoint.
An error that leaves such a call marks the enclosing transaction failed.
On an outermost call the option has no effect.
A multi-statement call of the ORM itself (a composed insert, a related `set()` or `insert()`) opens no savepoint in an open transaction: its failure marks the transaction.
Wrap the call in a nested transaction to recover.
Outside a transaction it runs in a transaction of its own.

### Protected writes

Application and database write rules raise `WriteProtected`. A model scope opens
application rules for that model. On PostgreSQL, the scope also opens its skippable
database rules if the database session role is in `bypass_roles`.

```ts
await allowWrites([Post], async () => {
  await post.update({ title: "new" });
});
```

The function starts no transaction. Nested calls add their models to the enclosing
scope. A lazy write reads the scope when first awaited. See [Write rules](../extensions/write-rules.md) for the schema attributes
and database behavior.

### Locks

* `qs.lock({ exclusive, nowait, skipLocked })` adds `FOR UPDATE` / `FOR SHARE` on the
  model's rows. Setting both `nowait` and `skipLocked` is a type error.
* `post.qs().lock({ exclusive, nowait, skipLocked })` reloads the row with the same lock and gives an array with the instance.
  It locks the whole row and reads the primary, also on a database with replicas; `onCommit` callbacks and `load()` still read replicas (use `.using("primary")`).
  A row that is missing, or locked elsewhere with `skipLocked`, gives `[]` and leaves the instance unchanged.
  `post.qs()` applies no query default to the row of the post, so it also locks a soft-deleted row.
* `db.lock(key, { exclusive, nowait })` takes a transaction-scoped advisory lock. String
  keys hash the way Python's do (BLAKE2b with an 8-byte digest), so both languages lock
  the same name.

* `db.lock(key, { session: true, timeout: 5 }, async () => {...})` is a session advisory
  lock: it holds the lock while the function runs, with no transaction, on a
  connection of its own (opened from the same URL with the pool's TLS and connect
  settings, closed on release, never taken from the pool), and gives what the function gives. It waits at most `timeout`
  seconds (no limit when absent or `Infinity`, not at all with `nowait`; at most
  2147483.647, the Postgres limit) and throws `LockNotAvailable` when another session
  still holds the lock. Each lock costs one connect (estimated 1–5 ms) and counts against the
  server's `max_connections`.
  Behind a transaction pooler, a session lock is unsafe.
  With the statement cache on (PgBouncer 1.24 or later, no flag) it can hang later migrators.
  With `pgbouncer=true` in the URL it throws an error before any SQL.
  The lock is released when the function settles. When the unlock fails, the connection
  is closed, so the server releases the lock, and the function's own result or error
  stays. A function or a `timeout` without `session: true` throws `TypeError`.
  Reads in the function go to a replica when the database has replicas: read in a
  transaction or with `using("primary")` to see the last write of the previous holder.

The transaction-scoped forms throw `TransactionRequired` when called outside a transaction.

### Read replicas

`connect(primaryUrl, { replicas: [replica1Url, replica2Url] })` sends reads (`select`, `count`, `exists`, prepared queries) outside a transaction to the next replica, in turn.
Writes, raw `db.execute`, migrations, and every statement inside `db.transaction()` go to the primary.
`db.primary` is a view of the database without its replicas; it shares the transactions of `db`.
`qs.using("primary")` is `qs.using(<the query set's database>.primary)`, resolved when it is called.
A replica can lag behind the primary: to read your own write, read in the same transaction or use `using("primary")`.
There are no health checks or failover. `maxConnections` applies to each pool, and `db.close()` closes all of them.

### Scope and row-level security

`db.tenant()` is removed. One scope serves the application and the database:

```ts
await scope({ shop: shop.id, user: 7 }, async () => {
  const orders = await Order.objects.all();  // the filter, the insert fill and the write check use shop
});
```

* `@@scope.by(shop: shop_id)` (the built-in `scope` extension) adds the read filter `shop_id = scope.shop`, fills `shop_id` on insert and checks it on update and delete. A write with another `shop_id` raises `ScopeMismatch`. A write with no scope value raises `ScopeMissing`; both are `QueryError`.
* On PostgreSQL, `@@scope.by` also guards the table in the database (see [scope.md](../extensions/scope.md)). Each key that a policy reads is set as the transaction-local setting `scope.<key>` (`<prefix>.<key>` with `scope_prefix`), with `set_config(..., true)`, from the `scope()` context. A `scope=` option on one call is not sent to the database: only the context scope is. A setting travels with the first statement in the same flight, so a scoped transaction needs no extra round trip when the statement is cached (measured, 40 ms delay proxy: about 1.1 round trips warm, 2.1 cold).
* Once a key is sent, a setting that a block no longer sets reads `''`, not `NULL`, in the next transaction of the same connection: a policy should read `NULLIF(current_setting('scope.shop', true), '')`.
* `await unscoped(["shop"], async () => {...})` turns off the fill, the check and the filter of the named keys, and sets `monorm.bypass` (a list of the open keys). With `scope_bypass` under `[database]` in the settings file, `unscoped([], fn)` opens every key and sets that setting to its value; a block that opens only some keys then throws at the first statement. A write that needs a key that is neither set nor open raises `ScopeMissing`.
* `await skipTriggers(["timestamps"], async () => {...})` sets `monorm.skip`. A trigger that the extension declares skippable skips only for a role in `bypass_roles` of `[database]` (empty by default, so nothing skips). SQLite has no such triggers: it raises `QueryError`.
* `scope()` rejects a key that no open schema reads, `null` and `''` with `TypeError`. With `scope_prefix` under `[database]` in the settings file, a key takes an array or a `Set` (`scope({ shop: [1, 2] }, fn)`): the ORM sends it as `,` text and a read matches every listed value. A list with no `scope_prefix`, an empty list, and an item with a `,` raise `TypeError`. A write needs a cell that is one listed value (see [scope.md](../extensions/scope.md#list-values)).
* The settings and the scope of a statement are in `QueryEvent.settings` (the trace).
* Raw SQL (`db.execute(...)`, `db.fetch(...)`) inside `scope()` carries the same settings, in a transaction and outside one, so the policies apply to it. The ORM adds no filter, fill or check to raw SQL. Outside `scope()` it sends no scope setting, so a policy refuses it unless the transaction sets the setting. A superuser and a role with `BYPASSRLS` bypass RLS even with `FORCE ROW LEVEL SECURITY`.
* A composed model (model composition) stores its rows in a table for each level: the root table has the policy on the scope column, and each level table has a policy that looks the row up in the root.
* Session locks (`session=True`) set no scope setting. SQLite sets no settings: the application filter, the fill and the check still work.
* To migrate from `db.tenant(x)`: use `scope({ <key>: x }, fn)` with a schema key. The generated policies read `scope.<key>`, not `app.tenant`: drop a hand-written policy that reads `app.tenant` (the guitars move in [scope.md](../extensions/scope.md#moving-from-guitars)).

SQLite has no row or advisory locks; they throw `QueryError` there.

### Finding N+1 queries: `debug`

The ORM never loads a relation by itself, so an N+1 comes from explicit code: an instance `load(...)` call or a query in a loop.
`debug.nPlusOne` finds it:

```ts
import { debug } from "monorm";

await debug.nPlusOne(async () => {
  for (const c of customers) await c.load(Customer.person);
}, { threshold: 5, fail: true });
// NPlusOne: 20 queries with one shape `SELECT ... FROM "person" WHERE "person"."id" = $1 ...`
//   at src/views.ts:42; use load(Customer.person)
```

* The scope counts writes by call, reads by shape, each counted once per call.
  A read's shape is its SQL with placeholders, without values.
  A write (`insert`, `insertMany`, `updateMany`, attach, COPY) counts under a key of the call: `insert:{model}:{fields}:{conflict}`, `update_many:{model}:{fields}:{filters}`.
  So the batches of one `updateMany`, or the chunks of one `insertMany`, are one query, and a loop of `insertMany` calls with different row counts is an N+1.
  The same shape counts once per engine call, so the prefetch chunks of one call are one query.
  The report prints the first real SQL of the key.
  The statements that a query hook sends do not count.
  Work that `fn` starts counts too, and so do the queries of an inner scope.
  An inner scope cannot raise the threshold of an outer scope; the outer scope also counts the inner queries.
  The pages of one ORM loop (`batches()`, `iterate()`, the chunks of `inBulk()`) count as one query when they have one shape.
* When `fn` resolves, a shape that ran more than `threshold` times (default 5) throws `debug.NPlusOne` with `fail: true`, or emits an `NPlusOneWarning` process warning.
  `error.report` is a `debug.Report`: `shapes` and `repeated` hold `debug.Shape` values (`key`, `sql`, `count`, `site`, `fix`), and `message()` gives the text above.
  `error.report` has each shape, its SQL, its count, the call site of its first query and the fix.
* The fix is `load(...)` for a repeated instance `load(...)` and for a repeated unchanged to-many or many-to-many query (`post.comments.all()`, `post.tags.all()`).
* The call site and the SQL text are captured only inside the scope.
  Outside it, each query pays one `AsyncLocalStorage` read (about 2 ns, measured).
* In tests, `await debug.expectNoNPlusOne(fn, { threshold })` throws `NPlusOne` when `fn` sends an N+1.
  Without source maps (`node --enable-source-maps`), the call site is a line of the compiled JavaScript.
* An awaited query set (`await qs`, `await qs.all()`) has `<unknown>` as its call site.
  JavaScript calls its `then()` from a microtask, so the stack holds no line of your code.
  A to-many relation query (`post.tags.all()`) is the exception: it reports its line.
  Python reports the awaiting line for every query set.
  A method that starts the query itself (`count()`, `exists()`) reports its line.

### Raw SQL and query plans

```ts
const rows = await db.fetch("SELECT id, email FROM users WHERE created_at > $1 AND name = $2", since, "Ann");
// [{ id: 7n, email: "ann@example.com" }]
console.log(await Post.objects.filter(Post.authorId.eq(7n)).explain());
console.log(await Post.objects.filter(Post.authorId.eq(7n)).explain({ analyze: true }));
```

`db.fetch(sql, ...params)` gives an array of objects by column name, and `qs.explain({ analyze })` gives the plan as text.
They work as in Python (`docs/api/python-api.md`, "Raw SQL and query plans").
A parameter's type comes from its JS value: `bigint` and integer numbers are `bigint`, strings are `text`, plain objects and arrays are JSON, and `Date` is `timestamptz`.
An array goes as `jsonb`, so `= ANY($1)` throws `DatabaseError` `42809`; use `WHERE x IN (SELECT jsonb_array_elements_text($1))`.
A `Buffer` goes as JSON (`{"type":"Buffer","data":[...]}`), where Python raises `TypeError` for `bytes`.
`fetch` returns a SQLite `INTEGER` (also `count(*)`) as `bigint`.
After a schema change, the first call of a cached Postgres statement that now reads another result shape throws `0A000`; the next call prepares it again.
`bigint` columns come back as `bigint`, and `timestamptz` and `date` as `Date`.

### Planner inspection for assertions

`inspect()` synchronously returns a deeply frozen `QueryInspection`, without SQL execution or query events. It works on query sets, selected queries, prepared queries with bound values, inserts/upserts (including `.returning()`), and query-set updates/deletes/bulk updates. It also works without a connection; with a matching default or explicit connection it uses that connection's planner capabilities.

```ts
const result = Post.objects.load(Post.author).inspect();
assert.equal(result.statementCount, 1);
assert.equal(result.hasBatching, false);
assert.equal(result.statements[0]!.joinsCount, 1);
assert.deepStrictEqual(result.statements[0], statementInspection({ joinsCount: 1 }));

const insert = Tag.objects.insertMany(rows, { batchSize: 100 }).returning();
const planned = insert.inspect();
const tags = await insert;
const prepared = Post.objects.filter(Post.views.gt(param("minimum"))).prepare();
const structure = prepared.inspect({ minimum: 5 });
```

The exported `QueryInspection` and `StatementInspection` interfaces contain only these counters. `statementCount` counts planned templates, including nested prefetches and composed writes. Empty parents can skip prefetches and key batches can repeat templates; use `db.onQuery()` to count actual statements. N+1 reports collapse some intentional batching and are not raw execution counts.

Correlation follows dependencies on enclosing query columns, including implicit relation filters/aggregates and LATERAL queries. A subquery has a shape: the way the outer query uses its result. A `scalar*` subquery is a value, such as `(SELECT COUNT(*) ...)` or `ARRAY(SELECT ...)`. A `set*` subquery is the argument of `IN`, `EXISTS`, `ANY` or `ALL`. A `derived*` subquery is a `FROM` or `JOIN` item (`LATERAL` included). Each shape has a `Correlated` and an `Uncorrelated` counter, such as `derivedCorrelated`. Each nested subquery counts once, according to its own dependencies. `statementInspection({ joinsCount: 1, derivedCorrelated: 1 })` builds an expected statement with zeros filled in, for `deepStrictEqual`. `cteCount` counts CTE definitions separately (a recursive CTE counts once); subqueries inside CTE bodies still contribute to the subquery counters. Correlation does not imply physical execution per row; use `explain()` for database strategy. PostgreSQL can share relation aggregates with LATERAL; SQLite can use separate correlated scalar subqueries.

Ordinary planning and execution collect no inspection metadata. Keep exact SQL assertions for rendering and result assertions for correctness. `insertMany(..., { copy: true })` and many-to-many `relation.insert()` orchestration do not expose planner inspection; inspect the model and explicit link statements separately.

### Query hooks and OpenTelemetry

`db.onQuery(hook)` calls `hook(event)` after each statement that the database runs, and gives a function that removes the hook:

```ts
const off = db.onQuery((e: QueryEvent) => {
  if (e.duration > 100) console.warn(`${e.duration.toFixed(0)} ms, ${e.rows} rows: ${e.sql}`);
});
```

* `QueryEvent` has `sql` (the SQL as sent: ORM-built SQL and `db.fetch(sql, ...params)` have placeholders; `db.execute(sql)` goes as written, with any literal value in it), `start` (Unix milliseconds), `duration` (milliseconds), `rows`, `raw` (`true` for `db.execute(sql)`, which takes no parameters) and `error` (`null` on success; the first line of the database's message, without `DETAIL`, but it can hold an input value for a type error).
* The events, the timing and the context are the same as in Python (`docs/api/python-api.md`, "Query hooks and OpenTelemetry").
  The hook runs in the async context of the caller, after the ORM call ends.
  The ORM awaits the promise that a hook returns.
* Every hook gets every event of the call, also when a hook throws.
  When the call succeeded, the first hook error rejects the call after all hooks ran; the other hook errors are its `cause` (an `AggregateError` when there is more than one).
  The statement has already run then: an autocommit `insert()` is committed when its hook throws.
  When the call failed, its own error stays, and the hook errors become its `cause` unless it has a `cause` already.
* The statements that a hook sends give no event and no N+1 count.
* A prepared `get()`, median of 9 rounds of 2000 calls (measured, loaded machine): SQLite 125 µs with an empty hook and 113 µs without; Postgres 154 µs and 141 µs. The hook adds about 12 µs.
* Each call to `onQuery` is one registration, also for the same function.
  Its remove function takes out that registration, and a second call to it does nothing.

`await instrument(db, { tracer })` from `monorm/otel` gives each statement a client span with the same name, attributes and status as in Python, and resolves to a function that stops the spans.
`db.execute(sql)` spans have no `db.query.text`, because its SQL can hold literal values; `instrument(db, { rawSql: true })` keeps it.
Without `tracer`, it loads `@opentelemetry/api` (an optional peer dependency) and uses `trace.getTracer("monorm")`.

### Hooks for packages

A package that changes writes and reads from outside the ORM (for example
`monorm/extensions/file-storage`) uses these public methods, not internal names:

* `qs.prepareInsert(values)` checks one insert as `insert()` does (required fields,
  conversion, native planning) without SQL or I/O. `prepared.execute(values?)` inserts it.
* `qs.prepareUpdate(values)` checks `qs.update(values)` the same way. `prepared.unique`
  is true when the engine proves that the filters pin one row by a non-null primary
  key or unique field. `prepared.execute(values?, { returning })` runs it. Prepared writes keep this option.
* `Model._meta.addRowDecoder(decode)` runs `decode(row)` on each instance that a query
  or write returns. A partial instance has only its loaded fields as own properties.

### Isolated tests: `monorm/testing`

`isolated()` gives each test its own database state. It works under `node --test` and `bun test`.

```ts
import { isolated, runOnCommit } from "monorm/testing";

test("signup", isolated(async (t) => {   // the function form: a test function
  await User.objects.insert({ name: "ann" });
}));

test("part", async () => {
  await isolated(async () => {            // the awaited wrapper
    await User.objects.insert({ name: "ann" });
  });
});
```

* `isolated(fn, { db?, mode? })`. Given a function, it returns a function that runs `fn` isolated, with the same arguments (so the test context `t` reaches `fn`) and the same result. The returned function is also thenable: `await isolated(fn)` runs it with no arguments. Do not `await` it where you pass it to `test()`.
* With no `db` it uses the default database; with none connected it throws `NotConnected`. A `mode` other than the two below throws `TypeError`.
* `"rollback"` (the default): `fn` runs in one transaction that rolls back at the end, also after an exception. A `db.transaction()` in the code under test is a savepoint. `onCommit` callbacks are dropped; `await runOnCommit()` runs the pending ones and returns their count.
* `"truncate"`: no outer transaction; afterwards one statement empties every model table and restarts identities (`DELETE` and a sequence reset on SQLite).
* Sibling savepoints that run in parallel (`Promise.all` over two `db.transaction()` calls) throw `QueryError` under `"rollback"`, and the message names `mode: "truncate"`.

## Model metadata and test factories

The ORM has no factory library. It gives the two things a factory library needs:

* `describe(Model)`: plain data about the model, with TypeScript (camelCase) names.
  `primaryKey` and relation `from`/`to` are always lists of field names in key order, even for a single field (for example, `["id"]`).
  `fields` gives per field the name, column, schema type, `nullable`, `array`, `enum` (the enum's name), `maxLength`, `primaryKey`, `unique`, `default` (`"database"`, `"client"` or `null`) and `insert` (whether `insert()` takes it).
  `relations` gives the kind, the target model, the `from`/`to` fields, the `through` model and `nullable`. `unique` lists the unique keys, the primary key first.
* The insert path: `await Model.objects.insert(values)`, typed by the generated `PostInsert`.

With fishery, the factory builds `PostInsert` values and `onCreate` inserts them:

```ts
const postFactory = Factory.define<PostInsert, {}, Post>(({ sequence, onCreate }) => {
  onCreate((values) => Post.objects.insert(values));
  return { title: `post ${sequence}`, body: "...", authorId: 1n };
});
const post = await postFactory.create();
```

## Errors

Errors map to classes with Python's names: `ORMError`, plus `DatabaseError`,
`IntegrityError`, `LockNotAvailable`, `TransactionAborted`, `TransactionTimeoutError`, `QueryError`, `SchemaError`, `NotConnected`,
`NotLoaded`, `TransactionRequired`, `DoesNotExist`, `MultipleObjectsReturned`,
`MigrationError`, `WriteProtected`, `VersionConflict` and `ValidationError`. Values of the wrong type throw a `TypeError` before any SQL runs.

A `ValidationError` has `fields` (a `Map` from a path such as `address.city` or `lines.2.qty` to a list of messages, in the order of first use) and `nonFieldMessages` (the messages with no field).
`fields` is a `Map` because a plain object moves integer-like paths to the front.
`add(path, message)` takes a dotted string or an array such as `["lines", 2, "qty"]`; `addNonFieldMessage(message)` adds a message with no field.
A dot in a field name is not escaped: the field `a.b` and the path `["a", "b"]` are one path.
The `message` text and the order of the paths are the same as in Python (see `docs/api/python-api.md`, "ValidationError").

A `DatabaseError` (and its subclasses) has `sqlstate`, `constraint` and `detail`, each `null` when the database did not give it.
They are the same as in Python (see `docs/api/python-api.md`, "Database errors"): SQLite constraint failures get the Postgres SQLSTATE, and only Postgres gives `constraint` and `detail`.
A SQLite database error has no constraint name: `constraint` is `null`.

```ts
try {
  await User.objects.insert({ email, name });
} catch (e) {
  if (!(e instanceof IntegrityError) || e.constraint !== "users_email_key") throw e;
  // the email is taken
}
```

The ORM does not retry a transaction.
Run the whole transaction again on a serialization failure (`40001`) or a deadlock (`40P01`):

```ts
async function withRetry<T>(fn: () => Promise<T>, attempts = 3): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    try {
      return await db.transaction(fn);
    } catch (e) {
      const retry = e instanceof DatabaseError && (e.sqlstate === "40001" || e.sqlstate === "40P01");
      if (!retry || attempt === attempts - 1) throw e;
      await new Promise((r) => setTimeout(r, 50 * 2 ** attempt));
    }
  }
}
```

## Migrations and the CLI

`npx monorm` is the one `monorm` command line (Rust, `crates/cli/`), run through the addon: the same
program as `python -m monorm` and the standalone `monorm` binary, with the same commands
(`check`, `generate`, `makemigrations [--check]`, `sqlmigrate`, `migrate`, `rollback`,
`showmigrations`, `squashmigrations`, `pull`, `baseline`, `drift`; see [`schema.md`](../schema/schema.md#migrations)).
Under `npx`, `generate` writes TypeScript and `package.json`'s `"monorm"` key is read first.
The command line resolves each `"app:<name>"` entry of `[apps]` from `node_modules/<name>/package.json` (`"monorm": {"app": "./schema.prisma"}`)
and passes it to the Rust loader as `--app <name>=<file>`; the standalone binary takes that flag from you
(see [`schema.md`](../schema/schema.md#installed-app-import)).
The app `auth` comes with the `monorm` package and needs no install. Installed extension libraries go the same way, as `--extension <id>=<manifest>` (see [`schema.md`](../schema/schema.md#installed-extension-libraries)). `load(path)` and `Migrations` resolve an app the same way, from its package metadata, and import no app code.
`Migrations` and `Migrator` are the programmatic API; they call the same Rust migrator
(`crates/engine/src/migrate.rs`). `await pull(db)` reads a live database into a `Pulled`
(`schema`, `gaps`, `differences`, `write(path)`), `migrator.baseline()` marks the first
migration applied and does not run it, and `migrator.drift()` gives the `Drift`
(`migration`, `steps`, `gaps`) between the database and the state that the migrations give
(see [`schema.md`](../schema/schema.md#pull-baseline-and-drift-a-live-database-under-migrations)). A migration
may hold a `run_code` operation that names `file.ts:function`; `migrator.upgrade()` runs the function with `db` in the migration's transaction, and `migrations.squash({ to })` folds migrations into one file
(see [`schema.md`](../schema/schema.md#code-operations)). The Rust CLI refuses `run_code`.
```ts
const migrations = new Migrations("migrations", registry);   // or a schema path or source; a third argument { online: true } writes online files
migrations.all(); migrations.plan(); migrations.make("add_tags");   // make() returns the Migration[] it wrote (several with online; [] when nothing changed)
const migrator = new Migrator(db, migrations);
await migrator.status(); await migrator.upgrade(); await migrator.downgrade({ steps: 1 });   // { target, force: true } reverts a baselined migration
```

## Decisions

* **Awaitable query sets** (`await qs`), as in Python, Prisma and Drizzle, with a result
  cache so one query set queries once; `.all()` is a lazy copy, so `await qs.all()` is the explicit fresh query.
* **`bigint` and decimal.js**, following Prisma. `BigInt` keys never lose precision, and
  decimals stay exact on the wire.
* **`Date` for timestamps.** It gives millisecond precision. Temporal can replace it once
  runtimes ship it.
* **`_meta`** rather than `meta` holds a model's metadata, because `meta` is a common
  column name.
* **Strict conversions** in the addon (`languages/js/native/src/convert.rs`). A `number` for a
  `BigInt` column must be a safe integer, an `Int` must fit in 32 bits, and a `Decimal`
  must be finite. Anything else is a `TypeError`, never a silent coercion.
