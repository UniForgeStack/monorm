"""`monorm.debug.n_plus_one`: find N+1 query patterns by statement shape."""

import asyncio
import sys
import warnings

import pytest
import monorm
from monorm import debug

pytest_plugins = ["monorm.testing", "pytester"]

SOURCE = """model Person {
  id        Int        @id
  name      String
  customers Customer[]
}
model Customer {
  id        Int    @id
  person_id Int
  person    Person @relation(fields: [person_id], references: [id])
}
"""


@pytest.fixture
async def shop():
    registry = monorm.Registry()
    models = monorm.loads(SOURCE, registry=registry, database={"provider": "sqlite"})
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    await db.create_tables()
    Person, Customer = models["Person"], models["Customer"]
    await Person.objects.using(db).insert_many([{"id": i, "name": f"p{i}"} for i in range(8)])
    await Customer.objects.using(db).insert_many([{"id": i, "person_id": i} for i in range(8)])
    yield Person, Customer, db
    await db.close()


async def test_a_loader_in_a_loop_throws_with_the_shape_the_call_site_and_the_fix(shop):
    Person, Customer, db = shop
    customers = await Customer.objects.using(db).order_by(Customer.id)
    with pytest.raises(debug.NPlusOne) as raised:
        with debug.n_plus_one(threshold=5, fail=True):
            for c in customers:
                await c.load(Customer.person)  # the call site
    report = raised.value.report
    [shape] = report.repeated
    assert shape.count == 8
    assert shape.sql.startswith("SELECT ") and '"person"' in shape.sql and "?" in shape.sql and "7" not in shape.sql
    assert shape.site.endswith("test_n_plus_one.py:45")
    assert shape.fix == "load(Customer.person)"
    assert "8 queries with one shape `SELECT " in str(raised.value)
    assert "use load(Customer.person)" in str(raised.value)


async def test_a_related_query_in_a_loop_names_load(shop):
    Person, Customer, db = shop
    people = await Person.objects.using(db).order_by(Person.id)
    with pytest.warns(debug.NPlusOneWarning, match=r"use load\(Person.customers\)") as warned:
        with debug.n_plus_one(threshold=3) as report:
            for p in people:
                await p.customers.using(db)
    assert len(warned) == 1
    assert report.repeated[0].count == 8
    assert "8 queries" in str(warned[0].message)


def line() -> int:
    """The line of the caller."""
    return sys._getframe(1).f_lineno


async def test_an_awaited_query_set_reports_the_awaiting_line_and_a_many_to_many_names_its_fix():
    source = (
        SOURCE
        + """model Tag {
  id Int @id
}
model PersonTag {
  id        Int    @id
  person_id Int
  tag_id    Int
  person    Person @relation(fields: [person_id], references: [id])
  tag       Tag    @relation(fields: [tag_id], references: [id])
}
"""
    ).replace("  customers Customer[]", "  customers Customer[]\n  tags      Tag[]      @relation(through: PersonTag)")
    registry = monorm.Registry()
    models = monorm.loads(source, registry=registry, database={"provider": "sqlite"})
    Person = models["Person"]
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    await db.create_tables()
    await Person.objects.using(db).insert_many([{"id": i, "name": f"p{i}"} for i in range(6)])
    people = await Person.objects.using(db).order_by(Person.id)
    try:
        for loop in ("related", "many", "filtered many", "query set"):
            with warnings.catch_warnings(), debug.n_plus_one(threshold=3) as report:
                warnings.simplefilter("ignore")
                for p in people:
                    if loop == "related":
                        await p.customers.using(db).all()
                        here = line() - 1  # the awaiting line above
                    elif loop == "many":
                        await p.tags.using(db).all()
                        here = line() - 1  # the awaiting line above
                    elif loop == "filtered many":
                        await p.tags.using(db).filter(models["Tag"].id >= 0)
                        here = line() - 1  # the awaiting line above
                    else:
                        await Person.objects.using(db).filter(Person.id == p.id)
                        here = line() - 1  # the awaiting line above
            [shape] = report.repeated
            assert shape.site.endswith(f"test_n_plus_one.py:{here}"), (loop, shape.site)
            fix = {
                "related": "load(Person.customers)",
                "many": "load(Person.tags)",
                "filtered many": None,
                "query set": None,
            }[loop]
            assert shape.fix == fix, (loop, shape.fix)
    finally:
        await db.close()


async def test_counts_by_shape_inside_the_scope_only_with_started_work_and_inserts(shop):
    Person, Customer, db = shop
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        with debug.n_plus_one(threshold=8, fail=True) as report:
            for i in range(8):
                await Person.objects.using(db).get(Person.id == i)
            await Person.objects.using(db).count()
        assert sorted(s.count for s in report.shapes.values()) == [1, 8]
    # Tasks started in the scope count, and so do inserts by model and fields.
    with pytest.warns(debug.NPlusOneWarning, match="3 queries"), debug.n_plus_one(threshold=2) as report:
        await asyncio.gather(*(Person.objects.using(db).filter(Person.id == i).exists() for i in range(3)))
        for i in range(3):
            await Person.objects.using(db).insert(id=100 + i, name="n")
    assert sorted(s.count for s in report.repeated) == [3, 3]
    # Outside a scope nothing is counted.
    await Person.objects.using(db).count()
    assert sum(s.count for s in report.shapes.values()) == 6
    with pytest.raises(ValueError):
        with debug.n_plus_one(threshold=0):
            pass


async def test_the_pytest_fixture_counts_the_test(shop, n_plus_one):
    Person, Customer, db = shop
    for i in range(3):
        await Person.objects.using(db).get(Person.id == i)
    assert [s.count for s in n_plus_one.shapes.values()] == [3]
    n_plus_one.threshold = 3


def test_the_pytest_fixture_fails_a_test_with_an_n_plus_one(pytester):
    pytester.makeconftest('pytest_plugins = ["monorm.testing"]')
    pytester.makepyfile(f"""
import monorm

SOURCE = {SOURCE!r}

async def test_loop(n_plus_one):
    registry = monorm.Registry()
    Person = monorm.loads(SOURCE, registry=registry, database={{"provider": "sqlite"}})["Person"]
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    await db.create_tables()
    for i in range(6):
        await Person.objects.using(db).filter(Person.id == i).first()
    await db.close()
""")
    result = pytester.runpytest("-p", "no:cacheprovider", "-o", "asyncio_mode=auto")
    result.assert_outcomes(passed=1, errors=1)
    result.stdout.fnmatch_lines(["*N+1 queries in the test:*", "*6 queries with one shape*"])


async def test_the_pages_of_one_orm_loop_count_once_and_long_sql_is_cut(shop):
    Person, Customer, db = shop
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        with debug.n_plus_one(threshold=1, fail=True):
            assert len([p async for p in Person.objects.using(db).iterate(1)]) == 8
            assert len(await Person.objects.using(db).in_bulk(range(25_000))) == 8
    # A loop in user code still counts every query, also inside a batch loop.
    with pytest.raises(debug.NPlusOne):
        with debug.n_plus_one(threshold=3, fail=True):
            async for p in Person.objects.using(db).iterate(2):
                await Customer.objects.using(db).filter(Customer.person_id == p.id).exists()
    report = debug.Report(1, {"k": debug.Shape("k", "SELECT " + "?, " * 10_000, count=2)})
    assert len(report.message()) < 600 and report.message().count("...") == 1
    assert "..." not in debug.Report(1, {"k": debug.Shape("k", "x" * 500, count=2)}).message()


async def test_nested_scopes_count_in_the_outer_scope_update_many_counts_a_changed_related_set_names_no_fix(shop):
    Person, Customer, db = shop
    people = await Person.objects.using(db).order_by(Person.id)
    by_id = Person.objects.using(db).filter(Person.id == monorm.param("id")).prepare()
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        with debug.n_plus_one(threshold=10) as outer:
            with debug.n_plus_one(threshold=10) as inner, debug.n_plus_one(threshold=10):
                for p in people[:3]:
                    await by_id(id=p.id)
            for p in people[:3]:
                await Person.objects.using(db).update_many([{"id": p.id, "name": "x"}])
            for p in people[:3]:
                await p.customers.using(db).filter(Customer.id >= 0)
    # The innermost scope's queries count in every enclosing scope.
    assert [s.count for s in inner.shapes.values()] == [3]
    counts = sorted((s.count, s.fix) for s in outer.shapes.values())
    assert [c for c, _ in counts] == [3, 3, 3]
    # A changed related query set is not a plain relation load, so it names no fix.
    assert all(fix is None for _, fix in counts)


async def test_a_block_that_raises_keeps_its_own_error(shop):
    Person, Customer, db = shop
    with pytest.raises(KeyError):
        with debug.n_plus_one(threshold=1, fail=True):
            for _ in range(3):
                await Person.objects.using(db).filter(Person.id == 1).exists()
            raise KeyError("mine")


async def test_one_update_many_call_counts_once_and_a_loop_of_insert_many_is_an_n_plus_one(shop):
    Person, Customer, db = shop
    people = [{"id": i, "name": f"q{i}"} for i in range(8)]
    # SQLite update_many batches: CASE arms + an IN list, so each batch has its own SQL text.
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        with debug.n_plus_one(threshold=5, fail=True):
            await Person.objects.using(db).update_many(people, batch_size=1)
            await Person.objects.using(db).update_many(people, batch_size=3)
    with pytest.raises(debug.NPlusOne) as raised:
        with debug.n_plus_one(threshold=5, fail=True):
            for n in range(1, 9):
                await Customer.objects.using(db).insert_many(
                    [{"id": 100 + n * 10 + i, "person_id": 0} for i in range(n)]
                )
    [shape] = raised.value.report.repeated
    assert shape.count == 8 and shape.key.startswith("insert:main.Customer:") and shape.sql.startswith("INSERT")
    with pytest.raises(debug.NPlusOne) as raised:
        with debug.n_plus_one(threshold=5, fail=True):
            for n in range(1, 9):
                await Person.objects.using(db).update_many(people[:n])
    assert [s.count for s in raised.value.report.repeated] == [8]
    assert next(iter(raised.value.report.shapes)).startswith("update_many:main.Person:")
    # Reads keep the SQL shape: a different IN size is a different shape.
    with debug.n_plus_one(threshold=5, fail=True) as report:
        for n in range(1, 9):
            await Person.objects.using(db).filter(Person.id.in_(list(range(n)))).count()
    assert not report.repeated
