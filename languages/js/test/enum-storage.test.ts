/** An enum field with `@@storage(text)` or `@@storage(int)` may carry a `@db.*` type of its family (a Django `choices` column). */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";
import { connect, loads, Registry, SchemaError } from "../src/index.js";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Any = any;

const PG_URL = process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test";

const ENUMS = `enum EsTier {
  free
  paid
  @@storage(text)
}

enum EsLevel {
  low @value(1)
  high @value(10)
  @@storage(int)
}
`;

function source(table = "es_ticket", tail = ""): string {
  return `${ENUMS}
model EsTicket {
  id Int @id
  tier EsTier @db.VarChar(16)
  level EsLevel @db.SmallInt
  rank EsLevel @db.BigInt
  note EsTier @db.Text
  code EsTier @db.Char(4)
  @@map("${table}")
${tail}}
`;
}

const ROWS = [
  { id: 1, tier: "free", level: 1, rank: 10, note: "free", code: "free" },
  { id: 2, tier: "paid", level: 10, rank: 1, note: "paid", code: "paid" },
];

const CLI = [".js", ".ts"].map((ext) => fileURLToPath(new URL(`../src/cli${ext}`, import.meta.url))).find(existsSync)!;

for (const provider of ["sqlite", "postgresql"]) {
  const urlIn = (dir: string): string => (provider === "sqlite" ? `sqlite://${join(dir, "es.db")}` : PG_URL);

  test(`an enum column takes its db type and reads, writes and checks (${provider})`, async (t) => {
    const dir = mkdtempSync(join(tmpdir(), "monorm-enum-storage-"));
    const registry = new Registry();
    const check = '  @@check(level == 10 | tier == "free")\n';
    const models = loads(source("es_ticket", check), { database: { provider }, registry }) as Record<string, Any>;
    let db: Awaited<ReturnType<typeof connect>>;
    try {
      db = await connect(urlIn(dir), { registry, default: false });
    } catch (e) {
      rmSync(dir, { recursive: true, force: true });
      t.skip(`${provider} not reachable: ${e}`);
      return;
    }
    const Ticket = models["EsTicket"];
    try {
      await db.dropTables();
      await db.createTables();
      await Ticket.objects.using(db).insertMany(ROWS);
      const rows = await Ticket.objects.using(db).orderBy("id");
      assert.deepEqual(rows.map((r: Any) => [r.tier, r.level, r.rank, r.note, r.code]), [["free", 1, 10, "free", "free"], ["paid", 10, 1, "paid", "paid"]]);
      if (provider === "postgresql") {
        const types = await db.fetch("SELECT column_name, data_type, character_maximum_length FROM information_schema.columns WHERE table_name = 'es_ticket' ORDER BY ordinal_position");
        assert.deepEqual(types.map((r: Any) => [r["column_name"], r["data_type"], r["character_maximum_length"]]), [
          ["id", "integer", null], ["tier", "character varying", 16], ["level", "smallint", null], ["rank", "bigint", null], ["note", "text", null], ["code", "character", 4],
        ]);
      }
      await assert.rejects(Ticket.objects.using(db).insertMany([{ id: 3, tier: "paid", level: 1, rank: 1, note: "paid", code: "paid" }]), /IntegrityError|constraint|CHECK/i);
    } finally {
      await db.dropTables();
      await db.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test(`drift unmanaged is clean for a table that plain sql made (${provider})`, async (t) => {
    const dir = mkdtempSync(join(tmpdir(), "monorm-enum-storage-"));
    const table = `es_plain_${Math.random().toString(16).slice(2, 10)}`;
    const schema = source(table, "  @@managed(false)\n");
    writeFileSync(join(dir, "schema.prisma"), schema);
    writeFileSync(join(dir, "monorm.toml"), `[database]\nprovider = "${provider}"\n`);
    const registry = new Registry();
    loads(schema, { database: { provider }, registry });
    const url = urlIn(dir);
    let db: Awaited<ReturnType<typeof connect>>;
    try {
      db = await connect(url, { registry, default: false });
    } catch (e) {
      rmSync(dir, { recursive: true, force: true });
      t.skip(`${provider} not reachable: ${e}`);
      return;
    }
    try {
      await db.execute(`CREATE TABLE ${table} (id integer PRIMARY KEY, tier varchar(16) NOT NULL, level smallint NOT NULL, rank bigint NOT NULL, note text NOT NULL, code char(4) NOT NULL)`);
      const done = spawnSync(process.execPath, [CLI, "--url", url, "--schema", "schema.prisma", "drift", "--unmanaged", "--strict"], { cwd: dir, encoding: "utf8", env: { ...process.env, MONORM_DATABASE_URL: "" } });
      assert.equal(done.status, 0, done.stdout + done.stderr);
      assert.ok(done.stdout.includes("The unmanaged models match the database."), done.stdout);
    } finally {
      await db.execute(`DROP TABLE IF EXISTS ${table}`);
      await db.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
}

test("a family mismatch or a value that does not fit fails at build", () => {
  const build = (field: string, values = "low @value(1)\n  high @value(10)"): string => {
    const text = `enum Tier {\n  free\n  @@storage(text)\n}\nenum Level {\n  ${values}\n  @@storage(int)\n}\nmodel M {\n  id Int @id\n  ${field}\n}\n`;
    try {
      loads(text, { database: { provider: "postgresql" }, registry: new Registry() });
    } catch (e) {
      assert.ok(e instanceof SchemaError, String(e));
      return (e as Error).message;
    }
    return assert.fail(`${field} built`);
  };
  assert.match(build("t Tier @db.SmallInt"), /@db\.SmallInt does not fit the @@storage\(text\) enum/);
  assert.match(build("l Level @db.VarChar(9)"), /@db\.VarChar does not fit the @@storage\(int\) enum/);
  assert.match(build("t Tier @db.VarChar(3)"), /is longer than 3 characters/);
  assert.match(build("t Tier @db.Char(6)"), /a char\(6\) column pads it/);
  assert.match(build("l Level @db.SmallInt", "low @value(1)\n  high @value(70000)"), /does not fit @db\.SmallInt/);
  assert.match(build('l Level @check(l == "x")'), /write the member `x`, not a string/);
  // TypeScript reads the member as a number, so it must be exact there
  assert.match(build("l Level @db.BigInt", "low @value(1)\n  high @value(9007199254740993)"), /outside the safe integer range/);
  assert.match(build("l Level @db.BigInt", "low @value(-9007199254740993)\n  high @value(10)"), /outside the safe integer range/);
});

test("an int enum orders against an int and a text enum does not order", () => {
  const text = (field: string): string =>
    `enum Tier {\n  free\n  paid\n  @@storage(text)\n}\nenum Level {\n  low @value(1)\n  high @value(10)\n  @@storage(int)\n}\nmodel M {\n  id Int @id\n  ${field}\n}\n`;
  const options = { database: { provider: "postgresql" }, registry: new Registry() };
  loads(text("l Level @check(l >= 1 & l < 100)"), options);
  assert.throws(() => loads(text("t Tier @check(t < \"a\")"), { ...options, registry: new Registry() }), /does not order (main\.)?Tier/);
  assert.throws(() => loads(text('t Tier @check(t == "nope")'), { ...options, registry: new Registry() }), /is not a stored value of (main\.)?Tier; the stored values are/);
});
