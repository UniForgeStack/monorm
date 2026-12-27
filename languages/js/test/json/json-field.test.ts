/** The `json` extension: `@json.type("pkg.Type")` on a `Json` field, end to end on PostgreSQL and SQLite. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { inspect } from "node:util";
import { JsonError } from "monorm/extensions/json";
import { install } from "monorm/extensions/json/model";
import { Decimal } from "vali";
import { Admin } from "../../src/admin.js";
import { type Condition, connect, excluded, load, loads, param, Registry, SchemaError } from "../../src/index.js";
import { restoreWorkingDirectory, writeSettings } from "../project.js";
import { scratch } from "../scratch.js";
import type * as pgModels from "./models.js";
import * as shop from "./shop-types.js";

restoreWorkingDirectory();

const FIXTURES = join(import.meta.dirname, "..", "..", "..", "test", "json");
const CLI = fileURLToPath(new URL("../../src/cli.js", import.meta.url));
const SECRET = "hunter2-secret";
const BORN = new Date("2020-01-02T03:04:05Z");

const cat = (lives: number): shop.Cat => ({ kind: "cat", lives });
const dog = (name: string, more: Partial<shop.Dog> = {}): shop.Dog => ({ kind: "dog", name, ...more });
/** Plain JSON: its static type is not the generated type. */
const plain = (value: unknown): shop.Pet => value as shop.Pet;

// A generated model carries its dialect and the default registry takes one dialect, so one process runs one provider:
// the run for SQLite is `json-field-sqlite.test.ts`, which starts this file with the variable set.
const provider = process.env["MONORM_JSON_PROVIDER"] === "sqlite" ? "sqlite" : "postgresql";
const { JsonBag, JsonOwner, JsonTag } = (await import(provider === "sqlite" ? "./models.sqlite.js" : "./models.js")) as typeof pgModels;
const url = provider === "sqlite" ? "sqlite://:memory:" : (process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test");

type Skip = { skip(why: string): void };

async function open(t: Skip, registry?: Registry): Promise<any> {
  try {
    return await connect(url, { ...(registry ? { registry } : {}), default: false });
  } catch (error) {
    if (process.env["ORM_TEST_DATABASE_URL"] !== undefined) throw error;
    t.skip("no reachable database");
  }
}

async function withOwner(t: Skip, run: (qs: ReturnType<typeof JsonOwner.objects.using>, db: any) => Promise<void>): Promise<void> {
  const db = await open(t);
  if (!db) return;
  try {
    await db.dropTables();
    await db.createTables();
    await run(JsonOwner.objects.using(db), db);
  } finally {
    await db.dropTables();
    await db.close();
  }
}

/** The stored JSON of `pet`, with no adapter. */
async function raw(db: any, id = 1): Promise<any> {
  const [row] = await db.fetch(`SELECT pet AS v FROM json_owner WHERE id = ${id}`);
  return typeof row.v === "string" ? JSON.parse(row.v) : row.v;
}

/** Rows 1, 2, ... with a JSON that the adapter would refuse. */
async function putRaw(qs: any, db: any, values: unknown[]): Promise<void> {
  await qs.insertMany(values.map((value, i) => ({ id: i + 1, plain: value })));
  await db.execute("UPDATE json_owner SET pet = plain");
}

const refused = async (work: () => unknown, match = /JsonOwner\.pet: the value is not a valid shop\.Pet/): Promise<JsonError> => {
  let caught: unknown;
  await assert.rejects(async () => await work(), (error) => ((caught = error), true));
  assert.ok(caught instanceof JsonError, inspect(caught));
  assert.match(caught.message, match);
  return caught;
};

test(`each union member makes a round trip (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const rex = dog("Rex", { nick: "r", born: BORN, cost: new Decimal("12.50"), chip: 2n ** 40n });
    const inserted = await qs.insert({ id: 1, pet: cat(9), role: "admin" });
    assert.deepEqual(inserted.pet, cat(9));
    await qs.insert({ id: 2, pet: rex });
    const [first, second] = await qs.orderBy(JsonOwner.id).all();
    assert.deepEqual({ ...first!.pet }, cat(9));
    assert.equal(first!.role, "admin");
    assert.equal(second!.role, null);
    const loaded = second!.pet;
    assert.ok(loaded?.kind === "dog");
    assert.deepEqual([loaded.name, loaded.nick, loaded.born, loaded.cost?.toFixed(2), loaded.chip], ["Rex", "r", BORN, "12.50", 2n ** 40n]);
    assert.deepEqual(await raw(db, 1), { kind: "cat", lives: 9 });
    const written = await raw(db, 2);
    assert.deepEqual([written.dogName, written.nickName, "name" in written, "nick" in written], ["Rex", "r", false, false]);
  });
});

test(`plain json gets the same check as a value (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insert({ id: 1, pet: plain({ kind: "dog", dogName: "Rex", nickName: "r", born: "2020-01-02T03:04:05Z" }) });
    const row = (await qs.get(JsonOwner.id.eq(1)))!;
    assert.deepEqual({ ...row.pet }, dog("Rex", { nick: "r", born: BORN }));
    await refused(() => qs.insert({ id: 2, pet: plain({ kind: "dog", nickName: "r" }) }));
    // A value that a read gave can be written again.
    await qs.filter(JsonOwner.id.eq(1)).update({ pet: row.pet });
    assert.equal((await raw(db)).nickName, "r");
  });
});

test(`bulk writes check every row (${provider})`, async (t) => {
  await withOwner(t, async (qs) => {
    await qs.insertMany([1, 2, 3, 4].map((id) => ({ id, pet: cat(id) })));
    await qs.updateMany([{ id: 1, pet: dog("a") }, { id: 2, pet: null }]);
    await qs.filter(JsonOwner.id.eq(3)).update({ pet: cat(30) });
    const pets = (await qs.orderBy(JsonOwner.id).all()).map((row) => (row.pet === null ? null : { ...row.pet }));
    assert.deepEqual(pets, [dog("a"), null, cat(30), cat(4)]);
    await refused(() => qs.insertMany([{ id: 8, pet: cat(1) }, { id: 9, pet: cat(0) }]));
    await refused(() => qs.updateMany([{ id: 3, pet: cat(1) }, { id: 4, pet: cat(0) }]));
    assert.equal(await qs.count(), 4);
    assert.deepEqual({ ...(await qs.get(JsonOwner.id.eq(3)))!.pet }, cat(30));
  });
});

test(`a conflict update value goes through the adapter (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insert({ id: 1, pet: cat(1) });
    for (const write of [() => qs.insert({ id: 1, pet: cat(1) }), () => qs.insertMany([{ id: 1, pet: cat(1) }, { id: 2 }])]) {
      await refused(() => write().onConflict(JsonOwner.id, { update: true, updateValues: { pet: cat(0) } }));
      assert.deepEqual(await raw(db), { kind: "cat", lives: 1 });
      assert.equal(await qs.count(), 1);
    }
    await qs.insert({ id: 1 }).onConflict(JsonOwner.id, { update: true, updateValues: { pet: dog("Rex", { nick: "r" }) } });
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Rex", nickName: "r" });
    await qs.insertMany([{ id: 1 }, { id: 2 }]).onConflict(JsonOwner.id, { update: true, updateValues: { pet: cat(3) } });
    assert.deepEqual(await raw(db), { kind: "cat", lives: 3 });
    await qs.insert({ id: 1 }).onConflict(JsonOwner.id, { update: true, updateValues: { pet: null } });
    assert.equal(await raw(db), null);
  });
});

test(`an update many update value goes through the adapter (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insertMany([{ id: 1, pet: cat(1) }, { id: 2 }]);
    const rows = [{ id: 1, plain: null }, { id: 2, plain: null }];
    await refused(() => qs.updateMany(rows, { updateValues: { pet: cat(0) } }));
    assert.deepEqual(await raw(db), { kind: "cat", lives: 1 });
    await qs.updateMany(rows, { updateValues: { pet: dog("Rex", { nick: "r" }) } });
    assert.deepEqual([await raw(db, 1), await raw(db, 2)], [{ kind: "dog", dogName: "Rex", nickName: "r" }, { kind: "dog", dogName: "Rex", nickName: "r" }]);
    const template = param("rows", { fields: [JsonOwner.id, JsonOwner.plain] });
    await qs.updateMany(template, { updateValues: { pet: cat(3) } }).prepare().run({ rows });
    assert.deepEqual([await raw(db, 1), await raw(db, 2)], [{ kind: "cat", lives: 3 }, { kind: "cat", lives: 3 }]);
    await refused(() => qs.updateMany(template, { updateValues: { pet: cat(0) } }).prepare());
  });
});

test(`a prepared insert many row goes through the adapter (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const add = qs.insertMany(param("rows", { fields: [JsonOwner.id, JsonOwner.pet] })).prepare();
    await refused(() => add.run({ rows: [{ id: 1, pet: dog("Rex", { nick: "r" }) }, { id: 2, pet: cat(0) }] }));
    assert.equal(await qs.count(), 0);
    await add.run({ rows: [{ id: 1, pet: dog("Rex", { nick: "r" }) }, { id: 2, pet: null }] });
    assert.deepEqual([await raw(db, 1), await raw(db, 2)], [{ kind: "dog", dogName: "Rex", nickName: "r" }, null]);
  });
});

test(`a prepared update many row goes through the adapter (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insertMany([{ id: 1, pet: cat(1) }, { id: 2, pet: cat(1) }]);
    const change = qs.updateMany(param("rows", { fields: [JsonOwner.id, JsonOwner.pet] })).prepare();
    await refused(() => change.run({ rows: [{ id: 1, pet: dog("Rex", { nick: "r" }) }, { id: 2, pet: cat(0) }] }));
    assert.deepEqual([await raw(db, 1), await raw(db, 2)], [{ kind: "cat", lives: 1 }, { kind: "cat", lives: 1 }]);
    await change.run({ rows: [{ id: 1, pet: dog("Rex", { nick: "r" }) }, { id: 2, pet: null }] });
    assert.deepEqual([await raw(db, 1), await raw(db, 2)], [{ kind: "dog", dogName: "Rex", nickName: "r" }, null]);
  });
});

test(`a prepared single write goes through the adapter (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const add = qs.insert({ id: param("id"), pet: param("value") }).prepare();
    await refused(() => add.run({ id: 1, value: cat(0) }));
    assert.equal(await qs.count(), 0);
    await add.run({ id: 1, value: dog("Rex", { nick: "r" }) });
    await add.run({ id: 2, value: null });
    assert.deepEqual([await raw(db, 1), await raw(db, 2)], [{ kind: "dog", dogName: "Rex", nickName: "r" }, null]);
    const change = qs.filter(JsonOwner.id.eq(param("id"))).update({ pet: param("value") }).prepare();
    await refused(() => change.run({ id: 1, value: cat(0) }));
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Rex", nickName: "r" });
    await change.run({ id: 1, value: cat(3) });
    assert.deepEqual(await raw(db), { kind: "cat", lives: 3 });
    // The types take no param() in `updateValues`; the statement does.
    const upsert = qs.insert({ id: param("id") }).onConflict(JsonOwner.id, { update: true, updateValues: { pet: param("value") as never } }).prepare() as unknown as { run(values: object): Promise<number> };
    await refused(() => upsert.run({ id: 1, value: cat(0) }));
    assert.deepEqual(await raw(db), { kind: "cat", lives: 3 });
    await upsert.run({ id: 1, value: dog("Rex", { nick: "r" }) });
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Rex", nickName: "r" });
  });
});

test(`an update value takes excluded and no expression (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insert({ id: 1, pet: cat(1) });
    await qs.insert({ id: 1, pet: dog("Rex", { nick: "r" }) }).onConflict(JsonOwner.id, { update: true, updateValues: { pet: excluded(JsonOwner.pet) as never } });
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Rex", nickName: "r" });
    for (const value of [JsonOwner.plain, excluded(JsonOwner.plain)] as never[]) {
      await assert.rejects(async () => qs.insert({ id: 1 }).onConflict(JsonOwner.id, { update: true, updateValues: { pet: value } }), /JsonOwner\.pet: an adapted field takes no expression/);
      await assert.rejects(async () => qs.updateMany([{ id: 1, plain: null }], { updateValues: { pet: value } }), /JsonOwner\.pet: an adapted field takes no expression/);
    }
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Rex", nickName: "r" });
  });
});

test(`a broken rule is refused on write and loads on read (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const error = await refused(() => qs.insert({ id: 1, pet: cat(0) }));
    assert.deepEqual([error.model, error.field, error.issues.map((issue) => issue.path.at(-1))], ["JsonOwner", "pet", ["lives"]]);
    assert.equal(await qs.count(), 0);
    await putRaw(qs, db, [{ kind: "cat", lives: 0 }]);
    assert.deepEqual({ ...(await qs.get(JsonOwner.id.eq(1)))!.pet }, cat(0));
  });
});

test(`a wrong shape or an unknown member raises on read (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await putRaw(qs, db, [{ kind: "cat", lives: "many" }, { kind: "bird" }, { kind: "dog", dogName: "Rex", nick: "r" }]);
    for (const id of [1, 2, 3]) {
      const error = await refused(() => qs.get(JsonOwner.id.eq(id)), /JsonOwner\.pet: the stored JSON does not have the shape of shop\.Pet/);
      assert.ok(error.issues.length > 0);
    }
  });
});

test(`a stored key that the type forbids loads and the next write drops it (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const old = { kind: "cat", lives: 2, color: SECRET };
    const error = await refused(() => qs.insert({ id: 1, pet: plain(old) }));
    assert.deepEqual(error.issues.map(({ code, path }) => [code, path.at(-1)]), [["extra", "color"]]);
    await putRaw(qs, db, [old]);
    const row = (await qs.get(JsonOwner.id.eq(1)))!;
    assert.deepEqual({ ...row.pet }, cat(2));
    assert.deepEqual(await raw(db), old);
    await qs.filter(JsonOwner.id.eq(1)).update({ pet: row.pet });
    assert.deepEqual(await raw(db), { kind: "cat", lives: 2 });
  });
});

test(`a \`Date\` keeps its microseconds from the validator to a column and back (${provider})`, async (t) => {
  const registry = new Registry();
  const { JsonMoment } = loads('model JsonMoment {\n id Int @id\n at DateTime\n @@map("json_moment")\n}', { database: { provider }, registry }) as unknown as Record<string, any>;
  const db = await open(t, registry);
  if (!db) return;
  const read = (born: string) => shop.Dog.parse({ kind: "dog", dogName: "Rex", born }).born!;
  try {
    await db.dropTables();
    await db.createTables();
    const qs = JsonMoment.objects.using(db);
    const text = "2026-01-02T03:04:05.678901Z";
    const changed = read(text);
    changed.setTime(changed.getTime() + 1);
    await qs.insertMany([{ id: 1, at: read(text) }, { id: 2, at: changed }]);
    const rows = await qs.orderBy(JsonMoment.id).all();
    assert.deepEqual(rows.map(({ at }: { at: Date }) => JSON.parse(shop.Dog.dumpJson(dog("Rex", { born: at }))).born), [text, "2026-01-02T03:04:05.679000Z"]);
    assert.equal(await qs.filter(JsonMoment.at.eq(read(text))).count(), 1);
  } finally {
    await db.dropTables();
    await db.close();
  }
});

test(`null skips the validator (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insertMany([{ id: 1, pet: null }, { id: 2, pet: cat(1) }]);
    assert.equal((await qs.get(JsonOwner.id.eq(1)))!.pet, null);
    assert.equal(await raw(db), null);
    assert.deepEqual((await qs.filter(JsonOwner.pet.isNull()).select({ id: JsonOwner.id }).all()).map((row) => row.id), [1]);
  });
});

test(`a required field takes no null and refuses a stored json null (${provider})`, async (t) => {
  await withOwner(t, async (_, db) => {
    const qs = JsonTag.objects.using(db);
    await qs.insertMany([{ id: 1, pet: cat(1) }, { id: 2, pet: dog("Rex") }]);
    assert.deepEqual((await qs.orderBy(JsonTag.id)).map((row) => row.pet), [cat(1), dog("Rex")]);
    await refused(() => qs.insert({ id: 3, pet: plain({ kind: "cat" }) }), /JsonTag\.pet: the value is not a valid shop\.Pet/);
    await assert.rejects(async () => await qs.insert({ id: 3, pet: plain(null) }));
    await db.execute("UPDATE json_tag SET pet = 'null' WHERE id = 1");
    await refused(() => qs.get(JsonTag.id.eq(1)), /JsonTag\.pet: the stored JSON does not have the shape of shop\.Pet/);
    assert.equal((await qs.get(JsonTag.id.eq(2)))!.pet.kind, "dog");
  });
});

test(`an absent relation with a required field loads as null (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await JsonTag.objects.using(db).insert({ id: 1, pet: cat(1) });
    await qs.insertMany([{ id: 1, tagId: 1 }, { id: 2, tagId: null }]);
    const rows = await qs.load(JsonOwner.tag).orderBy(JsonOwner.id);
    assert.deepEqual(rows.map((row) => row.tag && row.tag.pet), [cat(1), null]);
  });
});

test(`a json null of a nullable field loads as null (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insert({ id: 1, pet: cat(1) });
    await db.execute("UPDATE json_owner SET pet = 'null'");
    assert.equal((await qs.get(JsonOwner.id.eq(1)))!.pet, null);
  });
});

test(`json filters work and an expression write is refused (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insertMany([{ id: 1, pet: cat(9) }, { id: 2, pet: dog("Rex") }]);
    const { pet } = JsonOwner;
    if (provider === "postgresql") assert.deepEqual((await qs.filter(pet.get("kind").asText().eq("dog")).select({ id: JsonOwner.id }).all()).map((row) => row.id), [2]);
    assert.equal(await qs.filter(pet.isNotNull()).count(), 2);
    assert.deepEqual((await qs.filter(pet.jsonContains({ kind: "dog" }).and(pet.hasKeys(["kind", "dogName"]))).select({ id: JsonOwner.id }).all()).map((row) => row.id), [2]);
    assert.deepEqual((await qs.filter(pet.hasKey("lives").or(pet.hasAnyKeys(["lives", "no"])).or(pet.jsonContainedBy({ no: 1 }))).select({ id: JsonOwner.id }).all()).map((row) => row.id), [1]);
    // @ts-expect-error An adapted field takes no expression.
    await assert.rejects(async () => await qs.filter(JsonOwner.id.eq(1)).update({ pet: pet.jsonMerge({ lives: 0 }) }), /takes no expression/);
    assert.deepEqual(await raw(db), { kind: "cat", lives: 9 });
  });
});

test(`a named type of a list or a scalar is the top of the json (${provider})`, async (t) => {
  await withOwner(t, async (_, db) => {
    const qs = JsonBag.objects.using(db);
    const stored = async (column: string, id: number): Promise<unknown> => {
      const [row] = await db.fetch(`SELECT CAST(${column} AS TEXT) AS v FROM json_bag WHERE id = ${id}`);
      return JSON.parse(row.v);
    };
    const ids = async (condition: Condition<"JsonBag">) => (await qs.filter(condition).orderBy(JsonBag.id).all()).map((row) => row.id);

    const inserted = await qs.insert({ id: 1, tags: ["a", "b"], sku: " ABC-1 ", kennels: [[cat(9), null], []] });
    assert.deepEqual([inserted.tags, inserted.sku], [["a", "b"], "ABC-1"]);
    await qs.insertMany([{ id: 2, tags: [] }, { id: 3, tags: ["c"], sku: "XYZ-2", kennels: [[plain({ kind: "dog", dogName: "Rex" })]] }]);
    const [first, second, third] = await qs.orderBy(JsonBag.id).all();
    assert.deepEqual([first!.tags, first!.sku, first!.kennels], [["a", "b"], "ABC-1", [[cat(9), null], []]]);
    assert.deepEqual([second!.tags, second!.sku, second!.kennels], [[], null, null]);
    assert.deepEqual(third!.kennels, [[dog("Rex")]]);
    assert.deepEqual([await stored("tags", 1), await stored("sku", 1)], [["a", "b"], "ABC-1"]);
    assert.deepEqual(await stored("kennels", 3), [[{ kind: "dog", dogName: "Rex" }]]);

    await qs.filter(JsonBag.id.eq(2)).update({ tags: ["b", "d"], sku: "DEF-4", kennels: third!.kennels });
    await qs.updateMany([{ id: 1, tags: ["e"] }, { id: 3, tags: ["b"] }]);
    assert.deepEqual((await qs.orderBy(JsonBag.id).all()).map((row) => row.tags), [["e"], ["b", "d"], ["b"]]);
    assert.deepEqual(await ids(JsonBag.tags.jsonContains(["b"])), [2, 3]);
    assert.deepEqual(await ids(JsonBag.kennels.jsonContains([[{ dogName: "Rex" }]])), [2, 3]);
    if (provider === "postgresql") assert.deepEqual(await ids(JsonBag.tags.get(0).asText().eq("b")), [2, 3]);

    for (const [column, bad, issues] of [
      ["tags", ["a", "b", "c", "d"], [[[], "length"]]],
      ["tags", ["a", 1], [[[1], "type"]]],
      ["tags", { 0: "a" }, [[[], "type"]]],
      ["sku", "abc", [[[], "pattern"]]],
      ["kennels", [[null], [cat(0)]], [[[1, 0, "lives"], "range"]]],
    ] as const) {
      const error = await refused(() => qs.filter(JsonBag.id.eq(1)).update({ [column]: bad } as never), new RegExp(`JsonBag\\.${column}: the value is not a valid shop\\.`));
      assert.deepEqual(error.issues.map(({ path, code }) => [path, code]), issues);
    }
    await db.execute(`UPDATE json_bag SET sku = '"old"' WHERE id = 1`);
    const old = (await qs.get(JsonBag.id.eq(1)))!;
    assert.deepEqual([old.tags, old.sku], [["e"], "old"]);
    await db.execute("UPDATE json_bag SET kennels = '[[], 5]' WHERE id = 1");
    const error = await refused(() => qs.get(JsonBag.id.eq(1)), /JsonBag\.kennels: the stored JSON does not have the shape of shop\.Kennels/);
    assert.deepEqual(error.issues.map(({ path }) => path), [[1]]);
  });
});

test(`a map and the extra keys stay after a write and a read (${provider})`, async (t) => {
  await withOwner(t, async (_, db) => {
    const qs = JsonBag.objects.using(db);
    const wire = { noteText: "n", counts: { "": { noteText: null, x: 1 }, a: null }, z: [1, { y: null }], constructor: "c" };
    const meta: shop.Meta = { note: "n", counts: { "": { note: null, x: 1 }, a: null }, z: [1, { y: null }], constructor: "c" };
    const stored = async (id: number): Promise<unknown> => {
      const [row] = await db.fetch(`SELECT CAST(prices AS TEXT) AS p, CAST(meta AS TEXT) AS m FROM json_bag WHERE id = ${id}`);
      return [JSON.parse(row.p), JSON.parse(row.m)];
    };

    await qs.insertMany([
      { id: 1, tags: [], prices: { b: new Decimal("1.5"), "": new Decimal(2) }, meta },
      { id: 2, tags: [], prices: {}, meta: wire as unknown as shop.Meta },
    ]);
    const [first, second] = await qs.orderBy(JsonBag.id).all();
    assert.deepEqual(Object.entries(first!.prices!).map(([key, value]) => [key, String(value)]).sort(), [["", "2"], ["b", "1.5"]]);
    assert.deepEqual([second!.prices, first!.meta, second!.meta], [{}, meta, meta]);
    assert.deepEqual(await stored(1), [{ b: "1.5", "": "2" }, wire]);

    // A program that does not know the type wrote one more key.
    const more = { ...wire, new: { deep: [true] } };
    await db.execute(`UPDATE json_bag SET meta = '${JSON.stringify(more)}' WHERE id = 1`);
    const row = (await qs.get(JsonBag.id.eq(1)))!;
    assert.deepEqual(row.meta!["new"], { deep: [true] });
    await qs.filter(JsonBag.id.eq(1)).update({ prices: { ...row.prices, c: new Decimal(3) }, meta: { ...row.meta!, note: "changed" } });
    assert.deepEqual(await stored(1), [{ b: "1.5", "": "2", c: "3" }, { ...more, noteText: "changed" }]);

    for (const [column, bad, issues] of [
      ["prices", { a: 1, b: "x" }, [[["b"], "type"]]],
      ["meta", { noteText: "n", note: "m" }, [[["note"], "extra"]]],
      ["meta", { noteText: "n", counts: { a: {} } }, [[["counts", "a", "noteText"], "required"]]],
    ] as const) {
      const error = await refused(() => qs.filter(JsonBag.id.eq(1)).update({ [column]: bad } as never), new RegExp(`JsonBag\\.${column}: the value is not a valid shop\\.`));
      assert.deepEqual(error.issues.map(({ path, code }) => [path, code]), issues);
    }
  });
});

/** Every text that a log can take from an error, with its chain and its hidden properties. */
const everything = (error: Error): string => `${inspect(error, { showHidden: true, depth: 10 })}\n${error.stack}\n${JSON.stringify(error)}`;

test(`the error does not hold the value (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const throws = { kind: "dog", get dogName(): string { throw new Error(SECRET); } };
    const bad = [{ kind: "cat", lives: SECRET }, { kind: SECRET }, SECRET, [SECRET], { kind: "dog", dogName: { toString: () => SECRET, SECRET } }, throws, Symbol(SECRET)];
    for (const value of bad) {
      const error = await refused(() => qs.insert({ id: 1, pet: plain(value) }));
      assert.ok(!everything(error).includes(SECRET), everything(error));
      assert.equal(error.cause, undefined);
    }
    await putRaw(qs, db, [{ kind: SECRET }, { kind: "cat", lives: SECRET }]);
    for (const id of [1, 2]) {
      const error = await refused(() => qs.get(JsonOwner.id.eq(id)), /does not have the shape/);
      assert.ok(!everything(error).includes(SECRET), everything(error));
    }
  });
});

test(`a big int that a json number would round is refused (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    const text = `${2n ** 60n + 1n} \\" 7`;
    await qs.insert({ id: 1, pet: dog(text, { chip: BigInt(Number.MAX_SAFE_INTEGER) }) });
    const row = (await qs.get(JsonOwner.id.eq(1)))!;
    assert.ok(row.pet?.kind === "dog");
    assert.deepEqual([row.pet.name, row.pet.chip], [text, BigInt(Number.MAX_SAFE_INTEGER)]);
    const error = await refused(() => qs.insert({ id: 2, pet: dog("b", { chip: 2n ** 60n + 1n }) }), /BigInt is outside the safe integers/);
    assert.ok(!error.message.includes(String(2n ** 60n + 1n)));
    await db.execute(`UPDATE json_owner SET pet = '{"kind": "dog", "dogName": "a", "chip": 1152921504606846977}'`);
    await refused(() => qs.get(JsonOwner.id.eq(1)), /does not have the shape/);
  });
});

test(`a typed value keeps its aliased optional fields (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    // `nick` is a name of the value and no key of the JSON.
    await qs.insert({ id: 1, pet: { ...dog("Rex"), nick: "r" } });
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Rex", nickName: "r" });
    // Names of both kinds in one object are neither a typed value nor plain JSON.
    const bad = [{ name: "Rex", nick: 5 }, { name: "Rex", nickName: "r" }, { dogName: "Rex", nick: "r" }];
    const codes = [["type"], ["required", "extra"], ["extra"]];
    for (const [index, value] of bad.entries()) {
      const error = await refused(() => qs.insert({ id: 2, pet: plain({ kind: "dog", ...value }) }));
      assert.deepEqual(error.issues.map(({ code }) => code), codes[index]);
    }
  });
});

test(`a decimal keeps its trailing zeros (${provider})`, async (t) => {
  await withOwner(t, async (qs, db) => {
    await qs.insert({ id: 1, pet: plain({ kind: "dog", dogName: "Rex", cost: "2.50" }) });
    const row = (await qs.get(JsonOwner.id.eq(1)))!;
    assert.ok(row.pet?.kind === "dog");
    await qs.filter(JsonOwner.id.eq(1)).update({ pet: { ...row.pet, name: "Max" } });
    assert.deepEqual(await raw(db), { kind: "dog", dogName: "Max", cost: "2.50" });
  });
});

interface AdminWorld {
  readonly client: ReturnType<Admin["testClient"]>;
  readonly db: any;
  readonly model: any;
}

const PATH = "/admin/api/resources/main.JsonOwner";
const REX = { kind: "dog", dogName: "Rex", cost: "2.5" };

/** The admin of a `JsonOwner` model with the json adapter on `pet`, on its own registry; row 1 holds `REX`. */
async function withAdmin(t: Skip, run: (world: AdminWorld) => Promise<void>): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), "monorm-json-admin-"));
  let db: any;
  try {
    writeFileSync(join(dir, "package.json"), "{}");
    writeFileSync(join(dir, "schema.prisma"), 'model JsonOwner {\n  id  Int   @id\n  pet Json?\n  @@map("json_owner")\n}\n');
    const registry = new Registry();
    const models = load(writeSettings(dir, ["admin"]), { database: { provider }, registry }) as unknown as Record<string, any>;
    const model = models["JsonOwner"];
    install(model, new Map([["pet", { options: { type: "shop.Pet", module: shop, symbol: "Pet" }, nullable: true }]]));
    db = await open(t, registry);
    if (!db) return;
    await db.dropTables();
    await db.createTables();
    await model.objects.using(db).insert({ id: 1, pet: REX });
    const site = new Admin(registry);
    site.register(model, {} as never);
    await run({ client: site.testClient(db, { user: { key: 1, is_superuser: true } }), db, model });
  } finally {
    await db?.dropTables();
    await db?.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

test(`the admin shows and saves the stored json (${provider})`, async (t) => {
  await withAdmin(t, async ({ client, db, model }) => {
    const body = (await client.get(`${PATH}/1`)).json() as any;
    assert.deepEqual(body.values[body.fields.findIndex((field: { label: string }) => field.label === "pet")], REX);
    const saved = await client.patch(`${PATH}/1`, { json: { set: { pet: { kind: "cat", lives: 3 } }, loaded: { pet: REX } } });
    assert.equal(saved.status, 200, saved.text);
    assert.deepEqual({ ...(await model.objects.using(db).get(model.id.eq(1))).pet }, cat(3));
    const created = await client.post(PATH, { json: { set: { id: 2, pet: REX } } });
    assert.equal(created.status, 201, created.text);
  });
});

test(`an admin edit that breaks the type shows an error and writes nothing (${provider})`, async (t) => {
  await withAdmin(t, async ({ client, db, model }) => {
    for (const bad of [{ kind: "cat", lives: 0 }, { kind: SECRET }]) {
      const answer = await client.patch(`${PATH}/1`, { json: { set: { pet: bad }, loaded: { pet: REX } } });
      assert.equal(answer.status, 422, answer.text);
      assert.ok(answer.text.includes("JsonOwner.pet") && !answer.text.includes(SECRET), answer.text);
      assert.equal((await client.post(PATH, { json: { set: { id: 2, pet: bad } } })).status, 422);
    }
    assert.deepEqual(await raw(db), REX);
    assert.equal(await model.objects.using(db).count(), 1);
  });
});

test("a module without the type names the type", () => {
  const { JsonBad } = loads("model JsonBad {\n id Int @id\n a Json?\n b Json?\n}", { database: { provider: "sqlite" }, registry: new Registry() }) as unknown as Record<string, any>;
  const field = (type: string, module: object, symbol: string) => ({ options: { type, module, symbol }, nullable: true });
  install(JsonBad, new Map([["a", field("shop.Bird", shop, "Bird")], ["b", field("hand.Pet", { Pet: {} }, "Pet")]]));
  for (const [name, match] of [["a", /JsonBad\.a: the module of shop\.Bird has no type Bird/], ["b", /JsonBad\.b: the module of hand\.Pet is not a generated module of the validator/]] as const)
    assert.throws(() => JsonBad.objects.insert({ id: 1, [name]: {} }).sql?.(), (error: Error) => error instanceof JsonError && match.test(error.message));
});

test("a type without a package map entry is a schema error", () => {
  const root = scratch("json-nomap-");
  mkdirSync(root, { recursive: true });
  writeFileSync(join(root, "schema.prisma"), readFileSync(join(FIXTURES, "schema.prisma"), "utf8"));
  writeFileSync(join(root, "monorm.toml"), '[database]\nprovider = "postgresql"\n\n[json.typescript]\n"other" = "./other.js"\n');
  const run = spawnSync(process.execPath, [CLI, "--schema", "schema.prisma", "generate", "typescript", "-o", "models.ts", "--import", "monorm"], { cwd: root, encoding: "utf8" });
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /shop\.Pet/);
  assert.match(run.stderr, /json\.typescript/);
});

test("without the validator package the generated types do not import", () => {
  const root = scratch("json-novali-");
  mkdirSync(root, { recursive: true });
  writeFileSync(join(root, "shop-types.mjs"), readFileSync(join(import.meta.dirname, "shop-types.js"), "utf8").replace(/from "vali"/, 'from "vali-that-is-not-installed"'));
  const run = spawnSync(process.execPath, [join(root, "shop-types.mjs")], { encoding: "utf8" });
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /vali-that-is-not-installed/);
});

test("a field that cannot hold the type is refused by the schema", () => {
  for (const [field, match] of [
    ['body Json[] @json.type("a.B")', /list|Json/],
    ['body String? @json.type("a.B")', /a Json field is required/],
    ['body Bytes? @json.type("a.B")', /a Json field is required/],
    ['body Json? @json.type("B")', /full type name/],
  ] as const)
    assert.throws(() => loads(`model M {\n id Int @id\n ${field}\n}`, { database: { provider: "sqlite" }, registry: new Registry() }), (error: Error) => error instanceof SchemaError && match.test(error.message), String(match));
});

test("the generated json models are current", () => {
  const root = scratch("json-gen-");
  for (const [name, models] of [["postgresql", "models.ts"], ["sqlite", "models.sqlite.ts"]] as const) {
    const work = join(root, name);
    mkdirSync(work, { recursive: true });
    writeFileSync(join(work, "schema.prisma"), readFileSync(join(FIXTURES, "schema.prisma"), "utf8"));
    writeFileSync(join(work, "monorm.toml"), `[database]\nprovider = "${name}"\n\n${readFileSync(join(FIXTURES, "monorm.toml"), "utf8")}`);
    const out = join(work, "out.ts");
    const run = spawnSync(process.execPath, [CLI, "--schema", "schema.prisma", "generate", "typescript", "-o", out, "--import", "../../src/index.js"], { cwd: work, encoding: "utf8" });
    assert.equal(run.status, 0, run.stderr);
    assert.equal(readFileSync(out, "utf8"), readFileSync(join(FIXTURES, models), "utf8"), `run \`monorm generate typescript\` for ${name} in test/json`);
  }
});
