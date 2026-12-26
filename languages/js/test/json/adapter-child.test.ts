/** The field adapters (`monorm.json`, `monorm.proto`, `monorm.file-storage`) through a child of `@@composition.model`,
 * which holds the adapted fields of its parents: end to end on PostgreSQL and SQLite. */
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { create, toBinary } from "@bufbuild/protobuf";
import { Reference, Registry as Files, Upload } from "monorm/extensions/file-storage";
import { JsonError } from "monorm/extensions/json";
import { install } from "monorm/extensions/json/model";
import { ProtoError } from "monorm/extensions/proto";
import { Operator } from "opendal";
import { Admin } from "../../src/admin.js";
import { connect, load, loads, param, registerFieldAdapter, Registry, type FieldAdapter } from "../../src/index.js";
import { restoreWorkingDirectory, writeSettings } from "../project.js";
import { NoteSchema } from "../proto/gen/acme/note_pb.js";
import { scratch } from "../scratch.js";
import type * as pgModels from "./child/models.js";
import * as shop from "./shop-types.js";

restoreWorkingDirectory();

const FIXTURES = join(import.meta.dirname, "..", "..", "..", "test", "json", "child");
const CLI = fileURLToPath(new URL("../../src/cli.js", import.meta.url));

// One process runs one provider: the run for SQLite is `adapter-child-sqlite.test.ts`, which starts this file with the variable set.
const provider = process.env["MONORM_CHILD_PROVIDER"] === "sqlite" ? "sqlite" : "postgresql";
const models = (await import(provider === "sqlite" ? "./child/models.sqlite.js" : "./child/models.js")) as typeof pgModels;
const url = provider === "sqlite" ? "sqlite://:memory:" : (process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test");

const MODELS = ["Person", "Customer", "Vip"] as const;
type Name = keyof typeof pgModels;
type Skip = { skip(why: string): void };

const cat = (lives: number): shop.Cat => ({ kind: "cat", lives });
const rex: shop.Dog = { kind: "dog", name: "Rex", nick: "r" };
const REX = { kind: "dog", dogName: "Rex", nickName: "r" };
const note = (title = "first") => create(NoteSchema, { title, priority: 3 });
const bytes = (text: string) => new TextEncoder().encode(text);

class CountedFiles extends Files {
  uploads = 0;
  override async upload(...args: Parameters<Files["upload"]>): Promise<Reference> {
    this.uploads += 1;
    return super.upload(...args);
  }
}

interface Shop { db: any; files: CountedFiles; qs(name: Name): any; model(name: Name): any }

async function open(t: Skip, registry?: Registry): Promise<any> {
  try {
    return await connect(url, { ...(registry ? { registry } : {}), default: false });
  } catch (error) {
    if (process.env["ORM_TEST_DATABASE_URL"] !== undefined) throw error;
    t.skip("no reachable database");
  }
}

async function withShop(t: Skip, run: (shop: Shop) => Promise<void>): Promise<void> {
  const db = await open(t);
  if (!db) return;
  const files = new CountedFiles(new Map([["reports", new Operator("memory")]]));
  models.configureFileStorage(files);
  const model = (name: Name) => models[name] as any;
  try {
    await db.dropTables();
    await db.createTables();
    await run({ db, files, model, qs: (name) => model(name).objects.using(db) });
  } finally {
    await db.dropTables();
    await db.close();
  }
}

/** The stored value, read without an adapter. */
async function raw(db: any, id = 1, column = "pet", table = "adapter_person"): Promise<any> {
  const value = (await db.fetch(`SELECT "${column}" AS v FROM ${table} WHERE id = ${id}`))[0].v;
  return typeof value === "string" ? JSON.parse(value) : value instanceof Uint8Array ? new Uint8Array(value) : value;
}

async function content(files: Files, reference: Reference): Promise<string> {
  const chunks: Uint8Array[] = [];
  for await (const chunk of files.open(reference)) chunks.push(chunk);
  return Buffer.concat(chunks).toString();
}

const BAD = { kind: "cat", lives: 0 };
const BAD_VALUES = [["pet", BAD, JsonError], ["pay", new Uint8Array([255, 255, 255]), ProtoError], ["doc", { junk: 1 }, TypeError]] as const;

for (const child of MODELS) {
  test(`a bad value is refused in every write path (${child}, ${provider})`, async (t) => {
    await withShop(t, async ({ db, qs: objects, model }) => {
      const Model = model(child), qs = objects(child);
      await qs.insert({ id: 1, name: "a", pet: cat(1) });
      for (const [field, value, type] of BAD_VALUES) {
        const row = { id: 2, name: "b", [field]: value };
        const writes: Record<string, () => unknown> = {
          "insert": () => qs.insert(row),
          "insert returning": () => qs.insert(row).returning(),
          "insertMany": () => qs.insertMany([{ id: 3, name: "c" }, row]),
          "update": () => qs.filter(Model.id.eq(1)).update({ [field]: value }),
          "updateMany": () => qs.updateMany([{ id: 1, [field]: value }]),
          "updateMany updateValues": () => qs.updateMany([{ id: 1, name: "z" }], { updateValues: { [field]: value } }),
          "conflict updateValues": () => qs.insert({ id: 1, name: "a" }).onConflict(Model.id, { update: true, updateValues: { [field]: value } }),
          "prepared insert": () => qs.insert({ id: 2, name: "b", [field]: param("v") }).prepare().run({ v: value }),
          "prepared insertMany": () => qs.insertMany(param("rows", { fields: [Model.id, Model.name, Model[field]] })).prepare().run({ rows: [row] }),
          // The engine refuses a prepared update of a composed model.
          ...(child === "Person" ? { "prepared update": () => qs.filter(Model.id.eq(1)).update({ [field]: param("v") }).prepare().run({ v: value }) } : {}),
        };
        for (const [path, write] of Object.entries(writes)) {
          await assert.rejects(async () => await write(), type, `${child}.${field}: ${path} took a bad value`);
        }
      }
      assert.equal(await qs.count(), 1);
      assert.deepEqual(await raw(db), cat(1));
    });
  });

  test(`a good value is stored as through the parent (${child}, ${provider})`, async (t) => {
    await withShop(t, async ({ db, qs: objects, model }) => {
      const Model = model(child), qs = objects(child), stored = (title?: string) => toBinary(NoteSchema, note(title));
      await qs.insert({ id: 1, name: "a", pet: rex, pay: note() });
      await qs.insertMany([{ id: 2, name: "b", pet: rex, pay: note() }, { id: 3, name: "c" }]);
      await qs.insert({ id: 4, name: "d", pet: param("pet"), pay: param("pay") }).prepare().run({ pet: rex, pay: note() });
      for (const id of [1, 2, 4]) {
        assert.deepEqual(await raw(db, id), REX);
        assert.deepEqual(await raw(db, id, "pay"), stored());
      }
      assert.deepEqual([await raw(db, 3), await raw(db, 3, "pay")], [null, null]);
      await qs.filter(Model.id.eq(1)).update({ pet: cat(2), pay: note("second") });
      await qs.filter(Model.id.eq(2)).update({ pet: cat(3) });
      assert.deepEqual([await raw(db, 1), await raw(db, 1, "pay"), await raw(db, 2)], [cat(2), stored("second"), cat(3)]);
      const row = await qs.get(Model.id.eq(1));
      await row.update({ pet: null });
      assert.equal(await raw(db, 1), null);
    });
  });

  test(`an upload stores the file (${child}, ${provider})`, async (t) => {
    await withShop(t, async ({ files, qs: objects, model }) => {
      const Model = model(child), qs = objects(child);
      const row = await qs.insert({ id: 1, name: "a", doc: new Upload(bytes("one")) });
      assert.ok(row.doc instanceof Reference);
      assert.equal(await content(files, row.doc), "one");
      await qs.insertMany([{ id: 2, name: "b", doc: new Upload(bytes("two")) }, { id: 3, name: "c" }]);
      await qs.filter(Model.id.eq(3)).update({ doc: new Upload(bytes("three")) });
      const docs = (await qs.orderBy(Model.id).all()).map((r: any) => r.doc);
      assert.deepEqual(await Promise.all(docs.map((doc: Reference) => content(files, doc))), ["one", "two", "three"]);
      assert.equal(files.uploads, 3);
      // The parent reads the same reference.
      assert.deepEqual((await objects("Person").orderBy(model("Person").id).all()).map((r: any) => r.doc), docs);
    });
  });
}

test(`a read through a child gives the decoded value (${provider})`, async (t) => {
  await withShop(t, async ({ qs, model }) => {
    const [Person, Customer, Vip, Visit] = [model("Person"), model("Customer"), model("Vip"), model("Visit")];
    await qs("Vip").insert({ id: 1, name: "a", pet: rex, pay: note(), doc: new Upload(bytes("one")), own: cat(1) });
    await qs("Visit").insert({ id: 1, customerId: 1 });
    const check = (row: any) => {
      assert.deepEqual({ ...row.pet }, rex);
      assert.deepEqual(row.pay, note());
      assert.ok(row.doc instanceof Reference);
    };
    for (const name of MODELS) check(await qs(name).get(model(name).id.eq(1)));
    const vip = await qs("Vip").load(Vip.base, Vip.base.person).get();
    for (const row of [vip, vip.base, vip.base.person]) check(row);
    assert.deepEqual([{ ...vip.own }, { ...vip.base.own }], [cat(1), cat(1)]);
    const visit = await qs("Visit").load(Visit.customer).get();
    check(visit.customer);
    assert.deepEqual({ ...visit.customer.own }, cat(1));
    const person = await qs("Person").load(Person.customer).get();
    check(person);
    check(person.customer);
    const customer = await qs("Customer").load(Customer.visits, Customer.vip).get();
    check(customer.vip);
    const updated = await qs("Vip").filter(Vip.id.eq(1)).update({ level: 2 }).returning();
    check(updated[0]);
  });
});

for (const child of ["Customer", "Vip"] as const) {
  test(`an own adapted field works beside the inherited ones (${child}, ${provider})`, async (t) => {
    await withShop(t, async ({ db, qs }) => {
      await qs(child).insert({ id: 1, name: "a", pet: cat(1), own: rex });
      assert.deepEqual(await raw(db), cat(1));
      assert.deepEqual(await raw(db, 1, "own", "adapter_customer"), REX);
      for (const values of [{ own: BAD }, { own: cat(2), pet: BAD }]) {
        await assert.rejects(async () => await qs(child).insert({ id: 2, name: "b", ...values }), JsonError);
      }
      await qs("Person").insert({ id: 3, name: "c", pet: cat(1) });
      await assert.rejects(async () => await qs("Customer").attach(3, { own: BAD }), JsonError);
      const row = await qs("Customer").attach(3, { own: cat(5) });
      assert.deepEqual([{ ...row.own }, { ...row.pet }], [cat(5), cat(1)]);
      assert.equal(await qs("Customer").count(), 2);
    });
  });
}

for (const child of MODELS) {
  // A row that an older release stored through the child with no adapter.
  test(`a wrong stored value gives the error of the adapter (${child}, ${provider})`, async (t) => {
    await withShop(t, async ({ db, qs: objects, model }) => {
      const Model = model(child), qs = objects(child);
      await qs.insertMany([{ id: 1, name: "a" }, { id: 2, name: "b", pet: cat(1) }]);
      const pay = provider === "sqlite" ? "x'ffffff'" : "'\\xffffff'::bytea";
      for (const [column, value, type] of [["pet", `'{"kind": "fish"}'`, JsonError], ["pay", pay, ProtoError], ["doc", `'{"junk": 1}'`, TypeError]] as const) {
        await db.execute(`UPDATE adapter_person SET ${column} = ${value} WHERE id = 1`);
        await assert.rejects(async () => {
          const row = await qs.get(Model.id.eq(1));
          return row[column];
        }, type);
        assert.deepEqual({ ...(await qs.get(Model.id.eq(2))).pet }, cat(1));
        await qs.filter(Model.id.eq(1)).update({ [column]: null });
      }
      await qs.filter(Model.id.eq(1)).update({ pet: cat(4), pay: note() });
      const fixed = await qs.get(Model.id.eq(1));
      assert.deepEqual([{ ...fixed.pet }, fixed.pay, fixed.doc], [cat(4), note(), null]);
    });
  });
}

const PLAIN = readFileSync(join(FIXTURES, "schema.prisma"), "utf8").replace(/^[^]*(?=model PlainParent \{)/, "").replace("Json?", "String?");
const PLAIN_GRAND_CHILD = `
model PlainGrandChild {
  z Int?
  @@composition.model(parent: "PlainChild", parentRef: "child", childRef: "grand")
  @@map("adapter_plain_grand")
}
`;

test("the registration order of an adapter does not matter", async () => {
  class Upper implements FieldAdapter {
    validate(value: unknown): unknown { return value === null ? null : (value as string).toLowerCase(); }
    async prepare(): Promise<never> { throw new Error("no pending value"); }
    decode(stored: unknown): unknown { return stored === null ? null : (stored as string).toUpperCase(); }
  }
  class Same extends Upper {
    override decode(stored: unknown): unknown { return stored; }
  }
  const registry = new Registry();
  const { PlainParent, PlainChild, PlainGrandChild } = loads(PLAIN + PLAIN_GRAND_CHILD, { registry, database: { provider: "sqlite" } }) as Record<string, any>;
  const db: any = await connect("sqlite://:memory:", { registry, default: false });
  try {
    await db.createTables();
    await PlainChild.objects.using(db).insert({ id: 1, pet: "Rex" });
    assert.equal((await PlainChild.objects.using(db).get()).pet, "Rex");
    // After the children exist, and after a write through one of them.
    registerFieldAdapter(PlainParent._meta, "pet", new Upper());
    for (const [id, Model] of [[2, PlainChild], [3, PlainGrandChild]] as const) {
      const made = await Model.objects.using(db).insert({ id, pet: "Rex" });
      assert.deepEqual([made.pet, (await Model.objects.using(db).get(Model.id.eq(id))).pet], ["REX", "REX"]);
      assert.equal((await db.fetch(`SELECT pet FROM adapter_plain WHERE id = ${id}`))[0].pet, "rex");
    }
    // An adapter of the child itself wins over the inherited one.
    registerFieldAdapter(PlainChild._meta, "pet", new Same());
    assert.equal((await PlainChild.objects.using(db).get(PlainChild.id.eq(2))).pet, "rex");
    assert.equal((await PlainGrandChild.objects.using(db).get(PlainGrandChild.id.eq(3))).pet, "REX");
  } finally {
    await db.close();
  }
});

// The write statements of a composed model with no adapted field.
const PLAIN_SQL = {
  sqlite: [
    'INSERT INTO "adapter_plain" ("id", "pet") VALUES (?, ?) RETURNING "id"',
    'INSERT INTO "adapter_plain_child" ("y", "id") VALUES (?, ?) RETURNING "id"',
    'UPDATE "adapter_plain" SET "pet" = ? WHERE "id" = ?',
  ],
  postgresql: [
    'INSERT INTO "adapter_plain" ("pet", "id") VALUES ($1, $2)',
    'INSERT INTO "adapter_plain_child" ("y", "id") VALUES ($1, $2)',
    'UPDATE "adapter_plain" SET "pet" = $1 WHERE "id" = $2',
  ],
};

test(`a child with no adapted field keeps its sql (${provider})`, async (t) => {
  await withShop(t, async ({ db, qs: objects, model }) => {
    const qs = objects("PlainChild"), Child = model("PlainChild"), seen: string[] = [];
    db.onQuery((event: { sql: string }) => seen.push(event.sql));
    await qs.insert({ id: 1, pet: { a: 1 }, y: 1 });
    await qs.filter(Child.id.eq(1)).update({ pet: { a: 2 } });
    assert.deepEqual((await qs.get(Child.id.eq(1))).pet, { a: 2 });
    assert.deepEqual(seen.filter((sql) => !sql.startsWith("SELECT")), PLAIN_SQL[provider]);
  });
});

test(`the admin saves the inherited field of a child (${provider})`, async (t) => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-child-admin-"));
  let db: any;
  try {
    writeFileSync(join(dir, "package.json"), "{}");
    writeFileSync(join(dir, "schema.prisma"), PLAIN.replace("String?", "Json?"));
    const registry = new Registry();
    const { PlainParent, PlainChild } = load(writeSettings(dir, ["admin"]), { database: { provider }, registry }) as unknown as Record<string, any>;
    install(PlainParent, new Map([["pet", { options: { type: "shop.Pet", module: shop, symbol: "Pet" }, nullable: true }]]));
    db = await open(t, registry);
    if (!db) return;
    await db.dropTables();
    await db.createTables();
    await PlainChild.objects.using(db).insert({ id: 1, pet: rex });
    const site = new Admin(registry);
    site.register(PlainChild, {} as never);
    const client = site.testClient(db, { user: { key: 1, is_superuser: true } });
    const path = "/admin/api/resources/main.PlainChild";
    const body = (await client.get(`${path}/1`)).json() as any;
    assert.deepEqual(body.values[body.fields.findIndex((field: { label: string }) => field.label === "pet")], REX);
    const saved = await client.patch(`${path}/1`, { json: { set: { pet: cat(3) }, loaded: { pet: REX } } });
    assert.equal(saved.status, 200, saved.text);
    assert.deepEqual(await raw(db, 1, "pet", "adapter_plain"), cat(3));
    assert.equal((await client.patch(`${path}/1`, { json: { set: { pet: BAD }, loaded: { pet: cat(3) } } })).status, 422);
    assert.equal((await client.post(path, { json: { set: { id: 2, pet: BAD } } })).status, 422);
    const created = await client.post(path, { json: { set: { id: 2, pet: REX } } });
    assert.equal(created.status, 201, created.text);
    assert.deepEqual([await raw(db, 1, "pet", "adapter_plain"), await raw(db, 2, "pet", "adapter_plain")], [cat(3), REX]);
  } finally {
    await db?.dropTables();
    await db?.close();
    rmSync(dir, { recursive: true, force: true });
  }
});

test("the generated child models are current", () => {
  const root = scratch("child-gen-");
  try {
    for (const [name, file] of [["postgresql", "models.ts"], ["sqlite", "models.sqlite.ts"]] as const) {
      const work = join(root, name);
      mkdirSync(work, { recursive: true });
      writeFileSync(join(work, "schema.prisma"), readFileSync(join(FIXTURES, "schema.prisma"), "utf8"));
      writeFileSync(join(work, "monorm.toml"), `[database]\nprovider = "${name}"\n\n${readFileSync(join(FIXTURES, "monorm.toml"), "utf8")}`);
      const run = spawnSync(process.execPath, [CLI, "--schema", "schema.prisma", "generate", "typescript", "-o", "out.ts", "--import", "../../../src/index.js"], { cwd: work, encoding: "utf8" });
      assert.equal(run.status, 0, run.stderr);
      assert.equal(readFileSync(join(work, "out.ts"), "utf8"), readFileSync(join(FIXTURES, file), "utf8"), `run \`monorm generate typescript\` for ${name} in test/json/child`);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
