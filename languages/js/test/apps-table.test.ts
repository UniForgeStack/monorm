/** `[apps]`: the command line reads the apps of the settings file, and finds an installed package that it names with `app:<package>`. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { Migrations, Migrator, Registry, connect, load } from "../src/index.js";

// `npx monorm` as a process of its own: src/cli.ts (Bun) or dist/src/cli.js (Node)
const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

test("the apps table compiles a bundled app and names a wrong label", (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "monorm-apps-table-")));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  writeFileSync(join(root, "shop.prisma"), "model Order {\n id Int @id\n}\n");
  const project = (apps: string) => writeFileSync(join(root, "monorm.toml"), `[database]\nprovider = "sqlite"\n[apps]\n${apps}`);
  const check = () => spawnSync(process.execPath, [CLI, "check"], { cwd: root, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: "" } });

  project('shop = "shop.prisma"\nauth = "app:auth"\n');
  const ok = check();
  assert.equal(ok.status, 0, ok.stderr);
  // the package declares the label `auth`: the project cannot relabel it
  project('shop = "shop.prisma"\nidentity = "app:auth"\n');
  const relabeled = check();
  assert.equal(relabeled.status, 1, relabeled.stderr);
  assert.match(relabeled.stderr, /`auth`[\s\S]*`identity`|`identity`[\s\S]*`auth`/);
  // a prefix on an installed app is a setup error
  project('shop = "shop.prisma"\nauth = { path = "app:auth", prefix = "x_" }\n');
  const prefixed = check();
  assert.equal(prefixed.status, 2, prefixed.stderr);
  assert.match(prefixed.stderr, /not allowed on an installed app/);
});

test("the migrator and the command line share the record names of an apps project", async (t) => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "monorm-apps-names-")));
  const before = process.cwd();
  t.after(() => {
    process.chdir(before);
    rmSync(root, { recursive: true, force: true });
  });
  writeFileSync(join(root, "monorm.toml"), '[database]\nprovider = "sqlite"\n[apps]\nshop = "apps/shop/shop.prisma"\nblog = "apps/blog/blog.prisma"\n');
  for (const [name, model] of [["shop", "Order"], ["blog", "Post"]]) {
    mkdirSync(join(root, "apps", name!), { recursive: true });
    writeFileSync(join(root, "apps", name!, `${name}.prisma`), `model ${model} {\n id Int @id\n}\n`);
  }
  const run = (...args: string[]) => spawnSync(process.execPath, [CLI, ...args], { cwd: root, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: "" } });
  const made = run("makemigrations");
  assert.equal(made.status, 0, made.stderr);
  process.chdir(root);
  const migrations = new Migrations("migrations", "apps/shop/shop.prisma");
  const names = migrations.all().map((m) => m.name).sort();
  assert.deepEqual(names, ["blog/0001_initial", "shop/0001_initial"]);
  const open = (url: string) => {
    const registry = new Registry();
    load("apps/shop/shop.prisma", { registry });
    return connect(url, { maxConnections: 1, default: false, registry });
  };

  // the command line applies: the Migrator reads the same record names as applied
  const cliUrl = `sqlite://${root}/cli.db`;
  const applied = run("--url", cliUrl, "migrate");
  assert.equal(applied.status, 0, applied.stderr);
  const db = await open(cliUrl);
  try {
    const rows = (await new Migrator(db, migrations).status()).map((s) => [s.migration.name, s.applied]).sort();
    assert.deepEqual(rows, [["blog/0001_initial", true], ["shop/0001_initial", true]]);
  } finally {
    await db.close();
  }
  // the Migrator applies: the command line has nothing left to apply
  const otherUrl = `sqlite://${root}/migrator.db`;
  const other = await open(otherUrl);
  try {
    assert.deepEqual((await new Migrator(other, migrations).upgrade()).map((m) => m.name).sort(), names);
  } finally {
    await other.close();
  }
  const again = run("--url", otherUrl, "migrate");
  assert.equal(again.status, 0, again.stderr);
  assert.doesNotMatch(again.stdout, /Applied/);
  // a Migrations object cannot write into a project that has one history for each app
  assert.throws(() => migrations.make(), /makemigrations/);
});
