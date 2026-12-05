"""An enum field with `@@storage(text)` or `@@storage(int)` may carry a `@db.*` type of its family (a Django `choices` column)."""

import os
import subprocess
import sys
import uuid

import pytest

import monorm

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

ENUMS = """enum EsTier {
  free
  paid
  @@storage(text)
}

enum EsLevel {
  low @value(1)
  high @value(10)
  @@storage(int)
}
"""


def source(table="es_ticket", tail=""):
    return (
        ENUMS
        + f"""
model EsTicket {{
  id Int @id
  tier EsTier @db.VarChar(16)
  level EsLevel @db.SmallInt
  rank EsLevel @db.BigInt
  note EsTier @db.Text
  code EsTier @db.Char(4)
  @@map("{table}")
{tail}}}
"""
    )


ROWS = [
    {"id": 1, "tier": "free", "level": 1, "rank": 10, "note": "free", "code": "free"},
    {"id": 2, "tier": "paid", "level": 10, "rank": 1, "note": "paid", "code": "paid"},
]


@pytest.fixture(params=["sqlite", "postgresql"])
def provider(request):
    return request.param


async def connect(provider, registry, tmp_path):
    url = f"sqlite://{tmp_path / 'es.db'}" if provider == "sqlite" else PG_URL
    try:
        return url, await monorm.connect(url, registry=registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"{url} not reachable: {e}")


async def test_an_enum_column_takes_its_db_type_and_reads_writes_and_checks(provider, tmp_path):
    registry = monorm.Registry()
    check = '  @@check(level == 10 | tier == "free")\n'
    models = monorm.loads(source(tail=check), registry=registry, database={"provider": provider})
    _url, db = await connect(provider, registry, tmp_path)
    Ticket = models["EsTicket"]
    try:
        await db.drop_tables()
        await db.create_tables()
        await Ticket.objects.using(db).insert_many(ROWS)
        rows = await Ticket.objects.using(db).order_by(Ticket.id)
        assert [(r.tier.value, r.level.value, r.rank.value, r.note.value, r.code.value) for r in rows] == [("free", 1, 10, "free", "free"), ("paid", 10, 1, "paid", "paid")]
        if provider == "postgresql":
            types = await db.fetch("SELECT column_name, data_type, character_maximum_length FROM information_schema.columns WHERE table_name = 'es_ticket' ORDER BY ordinal_position")
            assert [(t["column_name"], t["data_type"], t["character_maximum_length"]) for t in types] == [
                ("id", "integer", None), ("tier", "character varying", 16), ("level", "smallint", None), ("rank", "bigint", None), ("note", "text", None), ("code", "character", 4),
            ]
        with pytest.raises(monorm.IntegrityError):
            await Ticket.objects.using(db).insert_many([{"id": 3, "tier": "paid", "level": 1, "rank": 1, "note": "paid", "code": "paid"}])
    finally:
        await db.drop_tables()
        await db.close()


def test_a_family_mismatch_or_a_value_that_does_not_fit_fails_at_build():
    def build(field, values="low @value(1)\n  high @value(10)"):
        text = f"enum Tier {{\n  free\n  @@storage(text)\n}}\nenum Level {{\n  {values}\n  @@storage(int)\n}}\nmodel M {{\n  id Int @id\n  {field}\n}}\n"
        with pytest.raises(monorm.SchemaError) as error:
            monorm.loads(text, registry=monorm.Registry(), database={"provider": "postgresql"})
        return str(error.value)

    assert "@db.SmallInt does not fit the @@storage(text) enum" in build("t Tier @db.SmallInt")
    assert "@db.VarChar does not fit the @@storage(int) enum" in build("l Level @db.VarChar(9)")
    assert "is longer than 3 characters" in build("t Tier @db.VarChar(3)")
    assert "does not fit @db.SmallInt" in build("l Level @db.SmallInt", "low @value(1)\n  high @value(70000)")
    assert "a char(6) column pads it" in build("t Tier @db.Char(6)")
    assert "write the member `x`, not a string" in build('l Level @check(l == "x")')
    # TypeScript reads the member as a number, so it must be exact there
    assert "outside the safe integer range" in build("l Level @db.BigInt", "low @value(1)\n  high @value(9007199254740993)")
    assert "outside the safe integer range" in build("l Level @db.BigInt", "low @value(-9007199254740993)\n  high @value(10)")


async def test_drift_unmanaged_is_clean_for_a_table_that_plain_sql_made(provider, tmp_path):
    table = f"es_plain_{uuid.uuid4().hex[:8]}"
    schema = source(table, "  @@managed(false)\n")
    (tmp_path / "schema.prisma").write_text(schema)
    (tmp_path / "monorm.toml").write_text(f'[database]\nprovider = "{provider}"\n')
    registry = monorm.Registry()
    monorm.loads(schema, registry=registry, database={"provider": provider})
    url, db = await connect(provider, registry, tmp_path)
    try:
        await db.execute(f"CREATE TABLE {table} (id integer PRIMARY KEY, tier varchar(16) NOT NULL, level smallint NOT NULL, rank bigint NOT NULL, note text NOT NULL, code char(4) NOT NULL)")
        done = subprocess.run(
            [sys.executable, "-m", "monorm", "--url", url, "--schema", "schema.prisma", "drift", "--unmanaged", "--strict"],
            cwd=tmp_path, capture_output=True, text=True,
        )
        assert done.returncode == 0, done.stdout + done.stderr
        assert "The unmanaged models match the database." in done.stdout
    finally:
        await db.execute(f"DROP TABLE IF EXISTS {table}")
        await db.close()


def test_an_int_enum_orders_against_an_int_and_a_text_enum_does_not_order():
    def text(field):
        return f"enum Tier {{\n  free\n  paid\n  @@storage(text)\n}}\nenum Level {{\n  low @value(1)\n  high @value(10)\n  @@storage(int)\n}}\nmodel M {{\n  id Int @id\n  {field}\n}}\n"

    monorm.loads(text("l Level @check(l >= 1 & l < 100)"), registry=monorm.Registry(), database={"provider": "postgresql"})
    for field, message in [('t Tier @check(t < "a")', "does not order main.Tier"), ('t Tier @check(t == "nope")', "is not a stored value of main.Tier; the stored values are")]:
        with pytest.raises(monorm.SchemaError) as error:
            monorm.loads(text(field), registry=monorm.Registry(), database={"provider": "postgresql"})
        assert message in str(error.value)
