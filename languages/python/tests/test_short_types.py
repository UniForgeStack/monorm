"""The schema types `Date`, `Time` and `Uuid`: the values and the generated types of `DateTime @db.Date`, `DateTime @db.Time` and `String @db.Uuid`."""
import datetime as dt
import os
import uuid

import pytest
import monorm
from monorm import _native

SCHEMA = '''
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
'''
DAY, OPENS, REF = dt.date(2026, 3, 4), dt.time(7, 8, 9, 123456), uuid.UUID("7f1c5d0e-0f6a-4c3b-9d64-1f0c6a1b2c3d")


@pytest.mark.parametrize("kind", ["postgres", "sqlite"])
async def test_the_short_types_round_trip(kind):
    registry = monorm.Registry()
    classes = monorm.loads(SCHEMA, registry=registry, database={"provider": "sqlite" if kind == "sqlite" else "postgresql"})
    Room, Item = classes["ShortRoom"], classes["ShortItem"]
    db = await monorm.connect("sqlite://:memory:" if kind == "sqlite" else os.environ["ORM_TEST_DATABASE_URL"], registry=registry, default=False)
    await db.drop_tables()
    await db.create_tables()
    try:
        rooms = Room.objects.using(db)
        slot = classes["Slot"](day=DAY, opens=OPENS)
        first, second = await rooms.insert_many([
            {"opens": OPENS, "zone": OPENS, "ref": REF, "slot": slot},
            {"opens": dt.time(0), "born": DAY, "seen": DAY, "slot": classes["Slot"](day=DAY, opens=None)},
        ]).returning()
        first, second = await rooms.get(Room.id == first.id), await rooms.get(Room.id == second.id)
        assert isinstance(first.id, uuid.UUID) and first.id.version == 7
        assert (first.born, first.opens, first.zone, first.ref) == (dt.date(2020, 1, 2), OPENS, OPENS, REF)
        assert type(first.seen) is dt.date
        assert (first.slot.day, first.slot.opens) == (DAY, OPENS)
        assert (second.born, second.seen, second.opens, second.zone, second.ref) == (DAY, DAY, dt.time(0), None, None)
        for condition in (Room.born < DAY, Room.opens == OPENS, Room.zone == OPENS, Room.ref == REF):
            assert [r.id for r in await rooms.filter(condition)] == [first.id]
        with pytest.raises(monorm.IntegrityError):
            await rooms.filter(Room.id == second.id).update(opens=dt.time(21))
        await Item.objects.using(db).insert(id=1, room_id=first.id)
        assert (await Item.objects.using(db).load(Item.room).get(Item.id == 1)).room.ref == REF
    finally:
        await db.drop_tables()
        await db.close()


def test_the_short_types_generate_the_models_of_the_old_forms(tmp_path):
    fields = [(" day Date", " day DateTime @db.Date"), (" days Date[]", " days DateTime[] @db.Date"), (" at Time?", " at DateTime? @db.Time"), (" ref Uuid", " ref String @db.Uuid")]
    made = []
    for form in (0, 1):
        # the generated module holds the path of its schema
        schema = tmp_path / "schema.prisma"
        schema.write_text("model A {\n id Int @id\n" + "\n".join(f[form] for f in fields) + "\n}\n")
        made.append(_native.generate_python(str(schema)))
    assert made[0] == made[1]
    assert "ColumnRef[date]" in made[0][1]
