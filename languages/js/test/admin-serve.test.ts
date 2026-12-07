/** `npx monorm admin`: the server of a project on SQLite, started as a process of its own. */

import assert from "node:assert/strict";
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { PACKAGE } from "./auth/support.js";

const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

const SCHEMA = 'model Book {\n  id    BigInt @id @default(autoincrement())\n  title String\n\n  @@map("books")\n}\n';

function cli(args: string[], cwd: string, url = ""): { code: number; out: string; err: string } {
  const r = spawnSync(process.execPath, [CLI, ...args], { cwd, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: url } });
  return { code: r.status ?? -1, out: r.stdout, err: r.stderr };
}

// `[apps]` lists the app that provides the identity, as `admin init` needs it
const WITHOUT_AUTH = '[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema.prisma"\nadmin = "app:admin"\n';
const INSTALLED = 'user_model = "auth.User"\n' + WITHOUT_AUTH + 'auth = "app:auth"\n';

function project(migrate = true, apps = INSTALLED): { dir: string; url: string } {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-serve-"));
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  writeFileSync(join(dir, "monorm.toml"), apps);
  writeFileSync(join(dir, "package.json"), '{"type":"module"}');
  mkdirSync(join(dir, "node_modules"));
  symlinkSync(PACKAGE, join(dir, "node_modules/monorm"));
  assert.equal(cli(["admin", "init"], dir).code, 0);
  assert.equal(cli(["makemigrations"], dir).code, 0);
  const url = `sqlite://${dir}/admin.db`;
  if (migrate) assert.equal(cli(["migrate", "--url", url], dir).code, 0);
  return { dir, url };
}

interface Running {
  readonly child: ChildProcess;
  readonly stderr: () => string;
  readonly ended: Promise<number>;
  listening(): Promise<string>;
}

const SECRET = "s".repeat(40);

function start(dir: string, url: string, env: Record<string, string | undefined> = {}): Running {
  const child = spawn(process.execPath, [CLI, "admin"], { cwd: dir, env: { ...process.env, MONORM_ADMIN_PORT: "0", MONORM_DATABASE_URL: url, MONORM_ADMIN_SECRET: SECRET, ...env } });
  let err = "";
  child.stderr!.setEncoding("utf8");
  child.stderr!.on("data", (chunk: string) => (err += chunk));
  const ended = new Promise<number>((done) => child.on("close", (code) => done(code ?? -1)));
  const listening = async (): Promise<string> => {
    for (let i = 0; i < 500; i++) {
      const line = err.split("\n").find((l) => l.includes('"listening"'));
      if (line) return (JSON.parse(line) as { url: string }).url;
      await new Promise((r) => setTimeout(r, 20));
    }
    throw new Error(`the server did not listen: ${err}`);
  };
  return { child, stderr: () => err, ended, listening };
}

async function get(url: string): Promise<{ status: number; id: string | null }> {
  const r = await fetch(url);
  return { status: r.status, id: r.headers.get("x-request-id") };
}

test("monorm admin serves health with a request id and stops on sigterm", async () => {
  const { dir, url } = project();
  const run = start(dir, url);
  const base = await run.listening();
  assert.equal((await get(`${base}/healthz`)).status, 200);
  assert.equal((await get(`${base}/readyz`)).status, 200);
  const api = await get(`${base}/admin/api/resources`);
  assert.equal(api.status, 401);
  assert.ok(api.id && api.id.length > 0);
  run.child.kill("SIGTERM");
  assert.equal(await run.ended, 0, run.stderr());
  assert.ok(run.stderr().includes('"request_id"'));
});

test("monorm admin fails with a clear error when the admin tables are absent", async () => {
  const { dir, url } = project(false);
  const run = start(dir, url);
  assert.equal(await run.ended, 1);
  assert.match(run.stderr(), /^error: the admin table .*run makemigrations and migrate/s);
});

test("monorm admin exits 2 without a long enough secret", async () => {
  const { dir, url } = project();
  for (const secret of ["", "short", undefined]) {
    const run = start(dir, url, { MONORM_ADMIN_SECRET: secret });
    assert.equal(await run.ended, 2, run.stderr());
    assert.match(run.stderr(), /MONORM_ADMIN_SECRET/);
  }
});

test("the base path of the settings file wins over the option of the object", async () => {
  const { dir, url } = project();
  const source = readFileSync(join(dir, "admin.ts"), "utf8");
  assert.ok(source.includes("new Admin(undefined, { identity: IDENTITY })"));
  writeFileSync(join(dir, "admin.ts"), source.replace("new Admin(undefined, { identity: IDENTITY })", 'new Admin(undefined, { identity: IDENTITY, basePath: "/object" })'));
  writeFileSync(join(dir, "monorm.toml"), INSTALLED + '\n[admin]\napp = "./admin.ts:admin"\nbase_path = "/bundler/admin"\n');
  const run = start(dir, url);
  const base = await run.listening();
  assert.equal((await get(`${base}/bundler/admin/api/resources`)).status, 401);
  assert.equal((await get(`${base}/bundler/admin/`)).status, 200);
  assert.notEqual((await get(`${base}/object/`)).status, 200);
  run.child.kill("SIGTERM");
  assert.equal(await run.ended, 0);
});

const SWITCHER_TOML =
  INSTALLED + '\n[admin]\napp = "./admin.ts:admin"\n\n[admin.switcher]\ncurrent = "shop"\n\n' +
  '[[admin.switcher.services]]\nkey = "shop"\ntitle = "Shop"\n\n' +
  '[[admin.switcher.services]]\nkey = "ops"\ntitle = "Ops"\nurl = "https://ops.example.com/admin"\n\n' +
  '[admin.switcher.build]\ncommit = "${SWITCHER_TEST_COMMIT}"\n';

test("the switcher table of the settings file reaches the admin and merges with the code", async () => {
  const { dir, url } = project();
  const source = readFileSync(join(dir, "admin.ts"), "utf8");
  const env = { SWITCHER_TEST_COMMIT: "0123456789abcdef" };
  writeFileSync(join(dir, "monorm.toml"), SWITCHER_TOML);
  // the file sets the services and the commit, the code sets another build key: no clash, the server starts
  writeFileSync(join(dir, "admin.ts"), source.replace("new Admin(undefined, { identity: IDENTITY })", 'new Admin(undefined, { identity: IDENTITY, switcher: { build: { tree: "fedcba9876543210" } } })'));
  let run = start(dir, url, env);
  assert.equal((await get(`${await run.listening()}/readyz`)).status, 200);
  run.child.kill("SIGTERM");
  assert.equal(await run.ended, 0, run.stderr());
  // the same key in the code and in the file is an error that names it
  writeFileSync(join(dir, "admin.ts"), source.replace("new Admin(undefined, { identity: IDENTITY })", 'new Admin(undefined, { identity: IDENTITY, switcher: { current: "ops" } })'));
  run = start(dir, url, env);
  assert.notEqual(await run.ended, 0);
  assert.ok(run.stderr().includes("switcher.current") && run.stderr().includes("set it in one place"), run.stderr());
  // the error path of a build key follows the spelling of the host
  writeFileSync(join(dir, "monorm.toml"), SWITCHER_TOML + 'built_at = "t1"\n');
  writeFileSync(join(dir, "admin.ts"), source.replace("new Admin(undefined, { identity: IDENTITY })", 'new Admin(undefined, { identity: IDENTITY, switcher: { build: { builtAt: "t2" } } })'));
  run = start(dir, url, env);
  assert.notEqual(await run.ended, 0);
  assert.ok(run.stderr().includes("switcher.build.builtAt is set"), run.stderr());
  writeFileSync(join(dir, "monorm.toml"), SWITCHER_TOML);
  // a wrong value of the file is checked in Rust
  writeFileSync(join(dir, "admin.ts"), source);
  writeFileSync(join(dir, "monorm.toml"), SWITCHER_TOML.replace('current = "shop"', 'current = "missing"'));
  run = start(dir, url, env);
  assert.notEqual(await run.ended, 0);
  assert.ok(run.stderr().includes('switcher.services["shop"]'), run.stderr());
});

test("monorm admin names the wrong setting and the missing database", async () => {
  const { dir, url } = project();
  let run = start(dir, "");
  assert.equal(await run.ended, 1);
  assert.match(run.stderr(), /MONORM_DATABASE_URL/);
  writeFileSync(join(dir, "monorm.toml"), INSTALLED + '\n[admin]\napp = "./admin.ts:admin"\nthreads = 4\n');
  run = start(dir, url);
  assert.equal(await run.ended, 2);
  assert.match(run.stderr(), /`admin.threads` is not a setting/);
  writeFileSync(join(dir, "monorm.toml"), INSTALLED + '\n[admin]\napp = "./admin.ts:nothing"\n');
  run = start(dir, url);
  assert.equal(await run.ended, 1);
  assert.match(run.stderr(), /admin\.app `\.\/admin\.ts:nothing`/);
});

test("the url variable of the database table connects the admin", async () => {
  const { dir, url } = project();
  writeFileSync(join(dir, "monorm.toml"), INSTALLED.replace('provider = "sqlite"', 'provider = "sqlite"\nurl_env = "APP_DATABASE_URL"') + '\n[admin]\napp = "./admin.ts:admin"\n');
  const failed = start(dir, "", { APP_DATABASE_URL: "" });
  assert.equal(await failed.ended, 1);
  assert.match(failed.stderr(), /APP_DATABASE_URL/);
  const run = start(dir, "", { APP_DATABASE_URL: url });
  assert.equal((await get(`${await run.listening()}/readyz`)).status, 200);
  run.child.kill("SIGTERM");
  assert.equal(await run.ended, 0, run.stderr());
});

test("the setup hook connects the database instead of the environment", async () => {
  const { dir, url } = project();
  writeFileSync(join(dir, "hooks.ts"), `import { connect } from "monorm";\n\nexport async function setup() {\n  await connect(${JSON.stringify(url)});\n}\n`);
  writeFileSync(join(dir, "monorm.toml"), INSTALLED + '\n[admin]\napp = "./admin.ts:admin"\nsetup = "./hooks.ts:setup"\n');
  const run = start(dir, "");
  assert.equal((await get(`${await run.listening()}/readyz`)).status, 200);
  run.child.kill("SIGTERM");
  assert.equal(await run.ended, 0, run.stderr());
});

test("two processes run side by side on one database", async () => {
  const { dir, url } = project();
  const first = start(dir, url);
  const second = start(dir, url);
  const [a, b] = [await first.listening(), await second.listening()];
  assert.notEqual(a, b);
  assert.equal((await get(`${a}/readyz`)).status, 200);
  assert.equal((await get(`${b}/readyz`)).status, 200);
  first.child.kill("SIGTERM");
  second.child.kill("SIGTERM");
  assert.equal(await first.ended, 0);
  assert.equal(await second.ended, 0);
});

test("monorm admin sync permissions creates the names and a second run creates none", () => {
  const { dir, url } = project(true, INSTALLED);
  const first = cli(["admin", "sync-permissions"], dir, url);
  assert.equal(first.code, 0, first.err);
  assert.match(first.out, /permissions: 13 created, 0 stale/);
  const second = cli(["admin", "sync-permissions"], dir, url);
  assert.equal(second.code, 0, second.err);
  assert.match(second.out, /permissions: 0 created, 0 stale/);
});

test("monorm admin sync permissions names a schema without auth models", () => {
  // `admin init` adds the installed auth app: take it out again, with what it generated
  const { dir, url } = project(false, WITHOUT_AUTH);
  const keep = (text: string, drop: RegExp): string =>
    text
      .split("\n")
      .filter((line) => !drop.test(line))
      .join("\n");
  writeFileSync(join(dir, "monorm.toml"), keep(readFileSync(join(dir, "monorm.toml"), "utf8"), /^(auth = |user_model)/));
  const module = readFileSync(join(dir, "admin.ts"), "utf8").replace("new Admin(undefined, { identity: IDENTITY })", "new Admin()");
  writeFileSync(join(dir, "admin.ts"), keep(module, /IDENTITY|User/));
  rmSync(join(dir, "migrations"), { recursive: true });
  assert.equal(cli(["makemigrations"], dir).code, 0);
  assert.equal(cli(["migrate", "--url", url], dir).code, 0);
  const r = cli(["admin", "sync-permissions"], dir, url);
  assert.equal(r.code, 2, r.err);
  assert.match(r.err, /no auth model Permission/);
});

test("monorm admin sync permissions seeds the roles of the admin and a second run adds none", () => {
  const { dir, url } = project(true, INSTALLED);
  const file = join(dir, "admin.ts");
  writeFileSync(file, readFileSync(file, "utf8").replace("new Admin(undefined, { identity: IDENTITY })", 'new Admin(undefined, { identity: IDENTITY, roles: { reader: ["admin.access", "admin.read_*", "auth.read_*"] } })'));
  const first = cli(["admin", "sync-permissions"], dir, url);
  assert.equal(first.code, 0, first.err);
  assert.match(first.out, /roles: 1 created, 6 grants added/);
  const second = cli(["admin", "sync-permissions"], dir, url);
  assert.equal(second.code, 0, second.err);
  assert.match(second.out, /roles: 0 created, 0 grants added/);
});
