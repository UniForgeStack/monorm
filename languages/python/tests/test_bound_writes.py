"""Bound query sets: update() and delete() write the rows of the given objects and fill them in place."""

import os

import pytest

import monorm
from blog.models import Post, User
from artifact_caps import has_extension



async def seed(count=4):
    alice = await User.objects.insert(email="alice@example.com", name="Alice")
    posts = await Post.objects.insert_many(
        [{"author": alice, "title": f"p{i}", "body": "b", "views": i} for i in range(count)]
    ).returning()
    return await Post.objects.filter(Post.id.in_([p.id for p in posts])).order_by(Post.id)


async def test_a_bound_update_writes_one_statement_and_fills_in_input_order(clean, db, observe_queries):
    held = await seed()
    wanted = [held[2], held[0], held[3]]
    with observe_queries(db) as events:
        result = await Post.objects.of(wanted).update(title="changed", views=Post.views + 10)
    assert len(events) == 1
    assert result == wanted and all(a is b for a, b in zip(result, wanted))
    assert [(p.title, p.views) for p in wanted] == [("changed", 12), ("changed", 10), ("changed", 13)]
    assert (held[1].title, held[1].views) == ("p1", 1)
    rows = await Post.objects.order_by(Post.id)
    assert [r.title for r in rows] == ["changed", "p1", "changed", "changed"]


async def test_a_bound_update_of_a_partial_object_keeps_its_shape(clean):
    held = await seed()
    partial = await Post.objects.load(Post.title).get(Post.id == held[0].id)
    [done] = await monorm.of([partial]).update(title="changed")
    assert done is partial and partial.title == "changed"
    with pytest.raises(monorm.NotLoaded):
        partial.views


async def test_a_bound_update_leaves_out_an_object_with_no_row_and_keeps_the_filters(clean):
    held = await seed()
    await Post.objects.filter(Post.id == held[0].id).delete()
    assert await Post.objects.of(held).update(title="x") == held[1:]
    assert held[0].title == "p0"
    assert await Post.objects.of(held).filter(Post.views >= 2).update(title="y") == held[2:]
    assert [p.title for p in held[1:]] == ["x", "y", "y"]
    assert await Post.objects.of(held).update() == []


async def test_a_bound_update_takes_the_instance_shortcut_and_a_duplicate(clean):
    held = await seed(2)
    assert await held[0].qs().update(views=7) == [held[0]]
    assert held[0].views == 7
    assert await Post.objects.of([held[1], held[1]]).update(views=9) == [held[1], held[1]]
    assert held[1].views == 9


async def test_a_bound_delete_gives_the_deleted_objects_and_leaves_the_others(clean, db, observe_queries):
    held = await seed()
    await Post.objects.filter(Post.id == held[3].id).delete()
    with observe_queries(db) as events:
        result = await Post.objects.of([held[2], held[0], held[3]]).delete()
    assert len(events) == 1
    assert result == [held[2], held[0]]
    assert [p.id for p in await Post.objects.order_by(Post.id)] == [held[1].id]


async def test_a_bound_write_checks_the_database_and_the_input(clean):
    held = await seed(2)
    with pytest.raises(TypeError):
        Post.objects.of([])
    assert await Post.objects.of(held).using("primary").update(views=3) == held
    assert not hasattr(Post.objects.of(held), "hard_delete")
    assert not hasattr(Post.objects.of(held), "undelete")


async def test_a_bound_write_above_the_parameter_cap_is_a_query_error(clean):
    alice = await User.objects.insert(email="alice@example.com", name="Alice")
    rows = [{"author": alice, "title": "p", "body": "b"} for _ in range(65_600)]
    held = await Post.objects.insert_many(rows).returning()
    for write in (lambda s: s.delete(), lambda s: s.update(title="x")):
        with pytest.raises(monorm.QueryError, match="parameters"):
            await write(Post.objects.of(held))
    assert await Post.objects.count() == 65_600


SOURCE = (
    'model Doc {\n  id Int @id\n  title String\n  @@soft_delete.deleted_at("deleted", mode: "application")\n}\n'
)


@pytest.fixture
async def docs():
    registry = monorm.Registry()
    Doc = monorm.loads(SOURCE, registry=registry)["Doc"]
    db = await monorm.connect(os.environ["ORM_TEST_DATABASE_URL"], registry=registry, default=False)
    try:
        await db.drop_tables()
        await db.create_tables()
        manager = Doc.objects.using(db)
        await manager.insert_many([{"id": i, "title": f"d{i}"} for i in range(1, 5)])
        yield Doc, db, await manager.order_by(Doc.id)
    finally:
        await db.drop_tables()
        await db.close()


soft_delete = pytest.mark.skipif(
    not has_extension("monorm.soft-delete"), reason="requires a selected soft-delete native artifact"
)


@soft_delete
async def test_a_bound_delete_soft_deletes_and_fills_the_objects(docs):
    Doc, db, held = docs
    result = await Doc.objects.of([held[1], held[0]]).using(db).delete()
    assert result == [held[1], held[0]]
    assert held[0].deleted is not None and held[1].deleted is not None and held[2].deleted is None
    assert await Doc.objects.using(db).count() == 2
    assert await Doc.objects.of(held).using(db) == held


@soft_delete
async def test_the_soft_delete_members_are_on_the_bound_set(docs):
    Doc, db, held = docs
    await Doc.objects.of(held[:2]).using(db).delete()
    bound = Doc.objects.of(held).using(db)
    assert type(bound).__name__ == "DocBoundQuerySet"
    assert await bound.deleted_only() == held[:2]
    assert await bound.all_with_deleted() == held
    assert await bound.all_with_deleted().deleted_only().count() == 2
    assert await Doc.objects.of(held).using(db).count() == 4


@soft_delete
async def test_a_bound_undelete_restores_only_the_soft_deleted_rows(docs):
    Doc, db, held = docs
    await Doc.objects.of(held[:2]).using(db).delete()
    assert await Doc.objects.of(held).using(db).undelete() == held[:2]
    assert all(d.deleted is None for d in held)
    assert await Doc.objects.using(db).count() == 4


@soft_delete
async def test_a_bound_hard_delete_removes_the_rows_and_gives_the_objects(docs):
    Doc, db, held = docs
    await Doc.objects.of(held[:2]).using(db).delete()
    assert await Doc.objects.of([held[2], held[0]]).using(db).hard_delete() == [held[2], held[0]]
    assert held[0].deleted is not None and held[2].deleted is None
    assert [d.id for d in await Doc.objects.using(db).all_with_deleted().order_by(Doc.id)] == [2, 4]
    assert await Doc.objects.of(held).using(db).all_with_deleted() == [held[1], held[3]]


async def test_a_bound_update_of_two_objects_cannot_assign_a_key_field(clean):
    held = await seed(3)
    with pytest.raises(TypeError, match="key field"):
        await Post.objects.of(held[:2]).update(id=Post.id + 100)
    assert [p.id for p in await Post.objects.order_by(Post.id)] == [p.id for p in held]
    assert await Post.objects.of([held[2], held[2]]).update(views=1) == [held[2], held[2]]
    [moved] = await Post.objects.of([held[0]]).update(id=Post.id + 100)
    assert moved is held[0] and moved.id >= 100


async def test_bound_update_and_delete_of_a_model_without_locking_the_last_write_wins(db):
    registry = monorm.Registry()
    Note = monorm.loads("model Note {\n  id Int @id\n  title String\n  views Int @default(0)\n}\n", registry=registry)["Note"]
    other = await monorm.connect(os.environ["ORM_TEST_DATABASE_URL"], registry=registry, default=False)
    try:
        await other.drop_tables()
        await other.create_tables()
        notes = Note.objects.using(other)
        held = await notes.insert_many([{"id": i, "title": "a"} for i in (1, 2)]).returning()
        await notes.filter(Note.id == 2).update(title="other")
        done = await Note.objects.of(held).using(other).update(title="b")
        assert len(done) == 2
        assert [n.title for n in await notes.order_by(Note.id)] == ["b", "b"]
        assert len(await Note.objects.of(held).using(other).delete()) == 2
        assert await notes.count() == 0
    finally:
        await other.drop_tables()
        await other.close()


async def test_a_bound_update_many_sets_each_row_and_fills_the_objects(clean, db, observe_queries):
    held = await seed()
    wanted = [held[2], held[0]]
    rows = [{"id": held[0].id, "title": "a", "views": 10}, {"id": held[2].id, "title": "c", "views": 30}]
    with observe_queries(db) as events:
        result = await Post.objects.of(wanted).update_many(rows)
    assert len(events) == 1
    assert result == wanted and all(a is b for a, b in zip(result, wanted))
    assert [(p.title, p.views) for p in held] == [("a", 10), ("p1", 1), ("c", 30), ("p3", 3)]
    assert [(r.title, r.views) for r in await Post.objects.order_by(Post.id)] == [("a", 10), ("p1", 1), ("c", 30), ("p3", 3)]
    assert await Post.objects.of(held).filter(Post.views >= 30).update_many(
        [{"id": held[0].id, "title": "x"}, {"id": held[2].id, "title": "y"}]
    ) == [held[2]]
    assert (held[0].title, held[2].title) == ("a", "y")
    assert await held[1].qs().update_many([{"id": held[1].id, "views": Post.views + 5}]) == [held[1]]
    assert held[1].views == 6
    assert await held[1].qs().update_many([]) == []
    partial = await Post.objects.load(Post.title).get(Post.id == held[3].id)
    assert await partial.qs().update_many([{"id": held[3].id, "title": "d"}]) == [partial]
    assert partial.title == "d"
    with pytest.raises(monorm.NotLoaded):
        partial.views


async def test_a_bound_update_many_refuses_a_row_of_an_object_it_does_not_hold(clean):
    held = await seed(3)
    with pytest.raises(TypeError, match="not the key of a bound Post"):
        await Post.objects.of(held[:2]).update_many([{"id": held[0].id, "title": "a"}, {"id": held[2].id, "title": "c"}])
    assert [p.title for p in await Post.objects.order_by(Post.id)] == ["p0", "p1", "p2"]
