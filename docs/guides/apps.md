# Apps: isolation, moves and splits

A project splits its schema into apps.
Each app has its own models, its own migration history and its own generated module.
This page says how to list apps, name them, move them and split them.

## Words

- **Project**: one settings file (`monorm.toml`, `[tool.monorm]` in `pyproject.toml`, or `"monorm"` in `package.json`) and the apps it lists.
- **App**: one entry file, listed in `[apps]`, plus the part files that it imports.
- **Label**: the `[apps]` key of an app. It is unique in the project, because a key is unique in a table.
- **Identity**: `label.Model`, for example `orders.Order`. It is unique in the project.
- **Module**: the generated code of one app. Its name is the entry file name: `orders.prisma` gives `orders.py`, `orders.pyi` and `orders.ts`.

## The rules

1. An app holds its own definitions. It never imports a file of another app.
2. A model keeps its own name in code. The import path keeps two `Order` models apart.
3. The label is the unique name where the project needs one: table prefixes of installed apps, identities, `ContentType`, permissions, admin URLs and migration records.
4. The build resolves every name. Nothing resolves a name at run time, so apps cost nothing at run time.
5. The project settings live in the settings file only. A `.prisma` file has no `datasource` block.
6. Migrations are logical. One migration file applies on PostgreSQL and on SQLite, with the table names of the project that applies it.

## A project

```text
shop/
  monorm.toml
  apps/
    common/common.prisma          entry file of app common
    orders/orders.prisma          entry file of app orders
    orders/orders_lines.prisma    part file of app orders
    orders/migrations/            history of app orders
```

```toml
[database]
provider = "postgresql"
url_env = "SHOP_DATABASE_URL"     # default MONORM_DATABASE_URL
scope_prefix = "tenant"

[apps]
common = "apps/common/common.prisma"
orders = "apps/orders/orders.prisma"
auth = "app:monorm-auth"          # an installed app (Python); on Node write "app:auth"
```

```prisma
// apps/orders/orders.prisma
import "orders_lines.prisma"      // a part file: it adds models to this app only

model Order {
  id    Int        @id
  shop  Shop       @relation(fields: [shopId], references: [id])   // Shop is in app common: no import
  shopId Int
  lines OrderLine[]
}
```

`Shop` gets the back field `order_set` after `generate`, with full types.
Write the back field in `common.prisma` to give it another name.

## Code

`connect(url)` at run time wins over `url_env`, so a host framework can build the URL itself (for example from Django `DATABASES`).

```python
from apps.orders.orders import Order
from apps.common.common import Shop
from monorm_apps.auth import User      # the module of an installed app
```

In TypeScript the installed app is `./monorm_apps/auth.js`.
TypeScript names the module of a schema file the same way: `generate typescript` writes `schema.ts` for `schema.prisma`, not `models.ts`.

`load()` and `loads()` (Python and TypeScript) take a `database` argument with the keys of `[database]`. It replaces the whole `[database]` table of the settings file: the keys of the file are not merged in, so give every key you need, `provider` first. [Python API](../api/python-api.md), [TypeScript API](../api/typescript-api.md)

Each module imports another app's module on first use.
Each module embeds the project config and a hash of it. Two modules from different projects fail with "run generate".

## App settings

An entry file can hold one app block. The `[apps]` entry wins over it.

```prisma
app settings {
  title = "Orders and returns"   // the admin sidebar title
  prefix = "ord_"                 // a table prefix: ord_order
  managed = false                 // every model of the app is unmanaged
  migrations = "../../db/sales"   // a shared history folder
}
```

`title` is an optional, nonblank human name for the admin sidebar. The app label still determines model identities and permissions.

A project app has no table prefix by default.
A prefix sets table names only; models keep their names.
A Django-style app sets `prefix = "orders_"` for the tables `orders_bundleversion`; only a table that does not follow `<prefix><lower-case model name>` keeps a `@@map`.

For an app with `managed = false`, `monorm drift --unmanaged --url <url> [--strict]` compares the models with the live tables and warns for each difference; `--strict` exits 1.

## Two apps with one model name

App `orders` and app `sales` both declare `Order`.

- In code: `from apps.orders.orders import Order` and `from apps.sales.sales import Order as SaleOrder`. Nothing is renamed.
- Identities: `orders.Order` and `sales.Order`.
- Tables must differ: give one app a `prefix`, or give one model a `@@map`. Two tables with one name fail the build.
- In a `.prisma` file, a plain `Order` finds the model of its own app first.
  A third app that writes a plain `Order` fails the build, because two apps match: write `orders.Order` or `sales.Order`.

## Installed apps (packages)

An installed app declares its label in its own app block, and the label is required:

```prisma
app settings {
  label = "auth"
}
```

- Its tables take the prefix `<label>_`: `auth_user`, `auth_role`.
- The `[apps]` key must equal the label. The project cannot relabel it or set its prefix.
  The label of an app block in a project app must equal its key too.
- Package authors choose a distinct label, for example `acme_billing`, not `billing`.
- The package ships its migrations folder. The project applies it unchanged, on any database.
  `makemigrations` warns before it writes a file into a package folder.
- `monorm admin init` in a project with no `[apps]` writes the table with the schema app, the installed app that ships `admin-init.json` (the auth app), and `admin`.
  It then registers the models of every installed app in the admin module (see [the admin](../apps/admin.md#start-the-admin)).

## A shared base in an installed app

An installed app can hold only abstract models.
A project app extends one of them with the identity `label.Name`:

```prisma
// monorm_common/schema.prisma, the package that holds the app
app settings {
  label = "common"
}
model Timestamped {
  created_at DateTime @default(now())
  @@inherit.abstract
}
```

```toml
[apps]
main = "schema.prisma"
common = "app:monorm-common"     # on Node write "app:<npm package>"
```

```prisma
// schema.prisma, app main
model Post {
  id Int @id
  @@inherit.extends("common.Timestamped")
}
```

`Post` gets `created_at`; the app `common` has no table and no migration.
See [the inherit extension](../extensions/inherit.md#a-base-in-another-app).

## Move an app to another project

1. Copy the app folder (entry file, part files, migrations folder), or install its package.
2. Add one line to `[apps]` of the new project.
3. Run `monorm generate`, then `monorm migrate`.

The schema and the migrations move unchanged.
A model of another app that the moved app names must exist in the new project, else the build fails with "is its app in [apps]?".

## Split one app into two

Example: move `Invoice` from app `orders` to a new app `billing`.

1. Create `apps/billing/billing.prisma` and move the `Invoice` model into it.
2. Add `billing = "apps/billing/billing.prisma"` to `[apps]`.
3. Keep the table. What `makemigrations` writes depends on the table prefixes:
   - No prefix on either app: the table stays `invoice`. It writes one move and no SQL.
   - The same prefix on both apps: the table stays. It writes one move.
   - A prefix on `orders` and none on `billing`: add `@@map("<old table>")` to `Invoice`, for example `@@map("ord_invoice")`. It writes a move and an alter, and no SQL.
   - Two different prefixes and no `@@map`: the table name changes. It writes a new table and drops the old one, and `migrate` needs `--allow-destructive`. The rows stay in the old table, so do not do this on a table with data. Use the same prefix or a `@@map`.
4. Run `monorm identities --rename orders.Invoice=billing.Invoice`. The `ContentType` value stays.
   A project that has no `monorm.identities.json` does not need this step.
5. Run `monorm makemigrations`. The `billing` history takes `Invoice` with a state-only move. The `orders` history gets no new file.
6. Run `monorm generate`. Change imports from `apps.orders.orders` to `apps.billing.billing`.

A merge of two apps is the same steps the other way.

## Upgrade from 0.1.x

The steps are the [upgrade guide](../../CHANGELOG.md#upgrade-guide-01x-to-apps) in the CHANGELOG. They keep the tables and rows of a project, and they move the rows of the auth and admin tables when those had no prefix. A test runs the blocks of the guide on SQLite and PostgreSQL, for both layouts, on databases that the 0.1.5 release made.

## Errors

| Error | Fix |
|---|---|
| `Order is ambiguous: write orders.Order or sales.Order` | Write the qualified name. |
| `orders.Order and sales.Order both use the table \`order\`` | Add a `prefix` or a `@@map`. |
| `the package declares the label auth ..., so its [apps] key must be auth, not identity` | Use the declared label as the key. |
| `the app block of orders.prisma has the label sales, which differs from the [apps] key orders` | Use one label for both. |
| `apps.auth.prefix is not allowed on an installed app` | Remove it. |
| `unknown type Shop ... is its app in [apps]?` | Add the app. |
| `datasource is not a schema block; put provider and the other keys under [database] in monorm.toml` | Move the keys. |
| `the app modules orders and common were generated from different projects; run monorm generate` | Run `monorm generate`. |
| `scope() needs a loaded app module: import a generated app module first` | Import an app module before `scope()`. |
