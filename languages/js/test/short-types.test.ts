/** The schema types `Date`, `Time` and `Uuid`: the values and the generated types of `DateTime @db.Date`, `DateTime @db.Time` and `String @db.Uuid`. */
import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import { IntegrityError, Registry, connect, loads } from "../src/index.js";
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
