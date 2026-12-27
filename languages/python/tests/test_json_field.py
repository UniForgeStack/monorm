"""The `json` extension: `@json.type("pkg.Type")` on a `Json` field, end to end on PostgreSQL and SQLite."""

import datetime
import importlib.util
import json
import os
import subprocess
import sys
import traceback
from decimal import Decimal
from pathlib import Path
from types import SimpleNamespace

import pytest

import monorm
from monorm import QueryError, SchemaError, param
from monorm.__main__ import main as cli
from monorm_json import JsonError

GENERATED = Path(__file__).parent / "json_gen"
FIXTURE = Path(__file__).parents[3] / "fixtures" / "json-types"
sys.path.insert(0, str(GENERATED))  # the generated types import as `shop_types`

from shop_types import Cat, Dog, Meta, Role  # noqa: E402

URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

SCHEMA = """model JsonOwner {
  id    Int   @id
  pet   Json? @json.type("shop.Pet")
  role  Json? @json.type("shop.Role")
  plain Json?
  tagId Int?
  tag   JsonTag? @relation(fields: [tagId], references: [id])
  @@map("json_owner")
}

model JsonTag {
  id    Int   @id
  pet   Json  @json.type("shop.Pet")
  owners JsonOwner[]
  @@map("json_tag")
}

model JsonBag {
  id      Int   @id
  tags    Json  @json.type("shop.Tags")
  sku     Json? @json.type("shop.Sku")
  kennels Json? @json.type("shop.Kennels")
  prices  Json? @json.type("shop.Prices")
  meta    Json? @json.type("shop.Meta")
  @@map("json_bag")
}"""
SETTINGS = '[json.python]\n"shop" = "shop_types"\n'
SECRET = "hunter2-secret"


def build(root: Path, schema: str, settings: str, provider: str, name: str = "models", apps: str = "") -> SimpleNamespace:
    """Run `monorm generate` in `root` and import the generated models into a fresh registry."""
    database = '[database]\nprovider = "sqlite"\n' if provider == "sqlite" else ""
    (root / "schema.prisma").write_text(schema)
    (root / "monorm.toml").write_text(settings + database + '[apps]\nmain = "schema.prisma"\n' + apps)
    cwd = Path.cwd()
    os.chdir(root)
    try:
        assert cli(["generate"]) == 0
    finally:
        os.chdir(cwd)
    registry = monorm.Registry()
    previous = monorm.model.registry
    monorm.model.registry = registry
    # The installed apps of the project are modules of `monorm_apps` beside the settings file.
    for loaded in [m for m in sys.modules if m == "monorm_apps" or m.startswith("monorm_apps.")]:
        del sys.modules[loaded]
    sys.path.insert(0, str(root))
    try:
        spec = importlib.util.spec_from_file_location(f"json_models_{name}", root / "schema.py")
        assert spec and spec.loader
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        registry.prepare()
    finally:
        monorm.model.registry = previous
        sys.path.remove(str(root))
    return SimpleNamespace(module=module, registry=registry, root=root)


@pytest.fixture(params=["sqlite", "postgres"])
async def owner(request, tmp_path):
    built = build(tmp_path, SCHEMA, SETTINGS, request.param)
    try:
        db = await monorm.connect("sqlite://:memory:" if request.param == "sqlite" else URL, registry=built.registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"database not reachable: {e}")
    await db.drop_tables()
    await db.create_tables()
    Owner = built.module.JsonOwner
    yield Owner, Owner.objects.using(db), db
    await db.drop_tables()
    await db.close()


async def raw(db, id=1, column="pet"):
    """The JSON in the column, read without the validator."""
    value = (await db.fetch(f'SELECT CAST("{column}" AS TEXT) AS v FROM json_owner WHERE id = {int(id)}'))[0]["v"]
    return None if value is None else json.loads(value)


async def put_raw(qs, db, values):
    """Rows 1, 2, ... whose `pet` holds JSON that the validator did not check."""
    await qs.insert_many([{"id": i, "plain": v} for i, v in enumerate(values, 1)])
    await db.execute("UPDATE json_owner SET pet = plain")


BORN = datetime.datetime(2020, 1, 2, 3, 4, 5, tzinfo=datetime.timezone.utc)


async def test_each_union_member_makes_a_round_trip(owner):
    Owner, qs, db = owner
    dog = Dog(name="Rex", nick="r", born=BORN, cost=Decimal("12.50"), chip=2**60)
    inserted = await qs.insert(id=1, pet=Cat(lives=9), role=Role.admin)
    assert isinstance(inserted.pet, Cat)
    await qs.insert(id=2, pet=dog)
    cat_row, dog_row = await qs.order_by(Owner.id)
    assert isinstance(cat_row.pet, Cat) and cat_row.pet.lives == 9 and cat_row.role is Role.admin
    loaded = dog_row.pet
    assert isinstance(loaded, Dog) and dog_row.role is None
    assert (loaded.name, loaded.nick, loaded.born, loaded.cost, loaded.chip) == ("Rex", "r", BORN, Decimal("12.50"), 2**60)
    assert await raw(db, 1) == {"kind": "cat", "lives": 9}
    written = await raw(db, 2)
    assert (written["dogName"], written["nickName"], written["cost"]) == ("Rex", "r", "12.50") and "name" not in written


async def test_plain_json_gets_the_same_check_as_a_value(owner):
    Owner, qs, db = owner
    await qs.insert(id=1, pet={"kind": "dog", "dogName": "Rex", "nickName": "r", "born": "2020-01-02T03:04:05Z"})
    row = await qs.get(Owner.id == 1)
    assert isinstance(row.pet, Dog) and (row.pet.name, row.pet.nick, row.pet.born) == ("Rex", "r", BORN)
    with pytest.raises(JsonError):
        await qs.insert(id=2, pet={"kind": "dog", "name": "Rex"})
    # A value that a read gave can be written again.
    await qs.filter(Owner.id == 1).update(pet=row.pet)
    assert (await raw(db))["nickName"] == "r"


async def test_bulk_writes_check_every_row(owner):
    Owner, qs, _ = owner
    await qs.insert_many([{"id": i, "pet": Cat(lives=i)} for i in range(1, 5)])
    await qs.update_many([{"id": 1, "pet": Dog(name="a")}, {"id": 2, "pet": None}])
    await qs.filter(Owner.id == 3).update(pet=Cat(lives=30))
    rows = [r.pet for r in await qs.order_by(Owner.id)]
    assert isinstance(rows[0], Dog) and rows[1] is None and [rows[2].lives, rows[3].lives] == [30, 4]
    with pytest.raises(JsonError):
        await qs.insert_many([{"id": 8, "pet": Cat(lives=1)}, {"id": 9, "pet": {"kind": "cat", "lives": 0}}])
    with pytest.raises(JsonError):
        await qs.update_many([{"id": 3, "pet": Cat(lives=1)}, {"id": 4, "pet": {"kind": "cat", "lives": 0}}])
    assert await qs.count() == 4 and (await qs.get(Owner.id == 3)).pet.lives == 30


async def test_a_conflict_update_value_goes_through_the_adapter(owner):
    Owner, qs, db = owner
    await qs.insert(id=1, pet=Cat(lives=1))
    for write in (lambda: qs.insert(id=1, pet=Cat(lives=1)), lambda: qs.insert_many([{"id": 1, "pet": Cat(lives=1)}, {"id": 2}])):
        with pytest.raises(JsonError):
            await write().on_conflict(Owner.id, update=True, update_values={"pet": {"kind": "cat", "lives": 0}})
        assert await raw(db) == {"kind": "cat", "lives": 1} and await qs.count() == 1
    await qs.insert(id=1).on_conflict(Owner.id, update=True, update_values={"pet": Dog(name="Rex", nick="r")})
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"}
    await qs.insert_many([{"id": 1}, {"id": 2}]).on_conflict(Owner.id, update=True, update_values={"pet": Cat(lives=3)})
    assert await raw(db) == {"kind": "cat", "lives": 3}
    await qs.insert(id=1).on_conflict(Owner.id, update=True, update_values={"pet": None})
    assert await raw(db) is None


async def test_an_update_many_update_value_goes_through_the_adapter(owner):
    Owner, qs, db = owner
    await qs.insert_many([{"id": 1, "pet": Cat(lives=1)}, {"id": 2}])
    with pytest.raises(JsonError):
        await qs.update_many([{"id": 1, "plain": None}, {"id": 2, "plain": None}], update_values={"pet": {"kind": "cat", "lives": 0}})
    assert await raw(db) == {"kind": "cat", "lives": 1}
    await qs.update_many([{"id": 1, "plain": None}, {"id": 2, "plain": None}], update_values={"pet": Dog(name="Rex", nick="r")})
    assert [await raw(db, id=i) for i in (1, 2)] == [{"kind": "dog", "dogName": "Rex", "nickName": "r"}] * 2
    prepared = qs.update_many(param("rows", fields=[Owner.id, Owner.plain]), update_values={"pet": Cat(lives=3)}).prepare()
    await prepared(rows=[{"id": 1, "plain": None}, {"id": 2, "plain": None}])
    assert [await raw(db, id=i) for i in (1, 2)] == [{"kind": "cat", "lives": 3}] * 2
    with pytest.raises(JsonError):
        qs.update_many(param("rows", fields=[Owner.id, Owner.plain]), update_values={"pet": {"kind": "cat", "lives": 0}}).prepare()


async def test_a_prepared_insert_many_row_goes_through_the_adapter(owner):
    Owner, qs, db = owner
    add = qs.insert_many(param("rows", fields=[Owner.id, Owner.pet])).prepare()
    with pytest.raises(JsonError):
        await add(rows=[{"id": 1, "pet": Dog(name="Rex", nick="r")}, {"id": 2, "pet": {"kind": "cat", "lives": 0}}])
    assert await qs.count() == 0
    await add(rows=[{"id": 1, "pet": Dog(name="Rex", nick="r")}, {"id": 2, "pet": None}])
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"} and await raw(db, id=2) is None


async def test_a_prepared_update_many_row_goes_through_the_adapter(owner):
    Owner, qs, db = owner
    await qs.insert_many([{"id": 1, "pet": Cat(lives=1)}, {"id": 2, "pet": Cat(lives=1)}])
    change = qs.update_many(param("rows", fields=[Owner.id, Owner.pet])).prepare()
    with pytest.raises(JsonError):
        await change(rows=[{"id": 1, "pet": Dog(name="Rex", nick="r")}, {"id": 2, "pet": {"kind": "cat", "lives": 0}}])
    assert [await raw(db, id=i) for i in (1, 2)] == [{"kind": "cat", "lives": 1}] * 2
    await change(rows=[{"id": 1, "pet": Dog(name="Rex", nick="r")}, {"id": 2, "pet": None}])
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"} and await raw(db, id=2) is None


async def test_a_prepared_single_write_goes_through_the_adapter(owner):
    Owner, qs, db = owner
    add = qs.insert(id=param("id"), pet=param("value")).prepare()
    with pytest.raises(JsonError):
        await add(id=1, value={"kind": "cat", "lives": 0})
    assert await qs.count() == 0
    await add(id=1, value=Dog(name="Rex", nick="r"))
    await add(id=2, value=None)
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"} and await raw(db, id=2) is None
    change = qs.filter(Owner.id == param("id")).update(pet=param("value")).prepare()
    with pytest.raises(JsonError):
        await change(id=1, value={"kind": "cat", "lives": 0})
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"}
    await change(id=1, value=Cat(lives=3))
    assert await raw(db) == {"kind": "cat", "lives": 3}
    upsert = qs.insert(id=param("id")).on_conflict(Owner.id, update=True, update_values={"pet": param("value")}).prepare()
    with pytest.raises(JsonError):
        await upsert(id=1, value={"kind": "cat", "lives": 0})
    assert await raw(db) == {"kind": "cat", "lives": 3}
    await upsert(id=1, value=Dog(name="Rex", nick="r"))
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"}


async def test_an_update_value_takes_excluded_and_no_expression(owner):
    Owner, qs, db = owner
    await qs.insert(id=1, pet=Cat(lives=1))
    await qs.insert(id=1, pet=Dog(name="Rex", nick="r")).on_conflict(Owner.id, update=True, update_values={"pet": monorm.excluded(Owner.pet)})
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"}
    for value in (Owner.plain, monorm.excluded(Owner.plain)):
        with pytest.raises(ValueError, match="JsonOwner.pet: an adapted field takes no expression"):
            await qs.insert(id=1).on_conflict(Owner.id, update=True, update_values={"pet": value})
        with pytest.raises(ValueError, match="JsonOwner.pet: an adapted field takes no expression"):
            await qs.update_many([{"id": 1, "plain": None}], update_values={"pet": value})
    assert await raw(db) == {"kind": "dog", "dogName": "Rex", "nickName": "r"}


async def test_a_broken_rule_is_refused_on_write_and_loads_on_read(owner):
    Owner, qs, db = owner
    for bad in (Cat(lives=0), {"kind": "cat", "lives": 0}):
        with pytest.raises(JsonError, match=r"JsonOwner\.pet: the value is not a valid shop\.Pet") as caught:
            await qs.insert(id=1, pet=bad)
        assert (caught.value.model, caught.value.field) == ("JsonOwner", "pet")
        assert [i.path[-1] for i in caught.value.issues] == ["lives"]
    assert await qs.count() == 0
    await put_raw(qs, db, [{"kind": "cat", "lives": 0}])
    assert (await qs.get(Owner.id == 1)).pet.lives == 0


async def test_a_wrong_shape_or_an_unknown_member_raises_on_read(owner):
    Owner, qs, db = owner
    await put_raw(qs, db, [{"kind": "cat", "lives": "many"}, {"kind": "bird"}, {"kind": "dog", "dogName": "Rex", "nick": "r"}])
    for id in (1, 2, 3):
        with pytest.raises(JsonError, match=r"JsonOwner\.pet: the stored JSON does not have the shape of shop\.Pet") as caught:
            _ = (await qs.get(Owner.id == id)).pet
        assert caught.value.issues


async def test_a_stored_key_that_the_type_forbids_loads_and_the_next_write_drops_it(owner):
    Owner, qs, db = owner
    old = {"kind": "cat", "lives": 2, "color": SECRET}
    with pytest.raises(JsonError) as caught:
        await qs.insert(id=1, pet=old)
    assert [(i.code, i.path[-1]) for i in caught.value.issues] == [("extra", "color")]
    await put_raw(qs, db, [old])
    row = await qs.get(Owner.id == 1)
    assert row.pet == Cat(lives=2)
    assert await raw(db) == old
    await qs.filter(Owner.id == 1).update(pet=row.pet)
    assert await raw(db) == {"kind": "cat", "lives": 2}


async def test_null_skips_the_validator(owner):
    Owner, qs, db = owner
    await qs.insert_many([{"id": 1, "pet": None}, {"id": 2, "pet": Cat(lives=1)}])
    assert (await qs.get(Owner.id == 1)).pet is None and await raw(db) is None
    assert await qs.filter(Owner.pet.is_null()).select(Owner.id).scalars() == [1]


async def test_a_required_field_takes_no_null_and_refuses_a_stored_json_null(owner):
    _, _, db = owner
    Tag = db.registry.get("main.JsonTag")
    qs = Tag.objects.using(db)
    await qs.insert_many([{"id": 1, "pet": Cat(lives=1)}, {"id": 2, "pet": Dog(name="Rex")}])
    assert [type(row.pet) for row in await qs.order_by(Tag.id)] == [Cat, Dog]
    with pytest.raises(JsonError, match=r"JsonTag\.pet: the value is not a valid shop\.Pet"):
        await qs.insert(id=3, pet={"kind": "cat"})
    with pytest.raises(monorm.DatabaseError):
        await qs.insert(id=3, pet=None)
    await db.execute("UPDATE json_tag SET pet = 'null' WHERE id = 1")
    with pytest.raises(JsonError, match=r"JsonTag\.pet: the stored JSON does not have the shape of shop\.Pet"):
        _ = (await qs.get(Tag.id == 1)).pet
    assert isinstance((await qs.get(Tag.id == 2)).pet, Dog)


async def test_an_absent_relation_with_a_required_field_loads_as_null(owner):
    Owner, qs, db = owner
    await db.registry.get("main.JsonTag").objects.using(db).insert(id=1, pet=Cat(lives=1))
    await qs.insert_many([{"id": 1, "tagId": 1}, {"id": 2, "tagId": None}])
    rows = await qs.load(Owner.tag).order_by(Owner.id)
    assert [row.tag and row.tag.pet for row in rows] == [Cat(lives=1), None]


async def test_a_json_null_of_a_nullable_field_loads_as_null(owner):
    Owner, qs, db = owner
    await qs.insert(id=1, pet=Cat(lives=1))
    await db.execute("UPDATE json_owner SET pet = 'null'")
    assert (await qs.get(Owner.id == 1)).pet is None


async def test_json_filters_work_and_an_expression_write_is_refused(owner):
    Owner, qs, db = owner
    await qs.insert_many([{"id": 1, "pet": Cat(lives=9)}, {"id": 2, "pet": Dog(name="Rex")}])
    if "sqlite" not in repr(db):
        assert await qs.filter(Owner.pet["kind"].as_text() == "dog").select(Owner.id).scalars() == [2]
    assert await qs.filter(Owner.pet.is_not_null()).count() == 2
    with pytest.raises((JsonError, QueryError, ValueError), match="takes no expression"):
        await qs.filter(Owner.id == 1).update(pet=Owner.pet.json_merge({"lives": 0}))
    assert await raw(db) == {"kind": "cat", "lives": 9}


async def test_a_named_type_of_a_list_or_a_scalar_is_the_top_of_the_json(owner):
    _, _, db = owner
    Bag = db.registry.get("main.JsonBag")
    qs = Bag.objects.using(db)

    async def stored(column: str, id: int):
        return json.loads((await db.fetch(f"SELECT CAST({column} AS TEXT) AS v FROM json_bag WHERE id = {id}"))[0]["v"])

    inserted = await qs.insert(id=1, tags=["a", "b"], sku=" ABC-1 ", kennels=[[Cat(lives=9), None], []])
    assert (inserted.tags, inserted.sku) == (["a", "b"], "ABC-1")
    await qs.insert_many([{"id": 2, "tags": []}, {"id": 3, "tags": ["c"], "sku": "XYZ-2", "kennels": [[{"kind": "dog", "dogName": "Rex"}]]}])
    first, second, third = await qs.order_by(Bag.id)
    assert (first.tags, first.sku, first.kennels) == (["a", "b"], "ABC-1", [[Cat(lives=9), None], []])
    assert (second.tags, second.sku, second.kennels) == ([], None, None)
    assert third.kennels == [[Dog(name="Rex")]]
    assert (await stored("tags", 1), await stored("sku", 1)) == (["a", "b"], "ABC-1")
    assert await stored("kennels", 3) == [[{"kind": "dog", "dogName": "Rex"}]]

    await qs.filter(Bag.id == 2).update(tags=["b", "d"], sku="DEF-4", kennels=third.kennels)
    await qs.update_many([{"id": 1, "tags": ["e"]}, {"id": 3, "tags": ["b"]}])
    assert [row.tags for row in await qs.order_by(Bag.id)] == [["e"], ["b", "d"], ["b"]]
    assert await qs.filter(Bag.tags.json_contains(["b"])).order_by(Bag.id).select(Bag.id).scalars() == [2, 3]
    assert await qs.filter(Bag.kennels.json_contains([[{"dogName": "Rex"}]])).order_by(Bag.id).select(Bag.id).scalars() == [2, 3]
    if "sqlite" not in repr(db):
        assert await qs.filter(Bag.tags[0].as_text() == "b").order_by(Bag.id).select(Bag.id).scalars() == [2, 3]

    for column, bad, issues in (
        ("tags", ["a", "b", "c", "d"], [((), "length")]),
        ("tags", ["a", 1], [((1,), "type")]),
        ("tags", {"0": "a"}, [((), "type")]),
        ("sku", "abc", [((), "pattern")]),
        ("kennels", [[None], [Cat(lives=0)]], [((1, 0, "lives"), "range")]),
    ):
        with pytest.raises(JsonError, match=rf"JsonBag\.{column}: the value is not a valid shop\.") as caught:
            await qs.filter(Bag.id == 1).update(**{column: bad})
        assert [(issue.path, issue.code) for issue in caught.value.issues] == issues
    await db.execute("""UPDATE json_bag SET sku = '"old"', kennels = '[[], 5]' WHERE id = 1""")
    old = await qs.get(Bag.id == 1)
    assert (old.tags, old.sku) == (["e"], "old")
    with pytest.raises(JsonError, match=r"JsonBag\.kennels: the stored JSON does not have the shape of shop\.Kennels") as caught:
        _ = old.kennels
    assert [issue.path for issue in caught.value.issues] == [(1,)]


async def test_a_map_and_the_extra_keys_stay_after_a_write_and_a_read(owner):
    _, _, db = owner
    Bag = db.registry.get("main.JsonBag")
    qs = Bag.objects.using(db)
    wire = {"noteText": "n", "counts": {"": {"noteText": None, "x": 1}, "a": None}, "z": [1, {"y": None}], "constructor": "c"}
    meta = Meta(note="n", counts={"": Meta(note=None, extra={"x": 1}), "a": None}, extra={"z": [1, {"y": None}], "constructor": "c"})

    async def stored(id: int):
        row = (await db.fetch(f"SELECT CAST(prices AS TEXT) AS p, CAST(meta AS TEXT) AS m FROM json_bag WHERE id = {id}"))[0]
        return json.loads(row["p"]), json.loads(row["m"])

    await qs.insert_many([{"id": 1, "tags": [], "prices": {"b": Decimal("1.50"), "": "2"}, "meta": meta}, {"id": 2, "tags": [], "prices": {}, "meta": wire}])
    first, second = await qs.order_by(Bag.id)
    assert (first.prices, second.prices) == ({"b": Decimal("1.50"), "": Decimal(2)}, {})
    assert first.meta == second.meta == meta
    assert await stored(1) == ({"b": "1.50", "": "2"}, wire)

    # A program that does not know the type wrote one more key.
    more = {**wire, "new": {"deep": [True]}}
    await db.execute(f"UPDATE json_bag SET meta = '{json.dumps(more)}' WHERE id = 1")
    row = await qs.get(Bag.id == 1)
    assert row.meta.extra["new"] == {"deep": [True]}
    row.meta.note = "changed"
    await qs.filter(Bag.id == 1).update(prices={**row.prices, "c": 3}, meta=row.meta)
    assert await stored(1) == ({"b": "1.50", "": "2", "c": "3"}, {**more, "noteText": "changed"})

    for column, bad, issues in (
        ("prices", {"a": 1, "b": "x"}, [(("b",), "type")]),
        ("meta", {"noteText": "n", "note": "m"}, [(("note",), "extra")]),
        ("meta", {"noteText": "n", "counts": {"a": {}}}, [(("counts", "a", "noteText"), "required")]),
    ):
        with pytest.raises(JsonError, match=rf"JsonBag\.{column}: the value is not a valid shop\.") as caught:
            await qs.filter(Bag.id == 1).update(**{column: bad})
        assert [(issue.path, issue.code) for issue in caught.value.issues] == issues


def everything(error: BaseException) -> str:
    """Every text that a log can take from an error, with its chain."""
    parts, seen = ["".join(traceback.format_exception(error))], set()
    todo: list[BaseException | None] = [error]
    while todo:
        e = todo.pop()
        if e is None or id(e) in seen:
            continue
        seen.add(id(e))
        parts += [str(e), repr(e), repr(e.args), repr(vars(e))]
        todo += [e.__cause__, e.__context__]
    return "\n".join(parts)


class Unserialisable:
    def __repr__(self) -> str:
        return SECRET


async def test_the_error_does_not_hold_the_value(owner):
    Owner, qs, db = owner
    bad = [{"kind": "cat", "lives": SECRET}, {"kind": SECRET}, SECRET, [SECRET], {"kind": "dog", "dogName": Unserialisable()}, Unserialisable(), Cat(lives=SECRET)]  # type: ignore[arg-type]
    for value in bad:
        with pytest.raises(JsonError) as caught:
            await qs.insert(id=1, pet=value)
        assert SECRET not in everything(caught.value)
        assert caught.value.__cause__ is None and caught.value.__context__ is None
    await put_raw(qs, db, [{"kind": SECRET}, {"kind": "cat", "lives": SECRET}])
    for id in (1, 2):
        with pytest.raises(JsonError) as caught:
            _ = (await qs.get(Owner.id == id)).pet
        assert SECRET not in everything(caught.value)


def test_a_type_without_a_package_map_entry_is_a_schema_error(tmp_path, capfd):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "monorm.toml").write_text('[json.python]\n"other" = "other_types"\n')
    cwd = Path.cwd()
    os.chdir(tmp_path)
    try:
        assert cli(["generate"]) != 0
    finally:
        os.chdir(cwd)
    error = capfd.readouterr().err
    assert "shop.Pet" in error and "json.python" in error
    assert not (tmp_path / "schema.py").exists()


async def test_a_module_without_the_type_names_the_type(tmp_path, monkeypatch):
    (tmp_path / "hand_written.py").write_text("class Pet: ...\n")
    monkeypatch.syspath_prepend(str(tmp_path))
    schema = 'model JsonBad {\n id Int @id\n a Json? @json.type("shop.Bird")\n b Json? @json.type("hand.Pet")\n}'
    built = build(tmp_path, schema, SETTINGS + '"hand" = "hand_written"\n', "sqlite", "bad")
    db = await monorm.connect("sqlite://:memory:", registry=built.registry, default=False)
    try:
        await db.create_tables()
        qs = built.module.JsonBad.objects.using(db)
        with pytest.raises(JsonError, match=r"JsonBad\.a: shop_types has no type Bird"):
            await qs.insert(id=1, a={})
        with pytest.raises(JsonError, match=r"JsonBad\.b: hand_written is not a generated module of the validator"):
            await qs.insert(id=1, b={})
    finally:
        await db.close()
        sys.modules.pop("hand_written", None)


def test_without_the_validator_package_the_generated_types_do_not_import(tmp_path):
    code = "import sys; sys.modules['vali'] = None; import monorm_json.model; import shop_types"
    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True, env={**os.environ, "PYTHONPATH": str(GENERATED)}, timeout=60)
    assert done.returncode != 0 and "ModuleNotFoundError" in done.stderr and "shop_types.py" in done.stderr


@pytest.mark.parametrize(
    "fields, match",
    [
        ('body Json[] @json.type("a.B")', "list|Json"),
        ('body String? @json.type("a.B")', "a Json field is required"),
        ('body Bytes? @json.type("a.B")', "a Json field is required"),
        ('body Json? @json.type("B")', "full type name"),
    ],
)
def test_a_field_that_cannot_hold_the_type_is_refused_by_the_schema(fields, match):
    with pytest.raises(SchemaError, match=match):
        monorm.loads(f"model M {{\n id Int @id\n {fields}\n}}", registry=monorm.Registry(), database={"provider": "sqlite"})


def test_the_generated_stub_types_the_field_as_the_generated_type(tmp_path):
    built = build(tmp_path, SCHEMA, SETTINGS, "sqlite", "stub")
    stub = (built.root / "schema.pyi").read_text()
    assert "import shop_types as _pm0" in stub
    assert "pet: f.Json[_pm0.Pet | None]" in stub and "role: f.Json[_pm0.Role | None]" in stub
    assert "pet: f.Json[_pm0.Pet]" in stub
    assert "tags: f.Json[_pm0.Tags]" in stub and "sku: f.Json[_pm0.Sku | None]" in stub
    assert "prices: f.Json[_pm0.Prices | None]" in stub and "meta: f.Json[_pm0.Meta | None]" in stub


def test_the_generated_types_are_current():
    done = subprocess.run([sys.executable, "-m", "vali", "generate", "--check"], cwd=FIXTURE, capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, done.stdout + done.stderr


@pytest.fixture
async def admin_client(tmp_path):
    from monorm import admin

    built = build(tmp_path, SCHEMA, SETTINGS, "sqlite", "admin", apps='admin = "app:monorm-admin"\n')
    db = await monorm.connect("sqlite://:memory:", registry=built.registry, default=False)
    await db.create_tables()
    model = built.module.JsonOwner
    await model.objects.using(db).insert(id=1, pet=Dog(name="Rex", cost=Decimal("2.50")))
    site = admin.Admin(built.registry)
    site.register(model, {})
    client = site.test_client(db, user={"key": 1, "is_superuser": True})
    yield SimpleNamespace(client=client, model=model, db=db, path="/admin/api/resources/main.JsonOwner")
    await db.close()


REX = {"kind": "dog", "dogName": "Rex", "cost": "2.50"}


async def test_the_admin_shows_and_saves_the_stored_json(admin_client):
    c = admin_client
    body = (await c.client.get(f"{c.path}/1")).json()
    assert body["values"][[f["label"] for f in body["fields"]].index("pet")] == REX
    edited = {"kind": "cat", "lives": 3}
    saved = await c.client.patch(f"{c.path}/1", json={"set": {"pet": edited}, "loaded": {"pet": REX}})
    assert saved.status == 200, saved.text
    row = await c.model.objects.using(c.db).get(c.model.id == 1)
    assert isinstance(row.pet, Cat) and row.pet.lives == 3
    created = await c.client.post(c.path, json={"set": {"id": 2, "pet": REX}})
    assert created.status == 201, created.text


async def test_an_admin_edit_that_breaks_the_type_shows_an_error_and_writes_nothing(admin_client):
    c = admin_client
    for bad in ({"kind": "cat", "lives": 0}, {"kind": SECRET}):
        refused = await c.client.patch(f"{c.path}/1", json={"set": {"pet": bad}, "loaded": {"pet": REX}})
        assert refused.status == 422, refused.text
        assert "JsonOwner.pet" in json.dumps(refused.json()["form"]) and SECRET not in refused.text
        created = await c.client.post(c.path, json={"set": {"id": 2, "pet": bad}})
        assert created.status == 422, created.text
    assert await raw(c.db) == REX and await c.model.objects.using(c.db).count() == 1
