"""The `proto` extension: `@proto.message("pkg.Msg")` on a `Bytes` field, end to end on PostgreSQL and SQLite."""

import importlib.util
import os
import sys
import textwrap
from pathlib import Path
from types import SimpleNamespace

import pytest

import monorm
from monorm import QueryError, SchemaError, param
from monorm.__main__ import main as cli
from monorm_proto import ProtoError, proto_codec

GENERATED = Path(__file__).parent / "proto_gen"
sys.path.insert(0, str(GENERATED))  # the generated message classes import as `acme.note_pb2`

from acme import note_pb2  # noqa: E402
from acme.billing import invoice_pb2  # noqa: E402

URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

SCHEMA = """model ProtoEvent {
  id      Int    @id
  payload Bytes? @proto.message("acme.Note")
  inner   Bytes? @proto.message("acme.Outer.Inner")
  bill    Bytes? @proto.message("acme.billing.Invoice")
  raw     Bytes?
  @@map("proto_event")
}"""
SETTINGS = '[proto.python]\n"acme" = "acme.note_pb2"\n"acme.billing" = "acme.billing.invoice_pb2"\n'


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
        spec = importlib.util.spec_from_file_location(f"proto_models_{name}", root / "schema.py")
        assert spec and spec.loader
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        registry.prepare()
    finally:
        monorm.model.registry = previous
        sys.path.remove(str(root))
    return SimpleNamespace(module=module, registry=registry, root=root)


@pytest.fixture(params=["sqlite", "postgres"])
async def event(request, tmp_path):
    built = build(tmp_path, SCHEMA, SETTINGS, request.param)
    try:
        db = await monorm.connect("sqlite://:memory:" if request.param == "sqlite" else URL, registry=built.registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"database not reachable: {e}")
    await db.drop_tables()
    await db.create_tables()
    Event = built.module.ProtoEvent
    yield Event, Event.objects.using(db), db
    await db.drop_tables()
    await db.close()


def note(title="first", priority=3, tags=("a", "b"), label=None):
    value = note_pb2.Note(title=title, priority=priority, tags=list(tags))
    if label is not None:
        value.inner.label = label
    return value


async def stored(db, column="payload", id=1):
    """The bytes in the column, read without the codec."""
    return (await db.fetch(f'SELECT "{column}" AS v FROM proto_event WHERE id = {int(id)}'))[0]["v"]


async def test_proto_round_trip(event):
    Event, qs, db = event
    row = await qs.insert(id=1, payload=note(label="deep"), inner=note_pb2.Outer.Inner(label="in"), bill=invoice_pb2.Invoice(number="n-1", cents=250))
    assert isinstance(row.payload, note_pb2.Note)
    loaded = await qs.get(Event.id == 1)
    assert loaded.payload == note(label="deep")
    assert loaded.inner == note_pb2.Outer.Inner(label="in")
    assert loaded.bill == invoice_pb2.Invoice(number="n-1", cents=250)
    assert loaded.raw is None
    assert bytes(await stored(db)) == note(label="deep").SerializeToString()


async def test_a_null_and_an_empty_message_differ(event):
    Event, qs, db = event
    await qs.insert_many([{"id": 1, "payload": None}, {"id": 2, "payload": note_pb2.Note()}])
    rows = {r.id: r.payload for r in await qs.order_by(Event.id)}
    assert rows[1] is None and rows[2] == note_pb2.Note()
    assert bytes(await stored(db, id=2)) == b""


async def test_bulk_writes_encode_every_row(event):
    Event, qs, _ = event
    await qs.insert_many([{"id": i, "payload": note(title=f"t{i}", priority=i)} for i in range(1, 6)])
    assert [r.payload.title for r in await qs.order_by(Event.id)] == ["t1", "t2", "t3", "t4", "t5"]
    await qs.filter(Event.id > 3).update(payload=note(title="late"))
    await qs.filter(Event.id == 1).update(payload=None)
    got = {r.id: r.payload for r in await qs.order_by(Event.id)}
    assert got[1] is None and got[2].title == "t2" and got[4].title == "late" and got[5].title == "late"
    await qs.update_many([{"id": 2, "payload": note(title="two")}, {"id": 3, "payload": note(title="three")}])
    assert [r.payload.title for r in await qs.filter(Event.id.in_([2, 3])).order_by(Event.id)] == ["two", "three"]


async def test_a_conflict_update_value_goes_through_the_adapter(event):
    Event, qs, db = event
    await qs.insert(id=1, payload=note(title="old"))
    for write in (lambda: qs.insert(id=1, payload=note(title="old")), lambda: qs.insert_many([{"id": 1, "payload": note(title="old")}, {"id": 2}])):
        with pytest.raises(ProtoError):
            await write().on_conflict(Event.id, update=True, update_values={"payload": invoice_pb2.Invoice(number="n-1")})
        assert await stored(db) == note(title="old").SerializeToString() and await qs.count() == 1
    await qs.insert(id=1).on_conflict(Event.id, update=True, update_values={"payload": note(title="new")})
    assert await stored(db) == note(title="new").SerializeToString()
    await qs.insert_many([{"id": 1}, {"id": 2}]).on_conflict(Event.id, update=True, update_values={"payload": note(title="last")})
    assert await stored(db) == note(title="last").SerializeToString()
    await qs.insert(id=1).on_conflict(Event.id, update=True, update_values={"payload": None})
    assert await stored(db) is None


async def test_an_update_many_update_value_goes_through_the_adapter(event):
    Event, qs, db = event
    await qs.insert_many([{"id": 1, "payload": note(title="old")}, {"id": 2}])
    with pytest.raises(ProtoError):
        await qs.update_many([{"id": 1, "raw": None}, {"id": 2, "raw": None}], update_values={"payload": invoice_pb2.Invoice(number="n-1")})
    assert await stored(db) == note(title="old").SerializeToString()
    await qs.update_many([{"id": 1, "raw": None}, {"id": 2, "raw": None}], update_values={"payload": note(title="new")})
    assert [await stored(db, id=i) for i in (1, 2)] == [note(title="new").SerializeToString()] * 2
    prepared = qs.update_many(param("rows", fields=[Event.id, Event.raw]), update_values={"payload": note(title="last")}).prepare()
    await prepared(rows=[{"id": 1, "raw": None}, {"id": 2, "raw": None}])
    assert [await stored(db, id=i) for i in (1, 2)] == [note(title="last").SerializeToString()] * 2
    with pytest.raises(ProtoError):
        qs.update_many(param("rows", fields=[Event.id, Event.raw]), update_values={"payload": invoice_pb2.Invoice(number="n-1")}).prepare()


async def test_a_prepared_insert_many_row_goes_through_the_adapter(event):
    Event, qs, db = event
    add = qs.insert_many(param("rows", fields=[Event.id, Event.payload])).prepare()
    with pytest.raises(ProtoError):
        await add(rows=[{"id": 1, "payload": note(title="new")}, {"id": 2, "payload": invoice_pb2.Invoice(number="n-1")}])
    assert await qs.count() == 0
    await add(rows=[{"id": 1, "payload": note(title="new")}, {"id": 2, "payload": None}])
    assert await stored(db) == note(title="new").SerializeToString() and await stored(db, id=2) is None


async def test_a_prepared_update_many_row_goes_through_the_adapter(event):
    Event, qs, db = event
    await qs.insert_many([{"id": 1, "payload": note(title="old")}, {"id": 2, "payload": note(title="old")}])
    change = qs.update_many(param("rows", fields=[Event.id, Event.payload])).prepare()
    with pytest.raises(ProtoError):
        await change(rows=[{"id": 1, "payload": note(title="new")}, {"id": 2, "payload": invoice_pb2.Invoice(number="n-1")}])
    assert [await stored(db, id=i) for i in (1, 2)] == [note(title="old").SerializeToString()] * 2
    await change(rows=[{"id": 1, "payload": note(title="new")}, {"id": 2, "payload": None}])
    assert await stored(db) == note(title="new").SerializeToString() and await stored(db, id=2) is None


async def test_a_prepared_single_write_goes_through_the_adapter(event):
    Event, qs, db = event
    add = qs.insert(id=param("id"), payload=param("value")).prepare()
    with pytest.raises(ProtoError):
        await add(id=1, value=invoice_pb2.Invoice(number="n-1"))
    assert await qs.count() == 0
    await add(id=1, value=note(title="new"))
    await add(id=2, value=None)
    assert await stored(db) == note(title="new").SerializeToString() and await stored(db, id=2) is None
    change = qs.filter(Event.id == param("id")).update(payload=param("value")).prepare()
    with pytest.raises(ProtoError):
        await change(id=1, value=invoice_pb2.Invoice(number="n-1"))
    assert await stored(db) == note(title="new").SerializeToString()
    await change(id=1, value=note(title="last"))
    assert await stored(db) == note(title="last").SerializeToString()
    upsert = qs.insert(id=param("id")).on_conflict(Event.id, update=True, update_values={"payload": param("value")}).prepare()
    with pytest.raises(ProtoError):
        await upsert(id=1, value=invoice_pb2.Invoice(number="n-1"))
    assert await stored(db) == note(title="last").SerializeToString()
    await upsert(id=1, value=note(title="new"))
    assert await stored(db) == note(title="new").SerializeToString()


async def test_an_update_value_takes_excluded_and_no_expression(event):
    Event, qs, db = event
    await qs.insert(id=1, payload=note(title="old"))
    await qs.insert(id=1, payload=note(title="new")).on_conflict(Event.id, update=True, update_values={"payload": monorm.excluded(Event.payload)})
    assert await stored(db) == note(title="new").SerializeToString()
    for value in (Event.raw, monorm.excluded(Event.raw)):
        with pytest.raises(ValueError, match="ProtoEvent.payload: an adapted field takes no expression"):
            await qs.insert(id=1).on_conflict(Event.id, update=True, update_values={"payload": value})
        with pytest.raises(ValueError, match="ProtoEvent.payload: an adapted field takes no expression"):
            await qs.update_many([{"id": 1, "raw": None}], update_values={"payload": value})
    assert await stored(db) == note(title="new").SerializeToString()


async def test_reading_a_row_decodes_the_field_once_when_the_row_loads(event):
    Event, qs, _ = event
    await qs.insert(id=1, payload=note(title="x"))
    row = await qs.get(Event.id == 1)
    row.payload.title = "kept"
    assert row.payload.title == "kept"
    assert (await qs.get(Event.id == 1)).payload.title == "x"
    await row.load(reload=True)
    assert row.payload.title == "x"


async def test_a_message_of_the_wrong_class_is_refused_before_the_statement(event):
    Event, qs, _ = event
    for bad in (note_pb2.Other(name="x"), invoice_pb2.Invoice(number="n"), b"\x0a\x01a", "text", 7):
        with pytest.raises(ProtoError, match="acme.Note"):
            await qs.insert(id=1, payload=bad)
    assert await qs.count() == 0
    with pytest.raises(ProtoError):
        await qs.insert_many([{"id": 1, "payload": note()}, {"id": 2, "payload": note_pb2.Other()}])
    assert await qs.count() == 0


async def test_a_nested_message_class_is_found_by_its_dotted_name(event):
    Event, qs, _ = event
    with pytest.raises(ProtoError, match="Outer.Inner"):
        await qs.insert(id=1, inner=note_pb2.Outer())
    await qs.insert(id=1, inner=note_pb2.Outer.Inner(label="ok"))
    assert (await qs.get(Event.id == 1)).inner.label == "ok"


async def test_is_null_tests_work_and_every_other_use_is_refused(event):
    Event, qs, _ = event
    await qs.insert_many([{"id": 1, "payload": note()}, {"id": 2, "payload": None}])
    assert await qs.filter(Event.payload.is_null()).select(Event.id).scalars() == [2]
    assert await qs.filter(Event.payload.is_not_null()).select(Event.id).scalars() == [1]
    use = "IS NULL or IS NOT NULL"
    refused = [
        (lambda: qs.filter(Event.payload == note()), use),
        (lambda: qs.filter(Event.payload != note()), "nullable"),
        (lambda: qs.filter(Event.payload.in_([note()])), use),
        (lambda: qs.order_by(Event.payload), "not defined on a Bytes value"),
        (lambda: qs.filter((Event.payload == note()).and_not_null()), use),
        (lambda: qs.select(Event.payload, monorm.func.length(Event.payload)), use),
    ]
    for build_query, match in refused:
        with pytest.raises(QueryError, match=match):
            await build_query()
    with pytest.raises(QueryError, match="not defined on a Bytes value"):
        await qs.select(monorm.func.max(Event.payload)).scalars()
    # Selecting the whole field is allowed and gives the stored bytes, with no decoding.
    assert [None if v is None else bytes(v) for v in await qs.order_by(Event.id).select(Event.payload).scalars()] == [note().SerializeToString(), None]


async def test_unknown_fields_of_a_later_release_survive_a_round_trip(event):
    Event, qs, db = event
    later = note_pb2.NoteV2(title="n", priority=1, tags=["x"], added_later="kept").SerializeToString()
    await qs.insert(id=1, raw=later)
    await db.execute("UPDATE proto_event SET payload = raw")
    row = await qs.get(Event.id == 1)
    assert row.payload.title == "n"
    edited = note_pb2.Note.FromString(row.payload.SerializeToString())
    edited.title = "edited"
    await qs.filter(Event.id == 1).update(payload=edited)
    again = note_pb2.NoteV2.FromString(bytes(await stored(db)))
    assert (again.title, again.added_later) == ("edited", "kept")


async def test_a_message_without_a_package_map_entry_is_a_schema_error(tmp_path, capfd):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "monorm.toml").write_text('[proto.python]\n"other" = "other_pb2"\n')
    cwd = Path.cwd()
    os.chdir(tmp_path)
    try:
        assert cli(["generate"]) != 0
    finally:
        os.chdir(cwd)
    error = capfd.readouterr().err
    assert "acme.Note" in error and "proto.python" in error
    assert not (tmp_path / "schema.py").exists()


FAKE = '''
class Thing:
    """No protobuf API: the user registers a codec."""

    def __init__(self, text=""):
        self.text = text
'''
FAKE_SCHEMA = """model FakeEvent {
  id   Int    @id
  body Bytes? @proto.message("fake.Thing")
  @@map("proto_fake_event")
}"""


@pytest.fixture
async def fake(tmp_path, monkeypatch):
    (tmp_path / "fakecls.py").write_text(FAKE)
    monkeypatch.syspath_prepend(str(tmp_path))
    built = build(tmp_path, FAKE_SCHEMA, '[proto.python]\n"fake" = "fakecls"\n', "sqlite", "fake")
    db = await monorm.connect("sqlite://:memory:", registry=built.registry, default=False)
    await db.create_tables()
    import fakecls

    yield built.module.FakeEvent, fakecls.Thing, db
    await db.close()
    sys.modules.pop("fakecls", None)


async def test_a_class_without_a_codec_names_proto_codec(fake):
    FakeEvent, Thing, db = fake
    with pytest.raises(ProtoError, match="proto_codec"):
        await FakeEvent.objects.using(db).insert(id=1, body=Thing("a"))
    assert await FakeEvent.objects.using(db).count() == 0


async def test_a_registered_codec_serves_a_class_without_a_protobuf_api(fake):
    FakeEvent, Thing, db = fake
    proto_codec(Thing, lambda value: value.text.encode(), lambda data: Thing(data.decode()))
    qs = FakeEvent.objects.using(db)
    await qs.insert_many([{"id": 1, "body": Thing("hello")}, {"id": 2, "body": None}])
    assert [getattr(r.body, "text", None) for r in await qs.order_by(FakeEvent.id)] == ["hello", None]
    with pytest.raises(ProtoError, match="fake.Thing"):
        await qs.insert(id=3, body="hello")


def refused(schema: str, match: str):
    with pytest.raises(SchemaError, match=match):
        monorm.loads(schema, registry=monorm.Registry(), database={"provider": "sqlite"})


@pytest.mark.parametrize(
    "fields, extra, match",
    [
        ('body Bytes? @proto.message("a.B") @index', "", "@index"),
        ('body Bytes? @proto.message("a.B") @unique', "", "@unique"),
        ('body Bytes? @proto.message("a.B") @check("body IS NOT NULL")', "", "@check"),
        ('body Bytes? @proto.message("a.B") @default(raw("x\'00\'"))', "", "default"),
        ('body Bytes[] @proto.message("a.B")', "", r"Bytes\[\]"),
        ('body String? @proto.message("a.B")', "", "Bytes field is required"),
        ('body Bytes? @proto.message("Note")', "", "full message name"),
        ('body Bytes? @proto.message("a.B")', "@@index([body])", "@index"),
    ],
)
def test_a_proto_field_that_the_database_could_not_use_is_refused_by_the_schema(fields, extra, match):
    refused(f"model M {{\n id Int @id\n {fields}\n {extra}\n}}", match)


def test_a_proto_field_cannot_be_a_key_or_sit_in_a_nested_type():
    refused('model M {\n body Bytes @id @proto.message("a.B")\n}', "key")
    refused('type T {\n  body Bytes? @proto.message("a.B")\n}\nmodel M {\n id Int @id\n t T\n}', "unknown attribute")


def test_the_generated_stub_types_the_field_as_the_message_class(tmp_path):
    built = build(tmp_path, SCHEMA, SETTINGS, "sqlite", "stub")
    stub = (built.root / "schema.pyi").read_text()
    assert "import acme.note_pb2 as _pm0" in stub and "import acme.billing.invoice_pb2 as _pm1" in stub
    assert "payload: f.Bytes[_pm0.Note | None]" in stub
    assert "inner: f.Bytes[_pm0.Outer.Inner | None]" in stub
    assert "bill: f.Bytes[_pm1.Invoice | None]" in stub
    assert "raw: f.Bytes[bytes | None]" in stub or "raw: f.Bytes[" in stub
    source = (built.root / "schema.py").read_text()
    assert "import acme.note_pb2 as _pm0" in source and '"symbol": "Outer.Inner"' in source
    assert textwrap.dedent(source)


async def make_admin(tmp_path, name):
    from monorm import admin

    built = build(tmp_path, SCHEMA, SETTINGS, "sqlite", name, apps='admin = "app:monorm-admin"\n')
    db = await monorm.connect("sqlite://:memory:", registry=built.registry, default=False)
    await db.create_tables()
    model = built.module.ProtoEvent
    await model.objects.using(db).insert(id=1, payload=note(title="hi", priority=3, tags=("a",)), raw=b"x")
    site = admin.Admin(built.registry)
    site.register(model, {})
    client = site.test_client(db, user={"key": 1, "is_superuser": True})
    return SimpleNamespace(client=client, model=model, db=db, path="/admin/api/resources/main.ProtoEvent")


@pytest.fixture
async def admin_client(tmp_path):
    c = await make_admin(tmp_path, "admin")
    yield c
    await c.db.close()


def shown(response, name):
    """The value of one field in a detail answer."""
    body = response.json()
    return body["values"][[f["label"] for f in body["fields"]].index(name)]


HI = {"title": "hi", "priority": 3, "tags": ["a"]}


async def test_the_admin_shows_a_message_field_as_json_on_the_detail_and_the_list(admin_client):
    c = admin_client
    detail = await c.client.get(f"{c.path}/1")
    assert detail.status == 200 and shown(detail, "payload") == HI and shown(detail, "inner") is None
    listing = (await c.client.get(c.path)).json()
    at = [f["label"] for f in listing["columns"]].index("payload")
    assert [row[at] for row in listing["rows"]] == [HI]
    meta = {f["label"]: f for f in detail.json()["fields"]}
    assert meta["payload"]["widget"] == "json" and not meta["payload"].get("readonly")


async def test_the_admin_saves_the_json_of_a_message_field(admin_client):
    c = admin_client
    edited = {"title": "new", "priority": 9}
    saved = await c.client.patch(f"{c.path}/1", json={"set": {"payload": edited}, "loaded": {"payload": HI}})
    assert saved.status == 200, saved.text
    row = await c.model.objects.using(c.db).filter(c.model.id == 1).first()
    assert row is not None and row.payload == note_pb2.Note(title="new", priority=9) and row.raw == b"x"
    created = await c.client.post(c.path, json={"set": {"id": 2, "payload": {"title": "made"}}})
    assert created.status == 201, created.text
    made = await c.model.objects.using(c.db).filter(c.model.id == 2).first()
    assert made is not None and made.payload == note_pb2.Note(title="made")
    cleared = await c.client.patch(f"{c.path}/2", json={"set": {"payload": None}, "loaded": {"payload": {"title": "made"}}})
    assert cleared.status == 200 and (await c.model.objects.using(c.db).filter(c.model.id == 2).first()).payload is None


@pytest.mark.parametrize("bad", [{"nope": 1}, {"priority": "many"}, "text", [1]])
async def test_a_json_that_is_not_the_message_is_a_field_error(admin_client, bad):
    c = admin_client
    refused = await c.client.patch(f"{c.path}/1", json={"set": {"payload": bad}, "loaded": {"payload": HI}})
    assert refused.status == 422, refused.text
    assert "payload" in refused.json()["fields"]
    row = await c.model.objects.using(c.db).filter(c.model.id == 1).first()
    assert row is not None and row.payload == note(title="hi", priority=3, tags=("a",))
    created = await c.client.post(c.path, json={"set": {"id": 2, "payload": bad}})
    assert created.status == 422 and "payload" in created.json()["fields"]
    assert await c.model.objects.using(c.db).filter(c.model.id == 2).first() is None


async def test_a_concurrent_edit_of_a_message_field_is_a_conflict(admin_client):
    c = admin_client
    stale = {"title": "old"}
    conflict = await c.client.patch(f"{c.path}/1", json={"set": {"payload": {"title": "mine"}}, "loaded": {"payload": stale}})
    assert conflict.status == 409, conflict.text
    row = await c.model.objects.using(c.db).filter(c.model.id == 1).first()
    assert row is not None and row.payload.title == "hi"
    # The wire form of a number may differ (`3` or `3.0`): the compare is by value.
    same = await c.client.patch(f"{c.path}/1", json={"set": {"payload": {"title": "mine"}}, "loaded": {"payload": {**HI, "priority": 3.0}}})
    assert same.status == 200, same.text


async def test_a_codec_without_json_shows_the_size_and_is_read_only(tmp_path, monkeypatch):
    import monorm_proto

    monkeypatch.setitem(monorm_proto._REGISTRY, note_pb2.Note, monorm_proto.Codec(lambda m: m.SerializeToString(), note_pb2.Note.FromString))
    c = await make_admin(tmp_path, "nojson")
    try:
        size = len(note(title="hi", priority=3, tags=("a",)).SerializeToString())
        detail = await c.client.get(f"{c.path}/1")
        assert shown(detail, "payload") == f"{size} bytes"
        meta = {f["label"]: f for f in detail.json()["fields"]}
        assert meta["payload"]["widget"] != "json"
        assert f"{size} bytes" in (await c.client.get(c.path)).text
        refused = await c.client.patch(f"{c.path}/1", json={"set": {"payload": {"title": "x"}}, "loaded": {"payload": f"{size} bytes"}})
        assert refused.status == 422, refused.text
        row = await c.model.objects.using(c.db).filter(c.model.id == 1).first()
        assert row is not None and row.payload.title == "hi"
    finally:
        await c.db.close()


LATER = note_pb2.NoteV2(title="n", priority=1, tags=["x"], added_later="kept").SerializeToString()
LATER_VIEW = {"title": "n", "priority": 1, "tags": ["x"]}


async def put_payloads(c, payloads):
    """Rows 10, 11, ... whose `payload` holds the given stored bytes (the field adapter would refuse to write bytes that are no message)."""
    rows = [{"id": 10 + i, "raw": data} for i, data in enumerate(payloads)]
    await c.model.objects.using(c.db).insert_many(rows)
    await c.db.execute("UPDATE proto_event SET payload = raw WHERE id >= 10")
    await c.model.objects.using(c.db).filter(c.model.id >= 10).update(raw=b"r")
    return [r["id"] for r in rows]


async def test_an_edit_that_would_drop_the_unknown_fields_of_a_message_is_refused(admin_client):
    c = admin_client
    (kept,) = await put_payloads(c, [LATER])
    refused = await c.client.patch(f"{c.path}/{kept}", json={"set": {"payload": {"title": "edited"}}, "loaded": {"payload": LATER_VIEW}})
    assert refused.status == 422, refused.text
    assert "payload" in refused.json()["fields"] and "newer version" in refused.json()["fields"]["payload"][0]
    assert bytes(await stored(c.db, id=kept)) == LATER
    # A save that leaves the field alone keeps its bytes.
    other = await c.client.patch(f"{c.path}/{kept}", json={"set": {"raw": "cQ=="}, "loaded": {"payload": LATER_VIEW, "raw": "cg=="}})
    assert other.status == 200, other.text
    assert bytes(await stored(c.db, id=kept)) == LATER
    # A message with no unknown field saves as before.
    saved = await c.client.patch(f"{c.path}/1", json={"set": {"payload": {"title": "new"}}, "loaded": {"payload": HI}})
    assert saved.status == 200, saved.text


async def test_a_row_with_a_value_that_does_not_decode_can_be_edited_repaired_and_deleted(admin_client):
    c = admin_client
    broken, other, doomed = await put_payloads(c, [b"\xff\xff"] * 3)
    assert shown(await c.client.get(f"{c.path}/{broken}"), "payload") == "2 bytes"
    # An edit of another column compares the stored bytes.
    edited = await c.client.patch(f"{c.path}/{other}", json={"set": {"raw": "cQ=="}, "loaded": {"payload": "2 bytes", "raw": "cg=="}})
    assert edited.status == 200, edited.text
    # A concurrent change of the broken value is still a conflict.
    stale = await c.client.patch(f"{c.path}/{broken}", json={"set": {"payload": {"title": "fixed"}}, "loaded": {"payload": "9 bytes"}})
    assert stale.status == 409, stale.text
    repaired = await c.client.patch(f"{c.path}/{broken}", json={"set": {"payload": {"title": "fixed"}}, "loaded": {"payload": "2 bytes"}})
    assert repaired.status == 200, repaired.text
    row = await c.model.objects.using(c.db).filter(c.model.id == broken).first()
    assert row is not None and row.payload == note_pb2.Note(title="fixed")
    deleted = await c.client.delete(f"{c.path}/{doomed}", json={"loaded": {"payload": "2 bytes"}})
    assert deleted.status == 200, deleted.text
    assert await c.model.objects.using(c.db).filter(c.model.id == doomed).first() is None
