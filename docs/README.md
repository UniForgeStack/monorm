# Documentation

The ORM has one core and optional feature extensions.
The core is in every build.
An extension is an installable package of a Rust library and runtime modules ([optional-packaging.md](contracts/optional-packaging.md#extension-contracts)).
A schema that uses an extension attribute needs the installed package of that extension.

Start with the runnable [quickstart](../examples/quickstart) (Python and TypeScript, in-memory SQLite).

## Core

| Doc | What |
|---|---|
| [schema.md](schema/schema.md) | The schema language, SQLite, client defaults, protected writes, catalog extensions, code generation, migrations |
| [prisma-syntax.md](schema/prisma-syntax.md) | Why the schema uses Prisma syntax, and the mapping from the old `.orm` syntax |
| [python-api.md](api/python-api.md) | The Python API: models, queries, pagination, `select()`, subqueries, windows, CTEs, writes, connections, transactions, protected writes, locks, the N+1 finder, hooks, errors |
| [typescript-api.md](api/typescript-api.md) | The TypeScript API, with the same sections |
| [query-set-kinds.md](api/query-set-kinds.md) | The kinds of query set, and the methods each kind leaves out |
| [type-safety.md](type-safety.md) | What the type checker catches, compared with Django, SQLAlchemy and Prisma |
| [optional-packaging.md](contracts/optional-packaging.md) | One package per registry, outside extensions and exact source builds |

## Guides and contracts

| Doc | What |
|---|---|
| [loading-instances.md](guides/loading-instances.md) | `post.load(...)` on an instance: partial shapes, `reload`, `NotLoaded`, the reference cache and shared queries |
| [pydantic.md](guides/pydantic.md) | Python: validate instances with Pydantic `from_attributes`, partial instances, relations, FastAPI |
| [from-prisma-client-python.md](guides/from-prisma-client-python.md) | Move from Prisma Client Python: the same `schema.prisma`, the schema changes, and the query API side by side |
| [django-coexistence.md](guides/django-coexistence.md) | A Django service that adopts monorm models: Django keeps staff login, sessions and `request.user`; no bridge; the auth app verifies Django hashes |
| [apps.md](guides/apps.md) | Apps: list, name, move and split them; one model name in two apps; installed apps; the old forms that are errors |
| [reference-loading.md](contracts/reference-loading.md) | The `reference-loading` Cargo feature, hidden helper keys and the adapter rules |
| [language-bindings.md](contracts/language-bindings.md) | Add a language: what the engine owns, what a binding owns, the API contract and the steps |

## Feature extensions

| Feature | Crate | Attributes | Doc |
|---|---|---|---|
| proxy-models | `extensions/proxy` (`monorm/extensions/proxy` on npm) | `@@proxy.of`, `@@proxy.fields`, `@@partition.values` | [proxy-models.md](extensions/proxy-models.md) |
| model-composition | `extensions/model-composition/` (`monorm/extensions/model-composition` on npm) | `@@composition.model(parent:, parentRef:, childRef:)` | [model-composition.md](extensions/model-composition.md) |
| file-storage | `extensions/file-storage` (`monorm/extensions/file-storage` on npm) | `@storage.file(storage:)` | [file-storage.md](extensions/file-storage.md) |
| proto | `extensions/proto` (`monorm/extensions/proto` on npm) | `@proto.message("<full name>")` | [proto.md](extensions/proto.md) |
| json | `extensions/json` (`monorm/extensions/json` on npm) | `@json.type("<package>.<Type>")` | [json.md](extensions/json.md) |
| generic | `extensions/generic` (`monorm/extensions/generic` on npm) | `@generic.relation(type:, key:, index:)`, `@@generic.relation`, `@generic.reverse` | [generic-identities.md](schema/generic-identities.md) |
| write-rules | `extensions/write-rules` | `@@write_rules.protect`, `@write_rules.read_only` | [Write rules](extensions/write-rules.md) |
| timestamps | `extensions/timestamps` (`monorm/extensions/timestamps` on npm) | `@@timestamps.updated_at(name, map:, mode:, upsert:)` | [schema-extensions.md](extensions/schema-extensions.md) |
| soft-delete | `extensions/soft-delete` (`monorm/extensions/soft-delete` on npm) | `@@soft_delete.deleted_at(name, map:, mode:, rule:)`, `@soft_delete.keep_child_rows` | [schema-extensions.md](extensions/schema-extensions.md) |
| locking | `extensions/locking` (`monorm/extensions/locking` on npm) | `@@locking.version(name, map:, upsert:)` | [schema-extensions.md](extensions/schema-extensions.md) |
| inherit | `extensions/inherit` (`monorm/extensions/inherit` on npm) | `@@inherit.abstract`, `...Base` in a model, `@@inherit.override` | [inherit.md](extensions/inherit.md) |
| scope | `extensions/scope` (`monorm/extensions/scope` on npm) | `@@scope.by(key: field, ...)` | [scope.md](extensions/scope.md) |
| history | `extensions/history` (`monorm/extensions/history` on npm) | `@@history.track(model:, events:, row:, label:, when:, fields:, exclude:, scope:)`, `@@history.versions(of:, scope:)` | [history.md](extensions/history.md) |
| query-defaults | `extensions/query-defaults/` (`monorm/extensions/query-defaults` on npm) | `@@query.defaults(filter:, fields:, related:, parent:, order:)`, `@@query.filter(name, expr)`, `@@query.fields`, `@@query.related`, `@@query.order`, `@@query.parent`, `@query.selectOut` | [selection-and-defaults.md](schema/selection-and-defaults.md) |

[optional-packaging.md](contracts/optional-packaging.md#installable-packages) shows how to install them.
The same doc describes the extension contract: manifests, passes, hooks.
Protected writes, client defaults, cursor pagination and the N+1 finder are core features, not extensions.

## Apps

An app is an entry in `[apps]`: a schema file, and for an installed app a package for each language ([apps guide](guides/apps.md), [schema.md](schema/schema.md#apps)).

| App | What |
|---|---|
| [auth.md](apps/auth.md) | The auth app: users, roles, permissions and passwords |
| [admin.md](apps/admin.md) | The admin (in progress): read-only model lists for a superuser |

## Performance

| Doc | What |
|---|---|
| [performance.md](performance.md) | The cost gate of build-time extensions, and measured engine opportunities |
| [../bench/README.md](../bench/README.md) | Benchmark results |
| [../bench/RUNNING.md](../bench/RUNNING.md) | How to run the benchmarks |

## Example

[`examples/blog`](../examples/blog) has the blog schema, its generated models and migrations, and `demo.py` / `demo.ts`.
The demos run every core feature, and each extension when the build has it.
