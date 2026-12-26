"""The schema types `Date`, `Time` and `Uuid`: the values and the generated types of `DateTime @db.Date`, `DateTime @db.Time` and `String @db.Uuid`."""
import datetime as dt
import os
import re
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


NOW_SCHEMA = '''
model ShortNow {
  id Int @id
  day Date @default(now())
  at Time @default(now())
  old_day DateTime @db.Date @default(now())
  old_at DateTime @db.Time @default(now())
  made DateTime @default(now())
  @@map("short_now")
}
'''


async def test_now_as_a_sqlite_default_stores_only_the_date_or_the_time():
    registry = monorm.Registry()
    Row = monorm.loads(NOW_SCHEMA, registry=registry, database={"provider": "sqlite"})["ShortNow"]
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    try:
        await db.create_tables()
        rows = Row.objects.using(db)
        # the engine writes the default when only some rows of a batch omit the value; plain SQL takes the default of the column
        made = dt.datetime(2020, 1, 2, 3, 4, 5, 6000, tzinfo=dt.timezone.utc)
        day, at = made.date(), made.time()
        await rows.insert_many([{"id": 1}, {"id": 3, "day": day, "at": at, "old_day": day, "old_at": at, "made": made}])
        await db.execute("INSERT INTO short_now (id) VALUES (2)")
        stored = await db.fetch("SELECT day, at, old_day, old_at FROM short_now ORDER BY id")
        assert len(stored) == 3
        for row in stored:
            for day, at in ((row["day"], row["at"]), (row["old_day"], row["old_at"])):
                assert dt.date.fromisoformat(day).isoformat() == day
                assert re.fullmatch(r"\d\d:\d\d:\d\d\.\d{3}000", at)
        for row in await rows.order_by(Row.id).all():
            assert type(row.day) is type(row.old_day) is dt.date and type(row.at) is type(row.old_at) is dt.time
            assert await rows.filter(Row.day == row.day, Row.at == row.at, Row.id == row.id).count() == 1
            assert abs((dt.datetime.combine(row.day, row.at, dt.timezone.utc) - row.made).total_seconds()) < 5
    finally:
        await db.close()


async def test_now_in_a_sqlite_write_stores_only_the_date_or_the_time():
    registry = monorm.Registry()
    Row = monorm.loads(NOW_SCHEMA, registry=registry, database={"provider": "sqlite"})["ShortNow"]
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    now = monorm.func.now
    try:
        await db.create_tables()
        rows = Row.objects.using(db)
        old = dt.datetime(2020, 1, 2, 3, 4, 5, tzinfo=dt.timezone.utc)
        await rows.insert_many([{"id": i, "day": old.date(), "at": old.time(), "old_day": old.date(), "old_at": old.time(), "made": old} for i in (1, 2)])
        await rows.filter(Row.id == 1).update(day=now(), at=now(), old_day=now(), old_at=now(), made=now())
        await rows.filter(Row.id == 2).update(day=monorm.func.coalesce(None, now()), at=monorm.func.coalesce(None, now()), old_day=monorm.func.case((Row.id == 2, now()), default=Row.day), old_at=now(), made=now())
        for row in await db.fetch("SELECT day, at, old_day, old_at, made FROM short_now"):
            for day, at in ((row["day"], row["at"]), (row["old_day"], row["old_at"])):
                assert dt.date.fromisoformat(day).isoformat() == day
                assert re.fullmatch(r"\d\d:\d\d:\d\d\.\d{3}000", at)
            assert re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d", row["made"])
        # a comparison keeps the full `now()`, as on PostgreSQL: the date of today is before it
        assert await rows.filter(Row.day < now()).count() == 2
    finally:
        await db.close()


def test_an_enum_with_the_name_of_a_postgres_type_is_an_error():
    schema = "enum Date {\n a\n}\nmodel ShortKind {\n id Int @id\n kind Date\n}\n"
    with pytest.raises(monorm.SchemaError, match=r'enum Date: PostgreSQL has its own type "date".*@@map.*@@storage\(text\)'):
        monorm.loads(schema, registry=monorm.Registry(), database={"provider": "postgresql"})
    assert "ShortKind" in monorm.loads(schema, registry=monorm.Registry(), database={"provider": "sqlite"})
