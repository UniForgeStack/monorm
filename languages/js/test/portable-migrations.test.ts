/** One migration history applies on SQLite and on PostgreSQL: the files hold no dialect, the engine lowers them at apply time. */

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { after, test } from "node:test";

import { Migrations, Migrator, Registry, connect, load, loads, type Database } from "../src/index.js";
import { PACKAGE } from "./auth/support.js";
import { DATABASE_URL } from "./helpers.js";
import { appendOp } from "./planned.js";

const PORTABLE_DB = new URL(DATABASE_URL).pathname.slice(1) + "_portable_js";
const PORTABLE_URL = Object.assign(new URL(DATABASE_URL), { pathname: "/" + PORTABLE_DB }).toString();

const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

const SQLITE = '[database]\nprovider = "sqlite"\n';

// No author-written SQL and no `@db.*` type: every raw fragment of one dialect would fail on the other.
const SOURCE = `
enum Status {
  draft
  published
  @@storage(text)
}

enum Level {
  low
  high
}

model Author {
  id         BigInt @id @default(autoincrement())
  name       String
  status     Status @default(draft)
  level      Level  @default(low)
  views      Int    @default(0)

  @@soft_delete.deleted_at
  @@timestamps.updated_at
  @@check(views >= 0, name: "pt_authors_views")
  @@map("pt_authors")
}

model Post {
  id    Int    @id @default(autoincrement())
  title String

  @@history.track
  @@map("pt_posts")
}

model Order {
  id      Int @id @default(autoincrement())
  shop_id Int
  total   Int

  @@scope.by(shop: shop_id)
  @@map("pt_orders")
}
`;

const SEED = "INSERT INTO {{Author}} ({{Author.name}}) VALUES ('seed')";
const UNSEED = "DELETE FROM {{Author}} WHERE {{Author.name}} = 'seed'";

const opened: Database[] = [];
after(async () => {
  for (const db of opened) await db.close();
});

function registryOf(source: string, dialect = "postgres"): Registry {
  const registry = new Registry();
  loads(source, { registry, database: { provider: dialect === "sqlite" ? "sqlite" : "postgresql" } });
  return registry;
}

/** A project folder with one app `main` on `provider`. */
function projectDir(provider: string): string {
  const dir = mkdtempSync(join(tmpdir(), "monorm-portable-"));
  writeFileSync(join(dir, "monorm.toml"), `[database]\nprovider = "${provider}"\n[apps]\nmain = "schema.prisma"\n`);
  writeFileSync(join(dir, "schema.prisma"), SOURCE);
  return dir;
}

const tagged = (history: string) => readdirSync(history).filter((f) => f.endsWith(".json")).some((f) => readFileSync(join(history, f), "utf8").includes('"dialect"'));
const histories = (history: string) => readdirSync(history).filter((f) => f.endsWith(".json")).sort().map((f) => readFileSync(join(history, f), "utf8"));

async function open(dialect: string, source: string, registry: Registry = registryOf(source, dialect)): Promise<Database> {
  if (dialect === "sqlite") return await connect("sqlite://:memory:", { maxConnections: 1, default: false, registry });
  const admin = await connect(DATABASE_URL, { maxConnections: 1, default: false, registry: new Registry() });
  try {
    if (!(await admin.fetchText(`SELECT 1 FROM pg_database WHERE datname = '${PORTABLE_DB}'`)).length) {
      await admin.execute(`CREATE DATABASE "${PORTABLE_DB}"`);
    }
  } finally {
    await admin.close();
  }
  const db = await connect(PORTABLE_URL, { maxConnections: 2, default: false, registry });
  // the history objects (enum types, functions, the bookkeeping table) are per database: start empty
  await db.execute("DROP SCHEMA public CASCADE; CREATE SCHEMA public");
  return db;
}

for (const dialect of ["sqlite", "postgres"]) {
  // case: portable_migrations::one_history_applies_on_both_dialects
  test(`one history applies on both dialects (${dialect})`, async () => {
    const dir = mkdtempSync(join(tmpdir(), "monorm-portable-"));
    // the history is written once, from the PostgreSQL schema file; a schema file keeps native expressions native
    const postgres = join(dir, "postgres.prisma");
    writeFileSync(postgres, SOURCE);
    const history = join(dir, "migrations");
    new Migrations(history, postgres).make();
    const data = new Migrations(history, postgres).make("seed", { empty: true })!;
    appendOp(data, { run_sql: { portable: true, sql: SEED, reverse_sql: UNSEED } });
    assert.ok(!readdirSync(history).filter((f) => f.endsWith(".json")).some((f) => readFileSync(join(history, f), "utf8").includes('"dialect"')));

    const schema = join(dir, "schema.prisma");
    const text = SOURCE;
    writeFileSync(schema, text);
    if (dialect === "sqlite") writeFileSync(join(dir, "monorm.toml"), SQLITE);
    const db = await open(dialect, text);
    opened.push(db);
    const migrations = new Migrations(history, schema);
    const migrator = new Migrator(db, migrations);
    assert.deepEqual((await migrator.upgrade()).map((m) => m.name), ["0001_initial", "0002_seed"]);
    assert.equal((await migrator.drift()).steps.length, 0);
    assert.equal(migrations.make(), null);
    assert.deepEqual(await db.fetchText("SELECT name, status FROM pt_authors"), [["seed", "draft"]]);
    assert.deepEqual(await db.fetchText("SELECT count(*) FROM pt_orders"), [["0"]]);
    assert.deepEqual((await migrator.downgrade({ steps: 1 })).map((m) => m.name), ["0002_seed"]);
    // the soft-delete extension turns the reverse DELETE into a soft delete
    assert.deepEqual(await db.fetchText("SELECT count(*) FROM pt_authors WHERE deleted_at IS NULL"), [["0"]]);
  });
}

for (const dialect of ["sqlite", "postgres"]) {
  // case: portable_migrations::a_registry_from_loads_writes_the_same_history
  test(`a registry from loads writes the same history (${dialect})`, async () => {
    // the compiler and the extensions made all the SQL: no file may hold a dialect tag
    const dir = mkdtempSync(join(tmpdir(), "monorm-portable-"));
    const history = join(dir, "migrations");
    new Migrations(history, registryOf(SOURCE)).make();
    assert.ok(!tagged(history));
    const fromFile = join(dir, "postgres.prisma");
    writeFileSync(fromFile, SOURCE);
    assert.ok(new Migrations(join(dir, "other"), fromFile).make());
    assert.deepEqual(histories(history), histories(join(dir, "other")));

    const text = SOURCE;
    const db = await open(dialect, text);
    opened.push(db);
    const migrator = new Migrator(db, new Migrations(history, registryOf(text, dialect)));
    assert.deepEqual((await migrator.upgrade()).map((m) => m.name), ["0001_initial"]);
    assert.equal((await migrator.drift()).steps.length, 0);
    await db.execute("INSERT INTO pt_authors (name, level) VALUES ('a', 'high')");
    assert.deepEqual(await db.fetchText("SELECT name, level FROM pt_authors"), [["a", "high"]]);
    if (dialect === "sqlite") await assert.rejects(db.execute("INSERT INTO pt_authors (name, level) VALUES ('b', 'nope')"), /check/i);
  });

  // case: portable_migrations::a_registry_from_a_project_folder_writes_a_portable_history
  test(`a registry from a project folder writes a portable history (${dialect})`, async () => {
    // load() of a folder keeps the logical stage as load() of a file does: the compiler and the extensions made all the SQL
    const history = join(mkdtempSync(join(tmpdir(), "monorm-portable-")), "migrations");
    const source = new Registry();
    load(projectDir("postgresql"), { registry: source });
    assert.ok(new Migrations(history, source).make());
    assert.ok(!tagged(history));

    const target = new Registry();
    load(projectDir(dialect === "sqlite" ? "sqlite" : "postgresql"), { registry: target });
    const db = await open(dialect, "", target);
    opened.push(db);
    const migrator = new Migrator(db, new Migrations(history, target));
    assert.deepEqual((await migrator.upgrade()).map((m) => m.name), ["0001_initial"]);
    assert.equal((await migrator.drift()).steps.length, 0);
    await db.execute("INSERT INTO pt_authors (name, level) VALUES ('a', 'high')");
    assert.deepEqual(await db.fetchText("SELECT name, level FROM pt_authors"), [["a", "high"]]);
  });

  // case: portable_migrations::a_native_enum_gains_a_value_on_both_dialects
  test(`a native enum gains a value on both dialects (${dialect})`, async () => {
    const dir = mkdtempSync(join(tmpdir(), "monorm-portable-"));
    const history = join(dir, "migrations");
    new Migrations(history, registryOf(SOURCE)).make();
    const wider = SOURCE.replace("  low\n  high\n", "  low\n  mid\n  high\n");
    assert.ok(new Migrations(history, registryOf(wider)).make("level"));
    assert.ok(!tagged(history));

    const text = wider;
    const db = await open(dialect, text);
    opened.push(db);
    const migrator = new Migrator(db, new Migrations(history, registryOf(text, dialect)));
    assert.deepEqual((await migrator.upgrade()).map((m) => m.name), ["0001_initial", "0002_level"]);
    await db.execute("INSERT INTO pt_authors (name, level) VALUES ('a', 'mid')");
    assert.equal((await migrator.drift()).steps.length, 0);
    await db.execute("UPDATE pt_authors SET level = 'low'");
    assert.deepEqual((await migrator.downgrade({ steps: 1 })).map((m) => m.name), ["0002_level"]);
    await assert.rejects(db.execute("INSERT INTO pt_authors (name, level) VALUES ('b', 'mid')"), /check|enum|mid/i);
  });
}

// case: portable_migrations::author_written_sql_keeps_its_dialect
test("author written sql keeps its dialect", () => {
  // the trigger body is the author's SQL: only it carries a tag, the model around it stays logical
  const source = `${SOURCE}
model Touch {
  id Int @id @default(autoincrement())

  @@trigger(pt_touch, when: after, operation: insert, func: "SELECT 1")
  @@map("pt_touch")
}
`;
  const history = join(mkdtempSync(join(tmpdir(), "monorm-portable-")), "migrations");
  new Migrations(history, registryOf(source)).make();
  const text = readFileSync(join(history, "0001_initial.json"), "utf8");
  assert.equal(text.split('"dialect"').length - 1, 1);
  assert.ok(text.includes('"dialect": "postgres"'));
});

// Two apps with two prefixes and a model that has none: a placeholder names the final table of each.
const APPS = `
model Note {
  id   Int    @id @default(autoincrement())
  body String
}
`;
const APPS_SEED: [string, string][] = [
  ["INSERT INTO {{auth.Role}} ({{auth.Role.name}}) VALUES ('editor')", "DELETE FROM {{Role}} WHERE {{Role.name}} = 'editor'"],
  ["INSERT INTO {{admin.AdminSessionRevocation}} ({{AdminSessionRevocation.sid}}, {{AdminSessionRevocation.until}}) VALUES ('s', 1)", "DELETE FROM {{AdminSessionRevocation}}"],
  ["INSERT INTO {{Note}} ({{Note.body}}) VALUES ('n')", "DELETE FROM {{Note}}"],
];

for (const dialect of ["sqlite", "postgres"]) {
  // case: portable_migrations::placeholders_name_the_table_of_each_app_prefix
  test(`placeholders name the table of each app prefix (${dialect})`, async (t) => {
    const dir = realpathSync(mkdtempSync(join(tmpdir(), "monorm-portable-"))); // the working directory is the real path
    // the built-in apps resolve through the installed `monorm` package
    writeFileSync(join(dir, "package.json"), '{"type":"module"}');
    mkdirSync(join(dir, "node_modules"));
    symlinkSync(PACKAGE, join(dir, "node_modules/monorm"));
    const schema = join(dir, "schema.prisma");
    const text = APPS;
    writeFileSync(schema, text);
    const provider = dialect === "sqlite" ? "sqlite" : "postgresql";
    writeFileSync(
      join(dir, "monorm.toml"),
      `[database]\nprovider = "${provider}"\n\n[apps]\nmain = "schema.prisma"\nauth = "app:auth"\nadmin = "app:admin"\n`,
    );
    const history = join(dir, "migrations");
    // a project with [apps] makes its migrations on the command line
    for (const args of [["makemigrations"], ["makemigrations", "main", "--empty", "--name", "seed"]]) {
      const made = spawnSync(process.execPath, [CLI, ...args], { cwd: dir, encoding: "utf8" });
      assert.equal(made.status, 0, made.stderr);
    }
    const seedPath = join(history, "0002_seed.json");
    // a file that names a model of another app depends on a file of that app
    const seed = JSON.parse(readFileSync(seedPath, "utf8")) as Record<string, unknown>;
    seed.dependencies = ["auth/0001_initial", "admin/0001_initial"];
    writeFileSync(seedPath, `${JSON.stringify(seed, null, 2)}\n`);
    const data = { path: seedPath } as Parameters<typeof appendOp>[0];
    for (const [sql, reverse_sql] of APPS_SEED) appendOp(data, { run_sql: { portable: true, sql, reverse_sql } });
    // the file keeps the placeholders; the engine resolves them at apply time
    assert.ok(readFileSync(seedPath, "utf8").includes("{{auth.Role}}"));

    const before = process.cwd();
    process.chdir(dir);
    t.after(() => process.chdir(before));
    const registry = new Registry();
    load(dir, { registry });
    const db = await open(dialect, text, registry);
    opened.push(db);
    const migrator = new Migrator(db, new Migrations(history, schema));
    assert.deepEqual((await migrator.upgrade()).map((m) => m.name).slice(-2), ["main/0001_initial", "main/0002_seed"]);
    assert.deepEqual(await db.fetchText("SELECT name FROM auth_role"), [["editor"]]);
    assert.deepEqual(await db.fetchText("SELECT sid FROM admin_adminsessionrevocation"), [["s"]]);
    assert.deepEqual(await db.fetchText("SELECT body FROM note"), [["n"]]);
    assert.deepEqual((await migrator.downgrade({ steps: 1 })).map((m) => m.name), ["main/0002_seed"]);
    assert.deepEqual(await db.fetchText("SELECT count(*) FROM auth_role"), [["0"]]);
  });
}
