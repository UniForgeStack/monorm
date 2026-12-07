// Admin nested inlines: the page of an inline holds inlines, so a record shows a tree of rows. Build refusals, metadata, detail read, permissions and the nested write, on PostgreSQL and SQLite.
import { restoreWorkingDirectory, writeSettings } from "./project.js";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { test } from "node:test";

import { Admin, AdminConfigError, inline, type InlineDef, type ResourceConfig } from "../src/admin.js";
import type { InlineChanges } from "../src/admin-write.js";
import { ValidationError } from "../src/errors.js";
import { connect, load, Registry, type Database } from "../src/index.js";

restoreWorkingDirectory();

const PG_URL = process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test";
const PROVIDERS = ["sqlite", "postgres"] as const;

const SCHEMA = `
model NOffer {
  id    Int     @id @default(autoincrement())
  name  String  @db.VarChar(20)
  tiers NTier[]
  notes NNote[]
  @@map("n_offers")
}

model NTier {
  id       Int       @id @default(autoincrement())
  offer_id Int
  name     String    @db.VarChar(20)
  offer    NOffer    @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  rewards  NReward[]
  clauses  NClause[]
  notes    NNote[]
  @@map("n_tiers")
}

model NReward {
  id      Int    @id @default(autoincrement())
  tier_id Int
  label   String @db.VarChar(20)
  tier    NTier  @relation(fields: [tier_id], references: [id], onDelete: Restrict)
  @@map("n_rewards")
}

model NClause {
  id         Int          @id @default(autoincrement())
  tier_id    Int
  name       String       @db.VarChar(20)
  tier       NTier        @relation(fields: [tier_id], references: [id], onDelete: Restrict)
  conditions NCondition[]
  @@map("n_clauses")
}

model NCondition {
  id        Int       @id @default(autoincrement())
  clause_id Int
  text      String    @db.VarChar(20)
  clause    NClause   @relation(fields: [clause_id], references: [id], onDelete: Restrict)
  remarks   NRemark[]
  @@map("n_conditions")
}

model NRemark {
  id           Int        @id @default(autoincrement())
  condition_id Int
  text         String     @db.VarChar(20)
  condition    NCondition @relation(fields: [condition_id], references: [id], onDelete: Cascade)
  @@map("n_remarks")
}

model NNote {
  id       Int     @id @default(autoincrement())
  offer_id Int?
  tier_id  Int?
  body     String  @db.VarChar(20)
  offer    NOffer? @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  tier     NTier?  @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  @@map("n_notes")
}

model NCategory {
  id        Int         @id @default(autoincrement())
  parent_id Int?
  name      String      @db.VarChar(20)
  parent    NCategory?  @relation("tree", fields: [parent_id], references: [id])
  children  NCategory[] @relation("tree")
  @@map("n_categories")
}
`;

const SLOT_SCHEMA = `
model NHost {
  id    Int     @id @default(autoincrement())
  slots NSlot[]
  @@map("n_hosts")
}

model NSlot {
  id      Int    @id @default(autoincrement())
  host_id Int
  code    Int    @unique @generated(id * 2)
  host    NHost  @relation(fields: [host_id], references: [id])
  bays    NBay[]
  @@map("n_slots")
}

model NBay {
  id        Int   @id @default(autoincrement())
  slot_code Int
  slot      NSlot @relation(fields: [slot_code], references: [code])
  @@map("n_bays")
}
`;

const OFFER = "/admin/api/resources/main.NOffer";
const SU = { key: 1, is_superuser: true };

type Loose = any;
interface World {
  readonly registry: Registry;
  readonly db: Database;
  readonly models: Record<string, Loose>;
}

function project(provider: (typeof PROVIDERS)[number], schema: string): { dir: string; registry: Registry; models: Record<string, Loose> } {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-nested-inlines-"));
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(dir, "schema.prisma"), schema);
  const registry = new Registry();
  const models = load(writeSettings(dir, ["admin"]), { database: { provider: provider }, registry }) as unknown as Record<string, Loose>;
  return { dir, registry, models };
}

async function world(provider: (typeof PROVIDERS)[number], run: (w: World) => Promise<void>): Promise<void> {
  const { dir, registry, models } = project(provider, SCHEMA);
  let db: Database;
  try {
    db = await connect(provider === "sqlite" ? "sqlite://:memory:" : PG_URL, { registry, default: false });
  } catch (error) {
    rmSync(dir, { recursive: true, force: true });
    if (process.env["ORM_TEST_DATABASE_URL"] !== undefined) throw error;
    return;
  }
  try {
    await db.dropTables();
    await db.createTables();
    await models["NOffer"].objects.using(db).insertMany([{ name: "Spring" }, { name: "Other" }]);
    await models["NTier"].objects.using(db).insertMany([{ offerId: 1, name: "Bronze" }, { offerId: 1, name: "Silver" }, { offerId: 2, name: "Gold" }]);
    await models["NReward"].objects.using(db).insertMany([
      { tierId: 1, label: "r1" },
      { tierId: 1, label: "r2" },
      { tierId: 1, label: "r3" },
      { tierId: 2, label: "r4" },
      { tierId: 3, label: "r5" },
    ]);
    await models["NClause"].objects.using(db).insertMany([{ tierId: 1, name: "c1" }, { tierId: 2, name: "c2" }]);
    await models["NCondition"].objects.using(db).insertMany([{ clauseId: 1, text: "x1" }, { clauseId: 1, text: "x2" }, { clauseId: 2, text: "x3" }]);
    await models["NNote"].objects.using(db).insertMany([{ offerId: 1, body: "on-offer" }, { tierId: 1, body: "t1a" }, { tierId: 1, body: "t1b" }, { tierId: 2, body: "t2a" }]);
    await run({ registry, db, models });
  } finally {
    await db.dropTables();
    await db.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

/** Offer > tiers > (rewards, clauses > conditions); every model has a page without a key. */
function treeSite(w: World): Admin {
  const site = new Admin(w.registry);
  const clauses = inline(w.models["NClause"], { style: "stacked", page: { inlines: [inline(w.models["NCondition"])] } });
  const tiers = inline(w.models["NTier"], { style: "stacked", page: { inlines: [inline(w.models["NReward"]), clauses] } });
  site.register(w.models["NOffer"], { inlines: [tiers] });
  for (const name of ["NTier", "NReward", "NClause", "NCondition", "NRemark", "NCategory", "NNote"]) site.register(w.models[name]);
  return site;
}

function offerWith(w: World, tier: InlineDef): Admin {
  const site = new Admin(w.registry);
  site.register(w.models["NOffer"], { inlines: [tier] });
  for (const name of ["NTier", "NReward", "NClause", "NCondition", "NRemark", "NNote"]) site.register(w.models[name]);
  return site;
}

const keys = (node: Loose): string[] => node.rows.map((r: Loose) => r.key);
const refused = (site: Admin, pattern: RegExp) => assert.throws(() => site.check(), (e) => e instanceof AdminConfigError && pattern.test(e.message));

const REWARDS = [[1, 1, "r1"], [2, 1, "r2"], [3, 1, "r3"], [4, 2, "r4"], [5, 3, "r5"]];
const NODE = "main.NOffer.tiers";

const table = async (w: World, name: string, ...cols: string[]): Promise<unknown[][]> => {
  const model = w.models[name];
  return (await model.objects.using(w.db).orderBy(model.id)).map((r: Loose) => cols.map((c) => r[c]));
};
const rewards = (w: World) => table(w, "NReward", "id", "tierId", "label");
const audit = async (w: World): Promise<string[]> => {
  const entry = w.models["AdminLogEntry"];
  return (await entry.objects.using(w.db).orderBy(entry.id)).map((r: Loose) => `${r.action} ${r.recordKey} ${r.changes?.inline ?? "-"}`);
};
/** An unchanged page row: the save only carries the inlines. */
const offer = (inlines: Loose) => ({ set: { name: "Spring" }, loaded: { name: "Spring" }, inlines });
const capped = (w: World, max: number): Admin => {
  const tier = inline(w.models["NTier"], { max: 10, style: "stacked", page: { inlines: [inline(w.models["NReward"], { max })] } });
  return offerWith(w, tier);
};
const create = (set: Loose, inlines?: Loose) => (inlines === undefined ? { set } : { set, inlines });

/** Offer with a service, over the tree of `treeSite`: the admin applies no row, the service does. */
function serviceSite(w: World, update: NonNullable<ResourceConfig["update"]>): Admin {
  const site = new Admin(w.registry);
  const clauses = inline(w.models["NClause"], { style: "stacked", page: { inlines: [inline(w.models["NCondition"])] } });
  const tiers = inline(w.models["NTier"], { style: "stacked", page: { inlines: [inline(w.models["NReward"]), clauses] } });
  site.register(w.models["NOffer"], { update, inlines: [tiers] });
  for (const name of ["NTier", "NReward", "NClause", "NCondition", "NRemark", "NCategory", "NNote"]) site.register(w.models[name]);
  return site;
}

const treeBody = () => {
  const gold = { set: { name: "Gold" }, inlines: { rewards: { create: [{ set: { label: "a" } }] }, clauses: { create: [{ set: { name: "k" }, inlines: { conditions: { create: [{ set: { text: "t" } }] } } }] } } };
  const stored = { key: "1", inlines: { clauses: { update: [{ key: "1", inlines: { conditions: { update: [{ key: "2", set: { text: "new" }, loaded: { text: "x2" } }] } } }] } } };
  return offer({ tiers: { create: [gold], update: [stored], delete: ["2"] } });
};

const WALKED = [
  ["create", "tiers[+0]"],
  ["create", "tiers[+0].clauses[+0]"],
  ["create", "tiers[+0].clauses[+0].conditions[+0]"],
  ["create", "tiers[+0].rewards[+0]"],
  ["delete", "tiers[2]"],
  ["delete", "tiers[2].clauses[2]"],
  ["delete", "tiers[2].clauses[2].conditions[3]"],
  ["delete", "tiers[2].rewards[4]"],
  ["update", "tiers[1]"],
  ["update", "tiers[1].clauses[1]"],
  ["update", "tiers[1].clauses[1].conditions[2]"],
];

const KINDS = ["create", "update", "delete"] as const;
/** Every row of the tree as `[kind, path]`, sorted. */
const walked = (inlines: Readonly<Record<string, InlineChanges>>): string[][] =>
  Object.values(inlines)
    .flatMap((spec) => KINDS.flatMap((kind) => spec[kind].flatMap((row) => [[kind, row.path], ...walked(row.inlines)])))
    .sort((a, b) => (a.join() < b.join() ? -1 : 1));
/** The pin values of every node below a created row. */
const pinsBelowCreated = (inlines: Readonly<Record<string, InlineChanges>>, created = false): unknown[] =>
  Object.values(inlines).flatMap((spec) => [
    ...(created ? spec.pin.map((p) => p.value) : []),
    ...KINDS.flatMap((kind) => spec[kind].flatMap((row) => pinsBelowCreated(row.inlines, created || kind === "create"))),
  ]);

const attribute = (field: string): string => field.replace(/_([a-z])/g, (_m, c: string) => c.toUpperCase());

/** What a service does with the tree: a node pins its rows to the parent row, and a created row hands its id to its children. */
async function writeRows(db: Database, inlines: Readonly<Record<string, InlineChanges>>, parent: Record<string, unknown>): Promise<void> {
  for (const spec of Object.values(inlines)) {
    const model = spec.model as Loose;
    const pin = Object.fromEntries(spec.pin.map((p) => [attribute(p.child), p.value === null ? parent[p.parent] : p.value]));
    for (const row of spec.delete) {
      await writeRows(db, row.inlines, row.key);
      await model.objects.using(db).filter(model.id.eq(row.key["id"])).delete();
    }
    for (const row of spec.update) {
      if (Object.keys(row.set).length > 0) await model.objects.using(db).filter(model.id.eq(row.key["id"])).update(row.set);
      await writeRows(db, row.inlines, row.key);
    }
    for (const row of spec.create) {
      const made = await model.objects.using(db).insert({ ...row.set, ...pin });
      await writeRows(db, row.inlines, { id: made.id });
    }
  }
}

const update: ResourceConfig["update"] = async (ctx, qs, changes) => {
  await ctx.database!.transaction(async () => {
    await qs.update(changes);
    await writeRows(ctx.database!, ctx.inlines, ctx.key!);
  });
};

for (const provider of PROVIDERS) {
  // -- the build --------------------------------------------------------------------------------------------------

  test(`a tree of three levels builds (${provider})`, () => world(provider, async (w) => {
    treeSite(w).check();
  }));

  test(`a tree deeper than three levels is refused (${provider})`, () => world(provider, async (w) => {
    const condition = inline(w.models["NCondition"], { style: "stacked", page: { inlines: [inline(w.models["NRemark"])] } });
    const clause = inline(w.models["NClause"], { style: "stacked", page: { inlines: [condition] } });
    const tier = inline(w.models["NTier"], { style: "stacked", page: { inlines: [clause] } });
    refused(offerWith(w, tier), /nests 4 levels; at most 3/);
  }));

  test(`a model twice on one path is refused (${provider})`, () => world(provider, async (w) => {
    const again = inline(w.models["NCategory"], { via: "children", style: "stacked", page: { inlines: [inline(w.models["NCategory"], { via: "children" })] } });
    const site = new Admin(w.registry);
    site.register(w.models["NCategory"], { inlines: [again] });
    refused(site, /NCategory is already on this path/);
  }));

  test(`an inline of the page may be a self-relation (${provider})`, () => world(provider, async (w) => {
    const site = new Admin(w.registry);
    site.register(w.models["NCategory"], { inlines: [inline(w.models["NCategory"], { via: "children" })] });
    site.check();
  }));

  test(`a nested inline whose writer has no service is refused when its page has one (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { page: { inlines: [inline(w.models["NReward"])] } });
    const site = new Admin(w.registry);
    site.register(w.models["NOffer"], { inlines: [tier] });
    site.register(w.models["NReward"], { create: async () => { throw new Error("not called"); } });
    refused(site, /inline main\.NTier > inline main\.NReward: the page of main\.NReward has a service or host behavior/);
  }));

  test(`the page of a node must show the field that its child inline needs (${provider})`, () => {
    // `NSlot.code` is a generated column, so the detail of the page has no field for it; `NBay` points at it.
    const { dir, registry, models } = project(provider, SLOT_SCHEMA);
    try {
      const site = new Admin(registry);
      site.register(models["NSlot"], { inlines: [inline(models["NBay"])] });
      refused(site, /shows no field code for inline/);
      const nested = new Admin(registry);
      nested.register(models["NHost"], { inlines: [inline(models["NSlot"], { page: { inlines: [inline(models["NBay"])] } })] });
      refused(nested, /inline main\.NSlot > inline main\.NBay: the page of main\.NSlot shows no field code for inline/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test(`a row save below the first level is refused (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { style: "stacked", page: { inlines: [inline(w.models["NReward"], { save: "row" })] } });
    refused(offerWith(w, tier), /save "row" is for an inline of the page/);
  }));

  test(`an inline with inlines is stacked (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { style: "table", page: { inlines: [inline(w.models["NReward"])] } });
    refused(offerWith(w, tier), /has nested inlines, so its style is "stacked"/);
  }));

  test(`the rows of one path stay in the tree budget (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { max: 100, style: "stacked", page: { inlines: [inline(w.models["NReward"], { max: 30 })] } });
    refused(offerWith(w, tier), /100 \u00d7 30 = 3000 rows; at most 2000/);
    const fits = inline(w.models["NTier"], { max: 100, style: "stacked", page: { inlines: [inline(w.models["NReward"], { max: 20 })] } });
    offerWith(w, fits).check();
  }));

  // -- the metadata and the detail read ---------------------------------------------------------------------------

  test(`an inline with inlines and no style is stacked and a leaf is a table (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { page: { inlines: [inline(w.models["NReward"])] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const meta = (await client.get("/admin/api/resources")).json().resources.find((r: Loose) => r.name === "main.NOffer");
    const [tiers] = meta.inlines;
    assert.deepEqual([tiers.style, tiers.inlines[0].style], ["stacked", "table"]);
  }));

  test(`the metadata carries the tree and the default max is 20 then 10 (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const meta = (await client.get("/admin/api/resources")).json().resources.find((r: Loose) => r.name === "main.NOffer");
    assert.equal(meta.inlines.length, 1);
    const tiers = meta.inlines[0];
    assert.deepEqual([tiers.name, tiers.depth, tiers.max], ["tiers", 1, 20]);
    assert.deepEqual(tiers.inlines.map((n: Loose) => [n.name, n.depth, n.max]), [["rewards", 2, 10], ["clauses", 2, 10]]);
    assert.deepEqual(tiers.inlines[1].inlines.map((n: Loose) => [n.name, n.depth]), [["conditions", 3]]);
    assert.deepEqual(tiers.inlines[0].inlines, []);
  }));

  test(`the detail carries the rows of each node under their parent row (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const r = await client.get(`${OFFER}/1`);
    assert.equal(r.status, 200, r.text);
    const tiers = r.json().inlines.tiers;
    assert.deepEqual(keys(tiers), ["1", "2"]);
    const [bronze, silver] = tiers.rows.map((row: Loose) => row.inlines);
    assert.deepEqual([keys(bronze.rewards), keys(silver.rewards)], [["1", "2", "3"], ["4"]]);
    assert.deepEqual(keys(bronze.clauses), ["1"]);
    assert.deepEqual(keys(bronze.clauses.rows[0].inlines.conditions), ["1", "2"]);
    assert.deepEqual(keys(silver.clauses.rows[0].inlines.conditions), ["3"]);
  }));

  test(`a nested node truncates at its own max (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { style: "stacked", page: { inlines: [inline(w.models["NReward"], { max: 2 })] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const tiers = (await client.get(`${OFFER}/1`)).json().inlines.tiers;
    assert.equal(tiers.truncated, false);
    const rewards = tiers.rows[0].inlines.rewards;
    assert.deepEqual([keys(rewards), rewards.truncated], [["1", "2"], true]);
    assert.equal(tiers.rows[1].inlines.rewards.truncated, false);
  }));

  test(`the page strategy hides a node whose page does not allow read (${provider})`, () => world(provider, async (w) => {
    // Under the page strategy a node follows the page for the read permission, so only `allow` of the node page can hide it.
    const reward = inline(w.models["NReward"], { page: { allow: ["create"] } });
    const tier = inline(w.models["NTier"], { page: { inlines: [reward, inline(w.models["NClause"])] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const below = (await client.get(`${OFFER}/1`)).json().inlines.tiers.rows[0].inlines;
    assert.deepEqual(["rewards" in below, below.clauses.rows.length], [false, 1]);
    const meta = (await client.get("/admin/api/resources")).json().resources.find((r: Loose) => r.name === "main.NOffer");
    assert.deepEqual(meta.inlines[0].inlines.map((n: Loose) => n.name), ["clauses"]);
  }));

  test(`a model is an inline of two parents in one tree (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { page: { inlines: [inline(w.models["NNote"])] } });
    const site = new Admin(w.registry);
    site.register(w.models["NOffer"], { inlines: [inline(w.models["NNote"]), tier] });
    for (const name of ["NTier", "NNote"]) site.register(w.models[name]);
    site.check();
    const body = (await site.testClient(w.db, { user: SU }).get(`${OFFER}/1`)).json().inlines;
    assert.deepEqual(keys(body.notes), ["1"]);
    const [bronze, silver] = body.tiers.rows.map((row: Loose) => row.inlines.notes);
    assert.deepEqual([keys(bronze), keys(silver)], [["2", "3"], ["4"]]);
  }));

  // -- the nested write -------------------------------------------------------------------------------------------

  test(`a new tier with rewards and a clause saves in one request with one audit row each (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const tier = create({ name: "Gold" }, {
      rewards: { create: [create({ label: "a" }), create({ label: "b" })] },
      clauses: { create: [create({ name: "k" }, { conditions: { create: [create({ text: "t" })] } })] },
    });
    const r = await client.patch(`${OFFER}/1`, { json: offer({ tiers: { create: [tier] } }) });
    assert.equal(r.status, 200, r.text);
    assert.deepEqual((await table(w, "NTier", "id", "offerId", "name")).slice(3), [[4, 1, "Gold"]]);
    assert.deepEqual((await rewards(w)).slice(5), [[6, 4, "a"], [7, 4, "b"]]);
    assert.deepEqual((await table(w, "NClause", "id", "tierId", "name")).slice(2), [[3, 4, "k"]]);
    assert.deepEqual((await table(w, "NCondition", "id", "clauseId", "text")).slice(3), [[4, 3, "t"]]);
    const log = await audit(w);
    for (const want of [`create 4 ${NODE}`, `create 6 ${NODE}.rewards`, `create 3 ${NODE}.clauses`, `create 4 ${NODE}.clauses.conditions`]) assert.ok(log.includes(want), `${want} in ${log}`);
    assert.equal(log.length, 5, String(log));
  }));

  test(`a new tier works on a new offer too (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const body = { set: { name: "Fresh" }, inlines: { tiers: { create: [create({ name: "T" }, { rewards: { create: [create({ label: "x" })] } })] } } };
    const r = await client.post(OFFER, { json: body });
    assert.equal(r.status, 201, r.text);
    assert.deepEqual((await rewards(w)).slice(5), [[6, 4, "x"]]);
    assert.deepEqual((await table(w, "NTier", "id", "offerId")).slice(3), [[4, 3]]);
  }));

  test(`a children-only entry writes no row and no audit row for the tier (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const update = { key: "2", set: { label: "R2" }, loaded: { label: "r2" } };
    const body = offer({ tiers: { update: [{ key: "1", inlines: { rewards: { create: [create({ label: "n" })], update: [update] } } }] } });
    const r = await client.patch(`${OFFER}/1`, { json: body });
    assert.equal(r.status, 200, r.text);
    assert.deepEqual(await rewards(w), [[1, 1, "r1"], [2, 1, "R2"], [3, 1, "r3"], [4, 2, "r4"], [5, 3, "r5"], [6, 1, "n"]]);
    assert.deepEqual(await audit(w), [`update 2 ${NODE}.rewards`, `create 6 ${NODE}.rewards`]);
  }));

  test(`a reward key under another tier is a 404 and writes nothing (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    // Reward 5 belongs to tier 3 of the other offer; reward 4 to tier 2 of this offer.
    for (const key of ["5", "4"]) {
      const entry = { key: "1", set: { name: "B2" }, loaded: { name: "Bronze" }, inlines: { rewards: { update: [{ key, set: { label: "forged" }, loaded: { label: "x" } }] } } };
      assert.equal((await client.patch(`${OFFER}/1`, { json: offer({ tiers: { update: [entry] } }) })).status, 404);
    }
    const other = offer({ tiers: { update: [{ key: "3", inlines: { rewards: { create: [create({ label: "n" })] } } }] } });
    assert.equal((await client.patch(`${OFFER}/1`, { json: other })).status, 404);
    assert.deepEqual(await rewards(w), REWARDS);
    assert.deepEqual((await table(w, "NTier", "name"))[0], ["Bronze"]);
    assert.deepEqual(await audit(w), []);
  }));

  test(`a stale value at level three is a 409 that names the path (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const condition = { key: "2", set: { text: "new" }, loaded: { text: "old" } };
    const clause = { key: "1", inlines: { conditions: { update: [condition] } } };
    const r = await client.patch(`${OFFER}/1`, { json: offer({ tiers: { update: [{ key: "1", inlines: { clauses: { update: [clause] } } }] } }) });
    assert.equal(r.status, 409, r.text);
    assert.deepEqual(r.json().conflicts["tiers[1].clauses[1].conditions[2].text"], { loaded: "old", current: "x2" });
    assert.deepEqual((await table(w, "NCondition", "text"))[1], ["x2"]);
    assert.deepEqual(await audit(w), []);
  }));

  test(`a problem at level two is a 422 with the path and writes nothing (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const tiers = { create: [create({ name: "ok" }, { rewards: { create: [create({ label: "fine" }), create({})] } }), create({})] };
    const r = await client.patch(`${OFFER}/1`, { json: offer({ tiers }) });
    assert.equal(r.status, 422, r.text);
    const body = r.json();
    assert.deepEqual(body.fields["tiers[+0].rewards[+1].label"], ["This field is required."]);
    assert.deepEqual(body.fields["tiers[+1].name"], ["This field is required."]);
    assert.equal("rows" in body, false);
    assert.equal((await table(w, "NTier", "id")).length, 3);
    assert.deepEqual(await rewards(w), REWARDS);
    assert.deepEqual(await audit(w), []);
  }));

  test(`the row cap counts the rows under each parent row and nets out deletes (${provider})`, () => world(provider, async (w) => {
    const client = capped(w, 3).testClient(w.db, { user: SU });
    // Tier 1 holds three rewards already: one more is over, one more with one delete is not. Tier 2 holds one.
    const over = offer({ tiers: { update: [{ key: "1", inlines: { rewards: { create: [create({ label: "n" })] } } }] } });
    const r = await client.patch(`${OFFER}/1`, { json: over });
    assert.equal(r.status, 422, r.text);
    assert.deepEqual(r.json().form, ["Rewards holds at most 3 rows."]);
    assert.deepEqual(r.json().rows["tiers[1]"], ["Rewards holds at most 3 rows."]);
    assert.deepEqual(await rewards(w), REWARDS);
    const net = offer({ tiers: { update: [
      { key: "1", inlines: { rewards: { create: [create({ label: "n" })], delete: ["3"] } } },
      { key: "2", inlines: { rewards: { create: [create({ label: "m" }), create({ label: "o" })] } } },
    ] } });
    const ok = await client.patch(`${OFFER}/1`, { json: net });
    assert.equal(ok.status, 200, ok.text);
    assert.deepEqual(await rewards(w), [[1, 1, "r1"], [2, 1, "r2"], [4, 2, "r4"], [5, 3, "r5"], [6, 1, "n"], [7, 2, "m"], [8, 2, "o"]]);
  }));

  test(`a change set over the request cap is a 400 (${provider})`, () => world(provider, async (w) => {
    const client = capped(w, 200).testClient(w.db, { user: SU });
    const many = Array.from({ length: 200 }, (_, i) => create({ label: `r${i}` }));
    const tiers = Array.from({ length: 10 }, (_, i) => create({ name: `t${i}` }, { rewards: { create: many } }));
    assert.equal((await client.patch(`${OFFER}/1`, { json: offer({ tiers: { create: tiers } }) })).status, 400);
    assert.equal((await table(w, "NTier", "id")).length, 3);
  }));

  test(`a key in another spelling is the same row and the path has the encoded key (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    // "01" and "1" are the key 1: an update and a delete of it in one change set is a row twice.
    const twice = offer({ tiers: { update: [{ key: "01", inlines: {} }], delete: ["1"] } });
    assert.equal((await client.patch(`${OFFER}/1`, { json: twice })).status, 400);
    assert.equal((await table(w, "NTier", "id")).length, 3);
    // A conflict names the row by its encoded key, not by the text that the client sent.
    const stale = offer({ tiers: { update: [{ key: "01", set: { name: "New" }, loaded: { name: "Old" } }] } });
    const r = await client.patch(`${OFFER}/1`, { json: stale });
    assert.equal(r.status, 409, r.text);
    assert.deepEqual(r.json().conflicts["tiers[1].name"], { loaded: "Old", current: "Bronze" });
    assert.deepEqual(await audit(w), []);
  }));

  test(`the structural refusals are 400 (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const r1 = { key: "1", set: { label: "x" }, loaded: { label: "r1" } };
    const cases: Record<string, Loose> = {
      "inlines under a delete entry": { tiers: { delete: [{ key: "2", inlines: { rewards: {} } }] } },
      "a name that is not a child": { tiers: { update: [{ key: "1", inlines: { nope: {} } }] } },
      "an update under a new row": { tiers: { create: [create({ name: "n" }, { rewards: { update: [r1] } })] } },
      "a delete under a new row": { tiers: { create: [create({ name: "n" }, { rewards: { delete: ["1"] } })] } },
      "a list over 200": { tiers: { create: Array.from({ length: 201 }, () => create({ name: "n" })) } },
      "a key twice": { tiers: { update: [{ key: "1", inlines: {} }, { key: "1", inlines: {} }] } },
      "an update with no set and no inlines": { tiers: { update: [{ key: "1" }] } },
    };
    for (const [what, inlines] of Object.entries(cases)) {
      const r = await client.patch(`${OFFER}/1`, { json: offer(inlines) });
      assert.equal(r.status, 400, `${what}: ${r.text}`);
    }
    assert.equal((await table(w, "NTier", "id")).length, 3);
    assert.deepEqual(await audit(w), []);
  }));

  test(`a row that cannot change closes its whole subtree even for a children-only entry (${provider})`, () => world(provider, async (w) => {
    const Tier = w.models["NTier"];
    const clauses = inline(w.models["NClause"], { style: "stacked", page: { inlines: [inline(w.models["NCondition"])] } });
    const tier = inline(Tier, { style: "stacked", page: { can: { change: Tier.name.ne("Bronze") }, inlines: [inline(w.models["NReward"]), clauses] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    // Tier 1 (Bronze) is locked: its rewards and clauses cannot change.
    const locked = [
      { tiers: { update: [{ key: "1", inlines: { rewards: { create: [create({ label: "n" })] } } }] } },
      { tiers: { update: [{ key: "1", inlines: { clauses: { update: [{ key: "1", inlines: { conditions: { create: [create({ text: "n" })] } } }] } } }] } },
    ];
    for (const inlines of locked) assert.equal((await client.patch(`${OFFER}/1`, { json: offer(inlines) })).status, 403);
    assert.deepEqual(await rewards(w), REWARDS);
    assert.deepEqual(await table(w, "NCondition", "id", "text"), [[1, "x1"], [2, "x2"], [3, "x3"]]);
    // A refusal leaves one denial row for each request and no write row.
    assert.deepEqual((await audit(w)).map((a) => a.split(" ")[0]), ["permission_denied", "permission_denied"]);
    const open = offer({ tiers: { update: [{ key: "2", inlines: { rewards: { create: [create({ label: "n" })] } } }] } });
    assert.equal((await client.patch(`${OFFER}/1`, { json: open })).status, 200);
  }));

  test(`deleting a tier deletes its rows bottom up with one audit row each (${provider})`, () => world(provider, async (w) => {
    // The foreign keys restrict: the tier goes only after its rewards, clauses and conditions.
    const client = treeSite(w).testClient(w.db, { user: SU });
    const r = await client.patch(`${OFFER}/1`, { json: offer({ tiers: { delete: ["1"] } }) });
    assert.equal(r.status, 200, r.text);
    assert.deepEqual(await table(w, "NTier", "id"), [[2], [3]]);
    assert.deepEqual(await rewards(w), [[4, 2, "r4"], [5, 3, "r5"]]);
    assert.deepEqual(await table(w, "NClause", "id"), [[2]]);
    assert.deepEqual(await table(w, "NCondition", "id"), [[3]]);
    assert.deepEqual(await audit(w), [
      `delete 1 ${NODE}.rewards`, `delete 2 ${NODE}.rewards`, `delete 3 ${NODE}.rewards`,
      `delete 1 ${NODE}.clauses.conditions`, `delete 2 ${NODE}.clauses.conditions`, `delete 1 ${NODE}.clauses`, `delete 1 ${NODE}`,
    ]);
  }));

  test(`a subtree delete is refused when a node below does not allow delete (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { style: "stacked", page: { inlines: [inline(w.models["NReward"], { delete: false })] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const r = await client.patch(`${OFFER}/1`, { json: offer({ tiers: { delete: ["1"] } }) });
    assert.equal(r.status, 403, r.text);
    assert.equal((await table(w, "NTier", "id")).length, 3);
    assert.deepEqual(await rewards(w), REWARDS);
    assert.deepEqual(await audit(w), []);
  }));

  test(`a subtree over the node max is a 422 at the row (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { style: "stacked", page: { inlines: [inline(w.models["NReward"], { max: 2 })] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const r = await client.patch(`${OFFER}/1`, { json: offer({ tiers: { delete: ["1"] } }) });
    assert.equal(r.status, 422, r.text);
    assert.deepEqual(r.json().rows["tiers[1]"], ["holds more than 2 Rewards: delete them on their page first"]);
    assert.equal((await table(w, "NTier", "id")).length, 3);
  }));

  test(`a row inline takes with_parent children in its own save (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { save: "row", style: "stacked", page: { inlines: [inline(w.models["NReward"])] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const made = create({ name: "Row" }, { rewards: { create: [create({ label: "a" }), create({ label: "b" })] } });
    const r = await client.post(`${OFFER}/1/inlines/tiers`, { json: made });
    assert.equal(r.status, 201, r.text);
    assert.deepEqual((await rewards(w)).slice(5), [[6, 4, "a"], [7, 4, "b"]]);
    const update = { set: { name: "Row2" }, loaded: { name: "Row" }, inlines: { rewards: { update: [{ key: "6", set: { label: "A" }, loaded: { label: "a" } }], delete: ["7"] } } };
    const ok = await client.patch(`${OFFER}/1/inlines/tiers/4`, { json: update });
    assert.equal(ok.status, 200, ok.text);
    assert.deepEqual((await rewards(w)).slice(5), [[6, 4, "A"]]);
    const log = await audit(w);
    assert.ok(log.includes(`update 6 ${NODE}.rewards`) && log.includes(`delete 7 ${NODE}.rewards`), String(log));
    // A reward of another tier is not reachable through this one.
    const forged = { set: { name: "Row3" }, loaded: { name: "Row2" }, inlines: { rewards: { update: [{ key: "5", set: { label: "x" }, loaded: { label: "r5" } }] } } };
    assert.equal((await client.patch(`${OFFER}/1/inlines/tiers/4`, { json: forged })).status, 404);
  }));

  test(`a node that cannot update or create closes the ops of its subtree and the server agrees (${provider})`, () => world(provider, async (w) => {
    const tier = inline(w.models["NTier"], { style: "stacked", page: { allow: ["read", "delete"], inlines: [inline(w.models["NReward"])] } });
    const client = offerWith(w, tier).testClient(w.db, { user: SU });
    const meta = (await client.get("/admin/api/resources")).json().resources.find((r: Loose) => r.name === "main.NOffer");
    const node = meta.inlines[0];
    assert.deepEqual([node.ops, node.inlines[0].ops], [["delete"], []]);
    const body = offer({ tiers: { update: [{ key: "1", inlines: { rewards: { create: [create({ label: "n" })] } } }] } });
    assert.equal((await client.patch(`${OFFER}/1`, { json: body })).status, 403);
    assert.deepEqual(await rewards(w), REWARDS);
  }));

  // -- the bridge: a page with a service gets the nested change set -------------------------------------------------

  test(`a page service gets the nested change set with paths and null pins and writes the tree (${provider})`, () => world(provider, async (w) => {
    const seen: Record<string, Readonly<Record<string, InlineChanges>>> = {};
    const client = serviceSite(w, async (ctx) => {
      seen["inlines"] = ctx.inlines;
      await ctx.database!.transaction(async () => {
        await writeRows(ctx.database!, ctx.inlines, { id: ctx.key!["id"] });
      });
    }).testClient(w.db, { user: SU });
    const r = await client.patch(`${OFFER}/1`, { json: treeBody() });
    assert.equal(r.status, 200, r.text);
    const inlines = seen["inlines"]!;
    assert.deepEqual(walked(inlines), WALKED);
    assert.deepEqual(pinsBelowCreated(inlines), [null, null, null]);
    assert.deepEqual(inlines["tiers"]!.pin, [{ child: "offer_id", parent: "id", value: 1 }]);
    const level3 = inlines["tiers"]!.update[0]!.inlines["clauses"]!.update[0]!.inlines["conditions"]!.update[0]!;
    assert.deepEqual([level3.key, level3.set, level3.before["text"]], [{ id: 2 }, { text: "new" }, "x2"]);
    assert.deepEqual(await table(w, "NTier", "id", "offerId", "name"), [[1, 1, "Bronze"], [3, 2, "Gold"], [4, 1, "Gold"]]);
    assert.deepEqual(await rewards(w), [[1, 1, "r1"], [2, 1, "r2"], [3, 1, "r3"], [5, 3, "r5"], [6, 4, "a"]]);
    assert.deepEqual(await table(w, "NCondition", "id", "clauseId", "text"), [[1, 1, "x1"], [2, 1, "new"], [4, 3, "t"]]);
    const entry = w.models["AdminLogEntry"];
    const rows = await entry.objects.using(w.db).orderBy(entry.id);
    assert.deepEqual(rows.map((e: Loose) => e.action), ["update"]);
    assert.ok("tiers" in rows[0].changes.inlines, JSON.stringify(rows[0].changes));
  }));

  test(`the service of the docs updates the record and writes the tree (${provider})`, () => world(provider, async (w) => {
    const body = { ...treeBody(), set: { name: "Summer" }, loaded: { name: "Spring" } };
    const r = await serviceSite(w, update).testClient(w.db, { user: SU }).patch(`${OFFER}/1`, { json: body });
    assert.equal(r.status, 200, r.text);
    assert.deepEqual((await table(w, "NOffer", "id", "name"))[0], [1, "Summer"]);
    assert.deepEqual(await table(w, "NTier", "id", "offerId", "name"), [[1, 1, "Bronze"], [3, 2, "Gold"], [4, 1, "Gold"]]);
    assert.deepEqual(await rewards(w), [[1, 1, "r1"], [2, 1, "r2"], [3, 1, "r3"], [5, 3, "r5"], [6, 4, "a"]]);
  }));

  test(`the page service of a row inline gets the nested change set (${provider})`, () => world(provider, async (w) => {
    const seen: Record<string, unknown> = {};
    const site = new Admin(w.registry);
    const tier = inline(w.models["NTier"], { save: "row", style: "stacked", page: { inlines: [inline(w.models["NReward"])] } });
    site.register(w.models["NOffer"], { inlines: [tier] });
    site.register(w.models["NTier"], {
      update: async (ctx) => {
        seen["walked"] = walked(ctx.inlines);
        seen["pins"] = ctx.inlines["rewards"]?.pin.map((p) => p.value);
      },
    });
    for (const name of ["NReward", "NClause", "NCondition", "NRemark", "NCategory", "NNote"]) site.register(w.models[name]);
    const body = { set: { name: "B2" }, loaded: { name: "Bronze" }, inlines: { rewards: { create: [create({ label: "n" })], delete: ["1"] } } };
    const r = await site.testClient(w.db, { user: SU }).patch(`${OFFER}/1/inlines/tiers/1`, { json: body });
    assert.equal(r.status, 200, r.text);
    assert.deepEqual(seen["walked"], [["create", "rewards[+0]"], ["delete", "rewards[1]"]]);
    assert.deepEqual(seen["pins"], [1]);
    assert.deepEqual(await rewards(w), REWARDS);
  }));

  test(`a service validation error at a level three path shows at that key (${provider})`, () => world(provider, async (w) => {
    const level3 = "tiers[1].clauses[1].conditions[2].text";
    const created = "tiers[+0].rewards[+0].label";
    const client = serviceSite(w, async () => {
      throw new ValidationError({ [level3]: "Too old.", [created]: ["Taken."], "tiers[+7].name": "Nobody.", "tiers[1": "Broken." });
    }).testClient(w.db, { user: SU });
    const r = await client.patch(`${OFFER}/1`, { json: treeBody() });
    assert.equal(r.status, 422, r.text);
    const body = r.json();
    assert.deepEqual(body.fields, { [level3]: ["Too old."], [created]: ["Taken."] });
    assert.deepEqual([...body.form].sort(), ["tiers[+7].name: Nobody.", "tiers[1: Broken."]);
    assert.deepEqual(await rewards(w), REWARDS);
  }));

  test(`a service validation error that names a whole row shows at the row (${provider})`, () => world(provider, async (w) => {
    const client = serviceSite(w, async () => {
      throw new ValidationError({ "tiers[1].clauses[1]": "Closed." });
    }).testClient(w.db, { user: SU });
    const body = offer({ tiers: { update: [{ key: "1", inlines: { clauses: { update: [{ key: "1", set: { name: "c9" }, loaded: { name: "c1" } }] } } }] } });
    const r = await client.patch(`${OFFER}/1`, { json: body });
    assert.equal(r.status, 422, r.text);
    assert.deepEqual(r.json().rows, { "tiers[1].clauses[1]": ["Closed."] });
    assert.ok(r.json().form.some((m: string) => m.includes("Closed.")));
  }));
}

test("the docs example is the walker that the tests run", () => {
  const source = readFileSync(fileURLToPath(new URL("../../test/admin-nested-inlines.test.ts", import.meta.url)), "utf8");
  const start = source.indexOf("const attribute = ");
  const end = source.indexOf("\n};\n", source.indexOf("const update: ResourceConfig")) + 4;
  const docs = readFileSync(fileURLToPath(new URL("../../../../docs/apps/admin.md", import.meta.url)), "utf8");
  assert.ok(start > 0 && docs.includes(source.slice(start, end).trimEnd()));
});
