"""The field adapters (`monorm.json`, `monorm.proto`, `monorm.file-storage`) through a child of `@@composition.model`,
which holds the adapted fields of its parents: end to end on PostgreSQL and SQLite."""

import json
import os
from pathlib import Path
from types import SimpleNamespace

import opendal
import pytest
from monorm_file_storage import Reference, Registry, Upload
from monorm_json import JsonError
from monorm_proto import ProtoError
from test_json_field import build
from test_proto_field import note

import monorm
from monorm import param

from shop_types import Cat, Dog  # isort: skip
from acme import note_pb2  # isort: skip

URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

SCHEMA = """model Person {
  id   Int    @id
  name String
  pet  Json?  @json.type("shop.Pet")
  pay  Bytes? @proto.message("acme.Note")
  doc  Json?  @storage.file(storage: "reports")
  @@map("adapter_person")
}

model Customer {
  x      Int?
  own    Json?   @json.type("shop.Pet")
  visits Visit[]
  @@composition.model(parent: "Person", parentRef: "person", childRef: "customer")
  @@map("adapter_customer")
}

model Vip {
  level Int?
  @@composition.model(parent: "Customer", parentRef: "base", childRef: "vip")
  @@map("adapter_vip")
}

model Visit {
  id         Int       @id
  customerId Int?
  customer   Customer? @relation(fields: [customerId], references: [id])
  @@map("adapter_visit")
}

model Plain {
  id   Int   @id
  pet  Json?
  @@map("adapter_plain")
}

model PlainChild {
  y Int?
  @@composition.model(parent: "Plain", parentRef: "plain", childRef: "child")
  @@map("adapter_plain_child")
}"""
SETTINGS = '[json.python]\n"shop" = "shop_types"\n\n[proto.python]\n"acme" = "acme.note_pb2"\n'
PLAIN_GRAND_CHILD = """

model PlainGrandChild {
  z Int?
  @@composition.model(parent: "PlainChild", parentRef: "child", childRef: "grand")
  @@map("adapter_plain_grand")
}"""
# The write statements of a composed model with no adapted field.
PLAIN_SQL = {
    "sqlite": [
        'INSERT INTO "adapter_plain" ("id", "pet") VALUES (?, ?) RETURNING "id"',
        'INSERT INTO "adapter_plain_child" ("y", "id") VALUES (?, ?) RETURNING "id"',
        'UPDATE "adapter_plain" SET "pet" = ? WHERE "id" = ?',
    ],
    "postgres": [
        'INSERT INTO "adapter_plain" ("pet", "id") VALUES ($1, $2)',
        'INSERT INTO "adapter_plain_child" ("y", "id") VALUES ($1, $2)',
        'UPDATE "adapter_plain" SET "pet" = $1 WHERE "id" = $2',
    ],
}
BAD = {"kind": "cat", "lives": 0}
MODELS = ["Person", "Customer", "Vip"]


class Storage(Registry):
    """A file registry that counts its uploads."""

    uploads = 0

    async def upload(self, *args, **kwargs):
        self.uploads += 1
        return await super().upload(*args, **kwargs)


@pytest.fixture(scope="module", params=["sqlite", "postgres"])
def built(request, tmp_path_factory):
    built = build(tmp_path_factory.mktemp("child"), SCHEMA, SETTINGS, request.param, "child")
    built.provider = request.param
    return built


@pytest.fixture
async def shop(built):
    storage = Storage({"reports": opendal.AsyncOperator("memory")})
    built.module.configure_file_storage(storage)
    try:
        db = await monorm.connect("sqlite://:memory:" if built.provider == "sqlite" else URL, registry=built.registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"database not reachable: {e}")
    await db.drop_tables()
    await db.create_tables()
    yield SimpleNamespace(module=built.module, provider=built.provider, storage=storage, db=db, qs=lambda name: getattr(built.module, name).objects.using(db))
    await db.drop_tables()
    await db.close()


def _by_name(models):
    return {name.rpartition(".")[2]: model for name, model in models.items()}


async def raw(shop, id=1, column="pet", table="adapter_person"):
    """The stored value, read without an adapter."""
    value = (await shop.db.fetch(f'SELECT "{column}" AS v FROM {table} WHERE id = {int(id)}'))[0]["v"]
    return json.loads(value) if isinstance(value, str) else value


async def content(shop, reference):
    return b"".join([chunk async for chunk in shop.storage.open(reference)])


def stored_pet(pet):
    return {"kind": "cat", "lives": pet.lives} if isinstance(pet, Cat) else {"kind": "dog", "dogName": pet.name, "nickName": pet.nick}


BAD_VALUES = [("pet", BAD, JsonError), ("pay", b"\xff\xff\xff", ProtoError), ("doc", {"junk": 1}, ValueError)]


@pytest.mark.parametrize("name", MODELS)
async def test_a_bad_value_is_refused_in_every_write_path(shop, name):
    Model, qs = getattr(shop.module, name), shop.qs(name)
    await qs.insert(id=1, name="a", pet=Cat(lives=1))
    for field, value, error in BAD_VALUES:
        row = {"id": 2, "name": "b", field: value}
        writes = {
            "insert": lambda: qs.insert(**row),
            "insert returning": lambda: qs.insert(**row).returning(),
            "insert_many": lambda: qs.insert_many([{"id": 3, "name": "c"}, row]),
            "update": lambda: qs.filter(Model.id == 1).update(**{field: value}),
            "update_many": lambda: qs.update_many([{"id": 1, field: value}]),
            "update_many update_values": lambda: qs.update_many([{"id": 1, "name": "z"}], update_values={field: value}),
            "conflict update_values": lambda: qs.insert(id=1, name="a").on_conflict(Model.id, update=True, update_values={field: value}),
            "prepared insert": lambda: qs.insert(id=2, name="b", **{field: param("v")}).prepare()(v=value),
            "prepared insert_many": lambda: qs.insert_many(param("rows", fields=[Model.id, Model.name, getattr(Model, field)])).prepare()(rows=[row]),
        }
        if name == "Person":  # the engine refuses a prepared update of a composed model
            writes["prepared update"] = lambda: qs.filter(Model.id == 1).update(**{field: param("v")}).prepare()(v=value)
        for path, write in writes.items():
            try:
                await write()
            except error:
                continue
            pytest.fail(f"{name}.{field}: {path} took a bad value")
    assert await qs.count() == 1 and await raw(shop) == {"kind": "cat", "lives": 1}


@pytest.mark.parametrize("name", MODELS)
async def test_a_good_value_is_stored_as_through_the_parent(shop, name):
    Model, qs = getattr(shop.module, name), shop.qs(name)
    rex = Dog(name="Rex", nick="r")
    await qs.insert(id=1, name="a", pet=rex, pay=note())
    await qs.insert_many([{"id": 2, "name": "b", "pet": rex, "pay": note()}, {"id": 3, "name": "c"}])
    await qs.insert(id=4, name="d", pet=param("pet"), pay=param("pay")).prepare()(pet=rex, pay=note())
    for id in (1, 2, 4):
        assert await raw(shop, id) == stored_pet(rex) and bytes(await raw(shop, id, "pay")) == note().SerializeToString()
    assert await raw(shop, 3) is None and await raw(shop, 3, "pay") is None
    await qs.filter(Model.id == 1).update(pet=Cat(lives=2), pay=note("second"))
    await qs.filter(Model.id == 2).update(pet=Cat(lives=3))
    assert await raw(shop, 1) == stored_pet(Cat(lives=2)) and bytes(await raw(shop, 1, "pay")) == note("second").SerializeToString()
    assert await raw(shop, 2) == stored_pet(Cat(lives=3))
    row = await qs.get(Model.id == 1)
    await row.update(pet=None)
    assert await raw(shop, 1) is None


@pytest.mark.parametrize("name", MODELS)
async def test_an_upload_stores_the_file(shop, name):
    Model, qs = getattr(shop.module, name), shop.qs(name)
    row = await qs.insert(id=1, name="a", doc=Upload(b"one"))
    assert isinstance(row.doc, Reference) and await content(shop, row.doc) == b"one"
    await qs.insert_many([{"id": 2, "name": "b", "doc": Upload(b"two")}, {"id": 3, "name": "c"}])
    await qs.filter(Model.id == 3).update(doc=Upload(b"three"))
    rows = await qs.order_by(Model.id)
    assert [await content(shop, r.doc) for r in rows] == [b"one", b"two", b"three"] and shop.storage.uploads == 3
    # The parent reads the same reference.
    assert [r.doc for r in await shop.qs("Person").order_by(shop.module.Person.id)] == [r.doc for r in rows]


async def test_a_read_through_a_child_gives_the_decoded_value(shop):
    m, rex = shop.module, Dog(name="Rex", nick="r")
    await shop.qs("Vip").insert(id=1, name="a", pet=rex, pay=note(), doc=Upload(b"one"), own=Cat(lives=1))
    await shop.qs("Visit").insert(id=1, customerId=1)

    def check(row):
        assert row.pet == rex and row.pay == note() and isinstance(row.doc, Reference)

    for name in MODELS:
        check(await shop.qs(name).get(getattr(m, name).id == 1))
    vip = await shop.qs("Vip").load(m.Vip.base, m.Vip.base.person).get()
    check(vip)
    check(vip.base)
    check(vip.base.person)
    assert vip.own == vip.base.own == Cat(lives=1)
    visit = await shop.qs("Visit").load(m.Visit.customer).get()
    check(visit.customer)
    assert visit.customer.own == Cat(lives=1)
    person = await shop.qs("Person").load(m.Person.customer).get()
    check(person)
    check(person.customer)
    customer = await shop.qs("Customer").load(m.Customer.visits, m.Customer.vip).get()
    check(customer.vip)
    updated = await shop.qs("Vip").filter(m.Vip.id == 1).update(level=2).returning()
    check(updated[0])


@pytest.mark.parametrize("name", ["Customer", "Vip"])
async def test_an_own_adapted_field_works_beside_the_inherited_ones(shop, name):
    qs = shop.qs(name)
    await qs.insert(id=1, name="a", pet=Cat(lives=1), own=Dog(name="Rex", nick="r"))
    assert await raw(shop) == stored_pet(Cat(lives=1))
    assert await raw(shop, column="own", table="adapter_customer") == stored_pet(Dog(name="Rex", nick="r"))
    for values in ({"own": BAD}, {"own": Cat(lives=2), "pet": BAD}):
        with pytest.raises(JsonError):
            await qs.insert(id=2, name="b", **values)
    await shop.qs("Person").insert(id=3, name="c", pet=Cat(lives=1))
    with pytest.raises(JsonError):
        await shop.qs("Customer").attach(3, {"own": BAD})
    row = await shop.qs("Customer").attach(3, {"own": Cat(lives=5)})
    assert row.own == Cat(lives=5) and row.pet == Cat(lives=1)
    assert await shop.qs("Customer").count() == 2


@pytest.mark.parametrize("name", MODELS)
async def test_a_wrong_stored_value_gives_the_error_of_the_adapter(shop, name):
    """A row that an older release stored through the child with no adapter."""
    Model, qs = getattr(shop.module, name), shop.qs(name)
    await qs.insert_many([{"id": 1, "name": "a"}, {"id": 2, "name": "b", "pet": Cat(lives=1)}])
    pay = "x'ffffff'" if shop.provider == "sqlite" else "'\\xffffff'::bytea"
    await shop.db.execute(f"""UPDATE adapter_person SET pet = '{{"kind": "fish"}}', pay = {pay}, doc = '{{"junk": 1}}' WHERE id = 1""")
    row, good = await qs.order_by(Model.id)
    for field, _, error in BAD_VALUES:
        with pytest.raises(error):
            getattr(row, field)
    assert row.name == "a" and good.pet == Cat(lives=1)
    await qs.filter(Model.id == 1).update(pet=Cat(lives=4), pay=note(), doc=None)
    fixed = await qs.get(Model.id == 1)
    assert fixed.pet == Cat(lives=4) and fixed.pay == note() and fixed.doc is None


async def test_the_registration_order_of_an_adapter_does_not_matter():
    class Upper:
        def validate(self, value):
            return None if value is None else value.lower()

        async def prepare(self, value):
            raise AssertionError

        def decode(self, stored):
            return None if stored is None else stored.upper()

    from monorm.adapters import register_field_adapter

    schema = SCHEMA[SCHEMA.index("model Plain ") :].replace("Json?", "String?") + PLAIN_GRAND_CHILD
    registry = monorm.Registry()
    m = SimpleNamespace(**_by_name(monorm.loads(schema, registry=registry, database={"provider": "sqlite"})))
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    try:
        await db.create_tables()
        await m.PlainChild.objects.using(db).insert(id=1, pet="Rex")
        row = await m.PlainChild.objects.using(db).get()
        assert row.pet == "Rex"
        # After the children exist, and after a write through one of them.
        register_field_adapter(m.Plain, "pet", Upper())
        for id, Model in ((2, m.PlainChild), (3, m.PlainGrandChild)):
            made = await Model.objects.using(db).insert(id=id, pet="Rex")
            assert made.pet == "REX" and (await Model.objects.using(db).get(Model.id == id)).pet == "REX"
            assert (await db.fetch(f"SELECT pet FROM adapter_plain WHERE id = {id}"))[0]["pet"] == "rex"
        # An adapter of the child itself wins over the inherited one.
        register_field_adapter(m.PlainChild, "pet", type("Same", (Upper,), {"decode": lambda self, stored: stored})())
        assert (await m.PlainChild.objects.using(db).get(m.PlainChild.id == 2)).pet == "rex"
        assert (await m.PlainGrandChild.objects.using(db).get(m.PlainGrandChild.id == 3)).pet == "REX"
    finally:
        await db.close()


async def test_a_child_with_no_adapted_field_keeps_its_sql(shop):
    qs, Child = shop.qs("PlainChild"), shop.module.PlainChild
    seen = []
    shop.db.on_query(lambda event: seen.append(event.sql))
    await qs.insert(id=1, pet={"a": 1}, y=1)
    await qs.filter(Child.id == 1).update(pet={"a": 2})
    row = await qs.get(Child.id == 1)
    assert row.pet == {"a": 2}
    assert [sql for sql in seen if not sql.startswith("SELECT")] == PLAIN_SQL[shop.provider]


async def test_the_admin_saves_the_inherited_field_of_a_child(tmp_path):
    from monorm import admin

    schema = SCHEMA[SCHEMA.index("model Plain ") :].replace("Json?", 'Json? @json.type("shop.Pet")')
    built = build(tmp_path, schema, '[json.python]\n"shop" = "shop_types"\n', "sqlite", "child_admin", apps='admin = "app:monorm-admin"\n')
    db = await monorm.connect("sqlite://:memory:", registry=built.registry, default=False)
    try:
        await db.create_tables()
        rex, path, shop = {"kind": "dog", "dogName": "Rex", "nickName": "r"}, "/admin/api/resources/main.PlainChild", SimpleNamespace(db=db)
        await built.module.PlainChild.objects.using(db).insert(id=1, pet=Dog(name="Rex", nick="r"))
        site = admin.Admin(built.registry)
        site.register(built.module.PlainChild, {})
        client = site.test_client(db, user={"key": 1, "is_superuser": True})
        body = (await client.get(f"{path}/1")).json()
        assert body["values"][[f["label"] for f in body["fields"]].index("pet")] == rex
        cat = {"kind": "cat", "lives": 3}
        saved = await client.patch(f"{path}/1", json={"set": {"pet": cat}, "loaded": {"pet": rex}})
        assert saved.status == 200, saved.text
        assert await raw(shop, table="adapter_plain") == cat
        assert (await client.patch(f"{path}/1", json={"set": {"pet": BAD}, "loaded": {"pet": cat}})).status == 422
        assert (await client.post(path, json={"set": {"id": 2, "pet": BAD}})).status == 422
        created = await client.post(path, json={"set": {"id": 2, "pet": rex}})
        assert created.status == 201, created.text
        assert [await raw(shop, id, table="adapter_plain") for id in (1, 2)] == [cat, rex]
    finally:
        await db.close()


def test_the_types_of_a_child_name_the_adapter_types(built):
    stub = (Path(built.module.__file__).with_suffix(".pyi")).read_text()
    person, customer, vip = (stub.split(f"\nclass {name}(")[1].split("\nclass ")[0] for name in MODELS)
    for field in ("pet", "pay", "doc"):
        line = next(line for line in person.splitlines() if line.strip().startswith(f"{field}:"))
        assert line in customer.splitlines() and line in vip.splitlines(), field
