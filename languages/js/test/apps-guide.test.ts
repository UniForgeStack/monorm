/** Each example of docs/guides/apps.md, run through the command line the guide names. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test, type TestContext } from "node:test";
import ts from "typescript";
import { scratch } from "./scratch.js";

const cliFile = join(import.meta.dirname, "..", "src", "cli.js");
const runtime = join(import.meta.dirname, "..", "src", "index.js");

const PROJECT_TOML = `[database]
provider = "postgresql"
url_env = "SHOP_DATABASE_URL"
scope_prefix = "tenant"

[apps]
common = "apps/common/common.prisma"
orders = "apps/orders/orders.prisma"
auth = "app:auth"
`;
const COMMON = "model Shop {\n  id Int @id\n  name String\n}\n";
const ORDERS = `import "orders_lines.prisma"

model Order {
  id     Int  @id
  shop   Shop @relation(fields: [shopId], references: [id])
  shopId Int
  lines  OrderLine[]
}
`;
const ORDER_LINES = "model OrderLine {\n  id Int @id\n  orderId Int\n  order Order @relation(fields: [orderId], references: [id])\n}\n";
const SQLITE = '[database]\nprovider = "sqlite"\n\n';

function dirOf(t: TestContext): string {
  const dir = scratch("node-apps-guide-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "package.json"), '{"type":"module"}');
  return dir;
}

function write(root: string, files: Record<string, string>): void {
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), text);
  }
}

interface Done {
  status: number;
  stdout: string;
  stderr: string;
}

function monorm(root: string, ...args: string[]): Done {
  const done = spawnSync(process.execPath, [cliFile, ...args], { cwd: root, encoding: "utf8", timeout: 120_000 });
  return { status: done.status ?? -1, stdout: done.stdout, stderr: done.stderr };
}

function buildError(root: string, toml: string, files: Record<string, string>): string {
  write(root, { "monorm.toml": toml, ...files });
  const done = monorm(root, "compile");
  assert.notEqual(done.status, 0, done.stdout);
  return done.stdout + done.stderr;
}

interface ModelIr {
  app: string;
  name: string;
  table: string;
  relations: { name: string }[];
}

function compiled(root: string): Record<string, ModelIr> {
  const done = monorm(root, "compile", "-o", "ir.json");
  assert.equal(done.status, 0, done.stderr);
  const ir = JSON.parse(readFileSync(join(root, "ir.json"), "utf8")) as { models: ModelIr[] };
  return Object.fromEntries(ir.models.map((m) => [`${m.app}.${m.name}`, m]));
}

function history(root: string, folder: string): string[][] {
  const dir = join(root, folder);
  return readdirSync(dir)
    .filter((f) => f.endsWith(".json"))
    .sort()
    .flatMap((f) => (JSON.parse(readFileSync(join(dir, f), "utf8")) as { operations: Record<string, unknown>[] }).operations.map((op) => Object.keys(op)));
}

/** Transpiles each generated `.ts` file under `root` to a `.js` file beside it. */
function transpile(root: string, files: string[]): void {
  for (const file of files) {
    const out = ts.transpileModule(readFileSync(join(root, file), "utf8"), { compilerOptions: { module: ts.ModuleKind.ES2022, target: ts.ScriptTarget.ES2022 } });
    writeFileSync(join(root, file.replace(/\.ts$/, ".js")), out.outputText);
  }
}

function node(root: string, source: string): Done {
  writeFileSync(join(root, "run.mjs"), source);
  const done = spawnSync(process.execPath, [join(root, "run.mjs")], { cwd: root, encoding: "utf8", timeout: 120_000 });
  return { status: done.status ?? -1, stdout: done.stdout, stderr: done.stderr };
}

const generate = (root: string) => monorm(root, "generate", "typescript", "--import", runtime);

// case: apps_guide::the_project_of_the_guide_builds_and_the_part_file_joins_its_app
test("the project of the guide builds and the part file joins its app", (t) => {
  const root = dirOf(t);
  write(root, { "monorm.toml": PROJECT_TOML, "apps/common/common.prisma": COMMON, "apps/orders/orders.prisma": ORDERS, "apps/orders/orders_lines.prisma": ORDER_LINES });
  const models = compiled(root);
  for (const id of ["common.Shop", "orders.Order", "orders.OrderLine", "auth.User"]) assert.ok(id in models, id);
  assert.deepEqual(models["common.Shop"]!.relations.map((r) => r.name), ["order_set"]);
  assert.equal(models["auth.User"]!.table, "auth_user");
  assert.equal(models["orders.Order"]!.table, "order");
});

// case: apps_guide::the_code_imports_each_model_from_the_module_of_its_app
test("the code imports each model from the module of its app", (t) => {
  const root = dirOf(t);
  write(root, { "monorm.toml": PROJECT_TOML, "apps/common/common.prisma": COMMON, "apps/orders/orders.prisma": ORDERS, "apps/orders/orders_lines.prisma": ORDER_LINES });
  assert.equal(generate(root).status, 0);
  transpile(root, ["apps/orders/orders.ts", "apps/common/common.ts", "monorm_apps/auth.ts"]);
  const done = node(root, `
import { Order } from "./apps/orders/orders.js";
import { Shop } from "./apps/common/common.js";
import "./monorm_apps/auth.js";
const id = (m) => m._meta.appLabel + "." + m._meta.name;
console.log(JSON.stringify([id(Order), id(Shop)]));
`);
  assert.equal(done.status, 0, done.stderr);
  assert.equal(done.stdout.trim(), '["orders.Order","common.Shop"]');
  assert.ok(existsSync(join(root, "monorm_apps/auth.ts")));
});

// case: apps_guide::the_app_settings_block_sets_prefix_managed_and_migrations
test("the app settings block sets prefix managed and migrations", (t) => {
  const root = dirOf(t);
  const block = 'app settings {\n  prefix = "ord_"\n  managed = false\n  migrations = "../../db/sales"\n}\n';
  write(root, { "monorm.toml": `${SQLITE}[apps]\norders = "apps/orders/orders.prisma"\n`, "apps/orders/orders.prisma": `${block}model Order {\n  id Int @id\n}\n` });
  assert.equal(compiled(root)["orders.Order"]!.table, "ord_order");
  assert.equal(monorm(root, "makemigrations").status, 0);
  assert.ok(existsSync(join(root, "db/sales")) && !existsSync(join(root, "apps/orders/migrations")));
  write(root, { "monorm.toml": `${SQLITE}[apps]\norders = { path = "apps/orders/orders.prisma", prefix = "o_" }\n` });
  assert.equal(compiled(root)["orders.Order"]!.table, "o_order");
});

// case: apps_guide::drift_unmanaged_warns_for_each_difference_and_strict_exits_one
test("drift unmanaged warns for each difference and strict exits one", (t) => {
  const root = dirOf(t);
  const url = `sqlite://${join(root, "legacy.db")}`;
  write(root, { "monorm.toml": `${SQLITE}[apps]\nlegacy = "legacy.prisma"\n`, "legacy.prisma": "model Account {\n  id Int @id\n}\n" });
  assert.equal(monorm(root, "makemigrations").status, 0);
  assert.equal(monorm(root, "--url", url, "migrate").status, 0);
  write(root, { "monorm.toml": `${SQLITE}[apps]\nlegacy = { path = "legacy.prisma", managed = false }\n`, "legacy.prisma": "model Account {\n  id Int @id\n  name String\n}\n" });
  const loose = monorm(root, "--url", url, "drift", "--unmanaged");
  const strict = monorm(root, "--url", url, "drift", "--unmanaged", "--strict");
  assert.equal(loose.status, 0);
  assert.match(loose.stdout + loose.stderr, /name/);
  assert.equal(strict.status, 1);
});

// case: apps_guide::two_apps_with_one_model_name_keep_the_name_and_get_two_identities
test("two apps with one model name keep the name and get two identities", (t) => {
  const root = dirOf(t);
  write(root, {
    "monorm.toml": `${SQLITE}[apps]\norders = "apps/orders/orders.prisma"\nsales = { path = "apps/sales/sales.prisma", prefix = "s_" }\n`,
    "apps/orders/orders.prisma": "model Order {\n  id Int @id\n}\n",
    "apps/sales/sales.prisma": "model Order {\n  id Int @id\n}\n",
  });
  const models = compiled(root);
  assert.deepEqual([models["orders.Order"]!.name, models["sales.Order"]!.name], ["Order", "Order"]);
  assert.deepEqual([models["orders.Order"]!.table, models["sales.Order"]!.table], ["order", "s_order"]);
  assert.equal(generate(root).status, 0);
  transpile(root, ["apps/orders/orders.ts", "apps/sales/sales.ts"]);
  const done = node(root, `
import { Order } from "./apps/orders/orders.js";
import { Order as SaleOrder } from "./apps/sales/sales.js";
const id = (m) => m._meta.appLabel + "." + m._meta.name;
console.log(JSON.stringify([id(Order), id(SaleOrder)]));
`);
  assert.equal(done.status, 0, done.stderr);
  assert.equal(done.stdout.trim(), '["orders.Order","sales.Order"]');
});

// case: apps_guide::a_third_app_that_writes_a_plain_name_two_apps_have_must_qualify_it
test("a third app that writes a plain name two apps have must qualify it", (t) => {
  const root = dirOf(t);
  const toml = `${SQLITE}[apps]\norders = "o.prisma"\nsales = { path = "s.prisma", prefix = "s_" }\nbilling = "b.prisma"\n`;
  const files = {
    "o.prisma": "model Order {\n  id Int @id\n}\n",
    "s.prisma": "model Order {\n  id Int @id\n}\n",
    "b.prisma": "model Invoice {\n  id Int @id\n  orderId Int\n  order Order @relation(fields: [orderId], references: [id])\n}\n",
  };
  assert.match(buildError(root, toml, files), /Order is ambiguous: write orders\.Order or sales\.Order/);
  write(root, { "b.prisma": files["b.prisma"].replace("order Order", "order orders.Order") });
  assert.equal(monorm(root, "compile").status, 0);
});

// case: apps_guide::two_tables_of_one_name_fail_the_build_until_a_prefix_or_a_map_separates_them
test("two tables of one name fail the build until a prefix or a map separates them", (t) => {
  const root = dirOf(t);
  const files = { "o.prisma": "model Order {\n  id Int @id\n}\n", "s.prisma": "model Order {\n  id Int @id\n}\n" };
  assert.match(buildError(root, `${SQLITE}[apps]\norders = "o.prisma"\nsales = "s.prisma"\n`, files), /orders\.Order and sales\.Order both use the table `order`/);
  write(root, { "s.prisma": 'model Order {\n  id Int @id\n  @@map("sale_order")\n}\n' });
  assert.equal(compiled(root)["sales.Order"]!.table, "sale_order");
});

// case: apps_guide::an_installed_app_takes_its_label_as_the_key_and_as_the_table_prefix
test("an installed app takes its label as the key and as the table prefix", (t) => {
  const root = dirOf(t);
  write(root, { "monorm.toml": `${SQLITE}[apps]\nauth = "app:auth"\n` });
  assert.equal(compiled(root)["auth.Role"]!.table, "auth_role");
  const key = buildError(root, `${SQLITE}[apps]\nidentity = "app:auth"\n`, {});
  assert.match(key, /must be `auth`, not `identity`/);
  const prefix = buildError(root, `${SQLITE}[apps]\nauth = { path = "app:auth", prefix = "x_" }\n`, {});
  assert.ok(prefix.includes("prefix") && prefix.includes("installed app"), prefix);
});

// case: apps_guide::the_label_in_an_app_block_must_equal_the_key_of_the_app
test("the label in an app block must equal the key of the app", (t) => {
  const root = dirOf(t);
  const error = buildError(root, `${SQLITE}[apps]\norders = "apps/orders/orders.prisma"\n`, { "apps/orders/orders.prisma": 'app settings {\n  label = "sales"\n}\nmodel Order {\n  id Int @id\n}\n' });
  assert.ok(error.includes("has the label `sales`, which differs from the [apps] key `orders`"), error);
});

// case: apps_guide::a_moved_app_builds_in_a_new_project_with_one_line_and_needs_the_apps_it_names
test("a moved app builds in a new project with one line and needs the apps it names", (t) => {
  const root = dirOf(t);
  write(root, {
    "old/monorm.toml": `${SQLITE}[apps]\ncommon = "apps/common/common.prisma"\norders = "apps/orders/orders.prisma"\n`,
    "old/apps/common/common.prisma": COMMON,
    "old/apps/orders/orders.prisma": ORDERS.replace('import "orders_lines.prisma"\n\n', "").replace("  lines  OrderLine[]\n", ""),
  });
  const old = join(root, "old");
  assert.equal(monorm(old, "makemigrations").status, 0);
  const next = join(root, "new");
  write(next, { "monorm.toml": `${SQLITE}[apps]\norders = "apps/orders/orders.prisma"\n` });
  const copy = (dir: string): void => {
    for (const entry of readdirSync(join(old, dir), { withFileTypes: true })) {
      const rel = join(dir, entry.name);
      if (entry.isDirectory()) copy(rel);
      else write(next, { [rel]: readFileSync(join(old, rel), "utf8") });
    }
  };
  copy("apps/orders");
  const stderr = monorm(next, "compile").stderr;
  assert.ok(stderr.includes("unknown type Shop") && stderr.includes("is its app in [apps]?"), stderr);
  write(next, { "monorm.toml": `${SQLITE}[apps]\ncommon = "apps/common/common.prisma"\norders = "apps/orders/orders.prisma"\n`, "apps/common/common.prisma": COMMON });
  assert.equal(monorm(next, "compile").status, 0);
  assert.ok(existsSync(join(next, "apps/orders/migrations")));
});

const ORDERS_ENTRY = '"apps/orders/orders.prisma"';
const BILLING = '"apps/billing/billing.prisma"';
const withPrefix = (prefix: string): string => `{ path = "apps/billing/billing.prisma", prefix = "${prefix}" }`;

function split(root: string, orders: string, billing: string, extra: string): Done {
  write(root, { "monorm.toml": `${SQLITE}[apps]\norders = ${orders}\n`, "apps/orders/orders.prisma": "model Order {\n  id Int @id\n}\n\nmodel Invoice {\n  id Int @id\n  total Int\n}\n" });
  assert.equal(monorm(root, "makemigrations").status, 0);
  write(root, {
    "monorm.toml": `${SQLITE}[apps]\norders = ${orders}\nbilling = ${billing}\n`,
    "apps/orders/orders.prisma": "model Order {\n  id Int @id\n}\n",
    "apps/billing/billing.prisma": `model Invoice {\n  id Int @id\n  total Int\n${extra}}\n`,
  });
  return monorm(root, "makemigrations");
}

// case: apps_guide::the_split_without_prefixes_writes_one_move_and_no_sql
test("the split without prefixes writes one move and no sql", (t) => {
  const root = dirOf(t);
  assert.equal(split(root, ORDERS_ENTRY, BILLING, "").status, 0);
  assert.deepEqual(history(root, "apps/billing/migrations"), [["move_model"]]);
  assert.deepEqual(readdirSync(join(root, "apps/orders/migrations")).filter((f) => f.startsWith("0002")), []);
});

// case: apps_guide::the_split_into_an_app_with_the_same_prefix_writes_one_move
test("the split into an app with the same prefix writes one move", (t) => {
  const root = dirOf(t);
  const orders = '{ path = "apps/orders/orders.prisma", prefix = "ord_" }';
  assert.equal(split(root, orders, withPrefix("ord_"), "").status, 0);
  assert.deepEqual(history(root, "apps/billing/migrations"), [["move_model"]]);
});

// case: apps_guide::the_split_out_of_a_prefixed_app_keeps_the_table_with_a_map_and_a_move_and_an_alter
test("the split out of a prefixed app keeps the table with a map and a move and an alter", (t) => {
  const root = dirOf(t);
  const orders = '{ path = "apps/orders/orders.prisma", prefix = "ord_" }';
  assert.equal(split(root, orders, BILLING, '  @@map("ord_invoice")\n').status, 0);
  assert.deepEqual(history(root, "apps/billing/migrations"), [["move_model"], ["alter_model"]]);
});

// case: apps_guide::the_split_into_an_app_with_another_prefix_creates_a_new_table_and_drops_the_old_one
test("the split into an app with another prefix creates a new table and drops the old one", (t) => {
  const root = dirOf(t);
  const orders = '{ path = "apps/orders/orders.prisma", prefix = "ord_" }';
  const done = split(root, orders, withPrefix("bill_"), "");
  assert.ok((done.stdout + done.stderr).includes("needs --allow-destructive"), done.stdout + done.stderr);
  assert.deepEqual(history(root, "apps/billing/migrations"), [["create_model"]]);
});

// case: apps_guide::identities_rename_keeps_the_content_type_value_of_the_moved_model
test("identities rename keeps the content type value of the moved model", (t) => {
  const root = dirOf(t);
  write(root, {
    "monorm.toml": `${SQLITE}[apps]\norders = "apps/orders/orders.prisma"\nbilling = "apps/billing/billing.prisma"\n`,
    "apps/orders/orders.prisma": "model Invoice {\n  id Int @id\n}\n",
    "apps/billing/billing.prisma": "model Other {\n  id Int @id\n}\n",
  });
  assert.equal(monorm(root, "identities").status, 0);
  type Manifest = { entries: { id: number; model: string }[] };
  const before = JSON.parse(readFileSync(join(root, "monorm.identities.json"), "utf8")) as Manifest;
  write(root, { "apps/orders/orders.prisma": "", "apps/billing/billing.prisma": "model Other {\n  id Int @id\n}\n\nmodel Invoice {\n  id Int @id\n}\n" });
  const done = monorm(root, "identities", "--rename", "orders.Invoice=billing.Invoice");
  assert.equal(done.status, 0, done.stderr);
  assert.ok(done.stdout.includes("billing.Invoice"));
  const after = JSON.parse(readFileSync(join(root, "monorm.identities.json"), "utf8")) as Manifest;
  assert.deepEqual(
    after.entries.filter((e) => e.model === "billing.Invoice").map((e) => e.id),
    before.entries.filter((e) => e.model === "orders.Invoice").map((e) => e.id),
  );
});

// case: apps_guide::the_error_table_names_the_datasource_block_the_fix
test("the error table names the datasource block the fix", (t) => {
  const root = dirOf(t);
  const error = buildError(root, '[apps]\nmain = "schema.prisma"\n', { "schema.prisma": 'datasource db {\n  provider = "sqlite"\n}\nmodel A {\n  id Int @id\n}\n' });
  assert.ok(error.includes("datasource is not a schema block; put provider and the other keys under [database]"), error);
});
