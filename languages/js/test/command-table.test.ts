/** The command table: a package registers a command in `"monorm": {"commands"}` of its `package.json`, and the admin command line names no auth app. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";

import { run as adminRun } from "../src/admin-cli.js";
import { main } from "../src/cli.js";
import { adminPermissionsProvider, registeredCommands } from "../src/packages.js";

/** A project whose one dependency `acme-sample` registers `sample` with the file `sample.mjs`; the working directory is the project. */
function project(t: TestContext, source: string, extra: Record<string, unknown> = {}): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "monorm-commands-")));
  const dir = join(root, "node_modules", "acme-sample");
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(root, "package.json"), JSON.stringify({ dependencies: { "acme-sample": "1.0.0" } }));
  writeFileSync(join(dir, "package.json"), JSON.stringify({ name: "acme-sample", version: "1.0.0", monorm: { commands: { sample: "sample.mjs" }, ...extra } }));
  writeFileSync(join(dir, "sample.mjs"), source);
  const before = process.cwd();
  process.chdir(root);
  t.after(() => {
    process.chdir(before);
    rmSync(root, { recursive: true, force: true });
  });
  return join(dir, "sample.mjs");
}

test("a registered command runs with the arguments after its name", async (t) => {
  const file = project(t, 'export function run(args) { globalThis.__sample = args; return 7; }\n');
  assert.equal(registeredCommands()["sample"], file);
  assert.equal(await main(["sample", "a", "--b"]), 7);
  assert.deepEqual((globalThis as { __sample?: string[] }).__sample, ["a", "--b"]);
});

test("a command that gives no code falls through to the core", async (t) => {
  project(t, 'export function run(args) { globalThis.__sample = args; return null; }\n');
  assert.equal(await main(["sample"]), 2); // the usage failure of the core: unknown command
  assert.deepEqual((globalThis as { __sample?: string[] }).__sample, []);
});

test("the admin command line imports no auth", () => {
  const src = fileURLToPath(new URL("../../src/", import.meta.url));
  for (const name of ["admin-cli.ts", "admin-permissions.ts", "cli.ts"]) assert.doesNotMatch(readFileSync(join(src, name), "utf8"), /\.\/auth\/|monorm_auth/, name);
});

test("the installed admin entry point names the admin command", () => {
  const root = fileURLToPath(new URL("../../", import.meta.url));
  const file = (JSON.parse(readFileSync(join(root, "package.json"), "utf8")) as { monorm: { commands: Record<string, string> } }).monorm.commands["admin"]!;
  assert.ok(existsSync(join(root, file)), file);
});

test("the native help lists the admin command", () => {
  const cli = fileURLToPath(new URL("../src/cli.js", import.meta.url));
  const run = spawnSync(process.execPath, [cli, "--help"], { encoding: "utf8" });
  assert.equal(run.status, 0, run.stderr);
  assert.ok(run.stdout.indexOf("  admin sync-permissions") > 0 && run.stdout.indexOf("  admin sync-permissions") < run.stdout.indexOf("The schema and migrations directory"), run.stdout);
});

test("two packages that register one command are an error", async (t) => {
  project(t, "export function run() { return 0; }\n");
  const other = join(process.cwd(), "node_modules", "acme-other");
  mkdirSync(other, { recursive: true });
  writeFileSync(join(process.cwd(), "package.json"), JSON.stringify({ dependencies: { "acme-sample": "1.0.0", "acme-other": "1.0.0" } }));
  writeFileSync(join(other, "package.json"), JSON.stringify({ name: "acme-other", version: "1.0.0", monorm: { commands: { sample: "sample.mjs" } } }));
  assert.equal(await main(["sample"]), 1);
  assert.throws(() => registeredCommands(), /registered by the packages/);
});

test("an admin command with an unknown flag exits 2", async () => {
  assert.equal(await adminRun(["--lang", "x"]), 2);
});

test("two packages that provide the permission tables are an error", (t) => {
  project(t, "export function run() { return 0; }\n", { adminPermissions: "sample.mjs" });
  assert.throws(() => adminPermissionsProvider(), /both provide the permission tables/);
});
