// Admin home count cards: the `count` option, the exact SQLite number, the PostgreSQL estimate and the view permission.
import assert from "node:assert/strict";
import { test } from "node:test";

import { Admin } from "../src/admin.js";
import { connect, loads, Registry } from "../src/index.js";

const PG_URL = process.env["ORM_TEST_DATABASE_URL"] ?? "postgres://postgres:postgres@localhost/orm_test";

const SOURCE = `
model CtNote {
  id     Int     @id
  hidden Boolean @default(false)
  @@map("ct_notes")
}

model CtOrder {
  id Int @id
  @@map("ct_orders")
}

model CtBlank {
  id Int @id
  @@map("ct_blanks")
}
`;

const SU = { key: 1, is_superuser: true };
const PROVIDERS = ["sqlite", "postgres"] as const;

type Loose = any;
type Database = Awaited<ReturnType<typeof connect>>;
interface World {
  registry: Registry;
  db: Database;
  models: Record<string, Loose>;
  provider: (typeof PROVIDERS)[number];
}

async function world(provider: (typeof PROVIDERS)[number], run: (w: World) => Promise<void>): Promise<void> {
  const registry = new Registry();
  const models = loads(SOURCE, { database: { provider }, registry }) as Record<string, Loose>;
  // One connection: the pending statistics of the inserts flush before ANALYZE, so the PostgreSQL numbers are exact.
  const db = await connect(provider === "sqlite" ? "sqlite://:memory:" : PG_URL, { registry, default: false, maxConnections: 1 });
  try {
    await db.dropTables();
    await db.createTables();
    await models["CtNote"].objects.using(db).insertMany([{ id: 1 }, { id: 2 }, { id: 3, hidden: true }]);
    await models["CtOrder"].objects.using(db).insertMany([{ id: 1 }, { id: 2 }]);
    await run({ registry, db, models, provider });
  } finally {
    await db.dropTables();
    await db.close();
  }
}

function countsOf(w: World, count = true) {
  const site = new Admin(w.registry);
  const N = w.models["CtNote"];
  site.register(N, { count, queryset: N.objects.filter(N.hidden.eq(false)).prepare() });
  site.register(w.models["CtOrder"], { count });
  site.register(w.models["CtBlank"]);
  return site.testClient(w.db, { user: SU });
}

async function home(client: ReturnType<typeof countsOf>): Promise<Record<string, { count: number | null; estimate: boolean }>> {
  const reply = await client.get("/admin/api/resources?counts=1");
  assert.equal(reply.status, 200, JSON.stringify(reply.json()));
  return reply.json().counts;
}

for (const provider of PROVIDERS) {
  test(`a load that does not ask for the counts has none (${provider})`, () => world(provider, async (w) => {
    const client = countsOf(w);
    for (const uri of ["/admin/api/resources", "/admin/api/site", "/admin/api/resources?counts=0"]) {
      const reply = await client.get(uri);
      assert.equal(reply.status, 200, uri);
      assert.ok(!("counts" in reply.json()), uri);
    }
  }));

  test(`a resource with the count option has a card and one without has none (${provider})`, () => world(provider, async (w) => {
    assert.deepEqual(Object.keys(await home(countsOf(w))).sort(), ["CtNote", "CtOrder"], "CtBlank did not opt in");
    assert.deepEqual(await home(countsOf(w, false)), {});
  }));

  test(`sqlite counts the whole table exactly and postgres gives an estimate (${provider})`, () => world(provider, async (w) => {
    const counts = await home(countsOf(w));
    if (provider === "sqlite") {
      assert.deepEqual(counts["CtNote"], { count: 3, estimate: false }, "the queryset hides one note; the card ignores it");
      assert.deepEqual(counts["CtOrder"], { count: 2, estimate: false });
      return;
    }
    await w.db.execute("SELECT pg_stat_force_next_flush()");
    assert.deepEqual((await home(countsOf(w)))["CtNote"], { count: 3, estimate: true });
    await w.db.execute("ANALYZE ct_notes");
    await w.db.execute("ANALYZE ct_orders");
    await w.db.execute("SELECT pg_stat_force_next_flush()");
    const analyzed = await home(countsOf(w));
    assert.deepEqual(analyzed["CtNote"], { count: 3, estimate: true });
    assert.deepEqual(analyzed["CtOrder"], { count: 2, estimate: true });
  }));
}
