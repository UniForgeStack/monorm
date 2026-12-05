// Admin nested inlines: the page of an inline holds inlines, so a record shows a tree of rows. Build refusals, metadata, detail read and permissions, on PostgreSQL and SQLite.
import { writeSettings } from "./project.js";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { Admin, AdminConfigError, inline, type InlineDef } from "../src/admin.js";
import { connect, load, Registry, type Database } from "../src/index.js";

const PG_URL = process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test";
const PROVIDERS = ["sqlite", "postgres"] as const;

const SCHEMA = `
model NOffer {
  id    Int     @id @default(autoincrement())
  name  String  @db.VarChar(20)
  tiers NTier[]
  @@map("n_offers")
}

model NTier {
  id       Int       @id @default(autoincrement())
  offer_id Int
  name     String    @db.VarChar(20)
  offer    NOffer    @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  rewards  NReward[]
  clauses  NClause[]
  @@map("n_tiers")
}

model NReward {
  id      Int    @id @default(autoincrement())
  tier_id Int
  label   String @db.VarChar(20)
  tier    NTier  @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  @@map("n_rewards")
}

model NClause {
  id         Int          @id @default(autoincrement())
  tier_id    Int
  name       String       @db.VarChar(20)
  tier       NTier        @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  conditions NCondition[]
  @@map("n_clauses")
}

model NCondition {
  id        Int       @id @default(autoincrement())
  clause_id Int
  text      String    @db.VarChar(20)
  clause    NClause   @relation(fields: [clause_id], references: [id], onDelete: Cascade)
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

model NCategory {
  id        Int         @id @default(autoincrement())
  parent_id Int?
  name      String      @db.VarChar(20)
  parent    NCategory?  @relation("tree", fields: [parent_id], references: [id])
  children  NCategory[] @relation("tree")
  @@map("n_categories")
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

async function world(provider: (typeof PROVIDERS)[number], run: (w: World) => Promise<void>): Promise<void> {
  const dir = mkdtempSync(join(tmpdir(), "monorm-admin-nested-inlines-"));
  writeFileSync(join(dir, "package.json"), "{}");
  writeFileSync(join(dir, "schema.prisma"), SCHEMA);
  const registry = new Registry();
  const models = load(writeSettings(dir, ["admin"]), { database: { provider: provider }, registry }) as unknown as Record<string, Loose>;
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
  for (const name of ["NTier", "NReward", "NClause", "NCondition", "NRemark", "NCategory"]) site.register(w.models[name]);
  return site;
}

function offerWith(w: World, tier: InlineDef): Admin {
  const site = new Admin(w.registry);
  site.register(w.models["NOffer"], { inlines: [tier] });
  for (const name of ["NTier", "NReward", "NClause", "NCondition", "NRemark"]) site.register(w.models[name]);
  return site;
}

const keys = (node: Loose): string[] => node.rows.map((r: Loose) => r.key);
const refused = (site: Admin, pattern: RegExp) => assert.throws(() => site.check(), (e) => e instanceof AdminConfigError && pattern.test(e.message));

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

  test(`a nested change set is refused until it saves (${provider})`, () => world(provider, async (w) => {
    const client = treeSite(w).testClient(w.db, { user: SU });
    const body = {
      set: { name: "x" },
      loaded: { name: "Spring" },
      inlines: { tiers: { update: [{ key: "1", set: { name: "B" }, inlines: { rewards: { create: [{ set: { label: "n" } }] } } }] } },
    };
    assert.equal((await client.patch(`${OFFER}/1`, { json: body })).status, 400);
  }));
}
