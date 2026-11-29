/** Names across apps: an enum or a model that two apps declare with one name stays separate in modules, in the registry and in `@@query_set`. */
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import ts from "typescript";
import { main as cli } from "../src/cli.js";
import { load, Registry } from "../src/index.js";
import { scratch } from "./scratch.js";

const runtime = join(import.meta.dirname, "..", "src", "index.js");

/** A query set class of one app: it extends `QuerySet` of the model of its own app. */
const queries = (label: string): string => `import { QuerySet } from ${JSON.stringify(runtime)};\nimport type { OrderSpec } from "./${label}.js";\nexport class OrderQueries extends QuerySet<OrderSpec> {}\n`;

const TOML = '[database]\nprovider = "postgresql"\n\n[apps]\nshop = "shop/shop.prisma"\ncrm = { path = "crm/crm.prisma", prefix = "crm_" }\n';
const FILES: Record<string, string> = {
  "package.json": '{"type":"module"}',
  "shop/shop.prisma": 'enum Status {\n  OPEN\n  CLOSED\n}\nmodel Order {\n  id Int @id\n  status Status\n  @@query_set("OrderQueries")\n}\n',
  "shop/queries.ts": queries("shop"),
  "crm/queries.ts": queries("crm"),
  "crm/crm.prisma": 'enum Status {\n  NEW\n  OLD\n  @@map("crm_status")\n}\nmodel Order {\n  id Int @id\n  status Status\n  @@query_set("OrderQueries")\n}\n',
};

async function generate(dir: string, args: string[] = []): Promise<void> {
  const before = process.cwd();
  process.chdir(dir);
  try {
    assert.equal(await cli(["generate", "typescript", "--import", runtime, ...args]), 0);
  } finally {
    process.chdir(before);
  }
}

function write(dir: string, files: Record<string, string>): void {
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(join(dir, path, ".."), { recursive: true });
    writeFileSync(join(dir, path), text);
  }
}

/** The two-app project of the cases below, generated, with each module transpiled to JavaScript beside its source. */
async function project(t: { after(fn: () => void): void }): Promise<string> {
  const dir = scratch("node-apps-names-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  write(dir, { ...FILES, "monorm.toml": TOML });
  await generate(dir);
  for (const label of ["shop", "crm"]) {
    for (const name of [label, "queries"]) {
      const source = readFileSync(join(dir, label, `${name}.ts`), "utf8");
      const out = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.ES2022, target: ts.ScriptTarget.ES2022 } });
      writeFileSync(join(dir, label, `${name}.js`), out.outputText);
    }
  }
  return dir;
}

function run(dir: string, source: string): string {
  const file = join(dir, "run.mjs");
  writeFileSync(file, source);
  return execFileSync(process.execPath, [file], { cwd: dir, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
}

// case: apps_names::each_app_module_exports_its_own_enum
test("each app module exports its own enum", async (t) => {
  const dir = await project(t);
  const out = run(dir, `
const shop = await import("./shop/shop.js");
const crm = await import("./crm/crm.js");
console.log(JSON.stringify([Object.keys(shop.Status), Object.keys(crm.Status), shop.Status !== crm.Status]));
`);
  assert.equal(out, '[["OPEN","CLOSED"],["NEW","OLD"],true]');
});

// case: apps_names::the_generated_modules_of_two_apps_with_one_enum_name_type_check
test("the generated modules of two apps with one enum name type check", async (t) => {
  const dir = await project(t);
  const use = join(dir, "use.ts");
  writeFileSync(use, [
    'import { Status, Order } from "./shop/shop.js";',
    'import { Status as CrmStatus, Order as CrmOrder } from "./crm/crm.js";',
    'export const a: "OPEN" | "CLOSED" = Status.OPEN;',
    'export const b: "NEW" | "OLD" = CrmStatus.NEW;',
    "export const c = [Order, CrmOrder];",
    "",
  ].join("\n"));
  const files = [use, ...["shop", "crm"].flatMap((app) => [join(dir, app, `${app}.ts`), join(dir, app, "queries.ts")])];
  const options: ts.CompilerOptions = { module: ts.ModuleKind.NodeNext, moduleResolution: ts.ModuleResolutionKind.NodeNext, target: ts.ScriptTarget.ES2022, strict: true, skipLibCheck: true, noEmit: true };
  const errors = ts.getPreEmitDiagnostics(ts.createProgram(files, options)).map((d) => ts.flattenDiagnosticMessageText(d.messageText, "\n"));
  assert.deepEqual(errors, []);
});

// case: apps_names::a_query_set_is_found_by_the_model_of_its_own_app
test("a query set is found by the model of its own app", async (t) => {
  const dir = await project(t);
  const pairs: [string, string][] = [["shop", "crm"], ["crm", "shop"]];
  for (const [app, other] of pairs) {
    const text = readFileSync(join(dir, app, `${app}.ts`), "utf8");
    assert.equal(text.match(/^import \* as _q\d+ from /gm)?.length, 1, app);
    assert.doesNotMatch(text, new RegExp(`${other}/queries`), app);
  }
});

// case: apps_names::a_key_is_an_identity_and_a_plain_name_works_where_it_is_unique
test("a key is an identity and a plain name works where it is unique", async (t) => {
  const dir = await project(t);
  const models = load(join(dir, "monorm.toml"), { registry: new Registry() });
  assert.notEqual(models["shop.Order"], models["crm.Order"]);
  assert.equal(models["Order"], undefined);
  assert.ok(!("Order" in models));
  assert.deepEqual(Object.keys(models).sort(), ["crm.Order", "shop.Order"]);
});

// case: apps_names::a_one_app_project_keys_by_identity_and_by_the_plain_name
test("a one-app project keys by identity and by the plain name", (t) => {
  const dir = scratch("node-apps-names-one-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  write(dir, { "monorm.toml": '[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema.prisma"\n', "schema.prisma": "model User {\n  id Int @id\n}\n" });
  const models = load(join(dir, "monorm.toml"), { registry: new Registry() });
  assert.equal(models["main.User"], models["User"]);
  assert.deepEqual(Object.keys(models), ["main.User"]);
});

// case: apps_names::generate_of_a_schema_without_apps_writes_the_module_of_the_file_name
test("generate of a schema without apps writes the module of the file name", async (t) => {
  const dir = scratch("node-apps-names-file-");
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  write(dir, { "monorm.toml": '[database]\nprovider = "sqlite"\n', "schema.prisma": "model User {\n  id Int @id\n}\n" });
  await generate(dir);
  assert.ok(readFileSync(join(dir, "schema.ts"), "utf8").includes("User"));
  assert.equal(existsSync(join(dir, "models.ts")), false);
});
