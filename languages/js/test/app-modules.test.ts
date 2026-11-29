/** Generated per-app modules at run time: import order, the early-use error, the hash check and the whole registry after connect(). */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { test } from "node:test";
import ts from "typescript";
import { main as cli } from "../src/cli.js";
import { scratch } from "./scratch.js";

const runtime = join(import.meta.dirname, "..", "src", "index.js");

const COMMON = `model Shop {
  id Int @id
  name String
}
`;
const ORDERS = `model Order {
  id Int @id
  shop Shop @relation(fields: [shopId], references: [id])
  shopId Int
}
`;

/** Writes a project of the given apps (label to schema text), generates its modules and transpiles them to JavaScript beside the sources. */
async function projectOf(t: { after(fn: () => void): void }, apps: Record<string, string>): Promise<string> {
  const dir = scratch("node-app-modules-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "package.json"), '{"type":"module"}');
  const entries = Object.keys(apps).map((label) => `${label} = "apps/${label}/${label}.prisma"\n`).join("");
  writeFileSync(join(dir, "monorm.toml"), `[database]\nprovider = "sqlite"\n\n[apps]\n${entries}`);
  for (const [label, text] of Object.entries(apps)) {
    mkdirSync(join(dir, "apps", label), { recursive: true });
    writeFileSync(join(dir, "apps", label, `${label}.prisma`), text);
  }
  const before = process.cwd();
  process.chdir(dir);
  try {
    assert.equal(await cli(["generate", "typescript", "--import", runtime]), 0);
  } finally {
    process.chdir(before);
  }
  for (const label of Object.keys(apps)) {
    const file = join(dir, "apps", label, `${label}.ts`);
    const out = ts.transpileModule(readFileSync(file, "utf8"), { compilerOptions: { module: ts.ModuleKind.ES2022, target: ts.ScriptTarget.ES2022 } });
    writeFileSync(join(dir, "apps", label, `${label}.js`), out.outputText);
  }
  return dir;
}

/** The two-app project of the cases below. */
async function project(t: { after(fn: () => void): void }): Promise<string> {
  return projectOf(t, { common: COMMON, orders: ORDERS });
}

/** Runs a script in a fresh process, so each run has its own registry. */
function run(dir: string, source: string): string {
  const file = join(dir, "run.mjs");
  writeFileSync(file, source);
  return execFileSync(process.execPath, [file], { cwd: dir, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
}

const SCRIPT = (first: string[]) => `
const mods = {};
for (const l of ${JSON.stringify(first)}) mods[l] = await import("./apps/" + l + "/" + l + ".js");
const { connect } = await import(${JSON.stringify(pathToFileURL(runtime).href)});
const db = await connect("sqlite://:memory:");
try {
  const Shop = (mods.common ??= await import("./apps/common/common.js")).Shop;
  const Order = (mods.orders ??= await import("./apps/orders/orders.js")).Order;
  await db.createTables();
  await Shop.objects.insert({ id: 1, name: "Acme" });
  await Order.objects.insert({ id: 7, shopId: 1 });
  const order = await Order.objects.get(Order.id.eq(7));
  console.log(JSON.stringify([db.registry.get("common.Shop").model === Shop, db.registry.get("orders.Order").model === Order, order.shopId]));
} finally { await db.close(); }
`;

// case: app_modules::import_order_does_not_matter_and_the_registry_is_whole_after_connect
test("import order does not matter and the registry is whole after connect", async (t) => {
  const dir = await project(t);
  for (const first of [["orders", "common"], ["common", "orders"], ["orders"], ["common"]]) {
    assert.equal(run(dir, SCRIPT(first)), "[true,true,1]", first.join(","));
  }
});

// case: app_modules::a_lookup_before_the_module_of_a_relation_target_is_imported_names_the_module
test("a use before the module of a relation target is imported names the module", async (t) => {
  const dir = await project(t);
  const out = run(dir, `
const { Order } = await import("./apps/orders/orders.js");
try { await Order.objects.get(Order.id.eq(1)); console.log("no error"); } catch (e) { console.log(e.message); }
`);
  assert.match(out, /common/);
  assert.match(out, /import/i);
});

// case: app_modules::two_modules_with_different_config_hashes_fail_with_run_generate
test("two modules with different config hashes fail with run generate", async (t) => {
  const dir = await project(t);
  const file = join(dir, "apps", "common", "common.js");
  writeFileSync(file, readFileSync(file, "utf8").replace(/hash: "[0-9a-f]+"/, 'hash: "0000000000000000"'));
  const out = run(dir, `
const { connect } = await import(${JSON.stringify(pathToFileURL(runtime).href)});
try {
  await import("./apps/orders/orders.js");
  await import("./apps/common/common.js");
  await connect("sqlite://:memory:");
  console.log("no error");
} catch (e) { console.log(e.message); }
`);
  assert.match(out, /run generate/);
});

// case: app_modules::two_apps_with_one_model_name_import_under_their_own_names
test("two apps with one model name import under their own names", async (t) => {
  const dir = await projectOf(t, {
    orders: 'app settings {\n  prefix = "ord_"\n}\nmodel Order {\n  id Int @id\n}\n',
    sales: "model Order {\n  id Int @id\n}\n",
  });
  const out = run(dir, `
const { Order } = await import("./apps/orders/orders.js");
const { Order: SaleOrder } = await import("./apps/sales/sales.js");
const { connect } = await import(${JSON.stringify(pathToFileURL(runtime).href)});
const db = await connect("sqlite://:memory:");
try {
  await db.createTables();
  await Order.objects.insert({ id: 1 });
  await SaleOrder.objects.insert({ id: 1 });
  await SaleOrder.objects.insert({ id: 2 });
  console.log(JSON.stringify([Order._meta.label, SaleOrder._meta.label, Order !== SaleOrder, (await Order.objects.all()).length, (await SaleOrder.objects.all()).length]));
} finally { await db.close(); }
`);
  assert.equal(out, '["orders.Order","sales.Order",true,1,2]');
});

const RT = JSON.stringify(pathToFileURL(runtime).href);

// case: app_modules::scope_fails_while_a_module_of_the_project_is_not_imported
test("scope fails while a module of the project is not imported", async (t) => {
  const dir = await project(t);
  const out = run(dir, `
const { scope } = await import(${RT});
await import("./apps/orders/orders.js");
try { await scope({ tenant: 1 }, () => 1); console.log("no error"); } catch (e) { console.log(e.message); }
`);
  assert.match(out, /scope\(\)/);
  assert.match(out, /common/);
});

// case: app_modules::the_generated_modules_of_two_apps_with_one_model_name_type_check
test("the generated modules of two apps with one model name type check", async (t) => {
  const dir = await projectOf(t, {
    common: COMMON,
    orders: 'app settings {\n  prefix = "ord_"\n}\nmodel Order {\n  id Int @id\n  shop Shop @relation(fields: [shopId], references: [id])\n  shopId Int\n}\n',
    sales: "model Order {\n  id Int @id\n}\n",
  });
  const use = join(dir, "use.ts");
  writeFileSync(use, [
    'import { Order } from "./apps/orders/orders.js";',
    'import { Order as SaleOrder } from "./apps/sales/sales.js";',
    'import type { Shop } from "./apps/common/common.js";',
    'export const a: Promise<number> = Order.objects.get(Order.id.eq(1)).then((o) => o!.shopId);',
    'export type ShopName = Shop["name"];',
    'export const b: Promise<number> = SaleOrder.objects.get(SaleOrder.id.eq(1)).then((o) => o!.id);',
    "",
  ].join("\n"));
  const files = [use, ...["common", "orders", "sales"].map((label) => join(dir, "apps", label, `${label}.ts`))];
  const options: ts.CompilerOptions = { module: ts.ModuleKind.NodeNext, moduleResolution: ts.ModuleResolutionKind.NodeNext, target: ts.ScriptTarget.ES2022, strict: true, skipLibCheck: true, noEmit: true };
  const program = ts.createProgram(files, options);
  const errors = ts.getPreEmitDiagnostics(program).map((d) => ts.flattenDiagnosticMessageText(d.messageText, "\n"));
  assert.deepEqual(errors, []);
});

// case: apps::dash_o_names_the_module_of_the_one_app_that_has_models
test("-o names the module of the one app that has models", async (t) => {
  const dir = scratch("node-dash-o-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  writeFileSync(join(dir, "package.json"), '{"type":"module"}');
  writeFileSync(join(dir, "schema-ts.prisma"), "");
  writeFileSync(join(dir, "monorm.toml"), '[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema-ts.prisma"\nauth = "app:auth"\n');
  const before = process.cwd();
  process.chdir(dir);
  try {
    assert.equal(await cli(["generate", "typescript", "-o", "models.ts", "--import", runtime]), 0);
  } finally {
    process.chdir(before);
  }
  assert.match(readFileSync(join(dir, "models.ts"), "utf8"), /User/);
  assert.throws(() => readFileSync(join(dir, "monorm_apps", "auth.ts")));
});
