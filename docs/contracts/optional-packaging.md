# Packaging: one package per registry

Each registry holds one package, `monorm`.
It has the engine, the nine built-in extensions, the command line and the auth app.
There are no native profiles, no extras and no per-extension packages.

| Registry | Package | What it holds |
| --- | --- | --- |
| PyPI | `monorm` | 24 platform wheels (6 platforms × CPython 3.11 to 3.14). No sdist. |
| npm | `monorm` | One tarball with the addon and the extension libraries of 6 platforms. |
| crates.io | `monorm` | The contracts library for authors of outside extensions. No binary. |

The 6 platforms are `darwin-arm64`, `linux-arm64`, `linux-arm64-musl`, `linux-x64`, `linux-x64-musl` and `win32-x64`.
The musl platforms serve Alpine: their wheels are `musllinux_1_2`, and Node picks `linux-<arch>-musl` when its report names no glibc version.
An outside extension package ships no musl library; the loader error names the missing platform key.
The two Linux platforms need glibc 2.28 or newer.
Another platform needs a source build.
The engine has both PostgreSQL and SQLite, the migration and schema APIs, and both code generators.
The wheel and the tarball hold the command line: `python -m monorm`, `npx monorm` and the `monorm` command.
The crate `monorm` (the directory `crates/contracts`) is not on crates.io yet. An outside extension takes it as a git or path dependency until then.

```bash
pip install monorm
npm install monorm
```

## The built-in extensions

The built-in extensions are `monorm.timestamps`, `monorm.soft-delete`, `monorm.locking`, `monorm.inherit`, `monorm.query-defaults`, `monorm.generic`, `monorm.proxy`, `monorm.composition`, `monorm.file-storage` and `monorm.history`.
Each one has a native library, a manifest and a runtime module.
A library loads only when the schema uses its extension, so a schema with no extension attribute opens no library.

- Python: `stage.py` writes the nine libraries of the platform into the package, and `[project.entry-points."monorm.extensions"]` in the root `pyproject.toml` lists them. The owner distribution `monorm` counts as built-in.
- npm: `npm run assemble` in `languages/js` writes the libraries of the host platform next to each manifest, in `extensions/<name>/`, and `prebuilt/<platform>/`. `assemble-bundle.mjs --libraries <dir>` adds `extensions/<name>/<platform>/` and `prebuilt/<platform>/` for the platforms that other jobs built, and removes the library next to the manifest. The loader opens `<platform>/<file>` first, then the file next to the manifest. The package exports `monorm/extensions/<name>`. Node finds the built-in extensions from `bundledExtensions()`.
- Auth: Python has the module `monorm_auth` and the app name `monorm-auth`. Node has `monorm/auth` and the app name `auth`. The two names differ, so one schema file does not serve both languages.

## Outside extensions

An outside extension is a Python wheel, an npm package, or both, built with `monorm-extension-package` (see [Extension packages for 3 platforms](#extension-packages-for-3-platforms)).
It installs next to `monorm`:

- Python finds it through the `monorm.extensions` entry point.
- Node finds it when the package is a direct dependency of the project `package.json` and has `"monorm": {"extension": "<id>"}`.

An outside package that declares the id of a built-in extension stops the load with the error "installed twice".
The error names the package to uninstall.

## Commands from a package

A package adds a command to `python -m monorm` and `npx monorm`.
The command line names no package: it runs the registered file or function before the core command line sees the arguments.
The built-in `admin` command (`monorm admin`, `monorm admin sync-permissions`) uses the same table.

- Python: an entry point in the group `monorm.commands`. The name is the command and the value is `<module>:<function>`, for example `admin = "monorm._admin_cli:run"`.
  The function takes the arguments after the name (`list[str]`) and gives the exit code.
  It gives `None` for arguments that the Rust command line runs (`admin init`, which the admin crate registers in the command table), and the Rust command line then runs them.
- Node: `"monorm": {"commands": {"<name>": "<file in the package>"}}` in the `package.json` of a package that is a direct dependency of the project.
  The file exports `run(args: string[])`, which gives the exit code or `null`, as in Python.
- Two packages that register the same name are an error that names both. A malformed `"commands"` value stops every command with an error that names the file.
- `--help` lists the commands that the native library registers (today `admin`), not a command that a package registers through the entry point or `package.json`.

The admin gets the permission tables from a package too.
The admin defines `PermissionStore` (`sync` and `seed`), and the package that owns the tables provides it:

- Python: an entry point in the group `monorm.admin_permissions` whose value is `<module>:<attribute>`. The attribute is the store. The auth app registers `monorm_auth.admin_permissions:store`.
- Node: `"monorm": {"adminPermissions": "<file in the package>"}`. The file exports `store`. The auth app registers `dist/src/auth/admin-permissions.js` in the `monorm` package.
- Two packages that provide a store are an error that names both. Without a provider, `sync-permissions` fails with the message "no package provides the permission tables".

## Upgrade from the old packages

Before `v0.1.0` the project had a thin `monorm` package, a native package for each profile and one package for each extension.
Uninstall them and install `monorm` (the commands are in the [README](../../README.md#upgrade-from-the-split-packages)).
The `MONORM_PROFILE` selector, the `monorm[postgres]`, `monorm[sqlite]`, `monorm[combined]`, `monorm[tooling]` and `monorm[full]` extras, and the `@ufstack/*` packages no longer exist.

## Exact source builds

Cargo features are additive.
The default features select both backends and all tooling.
Engine backend features are `postgres` and `sqlite`.
Bindings forward selected backends without enabling dependency defaults.
`cli` selects the CLI crate.
`generate-python` and `generate-typescript` select generator modules independently, including through an optional CLI dependency.
`reference-loading` selects the to-one cache adapter ([reference-loading.md](reference-loading.md)).
The released wheel and tarball use the default features.
The `profile-*` features of the bindings stay for audits of a narrower build (`languages/python/packaging/check-dependencies.py`); they are not published.

Every artifact embeds its build record in `profile_metadata()["build"]`: the exact Cargo features, the `rustc -V` toolchain, target triple, Cargo profile and git revision (`git rev-parse HEAD` of the host source, or `MONORM_BUILD_REVISION` when set; `unknown` outside git).

A source checkout builds like this:

```bash
python languages/python/packaging/stage.py && maturin develop        # Python: the extension libraries, then the wheel
cd languages/js && npm install && npm run build:native && npm run assemble   # Node: the addon, then the extension files
```

`MONORM_NATIVE=<file>` makes Node load another addon file.
`MONORM_CARGO_TARGET=<triple>[.<glibc>]` builds with `cargo zigbuild` for that target (the Linux release uses `x86_64-unknown-linux-gnu.2.28` and `aarch64-unknown-linux-gnu.2.28`, and for musl `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` with `RUSTFLAGS="-C target-feature=-crt-static"`).
`stage.py --libraries <dir>` stages libraries that another job built, and `assemble-bundle.mjs --collect <dir>` gathers the libraries of 6 platforms for the tarball.
`MONORM_PACK_PLATFORMS=all` makes a missing platform an error when you pack.

## Immutable adapter contract

Native `profile_metadata()` / `profileMetadata()` returns JSON ABI 1 with `version`, `language`, `profile`, `backends`, boolean `capabilities`, selected `adapters`, and the `build` record (`features`, `rustc`, `target`, `profile`, `revision`).
The loaders reject an artifact without a well-formed build record.
This metadata is separate from schema and extension manifests.
An adapter name must have a true capability with the same canonical name.
Python `monorm._capabilities.ADAPTERS` is a frozen set initialized at module import; TypeScript `nativeAdapters()` returns a cached frozen array.
Selected adapter modules and specialized model methods are bound at module or definition initialization.
Disabled paths retain ordinary decoding and writes; they do not import providers, copy rows, scan fields or test flags on every operation.
There is no query-time plugin discovery.

## Verification

`scripts/check-extension-packages.sh` is the main seam.
It builds the one wheel and the one tarball of the checkout, packages the outside extension `tests/outside-extension`, and installs all of them in fresh Python, Node and Bun consumers, on PostgreSQL and SQLite.
`scripts/check-assembled-consumers.py` runs the cases:

- one attribute of each built-in extension, generate and one query, and a file field;
- the auth app in both languages;
- a schema with no extension attribute, with the extension libraries deleted;
- the outside extension next to `monorm`;
- an outside package with a built-in id, which must give the "installed twice" error.

`languages/python/packaging/check-wheel.py` checks the wheel content, `smoke-python.py` and `smoke-node.mjs` are the smoke scripts, and `languages/js/packaging/check-node-install.mjs` packs and installs the tarball offline.
`scripts/check-glibc.py` fails when a Linux library needs a symbol version above glibc 2.28; with `--libc musl` it fails on any glibc symbol and needs `libc.so` or `libc.musl-<arch>.so.1`.
Set `ORM_TEST_DATABASE_URL` to an isolated PostgreSQL database for the PostgreSQL checks; SQLite checks use in-memory databases.
The `alpine` job of `package-builds.yml` installs the musllinux wheel in `python:3.11-alpine` to `python:3.14-alpine`, and runs the consumers with `check-assembled-consumers.py --docker <image>` in Python, `node:22-alpine` and `oven/bun:alpine` images, on x86-64 and arm64 and on both databases; this leaves out the outside extension, which ships no musl library.
`.github/workflows/package-builds.yml` builds the wheels and the tarball on each platform, and `extension-packages.yml` runs the seam on Linux.
Both workflows publish nothing; `release.yml` publishes (see [RELEASING.md](../../RELEASING.md)).
CI records the size of every wheel and of the tarball in the job summary.
There is no size limit.

## Extension packages for 4 platforms

An outside extension is one wheel and one npm package.
Each holds the libraries of `darwin-arm64`, `linux-arm64`, `linux-x64` and `win32-x64`, one per `<platform>/` directory; the loader opens the file of its own platform.
Two commands build them:

```bash
# on each platform
monorm-extension-package library <crate-dir> --out <libraries>/<extension> [--zigbuild <target>]
# once, with the four results in <libraries>/<extension>/<platform>/
monorm-extension-package assemble <crate-dir> --libraries <libraries>/<extension> --out <dir> [--tsc <exe>]
```

`library` builds the cdylib and copies it to `<out>/<platform>/`.
It fails on a host with no platform key and lists the keys.
`assemble` writes `<dir>/<module>-<version>-py3-none-macosx_11_0_arm64.manylinux_2_28_aarch64.manylinux_2_28_x86_64.win_amd64.whl` and the npm package directory `<dir>/npm`.
It fails with the platform key when a library is missing.
The npm `package.json` lists the 4 libraries (`<platform>/<file>`) in `files` and has no `os` or `cpu` field.
`package` stays for local work: it builds the host library only and writes a wheel with a host platform tag.
Do not publish that wheel.

The manifest `library` is a name without a file extension, for example `library = "acme_outside"`.
The file name is `lib<name>.dylib`, `lib<name>.so` or `<name>.dll`.
`assemble` rejects a name with an extension, because the platforms cannot share it.

The compressed platform tag lets pip install the wheel on macOS arm64, Linux x86-64 and arm64 with glibc 2.28 or newer, and Windows x86-64 only.
The Linux libraries build with `cargo zigbuild` for glibc 2.28 (`library --zigbuild x86_64-unknown-linux-gnu.2.28` and `aarch64-unknown-linux-gnu.2.28`).

## Extension contracts

An extension is an installed package ([Installable packages](#installable-packages)).
The manifest `monorm-extension.toml` sits at the root of the package.

| Field | Meaning |
|---|---|
| `id`, `version` | The extension id and its version. |
| `schema_contract` | `"major.minor"`: the majors must be equal, and the minor must not be above the engine minor. |
| `abi`, `library` | Required. `abi` is `"major.minor"`; `library` is the file name without the platform prefix and suffix. A manifest without `abi` fails with "a manifest needs `abi`". |
| `languages` | `python`, `typescript`. |
| `databases` | `postgres`, `sqlite`. |
| `dependencies` | Semver ranges of other extensions, by id. |
| `capabilities` | Host capabilities that the extension adds. |
| `attributes`, `passes`, `exports` | Source attributes, schema passes and hooks (below). |
| `[python]`, `[typescript]` | Exports of the packaged runtime modules (`language_contract`). |

`host_contract`, `requires`, `kind` and the other fields of the removed static path are unknown fields and fail.
Unknown manifest fields are errors.

### Contracts and preparation

The `monorm` crate (`crates/contracts`) contains schema IR, dialects and versioned extension contracts.
It depends on neither bindings nor extension implementations.

Python `define(schema, registry=...)` and TypeScript `define(schema, registry)` prepare a complete candidate before publishing models.
Invalid declarations, missing exports, unsupported language/database combinations and member collisions fail during definition.
Failed definitions preserve the previous registry.
Existing models retain their prepared snapshot.
Returned IR is owned by its caller; mutating it does not change prepared models.

Python class declarations use `Registry(dialect="sqlite")` when needed, followed by `registry.prepare()`.
Queries on an unprepared class registry fail.
A connection also prepares registered classes during connection setup.
Class preparation can normalize field and relation descriptors;
model renames/additions and removal of inherited descriptors require a fresh `define` batch.
Callable Python client field defaults run before native transformations and validation;
they are not SQL defaults and do not affect other database writers.

### The `ext` modules

`monorm.ext` (Python) and `monorm/ext` (TypeScript) are the host surface for extension code.
`database_of(instance)` and `databaseOf(instance)` give the database that loaded an instance, or none.

A bound query set mixin reads the objects of a bound write with these helpers (the Python name, then the TypeScript name):

* `bound_objects(bound)` gives the objects in input order. `boundGroups(bound)` gives them in groups, one group for each primary key.
* `bound_model(bound)` and `boundMeta(bound)` give the model.
* `bound_guarded(bound)` and `boundGuarded(bound)` are true for the set of an instance write.
  That set matches the loaded guard values already, so a mixin adds no check of its own.
* `bound_fresh(bound, objs, *columns)` and `boundFresh(bound, objs, ...columns)` read the current row of each object.
  They give `(object, row)` pairs and leave the objects as they are.
* `bound_atomic(bound)` and `boundAtomic(bound, fn)` run a block in a transaction, or in a savepoint inside one.
  When the block fails, the write rolls back and the objects get the state that they had before.
* `loadedValue(object, field)` (TypeScript only) gives the loaded value of a field and throws `NotLoaded` when it is not loaded.
* `key_condition(model, key)` (Python only) gives the condition of the row with the primary key `key`.

### Source syntax, attributes and passes

An attribute declares its `name`, `target` (`model` or `field`), and typed `arguments` (`string`, `integer`, `boolean`, `list`, `value`, `model`, `model_list`, `union`).
A `value` argument takes a bare name (as a string), `null` and objects.
A `model` or `model_list` argument takes model names, bare or quoted, and a `union` argument takes the bare name of a union.
The other kinds take strict literals, also inside a list.
The extension pass checks the shape of a `value` argument.
Source declarations use namespaced attributes, for example `name String @app.rename(to: "public_name")` or `@@app.audit(level: 2)`.
Names, arguments and source locations are preserved in schema requirements.
Unknown namespaces request a rebuild; `@db.*` keeps its existing database meaning.

A pass declares `id`, `phase`, `after`, owned `effects` paths, and `additive` paths.
An effect in `effects` is exclusive: one pass owns it.
An effect in `additive` adds entries to a per-model list, for example `behavior.read_defaults`: any number of passes may claim it, and the pass order sets the entry order.
An additive claim still conflicts with an exclusive claim of the same, a parent or a child path.
Phases run in this order: `expansion` (a pass that creates models or fields that the later passes read, such as the expansion of abstract models), `declaration` (adds fields and attributes to the models), `logical` (lowers models to other models), `storage` (adds the models that hold stored data), `behavior` (prepares the behavior records of a model), `late_behavior` (a pass that reads what the `behavior` passes of every manifest wrote), `validation` and `generation`.
`after` names passes of the same manifest only.
To run before or after a pass of another manifest, choose the phase: `resolve` refuses an `after` id that a pass of another manifest owns, and the message names the phase to use.
`resolve` also refuses any other `after` id that is not a pass of the same manifest, whether or not another extension is installed, so a manifest loads the same way in every set of extensions.
Ordering is stable: by phase, then `after`, then pass id.
Cycles, an `after` id in a later phase, duplicate IDs and overlapping effect ownership fail.
The library function of a pass takes `&mut monorm::ir::SchemaIr` and returns `Result<(), String>`.
Namespaced model declarations may derive their primary key during selected passes.
Ordinary models require `@id` before lowering; annotated models must have one after preparation.
Feature-derived relations should be contributed by the pass.

Completed passes and prepared model names (`lowered_models`) are recorded so a generated or serialized normalized schema is not lowered twice.
Additional definition batches lower their new declarations against the complete existing definition context.
Attribute-independent passes use `lowered_models` to distinguish previously prepared models from a new batch.

### Logical fields and physical storage

The compiler captures a physical schema before lowering namespaced declarations.
Logical renames/removals leave that storage snapshot intact.
Passes intending a physical change update `behavior.storage.models` explicitly.
Migration planning and snapshots use the physical schema, so a public field removal does not drop its column.
Logical fields must resolve to an existing physical column with a compatible encoding and primary key.
Prepared `ResolvedField` entries retain logical identity, storage owner, column identity and both value types.

A same-table proxy can contribute another logical model sharing its parent's physical owner without creating a second migration table.
Shared-primary-key storage composition contributes `behavior.field_storage` entries (`model`, `field`, `owner`, `column`) and `behavior.owner_links` (`child`, `parent`, `child_key`, `parent_key`).
Definition resolves these to numeric owner/column identities, requires an explicit `behavior.storage` snapshot, rejects cycles or incompatible keys/encodings, and requires an ordinary physical foreign key.
A field owner must be the local owner or an ancestor.
Inherited scalar reads, projections and filters use ordinary SQL through those prepared owners.
Inherited relation links, `outer()` and `distinct(on=...)` on inherited columns need an expanded host primitive.

Writes across owner tables belong to `monorm_engine::multi_table`.
Any extension can write a two-table model with these records; `tests/outside-extension` does so.
It plans creates, attaches, filtered updates and deletes, and each runs in one transaction or savepoint.
`update_many` on a multi-table model is rejected.
The generic write records (`write_assignments`, `delete_rewrites`, `instance_guards`, `scoped_fields`) of the root apply to every level below it; a record on a level below the root is a schema error that names the root.
On PostgreSQL, `insert_many` and a bulk attach run one multi-row `INSERT` for each level after one key statement.
Ordinary model writes reject inherited storage instead of writing nonexistent columns.
Code generation and both runtimes derive the child models, their own fields and the key default from `behavior.owner_links` and `behavior.field_storage`; a pass writes no hint for them.
The language APIs of these features are in [model-composition.md](../extensions/model-composition.md), [proxy-models.md](../extensions/proxy-models.md) and [selection-and-defaults.md](../schema/selection-and-defaults.md).

### Contract fields for derived models and types

An extension pass can derive models and relations.
Four fields of the schema IR carry the result to the host.
Core uses them without knowledge of the extension that sets them.

- `RelationIr.label`: the `@relation("name")` text of a back relation that has no owning relation yet, in a model whose pass derives it (`from` and `to` are empty).
  The pass consumes it. A label that no pass consumes is an error after lowering.
- `TypeModel` (`name`, `fields`, `extended_by`): the fields of a model that has no table.
  Code generation writes a type for it and no runtime model.
  `extended_by` lists the models that extend it directly, in schema order.
- `behavior.type_models`: the `TypeModel` list of a schema.
  `merge_definition` merges the lists of two batches by name; two entries with one name and different content are an error.
- `behavior.model_overrides`: a map from a model to the model that took its table (`{"User": "MyUser"}`).
  Language code reads it with `behavior_value("model_overrides")` (`behaviorValue` in TypeScript).
  Two models that override one model are an error.

### Installed libraries

A manifest with `abi` (a `"major.minor"` string, currently `"0.2"`) and `library` (the file name; the loader adds the platform prefix and suffix) is a library.
A manifest with `host_contract` fails and names the field. The loader runs its passes; optional `[python]` and `[typescript]` sections name exports in the packaged runtime modules and retain language-contract validation. The loader resolves the hooks of the manifest with the library.
The crate is a `cdylib` built with `panic = "unwind"` (the default; the exports catch a panic and return a status) that ends with `monorm::extension!`:

```rust
monorm::extension! {
    init = my_init;                          // optional: fn(&serde_json::Value) -> Result<S, String>
    hooks { "my.hook" => my_hook };          // optional: fn(&S, &[Arg], &Context) -> Result<Value, String>
    ("my.pass", my_pass)                     // fn(&mut SchemaIr) -> Result<(), String>
}
```

The macro exports `monorm_ext_abi_version`, `monorm_ext_run_pass` and `monorm_ext_free` (ABI 0.1), and `monorm_ext_init`, `monorm_ext_drop_state` and `monorm_ext_hooks` (ABI 0.2).
`init` gets the JSON of the extension's `extension_data` entry and returns the state `S` (`()` without `init`); the engine calls `monorm_ext_drop_state` when it drops the state.
`S` must be `Send + Sync + 'static`, so that a state can cross threads.
Each hook takes the `&S` of the same `init`; a hook with another state type is a compile error.
A hook has one signature for all seven points. `monorm::abi::Value` has the tags null, bool, int, float, decimal, text, bytes, datetime (microseconds since the Unix epoch, UTC), uuid, json and date (days since 1970-01-01).
An `Err` becomes status ERROR with its text, and a panic becomes status PANIC.
`monorm_ext_init(json, len, out_state, error)` writes `error` on every status, with the failure text, or an empty buffer on OK (a null `error` is allowed); the host frees it with `monorm_ext_free` every time.
A manifest of a library lists its hooks as `[[exports]]` with `id`, `point` (1 to 7), `input` and `output` (a value type).
When the manifest has `exports`, the loader needs `monorm_ext_hooks` and, when `init` exists, `monorm_ext_drop_state`, and the hook table needs a hook of the same name for each export id. A mismatch is an error when the library opens, and it names the export. A manifest without `exports` has no hooks to resolve, so a pass-only library needs none of the three symbols.
`Plan::library(id)` gives a `Library` of a manifest with `exports`; `Library::init(&json)` gives a `State`, and `State::call(hook, &args, &context)` runs one hook. The `State` calls `monorm_ext_drop_state` once when it drops.
Schema contract 4.0 holds `Requirements.hooks` (a `HookBinding` per model, field, point and export) and `Requirements.extension_data` (JSON by extension id). A major bump resets the minor. The IR sets `schema_contract_minor` only for a feature that a later minor adds; an engine of an older minor stops at an unknown field of a record that has `deny_unknown_fields`, and reads past an unknown field of a record that has none (`FieldIr`, for example). The "newer than this engine" message comes only from an engine that knows the minor, so a field that an older engine would ignore needs a minor stamp.
Schema contract 4.0 holds `Requirements.model_views` and `Requirements.result_checks`, and the `view_source` key of an attribute.
Schema contract 5.0 removes `Requirements.file_fields` and the `file-storage` host capability: the `monorm.file-storage` extension uses `field_adapters`.
Contract 5.0 also has no `Requirements.extensions`, `Requirements.completed_passes` or `Requirements.methods`. The IR crosses the ABI as JSON, so an extension library that was built before this removal fails to parse the IR with an unknown-field error: rebuild it. After the first publish of the `monorm` crate, such a removal needs a major bump.
Schema contract 5.1 holds `FieldIr.generated` (the SQL of a generated column and `stored`). `stamp_schema_contract` sets `schema_contract_minor = 1` when a field has it. An extension library that was built before 5.1 drops the field when it runs a pass, because it parses and writes its own `FieldIr`; rebuild such a library.
Models of contract 4 fail `define` with a "schema contract 4 is older" error; regenerate them.
Schema contract 5.2 adds the argument kind `expression` to the manifest.
An attribute argument of this kind holds a schema expression.
The core checks it against its model once the model shape is final.
It gives the extension the checked engine tree (JSON), or `null` for `"none"`.
A string is the old filter language: the core reads it into the same tree and warns with the native form.
An older host fails to read a manifest with the kind `expression`; install an older release of the extension or update the ORM.
`query-defaults` declares 5.2.
`stamp_schema_contract` sets `schema_contract_minor = 2` when a read-default filter holds a shape that the old string language could not write.
These shapes are a path, `in`, `like`, a function and arithmetic.
An older engine then refuses the IR with "newer than this engine".
A filter of plain `==`, `<`, `&`, `|`, `~` and null tests keeps the old stamp.
Schema contract 5.3 adds `Attribute.open_arguments` to the manifest.
An attribute with it takes named arguments that its manifest does not list; each value is a schema expression.
It also holds `behavior.scoped_fields`, a `ScopedField` (`source`, `model`, `field`, `key`) for each column that an extension fills and checks from the scope value of `key`.
The engine fills an unset column with the scope value, accepts an equal value, and raises `ScopeMismatch` for another value.
`stamp_schema_contract` sets `schema_contract_minor = 3` when `scoped_fields` is not empty.
An older engine then refuses the IR with "newer than this engine", because it would write rows with no scope.
`scope` declares 5.3.
Schema contract 5.3 also adds `Manifest.rule_claims`, a `RuleClaim` (`attribute`, `rule_argument`, `patterns`) for each database rule shape that `pull` reads as a model attribute; `TriggerIr.replaces_rule`, the rule that a trigger replaces; and the snapshot field `Table.rules`.
The core drops a claimed rule (`DROP RULE IF EXISTS`) before it creates the triggers that replace it, and the baseline form leaves out a trigger with `replaces_rule`.
A new database has no rule, so the drop does nothing there.
`soft-delete` declares the claim.
Schema contract 5.3 also adds `Manifest.object_claims`, an `ObjectClaim` (`attribute`, `arguments`, `triggers`, `indexes`, `columns`, `checks`, `tables`) for each group of database objects that an extension generates and that `pull` reads back as one model attribute.
A pattern is a name with placeholders: `{table}` is the table of the model, and `{x}` stands for one or more identifier characters, the same text at each use.
The host finds the table that has a trigger, an index and a column for each of `triggers`, `indexes` and `columns`, with the `checks` it may have and the other `tables` it needs; every claim that matches applies, in manifest order, and a claim can match one table more than once (two trackers of one table).
An object belongs to one match only, so the claims of one attribute are alternative forms that do not exclude each other.
The host does not backtrack: a placeholder takes the first name that fits, and when a later pattern of the claim then fails, the claim does not match that table, even if other names would fit.
It leaves the claimed tables, triggers, indexes, checks, columns and the trigger functions of the claimed triggers out of the pulled schema, and writes `@@<attribute>(<arguments>)` on the model of the table.
An argument template may use `{x:field}` (the column name), `{x:pascal}`, `{x:claimed}` (the name that the pulled model gives the column) and `{x:map}` (`map: "<column>"` when the model renames the column); an empty result drops the argument.
`pull` compiles the claimed schema and compares it with the database; when it does not compile or steps remain, it falls back to the pull without the object claims and lists a gap.
The host names no extension.
`history` and `timestamps` declare claims.
Schema contract 5.3 also adds `Manifest.extension_records` and `Manifest.added_triggers`.
An `ExtensionRecord` (`source`, `model`, `kind`, `data`) is a record that an extension pass keeps for its language code and for `pull`; the host reads none of them.
An `AddedTrigger` (`model`, `trigger`) adds a trigger to a model of an earlier schema batch; `merge_definition` adds it to that model and drops the list.
`stamp_schema_contract` sets `schema_contract_minor = 3` when `extension_records` is not empty, because an older engine refuses the unknown `extension_records` field of the IR as a parse error, and the stamp turns that into the version error.
`added_triggers` needs no stamp: the IR holds the trigger in the model after the merge.
`history` uses both.
Schema contract 5.3 also lets a field adapter sit on a `Bytes` field, and adds `FieldAdapter.null_only` and `AdapterRuntime.resolve`.
A `null_only` adapter marks a column that the database cannot compare or sort. The planner refuses every expression on it except `IS NULL` and `IS NOT NULL`, at build time.
`stamp_schema_contract` sets `schema_contract_minor = 3` when an adapter has `null_only`.
`AdapterRuntime.resolve` (`option`, `setting`) makes the generator find a class: `option` names a key of `FieldAdapter.options` that holds a dotted name, and `setting` names the settings section whose `python` and `typescript` tables map a package to a module.
The longest package that is a dotted prefix of the name gives the module. A name with no entry is an error.
`value` and `input` write the class as `{class}`; the options that the generated code passes to the runtime gain `module` and `symbol`.
`proto` and `json` declare 5.3.
A `ModelView` (`model`, `source`, `root`, `row_filter`, `insert_table`) makes `model` read and write the table of `root`; `source` is the nearest parent. `row_filter` is a `field` and a list of `values`. Each value must be an enum member of `field`, or `define()` fails. The core builds the literal SQL; an extension never gives SQL text. The filter applies to root reads, joins, and update and delete targets, and `without_defaults()` does not remove it.
A `ResultCheck` (`model`, `field`, `non_null`, `allowed`, `code`) makes the engine warn when a result row breaks the check. The warning carries `code`.
An attribute with `view_source = true` declares the source model of a view. The DSL lowering finds views through this key, not through an attribute name.
An attribute with `no_table = true` marks a model that has no table. `monorm identities` gives such a model no model identity. Only a model attribute takes `view_source` and `no_table`.
An attribute with `spread = true` is written as `...Name` lines, not as `@@name(...)`.
`define()` checks each binding: the model, the field and the dependency. When the manifest of the source is in the build, it also checks the point, and that the `input` and `output` types match the field type. When the build has no manifest of the source, the source must be in `Requirements.packages`; if it is in neither, the binding is an error that names the source.
Schema contract 5.4 adds the pass phases `expansion` (before `declaration`) and `late_behavior` (after `behavior`), and `resolve` refuses an `after` id that is not a pass of the same manifest.
An older host fails to parse a manifest that uses a new phase name, so a manifest that needs them declares 5.4. The IR is unchanged.
`inherit`, `locking`, `timestamps`, `soft-delete`, `history` and `query-defaults` declare 5.4. The order of the first-party passes does not change.
A manifest of an outside extension that lists a pass of another manifest, or an unknown id, in `after` must use a phase instead: an earlier phase for the pass that runs first, or `late_behavior` for the pass that runs last.
Schema contract 5.5 adds `ColType::Duration` to the IR (an IR with a `Duration` field is stamped 5.5). The manifest format does not change, and no extension declares 5.5.
Schema contract 5.6 adds the `owns` flag to a relation in the IR (an IR with an owning relation is stamped 5.6). The manifest format does not change, and no extension declares 5.6.
Schema contract 5.7 adds `path` and `constraint` to a relation in the IR (an IR with a linked relation or a `constraint: false` relation is stamped 5.7). The manifest format does not change, and no extension declares 5.7.
Schema contract 5.8 adds the trigger fields to the IR: transition table names, a deferrable mode, a `declare` block, change helpers (`changes`), and a skip guard (an IR with any of them is stamped 5.8). The manifest format does not change, and no extension declares 5.8.
Schema contract 5.9 adds fixed source or target conditions and typed union members to relation IR. Schemas using either field are stamped 5.9. The manifest format does not change, and the generic extension declares 5.9.
Schema contract 5.10 adds neutral `behavior.write_rules` records and the `insert` write-assignment kind. IR containing either is stamped 5.10.
Model rules identify the owning model, operations, optional fields and database predicate, action, layer, skip policy and rule name.
Schema contract 5.11 adds the optional `ModelIr.managed` flag. It defaults to `true`, and an IR that contains an unmanaged model is stamped 5.11.
Unmanaged models remain readable and writable. Snapshot version 6 records their ownership so migration planners can leave their tables untouched.
Schema contract 5.12 adds `scope_settings` to the IR: the prefix, the bypass setting and value, and the role check flag of scope.
An IR with a non-default value is stamped 5.12.
The manifest format does not change, and no extension declares 5.12.
Schema contract 5.13 adds `hard_delete_setting` to the IR, the setting that a hard delete turns on. An IR with a non-empty value is stamped 5.13.
The manifest format does not change, and no extension declares 5.13.
Schema contract 5.14 adds the argument kinds `model` and `model_list` to the manifest, and `app` to a model in the IR.
The core resolves such an argument against the declared models before any pass runs, and the pass reads the model identity. A name that no model has is an error at the name.
A bare name and a quoted name both work. `model_list` takes one name or a list and keeps that shape.
The identity is the model name while a project has one app. A model that a pass makes copies `app` from the model that declares the pass.
`app` is empty for a project with one app, and an empty `app` stays out of the IR, so the IR is not stamped 5.14 or 5.15.
An older host fails to read a manifest with these kinds; install an older release of the extension or update the ORM.
Schema contract 5.15 fills `app` in the IR. A model has the identity `label.Name`, and every model name in an IR record (relation targets, `through.model`, `classes_from`, `PartitionIr.of`, behavior records) is an identity.
An IR in which any model has a non-empty `app` is stamped 5.15. The manifest format does not change, and no extension declares 5.15.
A model-name argument resolves against the declared models only. A model that a pass makes (history event, join model) cannot be named in such an argument.
A pass that makes a model needs an `app` on the model that declares it once any model has an app; the made model takes that `app`, and its table takes the app prefix.
The `scope` extension allows one key name for one type only across apps. The `write_rules` records name the model by identity.
Schema contract 5.19 adds `table_app` to a model in the IR: the label of the app whose migration history owns the table, when it is not `app`.
The `inherit` extension sets it on an override model that lives in another app than its base, because the override keeps the table of the base.
An IR in which any model has a non-empty `table_app` is stamped 5.19. An older host fails to read the field, so update the ORM.
Schema contract 5.20 adds the argument kind `union` to the manifest: `targets = { kind = "union", required = true }`.
On a field attribute, the type of the field names the union, and the attribute itself does not take the argument. On a model attribute, the argument takes the union name.
The pass reads the argument as a sorted list of model identities, so the member order has no effect.
An attribute has at most one `union` argument, and it cannot combine it with `field_type` or `member = false`.
The IR does not change, so no IR is stamped 5.20. An older host fails to read a manifest with this kind.
Schema contract 5.21 adds the key `spread` to a model attribute in the manifest.
The core turns all `...Name` lines of a model, in source order, into one declaration of that attribute, and its location is the first line.
The attribute takes one positional argument of `kind = "model_list"` and no required named argument: one line gives a name, and several lines give a list.
Two installed extensions with the key in one build are an error, and so is a spread when no installed extension has the key.
The form `@@name(...)` of such an attribute is an error that shows the lines to write.
The IR does not change, so no IR is stamped 5.21. The `inherit` manifest declares 5.21, and an older host fails to read it.
Schema contract 5.22 adds `check` to an enum in the IR: `false` when the enum has `@@storage(text, check: false)` or `@@storage(int, check: false)`, and absent in all other cases.
Only an IR with such an enum is stamped 5.22, so an older engine refuses it and does not add the `CHECK`.
The manifest format does not change. A library built before 5.22 drops the key, and the host sets it again after the pass of that library.

A version fits when its major equals the engine major and its minor is at most the engine minor.
This holds for `schema_contract` and for `abi`, and for the `abi` that the library reports.
Another major, or a newer minor, gives an error that names both versions and says what to install, even when the manifest has fields that this release does not know.
The loader runs the passes of all libraries in one pass order.
The IR records each library that ran in `Requirements.packages`: its version, its passes, its attribute names, supported `languages` and `databases`, `language_members`, `dependencies`, and `manifest_hash` (the lowercase hexadecimal SHA-256 of the raw `monorm-extension.toml` bytes).
The generated models embed this lock in their compiled schema.
The hash excludes native library bytes, so the same models work across platforms.

Run `monorm check` in CI to compare the lock against installed extension packages.
A changed version or manifest, or a missing package, fails with the locked and installed identities and a run `monorm generate` hint.
Unused installed packages add no lock requirement.
Python and npm commands discover packages as they do for generation. The standalone binary takes repeated `--extension ID=MANIFEST` options and, for generation, `--extension-module ID=MODULE` for each selected package (a Python import name or npm package name). The binding commands supply both automatically.
Use `check -o FILE` (or `--out FILE`) for a custom models path; a missing explicit path fails with a regeneration hint.
All hosts check `<schema file name>.py` (`schema.py`) and `<schema file name>.ts` (`schema.ts`) beside the schema when they carry a generated header, and skip other files.
Rust models are outside this lock check.
Python schema facades are checked through their shared `_orm_models.py`.
With no generated models file, the command compiles the schema as usual.
Generated models import every selected package's runtime module, including packages without runtime classes; `load()` and `loads()` discover and import the same modules. Definition reads their runtime members from the package lock. Definition runs no pass. It opens the native library of a package only to resolve the hooks that the schema binds to it; code generation and migrations open no library.

Each runtime module exports `MANIFEST_HASH` (Python) or `manifestHash` (TypeScript), the lowercase SHA-256 of the raw manifest bytes. `define()` compares it with the embedded stamp once per extension per definition. A changed or missing constant warns with the id, both hashes and a run `monorm generate` hint, then continues. Python uses `monorm.OrmStaleModelsWarning`, a `UserWarning` subclass (subject to Python warning filters); Node and Bun emit `OrmStaleModelsWarning`. This warning does not replace the CI lock check above.

TypeScript runtime packages and their dependencies must be synchronously loadable, without top-level await. Node requires 20.19+ on the 20.x line or 22.12+ on later lines; Bun is also supported. Prefer one runtime format. Synchronous loading resolves the package's import entry before loading it, so a dual package uses the same module and class identities as generated ESM imports.
`tests/outside-extension/` is a library in its own workspace.
It also shows the three optional keys of a field attribute in `monorm-extension.toml` (schema contract 2.2).
`field_type = "Money"` makes the attribute own that DSL type: a field of that type lowers to an `Int` placeholder, and the pass replaces it.
`member = false` makes the field no model member: lowering drops the field and keeps its declaration for the pass.
`identities = true` makes a schema that uses the attribute need model identities (`monorm identities`).
Instead of `field_type`, an argument of `kind = "union"` lets the field hold a union of models (schema contract 5.20); that library does not show it.

#### Read and expression hooks (points 5 to 7)

Point 5 gives a computed field.
The binding names the field and its `dependencies`, which are stored fields of any type.
The field is a result field of the model: a write cannot set it, and SQL cannot use it.
A read selects the dependencies only when it asks for the computed field, and the host calls the hook for each row.
A write that returns the row gives NULL for the computed field. Read the row again to get the value.

Points 6 and 7 give an expression, not a value.
The hook returns a `json` value that holds a query IR expression.
A point-6 hook serves a write assignment of `AssignValue::ExprHook`: an update assigns the expression to the field.
A point-7 hook serves a field with `ClientDefaultIr::Hook`: an insert plans the expression for each row that omits the value.
`AssignValue::Expr` and `ClientDefaultIr::Expr` store such an expression in the IR, with no hook.
The expression has no parameters, no outer query and no `EXCLUDED` row.
Only a point-6 expression or an `AssignValue::Expr` can name the columns of the row.
An assignment expression reads the row as it was before the update.
An update that sets `text` and has `slug = lower(text)` stores the lower case of the old `text`.

A hook of point 6 or 7 with `reads_context = false` runs once when the schema is generated.
The IR then stores its expression as `Expr`, and `define()` opens no library for it.
A hook that reads the context runs for each statement.

Schema contract 4.0 holds these records. An engine of an older major refuses an IR that has one of them or a hook of point 5, 6 or 7 with the "newer than this engine" message.

### Installable packages

`monorm-extension-package package <crate dir> --out <dir>` builds one extension crate for the host platform.
The `library` and `assemble` commands build one package for 3 platforms; see [Extension packages for 3 platforms](optional-packaging.md#extension-packages-for-3-platforms).
The crate has `crate-type = ["cdylib", "rlib"]`, the ABI macro and a `monorm-extension.toml` with `abi` and `library`.
The tool writes a `py3-none-<platform>` Python wheel and an npm package directory.
Each package holds the library, the manifest and the runtime module with `MANIFEST_HASH` (`manifestHash`), the SHA-256 of the manifest bytes.
`languages/python/packaging/stage.py` and `npm run assemble` in `languages/js` build the built-in extensions into the one `monorm` wheel and the one `monorm` npm package; there are no separate packages for them.
