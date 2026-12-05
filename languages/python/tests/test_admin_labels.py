"""Admin labels and help texts: `@label` and `@comment` reach the metadata, and `labels` of the register call wins."""

import os

import pytest

import monorm
from monorm import admin

PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")

# PostgreSQL: SQLite refuses `@comment`, and the metadata needs no table.
SOURCE = """
model LbAuthor {
  id       Int         @id
  name     String      @label("Full name") @comment("As printed on the cover")
  pen      String?     @comment("Needs no label")
  comments LbComment[]
  @@label("Writer")
  @@comment("A person who writes comments")
}

model LbComment {
  id        Int       @id
  body      String    @label("Text")
  rank      Int       @label("Position")
  author_id Int?      @label("Written by")
  author    LbAuthor? @relation(fields: [author_id], references: [id])
}
"""


@pytest.fixture
async def world():
    registry = monorm.Registry()
    models = monorm.loads(SOURCE, database={"provider": "postgres"}, registry=registry)
    try:
        db = await monorm.connect(PG_URL, registry=registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"{PG_URL} not reachable: {e}")
    yield registry, db, models["LbAuthor"], models["LbComment"]
    await db.close()


async def resources(client):
    body = (await client.get("/admin/api/resources")).json()
    return {r["name"].split(".")[-1]: r for r in body["resources"]}


async def test_a_label_and_a_comment_reach_the_titles_the_help_texts_and_the_description(world):
    registry, db, Author, Comment = world
    site = admin.Admin(registry)
    site.register(Author, {"list": {"columns": [Author.name, Author.pen], "order": [Author.id]}})
    site.register(Comment, {"list": {"columns": [Comment.body, Comment.rank, Comment.author_id], "order": [Comment.id], "filters": [Comment.rank]}})
    r = await resources(site.test_client(db, user={"key": 1, "is_superuser": True}))
    author, comment = r["LbAuthor"], r["LbComment"]
    assert (author["title"], author["description"]) == ("Writer", "A person who writes comments")
    assert [(c["title"], c.get("help")) for c in author["columns"][:2]] == [("Full name", "As printed on the cover"), ("Pen", "Needs no label")]
    assert comment["title"] == "Lb comment" and "description" not in comment
    assert [c["title"] for c in comment["columns"][:3]] == ["Text", "Position", "Written by"]
    assert "help" not in comment["columns"][0]
    assert comment["filters"][0]["title"] == "Position"


async def test_the_labels_of_the_register_call_beat_the_label_of_the_schema(world):
    registry, db, _, Comment = world
    site = admin.Admin(registry)
    site.register(Comment, {"list": {"columns": [Comment.body, Comment.rank], "order": [Comment.id], "filters": [Comment.rank], "labels": {"body": "Message", "rank": "Order"}}})
    comment = (await resources(site.test_client(db, user={"key": 1, "is_superuser": True})))["LbComment"]
    assert [c["title"] for c in comment["columns"][:2]] == ["Message", "Order"]
    assert comment["filters"][0]["title"] == "Order"


ENUM_SOURCE = """
enum LbJudgement {
  fair @map("f") @label("Fair play")
  foul @map("x") @comment("A foul")
  @@storage(text)
  @@label("Ruling")
}

enum LbRank {
  low  @value(1) @label("Low rank") @comment("The lowest")
  high @value(300)
  @@storage(int)
}

enum LbPlain {
  one
  two
  @@storage(text)
}

model LbMatch {
  id      Int         @id
  verdict LbJudgement
  rank    LbRank
  plain   LbPlain
}
"""


@pytest.fixture
async def enum_world():
    registry = monorm.Registry()
    models = monorm.loads(ENUM_SOURCE, database={"provider": "postgres"}, registry=registry)
    try:
        db = await monorm.connect(PG_URL, registry=registry, default=False)
    except monorm.DatabaseError as e:
        pytest.skip(f"{PG_URL} not reachable: {e}")
    yield registry, db, models["LbMatch"]
    await db.close()


async def test_a_member_label_reaches_the_column_and_the_filter_by_name_and_by_stored_value(enum_world):
    registry, db, Match = enum_world
    site = admin.Admin(registry)
    site.register(Match, {"list": {"columns": [Match.verdict, Match.rank, Match.plain], "order": [Match.id], "filters": [Match.verdict, Match.rank, Match.plain]}})
    match = (await resources(site.test_client(db, user={"key": 1, "is_superuser": True})))["LbMatch"]
    verdict, rank, plain = match["columns"][:3]
    assert [f["title"] for f in match["filters"]] == ["Ruling", "Rank", "Plain"], "the enum `@@label` titles its filter"
    assert verdict["title"] == "Verdict"
    assert verdict["choice_titles"] == {"fair": "Fair play", "f": "Fair play"}
    assert rank["choice_titles"] == {"low": "Low rank"}
    assert "choice_titles" not in plain
    assert verdict["choices"] == ["fair", "foul"]
    field = next(c for c in match["fields"] if c["label"] == "verdict")
    assert field["choice_titles"] == verdict["choice_titles"]
    filters = match["filters"]
    assert filters[0]["choice_titles"] == {"fair": "Fair play", "f": "Fair play"}
    assert filters[1]["choice_titles"] == {"low": "Low rank"}
    assert "choice_titles" not in filters[2]
    assert verdict["choice_help"] == {"foul": "A foul", "x": "A foul"}
    assert rank["choice_help"] == {"low": "The lowest"}
    assert "choice_help" not in plain and "choice_help" not in filters[2]
    assert filters[0]["choice_help"] == verdict["choice_help"]


MORE_SOURCE = """
app settings {
  title = "Publishing"
}
type LbAddress {
  city String @label("City")
  zip String
  @@label("Postal address")
}
model LbWriter {
  id Int @id
  home LbAddress @label("Home")
  books LbBook[] @label("Published books")
  @@label("Writer")
  @@history.track
  @@soft_delete.deleted_at
  @@timestamps.updated_at
  @@locking.version
}
model LbBook {
  id Int @id
  author_id Int
  author LbWriter @relation(fields: [author_id], references: [id]) @label("Written by")
  tenant_id Int
  cover Json? @storage.file(storage: "covers")
  back_cover Json? @storage.file(storage: "covers") @label("Rear")
  @@scope.by(tenant: tenant_id)
}
"""


async def test_nested_relation_app_and_extension_labels_reach_the_admin():
    registry = monorm.Registry()
    models = monorm.loads(MORE_SOURCE, database={"provider": "sqlite"}, registry=registry)
    assert registry.ir()["app_titles"] == {"main": "Publishing"}
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    try:
        for override in (False, True):
            site = admin.Admin(registry)
            site.register(models["LbWriter"], {
                "inlines": [admin.inline(models["LbBook"])],
                "list": {"labels": {"books": "Works", "deleted_at": "Archived at"} if override else {}},
            })
            site.register(models["LbBook"], {"list": {"labels": {"author_id": "Writer"} if override else {}}})
            site.register(models["LbWriterEvent"], {})
            client = site.test_client(db, user={"key": 1, "is_superuser": True})
            body = (await client.get("/admin/api/resources")).json()
            assert body["nav"][0]["title"] == "Publishing"
            r = {item["name"].split(".")[-1]: item for item in body["resources"]}
            writer, book = r["LbWriter"], r["LbBook"]
            columns = {c["label"]: c["title"] for c in writer["columns"]}
            fields = {c["label"]: c["title"] for c in writer["fields"]}
            assert columns["home_city"] == fields["home_city"] == "Home › City"
            assert fields["home_zip"] == "Home zip"
            assert columns["deleted_at"] == ("Archived at" if override else "Deleted at")
            assert columns["updated_at"] == "Updated at"
            assert columns["version"] == "Version"
            assert writer["inlines"][0]["label"] == ("Works" if override else "Published books")
            book_fields = {c["label"]: c["title"] for c in book["fields"]}
            assert book_fields["author_id"] == ("Writer" if override else "Written by")
            # A field the user declares keeps its own name; an extension names only the fields it adds.
            assert book_fields["tenant_id"] == "Tenant id"
            assert book_fields["cover"] == "Cover"
            assert book_fields["back_cover"] == "Rear"
            assert r["LbWriterEvent"]["title"] == "Writer history"
    finally:
        await db.close()
