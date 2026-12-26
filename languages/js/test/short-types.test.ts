/** The schema types `Date`, `Time` and `Uuid`: the values and the generated types of `DateTime @db.Date`, `DateTime @db.Time` and `String @db.Uuid`. */
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { IntegrityError, Registry, connect, func, loads } from "../src/index.js";
import { native } from "../src/native.js";
import { DATABASE_URL } from "./helpers.js";

const SCHEMA = `
type Slot {
  day Date
  opens Time?
}
model ShortRoom {
  id Uuid @id @client_default(uuid7())
  born Date @default("2020-01-02")
  seen Date @client_default(now())
  opens Time @check(opens < "20:00:00")
  zone Time? @db.Timetz
  ref Uuid?
  slot Slot @storage(json)
  items ShortItem[]
  @@map("short_rooms")
}
model ShortItem {
  id Int @id
  room_id Uuid
  room ShortRoom @relation(fields: [room_id], references: [id])
  @@map("short_items")
}
`;
const DAY = new Date("2026-03-04T00:00:00Z");
const OPENS = new Date("1970-01-01T07:08:09.123Z");
const REF = "7f1c5d0e-0f6a-4c3b-9d64-1f0c6a1b2c3d";
const iso = (...dates: Date[]) => dates.map((d) => d.toISOString());

for (const kind of ["postgres", "sqlite"]) {
  test(`the short types round trip (${kind})`, async () => {
    const registry = new Registry();
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const classes = loads(SCHEMA, { registry, database: { provider: kind === "sqlite" ? "sqlite" : "postgresql" } }) as any;
    const { ShortRoom: Room, ShortItem: Item } = classes;
    const { Slot } = classes.$types;
    const db = await connect(kind === "sqlite" ? "sqlite://:memory:" : DATABASE_URL, { registry, default: false });
    await db.dropTables();
    await db.createTables();
    try {
      const rooms = Room.objects.using(db);
      const made = await rooms.insertMany([
        { opens: OPENS, zone: OPENS, ref: REF, slot: new Slot({ day: DAY, opens: OPENS }) },
        { opens: new Date(0), born: DAY, seen: DAY, slot: new Slot({ day: DAY, opens: null }) },
      ]).returning();
      const first = await rooms.get(Room.id.eq(made[0].id));
      const second = await rooms.get(Room.id.eq(made[1].id));
      assert.match(first.id, /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-/);
      assert.deepEqual(iso(first.born, first.opens, first.zone), ["2020-01-02T00:00:00.000Z", ...iso(OPENS, OPENS)]);
      assert.equal(first.ref, REF);
      assert.match(first.seen.toISOString(), /T00:00:00\.000Z$/);
      assert.deepEqual(iso(first.slot.day, first.slot.opens), iso(DAY, OPENS));
      assert.deepEqual(iso(second.born, second.seen, second.opens), iso(DAY, DAY, new Date(0)));
      assert.deepEqual([second.zone, second.ref], [null, null]);
      for (const condition of [Room.born.lt(DAY), Room.opens.eq(OPENS), Room.zone.eq(OPENS), Room.ref.eq(REF)]) {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        assert.deepEqual((await rooms.filter(condition).all()).map((r: any) => r.id), [first.id]);
      }
      await assert.rejects(rooms.filter(Room.id.eq(second.id)).update({ opens: new Date("1970-01-01T21:00:00Z") }), IntegrityError);
      await Item.objects.using(db).insert({ id: 1, roomId: first.id });
      assert.equal((await Item.objects.using(db).load(Item.room).get(Item.id.eq(1))).room.ref, REF);
    } finally {
      await db.dropTables();
      await db.close();
    }
  });
}

test("the short types generate the models of the old forms", () => {
  const dir = mkdtempSync(join(tmpdir(), "monorm-short-types-"));
  try {
    const fields = [[" day Date", " day DateTime @db.Date"], [" days Date[]", " days DateTime[] @db.Date"], [" at Time?", " at DateTime? @db.Time"], [" ref Uuid", " ref String @db.Uuid"]];
    const [short, old] = [0, 1].map((form) => {
      // the generated module holds the path of its schema
      const file = join(dir, "schema.prisma");
      writeFileSync(file, `model A {\n id Int @id\n${fields.map((f) => f[form]).join("\n")}\n}\n`);
      return native().generateTypescript(file, null, {});
    });
    assert.equal(short, old);
    assert.match(short!, /"type":\s*"date"/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

const NOW_SCHEMA = `
model ShortNow {
  id Int @id
  day Date @default(now())
  at Time @default(now())
  old_day DateTime @db.Date @default(now())
  old_at DateTime @db.Time @default(now())
  made DateTime @default(now())
  @@map("short_now")
}
`;

test("now as a SQLite default stores only the date or the time", async () => {
  const registry = new Registry();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const { ShortNow: Row } = loads(NOW_SCHEMA, { registry, database: { provider: "sqlite" } }) as any;
  const db = await connect("sqlite://:memory:", { registry, default: false });
  try {
    await db.createTables();
    const rows = Row.objects.using(db);
    // the engine writes the default when only some rows of a batch omit the value; plain SQL takes the default of the column
    const day = new Date("2020-01-02T00:00:00Z");
    const at = new Date("1970-01-01T03:04:05.006Z");
    const made = new Date("2020-01-02T03:04:05.006Z");
    await rows.insertMany([{ id: 1 }, { id: 3, day, at, oldDay: day, oldAt: at, made }]);
    await db.execute("INSERT INTO short_now (id) VALUES (2)");
    const stored = await db.fetch("SELECT day, at, old_day, old_at FROM short_now ORDER BY id");
    assert.equal(stored.length, 3);
    for (const row of stored) {
      for (const [day, at] of [[row.day, row.at], [row.old_day, row.old_at]]) {
        assert.match(String(day), /^\d{4}-\d\d-\d\d$/);
        assert.match(String(at), /^\d\d:\d\d:\d\d\.\d{3}000$/);
      }
    }
    for (const row of await rows.orderBy(Row.id).all()) {
      assert.match(row.day.toISOString(), /T00:00:00\.000Z$/);
      assert.match(row.at.toISOString(), /^1970-01-01T/);
      assert.equal(await rows.filter(Row.day.eq(row.day), Row.at.eq(row.at), Row.id.eq(row.id)).count(), 1);
      assert.ok(Math.abs(row.day.getTime() + row.at.getTime() - row.made.getTime()) < 5000);
    }
  } finally {
    await db.close();
  }
});

test("now in a SQLite write stores only the date or the time", async () => {
  const registry = new Registry();
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const { ShortNow: Row } = loads(NOW_SCHEMA, { registry, database: { provider: "sqlite" } }) as any;
  const db = await connect("sqlite://:memory:", { registry, default: false });
  const now = func.now;
  try {
    await db.createTables();
    const rows = Row.objects.using(db);
    const day = new Date("2020-01-02T00:00:00Z");
    const at = new Date("1970-01-01T03:04:05Z");
    await rows.insertMany([1, 2].map((id) => ({ id, day, at, oldDay: day, oldAt: at, made: day })));
    await rows.filter(Row.id.eq(1)).update({ day: now(), at: now(), oldDay: now(), oldAt: now(), made: now() });
    await rows.filter(Row.id.eq(2)).update({ day: func.coalesce(null as never, now()), at: func.coalesce(null as never, now()), oldDay: func.case([Row.id.eq(2), now()], { default: Row.day }), oldAt: now(), made: now() });
    for (const row of await db.fetch("SELECT day, at, old_day, old_at, made FROM short_now")) {
      for (const [day, at] of [[row.day, row.at], [row.old_day, row.old_at]]) {
        assert.match(String(day), /^\d{4}-\d\d-\d\d$/);
        assert.match(String(at), /^\d\d:\d\d:\d\d\.\d{3}000$/);
      }
      assert.match(String(row.made), /^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$/);
    }
    // a comparison keeps the full `now()`, as on PostgreSQL: the date of today is before it
    assert.equal(await rows.filter(Row.day.lt(now())).count(), 2);
  } finally {
    await db.close();
  }
});

test("an enum with the name of a postgres type is an error", () => {
  const schema = "enum Date {\n a\n}\nmodel ShortKind {\n id Int @id\n kind Date\n}\n";
  assert.throws(() => loads(schema, { registry: new Registry(), database: { provider: "postgresql" } }), /enum Date: PostgreSQL has its own type "date".*@@map.*@@storage\(text\)/);
  assert.ok("ShortKind" in loads(schema, { registry: new Registry(), database: { provider: "sqlite" } }));
});
