/** `app:<package>` in `[apps]`: the npm resolution through `"monorm": {"app": ...}` in `package.json`. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { test, type TestContext } from "node:test";
import { Migrations, Registry, SchemaError, load } from "../src/index.js";
import { resolveApps } from "../src/apps.js";
import { plannedUp } from "./planned.js";

const SETTINGS = '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nacme = "app:acme-auth"\n';
const POST = "model Post {\n  id Int @id\n}\n";
const AUTH = 'app settings {\n  label = "acme"\n}\nmodel User {\n  id Int @id\n}\n';
const BILLING = 'app settings {\n  label = "billing"\n}\nmodel Invoice {\n  id Int @id\n}\n';
const COMMON = 'app settings {\n  label = "common"\n}\nmodel Timestamped {\n  created_at DateTime @default(now())\n  @@inherit.abstract\n}\n';
const CHILD_POST = 'model Post {\n  id Int @id\n  @@inherit.extends("common.Timestamped")\n}\n';

function write(file: string, text: string): string {
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, text);
  return file;
}

/** A project directory that is the working directory until the test ends. */
function project(t: TestContext, settings = SETTINGS): string {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "monorm-installed-apps-")));
  const before = process.cwd();
  process.chdir(dir);
  t.after(() => {
    process.chdir(before);
    rmSync(dir, { recursive: true, force: true });
  });
  write(join(dir, "schema.prisma"), POST);
  write(join(dir, "monorm.toml"), settings);
  return dir;
}

/** An npm package `name` under `root`, with its schema, and `"monorm": {"app": ...}` unless `app` is null. */
function pkg(root: string, name: string, schema: string, app: string | null = "./schema.prisma"): string {
  write(join(root, name, "package.json"), JSON.stringify({ name, version: "1.0.0", ...(app ? { monorm: { app } } : {}) }));
  return write(join(root, name, "schema.prisma"), schema);
}

test("an installed package that the apps table names resolves", (t) => {
  const dir = project(t, `${SETTINGS}billing = "app:monorm-billing"\n`);
  const auth = pkg(join(dir, "node_modules"), "acme-auth", AUTH);
  const billing = pkg(join(dir, "node_modules"), "monorm-billing", BILLING);
  assert.deepEqual(resolveApps(["acme-auth", "monorm-billing"]), { "acme-auth": auth, "monorm-billing": billing });
  const models = load(join(dir, "monorm.toml"), { registry: new Registry() });
  assert.deepEqual(Object.keys(models).sort(), ["acme.User", "billing.Invoice", "main.Post"]);
});

test("an app that is not installed is left for the loader to report", (t) => {
  const dir = project(t);
  assert.deepEqual(resolveApps(["acme-auth"]), {});
  assert.throws(() => load(join(dir, "monorm.toml"), { registry: new Registry() }), /app `acme` is `app:acme-auth`, which is not installed.*install the `acme-auth` package/s);
});

test("an app without schema metadata names the missing declaration", (t) => {
  const dir = project(t);
  pkg(join(dir, "node_modules"), "acme-auth", AUTH, null);
  assert.throws(() => resolveApps(["acme-auth"]), (e) => e instanceof SchemaError && /`acme-auth` package declares no schema.*"monorm"/s.test(e.message));
});

test("an app whose schema declaration names no file is an error", (t) => {
  const dir = project(t);
  pkg(join(dir, "node_modules"), "acme-auth", AUTH, "./missing.prisma");
  assert.throws(() => resolveApps(["acme-auth"]), (e) => e instanceof SchemaError && /missing.prisma.*not a file/s.test(e.message));
});

// `npx monorm` as a process of its own: src/cli.ts (Bun) or dist/src/cli.js (Node)
const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

test("the command line resolves apps before it runs a command", (t) => {
  const dir = project(t, `${SETTINGS}billing = "app:monorm-billing"\n`);
  const run = () => {
    const r = spawnSync(process.execPath, [CLI, "check"], { cwd: dir, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: "" } });
    return { code: r.status, out: r.stdout, err: r.stderr };
  };
  assert.match(run().err, /not installed/);
  pkg(join(dir, "node_modules"), "acme-auth", AUTH);
  pkg(join(dir, "node_modules"), "monorm-billing", BILLING, null);
  const broken = run();
  assert.equal(broken.code, 1);
  assert.match(broken.err, /`monorm-billing` package declares no schema/);
  pkg(join(dir, "node_modules"), "monorm-billing", BILLING);
  const ok = run();
  assert.equal(ok.code, 0, ok.err);
  assert.match(ok.out, /\(3 models\)/);
});

test("a project app extends an abstract base of an installed app", (t) => {
  const dir = project(t, '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\ncommon = "app:monorm-common"\n');
  write(join(dir, "schema.prisma"), CHILD_POST);
  pkg(join(dir, "node_modules"), "monorm-common", COMMON);
  const models = load(join(dir, "monorm.toml"), { registry: new Registry() });
  assert.deepEqual(Object.keys(models), ["main.Post"]);
  assert.deepEqual([...models["main.Post"]!._meta.fields.keys()].sort(), ["createdAt", "id"]);
});

// TypeScript names the app `auth`; the Python package names it `monorm-auth`.
test("the auth app comes with monorm and needs no install", (t) => {
  const dir = project(t, '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nauth = "app:auth"\n');
  write(join(dir, "package.json"), "{}");
  const apps = resolveApps(["auth"]);
  assert.deepEqual(Object.keys(apps), ["auth"]);
  assert.ok(apps["auth"]?.endsWith(join("auth", "schema.prisma")));
  const models = load(join(dir, "monorm.toml"), { registry: new Registry() });
  assert.ok("auth.User" in models);

  write(join(dir, "monorm.toml"), '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nauth = { path = "app:auth", managed = false }\n');
  const up = plannedUp(new Migrations(join(dir, "migrations"), join(dir, "schema.prisma")));
  assert.ok(up.some((sql) => sql.includes('CREATE TABLE "__orm_new_post"')));
  assert.ok(up.every((sql) => !sql.includes("auth_")));
});

// TypeScript-only: the npm package bundles the auth app ahead of node_modules; Python ships it as an entry point.
test("the bundled auth app wins over an installed package of the same name", (t) => {
  const dir = project(t);
  pkg(join(dir, "node_modules"), "auth", "model Other { id Int @id }\n");
  assert.ok(resolveApps(["auth"])["auth"]?.endsWith(join("auth", "schema.prisma")));
  assert.ok(!resolveApps(["auth"])["auth"]?.includes("node_modules"));
});
