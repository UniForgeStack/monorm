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
