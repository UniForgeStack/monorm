"""Nested types on columns storage migrate as plain columns plus the generated null check."""

import contextlib
import datetime
import json
import os

import pytest

import monorm
from monorm import Registry, SchemaError
from monorm.migrations import Migrations, Migrator
from _planned import planned, planned_up

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

V1 = """
type Geo {
  lat Float
  lng Float?
}

type Address {
  city String
  geo   Geo
}

model Shop {
  id      Int      @id
  address Address?
}
"""

CHECK = (
    'CHECK (("address_city" IS NULL AND "address_geo_lat" IS NULL AND "address_geo_lng" IS NULL)'
    ' OR ("address_city" IS NOT NULL AND "address_geo_lat" IS NOT NULL))'
)


SQLITE = "// sqlite\n"  # marks a source that loads as SQLite


def models(source: str) -> Registry:
    reg = Registry()
    provider = "sqlite" if source.startswith(SQLITE) else "postgresql"
    monorm.loads(source.removeprefix(SQLITE), registry=reg, database={"provider": provider})
    return reg


def up(tmp_path, source: str) -> list[str]:
    return planned_up(Migrations(tmp_path, models(source)))


def test_first_migration_creates_the_leaf_columns_and_the_null_check(tmp_path):
    migs = Migrations(tmp_path, models(V1))
    m = migs.make()
    for column in (
        '"address_city" varchar',
        '"address_geo_lat" double precision',
        '"address_geo_lng" double precision',
    ):
        assert column in m.up_sql
    assert CHECK in m.up_sql
    assert '"address_city" varchar NOT NULL' not in m.up_sql  # a null field leaves every column null
    assert migs.make() is None


def test_adding_a_subfield_adds_a_column_and_extends_the_check(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    sql = up(tmp_path, V1.replace("  city String\n", "  city String\n  zip  String\n"))
    assert 'ALTER TABLE "shop" ADD COLUMN "address_zip" varchar' in sql
    assert any("DROP CONSTRAINT" in s for s in sql) and any(
        "ADD CONSTRAINT" in s and '"address_zip" IS NOT NULL' in s for s in sql
    )
    # a required subfield on a nullable field is added as nullable: old null rows have no value
    assert not any('"address_zip" varchar NOT NULL' in s for s in sql)


def test_removing_a_subfield_drops_its_column(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    sql = up(tmp_path, V1.replace("  lng Float?\n", ""))
    assert 'ALTER TABLE "shop" DROP COLUMN "address_geo_lng"' in sql


def test_renamed_from_on_a_subfield_renames_its_column(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    sql = up(tmp_path, V1.replace("  lng Float?", '  longitude Float? @renamed_from("lng")'))
    assert 'ALTER TABLE "shop" RENAME COLUMN "address_geo_lng" TO "address_geo_longitude"' in sql
    assert not any("DROP COLUMN" in s for s in sql)


def test_renamed_from_on_the_field_and_a_parent_subfield_renames_every_column(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    renamed = V1.replace("  geo   Geo", '  place Geo @renamed_from("geo")').replace("  address Address?", '  where   Address? @renamed_from("address")')
    sql = up(tmp_path, renamed)
    for old, new in (("address_city", "where_city"), ("address_geo_lat", "where_place_lat"), ("address_geo_lng", "where_place_lng")):
        assert f'ALTER TABLE "shop" RENAME COLUMN "{old}" TO "{new}"' in sql
    assert not any("DROP COLUMN" in s or "ADD COLUMN" in s for s in sql)


def test_renamed_from_with_a_new_prefix_renames_the_default_named_columns(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    prefixed = V1.replace("  address Address?", '  address Address? @storage(columns, prefix: "a_")')
    sql = up(tmp_path, prefixed)
    assert 'ALTER TABLE "shop" RENAME COLUMN "address_city" TO "a_city"' in sql  # the field tag matches the column
    assert not any("DROP COLUMN" in s or "ADD COLUMN" in s for s in sql)
    hinted = V1.replace("  address Address?", '  addr Address? @storage(columns, prefix: "a_") @renamed_from("address")')
    sql = up(tmp_path, hinted)
    assert 'ALTER TABLE "shop" RENAME COLUMN "address_city" TO "a_city"' in sql
    assert 'ALTER TABLE "shop" RENAME COLUMN "address_geo_lat" TO "a_geo_lat"' in sql


def test_a_second_make_after_a_nested_change_finds_nothing(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    changed = V1.replace("  city String\n", "  city String\n  zip  String\n")
    assert Migrations(tmp_path, models(changed)).make()
    assert Migrations(tmp_path, models(changed)).make() is None


def test_a_null_field_without_a_required_subfield_is_a_schema_error():
    with pytest.raises(SchemaError, match="no required subfield"):
        models("type T {\n  a Int?\n}\n\nmodel M {\n  id Int @id\n  t T?\n}\n")


def test_a_second_make_after_a_removed_subfield_finds_nothing(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    changed = V1.replace("  lng Float?\n", "")
    assert Migrations(tmp_path, models(changed)).make()
    assert Migrations(tmp_path, models(changed)).make() is None


def test_a_second_make_after_a_check_change_finds_nothing(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    changed = V1.replace("  lat Float\n", "  lat Float?\n")  # only the generated check changes
    assert Migrations(tmp_path, models(changed)).make()
    assert Migrations(tmp_path, models(changed)).make() is None


def test_a_second_make_on_sqlite_finds_nothing(tmp_path):
    source = SQLITE + V1
    assert Migrations(tmp_path, models(source)).make()
    assert Migrations(tmp_path, models(source)).make() is None


def test_adding_a_defaulted_leaf_to_a_nullable_group_fills_only_present_rows(tmp_path):
    Migrations(tmp_path, models(V1)).make()
    sql = up(tmp_path, V1.replace("  city String\n", '  city String\n  zip  String @default("0")\n'))
    add = next(i for i, s in enumerate(sql) if 'ADD COLUMN "address_zip"' in s)
    assert "DEFAULT" not in sql[add]  # a default would fill the rows whose group is null
    fill = next(i for i, s in enumerate(sql) if s.startswith('UPDATE "shop" SET "address_zip" = '))
    assert "'0'" in sql[fill] and '"address_city" IS NOT NULL' in sql[fill]
    check = next(i for i, s in enumerate(sql) if "ADD CONSTRAINT" in s and '"address_zip" IS NOT NULL' in s)
    assert add < fill < check


def test_a_snapshot_without_root_required_gives_no_migration(tmp_path):
    source = V1.replace("  address Address?\n", "  address Address\n")
    migs = Migrations(tmp_path, models(source))
    assert migs.make()
    assert up(tmp_path, source) == []


JSON_V1 = """
type Geo {
  lat Float
}

type Address {
  city String
  geo  Geo
}

model Shop {
  id      Int     @id
  address Address @storage(json)
}
"""
JSON_V2 = JSON_V1.replace("  lat Float\n", "  lat Float\n  alt Float @default(0)\n").replace(
    "  city String\n", '  city String\n  zip  String @default("0")\n'
)


def test_a_new_required_json_subfield_with_a_default_fills_the_rows_that_lack_it(tmp_path):
    Migrations(tmp_path, models(JSON_V1)).make()
    sql = up(tmp_path, JSON_V2)
    assert not any("ADD COLUMN" in s for s in sql)  # the column is the same; only its rows change
    fills = [s for s in sql if s.startswith('UPDATE "shop"')]
    assert len(fills) == 2
    zip_fill = next(s for s in fills if "'zip'" in s)
    assert "jsonb_set(\"address\", ARRAY['zip'], '\"0\"'::jsonb)" in zip_fill
    assert "jsonb_typeof(\"address\") = 'object' AND COALESCE(jsonb_typeof((\"address\") -> 'zip'), 'null') = 'null'" in zip_fill
    alt_fill = next(s for s in fills if "'alt'" in s)
    assert "ARRAY['geo', 'alt']" in alt_fill and "\"address\" #> ARRAY['geo']" in alt_fill


def test_a_new_required_json_subfield_fills_on_sqlite(tmp_path):
    Migrations(tmp_path, models(SQLITE + JSON_V1)).make()
    sql = up(tmp_path, SQLITE + JSON_V2)
    assert len(sql) == 1
    assert """json_set("address", '$."geo"."alt"', json('0'))""" in sql[0]
    assert """json_type("address", '$."geo"') = 'object' AND COALESCE(json_type("address", '$."geo"."alt"'), 'null') = 'null'""" in sql[0]


def test_a_new_required_json_subfield_without_a_default_is_an_error(tmp_path):
    Migrations(tmp_path, models(JSON_V1)).make()
    with pytest.raises(SchemaError, match=r"shop\.address\.zip: a required subfield added to a json field needs a @default"):
        up(tmp_path, JSON_V1.replace("  city String\n", "  city String\n  zip  String\n"))


def test_a_new_nullable_json_subfield_changes_no_rows(tmp_path):
    Migrations(tmp_path, models(JSON_V1)).make()
    migs = Migrations(tmp_path, models(JSON_V1.replace("  city String\n", "  city String\n  zip  String?\n")))
    assert planned_up(migs) == []
    assert [list(o) for o in migs.make().operations] == [["set_extension_state"]]  # the shape of a json column is extension state; it changes no table


def test_a_new_required_subfield_in_a_json_list_is_filled_per_element(tmp_path):
    source = JSON_V1.replace("Address @storage", "Address[] @storage")
    Migrations(tmp_path, models(source)).make()
    [fill] = up(tmp_path, source.replace("  city String\n", '  city String\n  zip  String @default("0")\n'))
    assert "jsonb_array_elements" in fill and "ORDER BY o0" in fill and "'zip'" in fill


def test_a_second_make_after_a_json_backfill_finds_nothing(tmp_path):
    Migrations(tmp_path, models(JSON_V1)).make()
    assert Migrations(tmp_path, models(JSON_V2)).make()
    assert Migrations(tmp_path, models(JSON_V2)).make() is None
    assert '"alt"' in sorted(tmp_path.glob("*.json"))[-1].read_text()


DIALECTS = ["postgres", "sqlite"]
DROP = "DROP TABLE IF EXISTS shop; DROP TABLE IF EXISTS monorm_migrations; DROP TABLE IF EXISTS monorm_migration_state"


@contextlib.asynccontextmanager
async def database(dialect, registry):
    url = "sqlite://:memory:" if dialect == "sqlite" else PG_URL
    try:
        db = await monorm.connect(url, registry=registry, default=False, max_connections=2)
    except monorm.DatabaseError as e:
        pytest.skip(f"Postgres not reachable at {PG_URL}: {e}")
    try:
        await db.execute(DROP)
        yield db
    finally:
        await db.execute(DROP)
        await db.close()


async def migrate(db, tmp_path, source):
    migs = Migrations(tmp_path, models(source))
    assert migs.make()
    await Migrator(db, migs).upgrade(allow_destructive=True)


async def insert_addresses(db, rows):
    values = ", ".join(f"({i}, '{json.dumps(value)}')" for i, value in rows)
    await db.execute(f"INSERT INTO shop (id, address) VALUES {values}")


async def addresses(db):
    return {
        r["id"]: json.loads(r["address"]) if isinstance(r["address"], str) else r["address"]
        for r in await db.fetch("SELECT id, address FROM shop")
    }


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_applying_the_backfill_keeps_present_keys_and_fills_missing_ones(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    async with database(dialect, models(prefix + JSON_V1)) as db:
        await migrate(db, tmp_path, prefix + JSON_V1)
        await insert_addresses(
            db,
            [
                (1, {"city": "A", "geo": {"lat": 1}}),
                (2, {"city": "B", "zip": "9", "geo": {"lat": 2, "alt": 5}}),
                (3, {"city": "C"}),
            ],
        )
        await migrate(db, tmp_path, prefix + JSON_V2)
        assert await addresses(db) == {
            1: {"city": "A", "zip": "0", "geo": {"lat": 1, "alt": 0}},
            2: {"city": "B", "zip": "9", "geo": {"lat": 2, "alt": 5}},
            3: {"city": "C", "zip": "0"},  # no geo object: nothing to put alt in
        }


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_applying_the_backfill_fills_a_key_that_holds_a_json_null(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    nullable = JSON_V1.replace("  city String\n", "  city String\n  zip  String?\n")
    required = JSON_V1.replace("  city String\n", '  city String\n  zip  String @default("z")\n')
    async with database(dialect, models(prefix + nullable)) as db:
        await migrate(db, tmp_path, prefix + nullable)
        geo = {"lat": 1}
        await insert_addresses(
            db,
            [(1, {"city": "A", "geo": geo}), (2, {"city": "B", "zip": None, "geo": geo}), (3, {"city": "C", "zip": "9", "geo": geo})],
        )
        await migrate(db, tmp_path, prefix + required)
        got = await addresses(db)
        assert [got[i]["zip"] for i in (1, 2, 3)] == ["z", "z", "9"]


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_applying_the_backfill_skips_a_null_or_missing_middle_level(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    optional = JSON_V1.replace("  geo  Geo\n", "  geo  Geo?\n")
    deeper = optional.replace("  lat Float\n", "  lat Float\n  alt Float @default(0)\n")
    async with database(dialect, models(prefix + optional)) as db:
        await migrate(db, tmp_path, prefix + optional)
        await insert_addresses(
            db,
            [(1, {"city": "A", "geo": {"lat": 1}}), (2, {"city": "B", "geo": None}), (3, {"city": "C"})],
        )
        await migrate(db, tmp_path, prefix + deeper)
        assert await addresses(db) == {
            1: {"city": "A", "geo": {"lat": 1, "alt": 0}},
            2: {"city": "B", "geo": None},
            3: {"city": "C"},
        }


COLUMNS_V1 = """
type Address {
  city String
  zip  String @default("z")
}

model Shop {
  id      Int      @id
  address Address?
}
"""


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_downgrade_refills_a_required_leaf_it_re_adds(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    source, removed = prefix + COLUMNS_V1, prefix + COLUMNS_V1.replace('  zip  String @default("z")\n', "")
    async with database(dialect, models(source)) as db:
        await migrate(db, tmp_path, source)
        await db.execute("INSERT INTO shop (id, address_city, address_zip) VALUES (1, 'A', 'q'), (2, NULL, NULL)")
        await migrate(db, tmp_path, removed)
        await Migrator(db, Migrations(tmp_path, models(removed))).downgrade(allow_destructive=True)
        rows = {r["id"]: (r["address_city"], r["address_zip"]) for r in await db.fetch("SELECT * FROM shop")}
        assert rows == {1: ("A", "z"), 2: (None, None)}


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_applying_a_renamed_subfield_keeps_the_data(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    source = prefix + V1
    renamed = prefix + V1.replace("  lng Float?", '  longitude Float? @renamed_from("lng")')
    async with database(dialect, models(source)) as db:
        await migrate(db, tmp_path, source)
        await db.execute(
            "INSERT INTO shop (id, address_city, address_geo_lat, address_geo_lng) VALUES (1, 'A', 1.5, 2.5), (2, NULL, NULL, NULL)"
        )
        await migrate(db, tmp_path, renamed)
        rows = {r["id"]: (r["address_city"], r["address_geo_longitude"]) for r in await db.fetch("SELECT * FROM shop")}
        assert rows == {1: ("A", 2.5), 2: (None, None)}


STORAGE = """
type Geo {
  lat Float
  lng Float?
}

type Everything {
  s     String
  i     Int
  big   BigInt
  f     Float
  b     Boolean
%(dec)s  at    DateTime
  day   DateTime @db.Date
  uid   String @db.Uuid
  extra Json?
  geo   Geo?
}

model Shop {
  id   Int         @id
  data Everything? %(storage)s
}
"""
ALL_LEAVES = ["s", "i", "big", "f", "b", "dec", "at", "day", "uid", "extra", "geo_lat", "geo_lng"]
UID = "6f1f4e0a-3c2b-4f6e-9d57-1a2b3c4d5e6f"
EXPECTED = {
    1: {
        "s": "x", "i": 7, "big": "9007199254740993", "f": 1.5, "b": True, "dec": "1234.56",
        "at": "2026-01-02T03:04:05.123456Z", "day": "2026-01-03", "uid": UID,
        "extra": {"k": [1, 2]}, "geo": {"lat": 1.5, "lng": 2.5},
    },
    2: {
        "s": "y", "i": -1, "big": "-9007199254740993", "f": 0.25, "b": False, "dec": "0.10",
        "at": "2026-12-31T23:59:59.000000Z", "day": "2026-12-31", "uid": UID,
        "extra": None, "geo": None,
    },
    3: None,
}


def storage(dialect, where):
    prefix = SQLITE if dialect == "sqlite" else ""
    dec = "" if dialect == "sqlite" else "  dec   Decimal\n"  # SQLite has no exact decimal
    return prefix + STORAGE % {"dec": dec, "storage": "@storage(json)" if where == "json" else ""}


def leaves(dialect):
    return [leaf for leaf in ALL_LEAVES if dialect != "sqlite" or leaf != "dec"]


def expected(dialect):
    return {i: None if doc is None else {k: v for k, v in doc.items() if dialect != "sqlite" or k != "dec"} for i, doc in EXPECTED.items()}


def moment(dialect, text):
    return text if dialect == "sqlite" else text + "+00"


async def insert_columns(db, dialect):
    dec = "" if dialect == "sqlite" else "1234.56, "
    dec2 = "" if dialect == "sqlite" else "0.10, "
    rows = {
        1: "'x', 7, 9007199254740993, 1.5, TRUE, %s'%s', '2026-01-03', '%s', '{\"k\":[1,2]}', 1.5, 2.5"
        % (dec, moment(dialect, "2026-01-02 03:04:05.123456"), UID),
        2: "'y', -1, -9007199254740993, 0.25, FALSE, %s'%s', '2026-12-31', '%s', NULL, NULL, NULL"
        % (dec2, moment(dialect, "2026-12-31 23:59:59"), UID),
        3: ", ".join(["NULL"] * len(leaves(dialect))),
    }
    cols = ", ".join(f"data_{leaf}" for leaf in leaves(dialect))
    await db.execute(f"INSERT INTO shop (id, {cols}) VALUES " + ", ".join(f"({i}, {v})" for i, v in rows.items()))


def plain(value):
    """A value as a test compares it; a DateTime without a fraction and with a zero one are the same instant."""
    if isinstance(value, str) and value[:1] in "{[":
        return json.loads(value)
    if hasattr(value, "utcoffset") and value.utcoffset() is not None:
        return value.astimezone(datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%S.%f").removesuffix(".000000")
    if isinstance(value, str) and value.endswith(".000000"):
        return value.removesuffix(".000000")
    return value if value is None or isinstance(value, (bool, int, float, dict, list)) else str(value)


async def column_rows(db, dialect):
    rows = await db.fetch("SELECT * FROM shop")
    return {r["id"]: {leaf: plain(r[f"data_{leaf}"]) for leaf in leaves(dialect)} for r in rows}


async def json_rows(db):
    return {r["id"]: plain(r["data"]) for r in await db.fetch("SELECT id, data FROM shop")}


def as_columns(doc, dialect):
    """The leaf columns that hold the JSON value `doc`: a DateTime column has no `T` and no `Z`."""
    if doc is None:
        return {leaf: None for leaf in leaves(dialect)}
    geo = doc["geo"] or {"lat": None, "lng": None}
    row = {k: v for k, v in doc.items() if k != "geo"} | {"geo_lat": geo["lat"], "geo_lng": geo["lng"]}
    row["at"] = row["at"].replace("T", " ").rstrip("Z").removesuffix(".000000")
    row["big"] = int(row["big"])
    return row


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_columns_to_json_change_copies_every_leaf_type_and_down_reverses_it(tmp_path, dialect):
    async with database(dialect, models(storage(dialect, "columns"))) as db:
        await migrate(db, tmp_path, storage(dialect, "columns"))
        await insert_columns(db, dialect)
        before = await column_rows(db, dialect)
        await migrate(db, tmp_path, storage(dialect, "json"))
        assert await json_rows(db) == expected(dialect)
        await Migrator(db, Migrations(tmp_path, models(storage(dialect, "json")))).downgrade(allow_destructive=True)
        assert await column_rows(db, dialect) == before


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_json_to_columns_change_copies_every_leaf_type_and_down_reverses_it(tmp_path, dialect):
    docs = expected(dialect)
    async with database(dialect, models(storage(dialect, "json"))) as db:
        await migrate(db, tmp_path, storage(dialect, "json"))
        values = ", ".join(f"({i}, " + ("NULL" if d is None else "'" + json.dumps(d) + "'") + ")" for i, d in docs.items())
        await db.execute(f"INSERT INTO shop (id, data) VALUES {values}")
        await migrate(db, tmp_path, storage(dialect, "columns"))
        assert await column_rows(db, dialect) == {i: as_columns(d, dialect) for i, d in docs.items()}
        await Migrator(db, Migrations(tmp_path, models(storage(dialect, "columns")))).downgrade(allow_destructive=True)
        assert await json_rows(db) == docs


@pytest.mark.parametrize("dialect", DIALECTS)
def test_a_second_make_after_a_storage_change_finds_nothing(tmp_path, dialect):
    for where in ("columns", "json", "columns"):
        assert Migrations(tmp_path, models(storage(dialect, where))).make()
        assert Migrations(tmp_path, models(storage(dialect, where))).make() is None


ORM_SOURCE = """
type Geo {
  lat Float
  lng Float?
}

type Stamp {
%(extra)s  label String
  at    DateTime
  flag  Json?
  n     BigInt
  geo   Geo?
}

model Shop {
  id   Int    @id
  data Stamp? %(storage)s
}
"""
UTC = datetime.timezone.utc
STAMPS = [
    (1, "a", datetime.datetime(2026, 1, 2, 3, 4, 5, 123456, UTC), True, 2**60, {"lat": 1.5, "lng": None}),
    (2, "b", datetime.datetime(2026, 1, 2, 3, 4, 5, 500000, UTC), "text", -5, None),
    (3, "c", datetime.datetime(2026, 12, 31, 23, 59, 59, tzinfo=UTC), False, 0, {"lat": 0.5, "lng": 2.5}),
    (4, "d", datetime.datetime(2026, 12, 31, 23, 59, 59, 120000, UTC), {"k": [1, 2]}, 1, None),
]


def monorm_source(dialect, storage="", extra=""):
    return (SQLITE if dialect == "sqlite" else "") + ORM_SOURCE % {"storage": storage, "extra": extra}


def stamp_rows():
    rows = [
        {"id": i, "data": {"label": label, "at": at, "flag": flag, "n": n, "geo": geo}}
        for i, label, at, flag, n, geo in STAMPS
    ]
    return rows + [{"id": 5, "data": None}]


def seen(rows):
    """What an ORM read of the rows shows, as plain values."""
    out = {}
    for r in rows:
        d = r.data
        out[r.id] = None if d is None else {
            "label": d.label, "at": d.at, "flag": d.flag, "n": d.n,
            "geo": None if d.geo is None else {"lat": d.geo.lat, "lng": d.geo.lng},
            **({"code": d.code} if hasattr(d, "code") else {}),
        }
    return out


@contextlib.asynccontextmanager
async def connected(dialect, source, tmp_path):
    """A connection, bound to the models of `source`, on a database that outlives the connection."""
    registry = Registry()
    classes = monorm.loads(source.removeprefix(SQLITE), registry=registry, database={"provider": "sqlite" if dialect == "sqlite" else "postgresql"})
    url = f"sqlite://{tmp_path / 'live.db'}" if dialect == "sqlite" else PG_URL
    try:
        db = await monorm.connect(url, registry=registry, default=False, max_connections=2)
    except monorm.DatabaseError as e:
        pytest.skip(f"Postgres not reachable at {PG_URL}: {e}")
    try:
        yield db, classes["Shop"]
    finally:
        await db.close()


async def read(dialect, source, tmp_path):
    """Reads and filters through a fresh connection bound to `source`; the filter is `==` on a DateTime leaf."""
    async with connected(dialect, source, tmp_path) as (db, Shop):
        rows = await Shop.objects.using(db).order_by(Shop.id)
        hits = {i: [r.id for r in await Shop.objects.using(db).filter(Shop.data.at == at).order_by(Shop.id)] for i, _, at, *_ in STAMPS}
        return seen(rows), hits


@pytest.mark.parametrize("dialect", DIALECTS)
@pytest.mark.parametrize("columns", ["", '@storage(columns, prefix: "d_")'])
@pytest.mark.parametrize("first", ["columns", "json"])
async def test_rows_written_through_the_orm_read_and_filter_after_a_storage_change(tmp_path, dialect, columns, first):
    where = {"columns": columns, "json": "@storage(json)"}
    other = "json" if first == "columns" else "columns"
    sources = {w: monorm_source(dialect, where[w]) for w in where}
    migrations = tmp_path / "m"
    async with connected(dialect, sources[first], tmp_path) as (db, Shop):
        await db.execute(DROP)
        await migrate(db, migrations, sources[first])
        await Shop.objects.using(db).insert_many(stamp_rows())
        first_seen = seen(await Shop.objects.using(db).order_by(Shop.id))
        assert first_seen[1]["at"] == STAMPS[0][2] and first_seen[1]["flag"] is True and first_seen[3]["flag"] is False
        try:
            await migrate(db, migrations, sources[other])
            rows, hits = await read(dialect, sources[other], tmp_path)
            assert rows == first_seen
            assert hits == {i: [i] for i, *_ in STAMPS}
            await Migrator(db, Migrations(migrations, models(sources[other]))).downgrade(allow_destructive=True)
            rows, hits = await read(dialect, sources[first], tmp_path)
            assert rows == first_seen
            assert hits == {i: [i] for i, *_ in STAMPS}
        finally:
            await db.execute(DROP)


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_new_subfield_with_a_default_is_filled_by_a_storage_change_through_the_orm(tmp_path, dialect):
    extra = '  code  String @default("z")\n'
    pairs = [("json", "columns"), ("columns", "json")]
    for first, other in pairs:
        where = {"columns": "", "json": "@storage(json)"}
        migrations = tmp_path / f"from_{first}"
        before = monorm_source(dialect, where[first])
        after = monorm_source(dialect, where[other], extra)
        async with connected(dialect, before, tmp_path) as (db, Shop):
            await db.execute(DROP)
            try:
                await migrate(db, migrations, before)
                await Shop.objects.using(db).insert_many(stamp_rows())
                await migrate(db, migrations, after)
                async with connected(dialect, after, tmp_path) as (db2, Shop2):
                    rows = seen(await Shop2.objects.using(db2).order_by(Shop2.id))
                assert rows[5] is None
                assert {i: r["code"] for i, r in rows.items() if r is not None} == {i: "z" for i, *_ in STAMPS}
            finally:
                await db.execute(DROP)


KEYS_V1 = """
type Meta {
  size Int
}

type Item {
  flag  Boolean
  n     Int
  tags  String[]
  meta  Meta
  maybe String?
}

model Shop {
  id      Int  @id
  address Item @storage(json)
}
"""
KEYS_V2 = (
    KEYS_V1.replace("flag  Boolean", 'on Boolean @renamed_from("flag")')
    .replace("  n     Int", '  count Int @renamed_from("n")')
    .replace("  tags  String[]", '  labels String[] @renamed_from("tags")')
    .replace("  meta  Meta", '  info Meta @renamed_from("meta")')
    .replace("  size Int", '  size Int @renamed_from("size")')
    .replace("  maybe String?", '  perhaps String? @renamed_from("maybe")')
)
OLD_ITEM = {"flag": True, "n": 3, "tags": ["a", "b"], "meta": {"size": 7}, "maybe": None}
NEW_ITEM = {"on": True, "count": 3, "labels": ["a", "b"], "info": {"size": 7}, "perhaps": None}


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_renamed_json_subfield_moves_its_value_and_down_moves_it_back(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    async with database(dialect, models(prefix + KEYS_V1)) as db:
        await migrate(db, tmp_path, prefix + KEYS_V1)
        await insert_addresses(db, [(1, OLD_ITEM), (2, {"flag": False, "n": 0, "tags": [], "meta": {"size": 1}})])
        await migrate(db, tmp_path, prefix + KEYS_V2)
        got = await addresses(db)
        assert got[1] == NEW_ITEM and got[1]["on"] is True and "perhaps" in got[1]
        assert got[2] == {"on": False, "count": 0, "labels": [], "info": {"size": 1}} and got[2]["on"] is False
        await Migrator(db, Migrations(tmp_path, models(prefix + KEYS_V2))).downgrade(allow_destructive=True)
        back = await addresses(db)
        assert back[1] == OLD_ITEM and back[1]["flag"] is True


GROUP_V1 = """
type Geo {
  y Float
}

type Place {
  city String
  geo  Geo
}

model Shop {
  id      Int   @id
  address Place @storage(json)
}
"""
GROUP_V2 = GROUP_V1.replace("  y Float", '  lat Float @renamed_from("y")').replace(
    "  geo  Geo", '  pos Geo @renamed_from("geo")'
)


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_renamed_json_group_and_its_renamed_child_move_together(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    async with database(dialect, models(prefix + GROUP_V1)) as db:
        await migrate(db, tmp_path, prefix + GROUP_V1)
        await insert_addresses(
            db,
            [
                (1, {"city": "A", "geo": {"y": 1.5}}),
                (2, {"city": "B", "pos": {"lat": 2}}),  # already the new shape: left alone
                (3, {"city": "C", "geo": None}),
            ],
        )
        await migrate(db, tmp_path, prefix + GROUP_V2)
        assert await addresses(db) == {
            1: {"city": "A", "pos": {"lat": 1.5}},
            2: {"city": "B", "pos": {"lat": 2}},
            3: {"city": "C", "pos": None},
        }
        await Migrator(db, Migrations(tmp_path, models(prefix + GROUP_V2))).downgrade(allow_destructive=True)
        assert (await addresses(db))[1] == {"city": "A", "geo": {"y": 1.5}}


LIST_V1 = """
type Geo {
  y Float
}

type Place {
  city String
  geos Geo[]
}

model Shop {
  id      Int     @id
  address Place[] @storage(json)
}
"""
LIST_V2 = LIST_V1.replace("  y Float", '  lat Float @renamed_from("y")')


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_renamed_json_subfield_inside_lists_renames_every_element_in_order(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    async with database(dialect, models(prefix + LIST_V1)) as db:
        await migrate(db, tmp_path, prefix + LIST_V1)
        old = [
            {"city": "A", "geos": [{"y": 1}, {"y": 2}, {"y": 3}]},
            {"city": "B", "geos": []},
            {"city": "C", "geos": [{"y": 4}]},
        ]
        await insert_addresses(db, [(1, old), (2, []), (3, [{"city": "D", "geos": None}])])
        await migrate(db, tmp_path, prefix + LIST_V2)
        got = await addresses(db)
        assert [g["lat"] for g in got[1][0]["geos"]] == [1, 2, 3]
        assert got[1][1]["geos"] == [] and got[1][2]["geos"] == [{"lat": 4}]
        assert got[2] == [] and got[3] == [{"city": "D", "geos": None}]
        await Migrator(db, Migrations(tmp_path, models(prefix + LIST_V2))).downgrade(allow_destructive=True)
        assert (await addresses(db))[1] == old


FILL_V1 = """
type Geo {
  lat Float
}

type Place {
  city String
  geos Geo[]
}

model Shop {
  id      Int     @id
  address Place[] @storage(json)
}
"""
FILL_V2 = FILL_V1.replace("  lat Float", '  lat Float\n  alt Float @default(0)').replace(
    "  city String", '  city String\n  zip  String @default("0")'
)


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_applying_a_fill_inside_lists_reaches_every_element_and_keeps_the_order(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    async with database(dialect, models(prefix + FILL_V1)) as db:
        await migrate(db, tmp_path, prefix + FILL_V1)
        await insert_addresses(
            db,
            [
                (1, [{"city": "A", "geos": [{"lat": 1}, {"lat": 2, "alt": 9}]}, {"city": "B", "zip": "q", "geos": []}]),
                (2, []),
                (3, [{"city": "C", "geos": None}, None]),
            ],
        )
        await migrate(db, tmp_path, prefix + FILL_V2)
        got = await addresses(db)
        assert got[1] == [
            {"city": "A", "zip": "0", "geos": [{"lat": 1, "alt": 0}, {"lat": 2, "alt": 9}]},
            {"city": "B", "zip": "q", "geos": []},
        ]
        assert got[2] == [] and got[3] == [{"city": "C", "zip": "0", "geos": None}, None]


@pytest.mark.parametrize("dialect", DIALECTS)
async def test_a_list_element_that_is_not_an_object_keeps_its_exact_number_through_a_rename(tmp_path, dialect):
    prefix = SQLITE if dialect == "sqlite" else ""
    async with database(dialect, models(prefix + LIST_V1)) as db:
        await migrate(db, tmp_path, prefix + LIST_V1)
        odd = [{"city": "A", "geos": [{"y": 1}]}, 18446744073709551615, 9007199254740993, 1.5]
        await insert_addresses(db, [(1, odd)])
        await migrate(db, tmp_path, prefix + LIST_V2)
        got = (await addresses(db))[1]
        assert got[0]["geos"] == [{"lat": 1}]
        assert got[1:] == odd[1:]


JSON_SHAPE_V1 = FILL_V1.replace("  geos Geo[]\n", "  zip  String @default(\"0\")\n")
JSON_SHAPE_V2 = JSON_SHAPE_V1.replace('  zip  String @default("0")', "  zip  String?")


def test_make_writes_a_snapshot_when_only_the_shape_of_a_json_field_changes(tmp_path):
    Migrations(tmp_path, models(JSON_SHAPE_V1)).make()
    assert Migrations(tmp_path, models(JSON_SHAPE_V1)).make() is None
    m = Migrations(tmp_path, models(JSON_SHAPE_V2)).make()
    assert [list(o) for o in m.operations] == [["set_extension_state"]]
    assert Migrations(tmp_path, models(JSON_SHAPE_V2)).make() is None
