/** `monorm admin init` in a project directory, and the copies of the `app:admin` schema. */

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { PACKAGE } from "./auth/support.js";

// `npx monorm` as a process of its own: src/cli.ts (Bun) or dist/src/cli.js (Node)
const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

function cli(args: string[], cwd: string): { code: number; out: string; err: string } {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: "" } });
  return { code: r.status ?? -1, out: r.stdout, err: r.stderr };
}

const SCHEMA = 'model Book {\n  id    BigInt @id @default(autoincrement())\n  title String\n\n  @@map("books")\n}\n';

test("the admin schema copies of both packages match the source", () => {
  const source = readFileSync(join(PACKAGE, "../../apps/admin/schema.prisma"), "utf8");
  assert.equal(readFileSync(join(PACKAGE, "admin/schema.prisma"), "utf8"), source);
  assert.equal(readFileSync(join(PACKAGE, "../../apps/admin/python/monorm_admin/schema.prisma"), "utf8"), source);
  const history = readFileSync(join(PACKAGE, "../../apps/admin/python/monorm_admin/migrations/0001_initial.json"), "utf8");
  assert.equal(readFileSync(join(PACKAGE, "admin/migrations/0001_initial.json"), "utf8"), history);
});

const APPS = '[apps]\nmain = "schema.prisma"\n';

test("admin init writes the module and the settings and the schema still checks", () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-init-"));
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  writeFileSync(join(dir, "monorm.toml"), APPS);
  const first = cli(["admin", "init", "--models", "./models.js"], dir);
  assert.equal(first.code, 0, first.err);
  assert.match(first.out, /next: makemigrations, migrate/);
  const module = readFileSync(join(dir, "admin.ts"), "utf8");
  assert.ok(module.includes('import { Book } from "./models.js"') && module.includes("admin.register(Book);"), module);
  // `[apps]` lists no identity app: init adds the installed one and prints the line
  assert.ok(module.includes("new Admin(undefined, { identity: IDENTITY });") && module.includes('import { IDENTITY } from "monorm/auth";'), module);
  assert.ok(first.out.includes('added `auth = "app:auth"` to `[apps]`'), first.out);
  assert.equal(
    readFileSync(join(dir, "monorm.toml"), "utf8"),
    'user_model = "auth.User"\n\n[apps]\nauth = "app:auth"\nadmin = "app:admin"\nmain = "schema.prisma"\n\n[admin]\napp = "./admin.ts:admin"\n',
  );
  assert.equal(readFileSync(join(dir, "schema.prisma"), "utf8"), SCHEMA);
  const check = cli(["check"], dir);
  assert.equal(check.code, 0, check.err);
  assert.match(check.out, /ok \(10 models\)/);
  const again = cli(["admin", "init", "--models", "./models.js"], dir);
  assert.equal(again.code, 2);
  assert.match(again.err, /already have an admin section/);
});

const USER = 'user_model = "auth.User"\n';
const TABLE = 'main = "schema.prisma"\nauth = "app:auth"\nadmin = "app:admin"\n';

test("admin init without apps writes the apps table in each settings file", () => {
  const shapes: Record<string, [string | null, string, string, string]> = {
    none: [null, "", "monorm.toml", `${USER}\n[apps]\n${TABLE}\n[admin]\napp = "./admin.ts:admin"\n`],
    toml: ["monorm.toml", 'url_env = "X"\n', "monorm.toml", `${USER}url_env = "X"\n\n[apps]\n${TABLE}\n[admin]\napp = "./admin.ts:admin"\n`],
    "empty-table": ["monorm.toml", "[apps]\n", "monorm.toml", `${USER}\n[apps]\n${TABLE}\n[admin]\napp = "./admin.ts:admin"\n`],
    pyproject: ["pyproject.toml", "[tool.monorm]\n", "pyproject.toml", `[tool.monorm]\n${USER}\n[tool.monorm.apps]\n${TABLE}\n[tool.monorm.admin]\napp = "./admin.ts:admin"\n`],
  };
  for (const [name, [file, text, written, expected]] of Object.entries(shapes)) {
    const dir = mkdtempSync(join(tmpdir(), "monorm-admin-init-"));
    writeFileSync(join(dir, "schema.prisma"), SCHEMA);
    if (file !== null) writeFileSync(join(dir, file), text);
    const run = cli(["admin", "init"], dir);
    assert.equal(run.code, 0, `${name}: ${run.err}`);
    assert.match(run.out, /next: makemigrations, migrate/, name);
    assert.equal(readFileSync(join(dir, written), "utf8"), expected, name);
    assert.equal(readFileSync(join(dir, "schema.prisma"), "utf8"), SCHEMA);
    const check = cli(["check"], dir);
    assert.equal(check.code, 0, `${name}: ${check.err}`);
    assert.match(check.out, /ok \(/, name);
  }
  // the package.json form is a JSON object
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-init-"));
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  writeFileSync(join(dir, "package.json"), '{\n  "name": "x",\n  "monorm": {\n    "url_env": "X"\n  }\n}\n');
  const run = cli(["admin", "init"], dir);
  assert.equal(run.code, 0, run.err);
  const value = JSON.parse(readFileSync(join(dir, "package.json"), "utf8")).monorm;
  assert.deepEqual(value.apps, { main: "schema.prisma", auth: "app:auth", admin: "app:admin" });
  assert.deepEqual(value.admin, { app: "./admin.ts:admin" });
  assert.equal(value.userModel, "auth.User");
});

test("admin init registers the installed apps with the config that the identity app ships", () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-init-"));
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  const run = cli(["admin", "init"], dir);
  assert.equal(run.code, 0, run.err);
  const module = readFileSync(join(dir, "admin.ts"), "utf8");
  assert.ok(module.includes("admin.register(models.Book);"), module);
  assert.ok(module.includes('import { IDENTITY } from "monorm/auth";\n') && module.includes("new Admin(undefined, { identity: IDENTITY });"), module);
  assert.ok(module.includes('admin.register(models["auth.User"], { fieldRoles: { password: "password" }, setPassword: true });'), module);
  // the roles, permissions and the audit log are built in; the admin app's own tables are no page
  assert.ok(!/\bRole\b/.test(module) && !module.includes("Session") && !module.includes("admin.Session"), module);
  const loaded = cli(["generate", "typescript", "-o", "models.ts"], dir);
  assert.equal(loaded.code, 0, loaded.err);
  // the names that the `--models` form imports exist in the generated files
  assert.match(readFileSync(join(dir, "monorm_apps/auth.ts"), "utf8"), /export interface User\b/);
  assert.match(readFileSync(join(dir, "models.ts"), "utf8"), /export interface Book\b/);
});

test("admin init aliases a model that two apps name", () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-init-"));
  writeFileSync(join(dir, "schema.prisma"), `${SCHEMA}model User {\n  id   BigInt @id @default(autoincrement())\n  name String\n\n  @@map("site_users")\n}\n`);
  const run = cli(["admin", "init", "--models", "./models.js"], dir);
  assert.equal(run.code, 0, run.err);
  const module = readFileSync(join(dir, "admin.ts"), "utf8");
  assert.ok(module.includes('import { User as auth_User } from "./monorm_apps/auth.js";\n'), module);
  assert.ok(module.includes('admin.register(auth_User, { fieldRoles: { password: "password" }, setPassword: true });') && module.includes("admin.register(User);"), module);
});

test("admin init without apps refuses a project with a history", () => {
  const shapes: [string, string, string[]][] = [
    ["migrations", "migrations/0001_init/migration.json", []],
    ["named", "models.ts", ["--models", "./models.js"]],
  ];
  for (const [name, file, extra] of shapes) {
    const dir = mkdtempSync(join(tmpdir(), `monorm-admin-init-${name}-`));
    mkdirSync(dirname(join(dir, file)), { recursive: true });
    writeFileSync(join(dir, file), "{}");
    writeFileSync(join(dir, "schema.prisma"), SCHEMA);
    const run = cli(["admin", "init", ...extra], dir);
    assert.notEqual(run.code, 0, name);
    assert.ok(run.err.includes("Upgrade from 0.1.x") && run.err.includes("docs/guides/apps.md"), run.err);
    assert.ok(!existsSync(join(dir, "admin.ts")) && !existsSync(join(dir, "monorm.toml")) && !existsSync(join(dir, "package.json")), name);
  }
  // an empty migrations folder is no history
  const empty = mkdtempSync(join(tmpdir(), "monorm-admin-init-empty-"));
  mkdirSync(join(empty, "migrations"));
  writeFileSync(join(empty, "schema.prisma"), SCHEMA);
  assert.equal(cli(["admin", "init"], empty).code, 0);
});

test("admin init refuses two apps that ship a snippet", () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-init-"));
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  mkdirSync(join(dir, "other"));
  writeFileSync(join(dir, "other/schema.prisma"), 'app settings {\n  label = "other"\n}\nmodel Thing {\n  id Int @id\n}\n');
  writeFileSync(join(dir, "other/admin-init.json"), JSON.stringify({ label: "other", user_model: "other.Thing" }));
  const run = cli(["admin", "init", "--app", `other=${join(dir, "other/schema.prisma")}`], dir);
  assert.equal(run.code, 2);
  assert.match(run.err, /more than one installed app ships `admin-init.json`/);
  assert.ok(run.err.includes("auth") && run.err.includes("other"), run.err);
  assert.ok(!existsSync(join(dir, "admin.ts")));
});
