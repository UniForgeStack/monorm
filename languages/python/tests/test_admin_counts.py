"""Admin home count cards: the `count` option, the exact SQLite number, the PostgreSQL estimate and the view permission."""

import os
from types import SimpleNamespace

import pytest

import monorm
from monorm import admin

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

SOURCE = """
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
"""

SU = {"key": 1, "is_superuser": True}


@pytest.fixture(params=["sqlite", "postgres"])
async def world(request):
    registry = monorm.Registry()
    models = monorm.loads(SOURCE, database={"provider": request.param}, registry=registry)
    url = "sqlite://:memory:" if request.param == "sqlite" else PG_URL
    try:
        # One connection: the pending statistics of the inserts flush before ANALYZE, so the PostgreSQL numbers are exact.
        db = await monorm.connect(url, registry=registry, default=False, max_connections=1)
    except monorm.DatabaseError as e:
        pytest.skip(f"{url} not reachable: {e}")
    await db.drop_tables()
    await db.create_tables()
    await models["CtNote"].objects.using(db).insert_many([{"id": 1}, {"id": 2}, {"id": 3, "hidden": True}])
    await models["CtOrder"].objects.using(db).insert_many([{"id": 1}, {"id": 2}])
    yield SimpleNamespace(registry=registry, db=db, models=models, provider=request.param)
    await db.drop_tables()
    await db.close()


def counts_of(w, count=True, user=SU):
    site = admin.Admin(w.registry)
    N = w.models["CtNote"]
    site.register(N, {"count": count, "queryset": N.objects.filter(N.hidden == False).prepare()})  # noqa: E712
    site.register(w.models["CtOrder"], {"count": count})
    site.register(w.models["CtBlank"])
    return site.test_client(w.db, user=user)


async def home(client):
    reply = await client.get("/admin/api/resources?counts=1")
    assert reply.status == 200, reply.json()
    return reply.json()["counts"]


async def test_a_load_that_does_not_ask_for_the_counts_has_none(world):
    client = counts_of(world)
    for uri in ("/admin/api/resources", "/admin/api/site", "/admin/api/resources?counts=0"):
        reply = await client.get(uri)
        assert reply.status == 200 and "counts" not in reply.json(), uri


async def test_a_resource_with_the_count_option_has_a_card_and_one_without_has_none(world):
    counts = await home(counts_of(world))
    assert sorted(counts) == ["main.CtNote", "main.CtOrder"], "CtBlank did not opt in"
    assert await home(counts_of(world, count=False)) == {}


async def test_sqlite_counts_the_whole_table_exactly_and_postgres_gives_an_estimate(world):
    counts = await home(counts_of(world))
    if world.provider == "sqlite":
        assert counts["main.CtNote"] == {"count": 3, "estimate": False}, "the queryset hides one note; the card ignores it"
        assert counts["main.CtOrder"] == {"count": 2, "estimate": False}
        return
    await world.db.execute("SELECT pg_stat_force_next_flush()")
    assert (await home(counts_of(world)))["main.CtNote"] == {"count": 3, "estimate": True}
    await world.db.execute("ANALYZE ct_notes")
    await world.db.execute("ANALYZE ct_orders")
    await world.db.execute("SELECT pg_stat_force_next_flush()")
    counts = await home(counts_of(world))
    assert counts["main.CtNote"] == {"count": 3, "estimate": True}
    assert counts["main.CtOrder"] == {"count": 2, "estimate": True}

