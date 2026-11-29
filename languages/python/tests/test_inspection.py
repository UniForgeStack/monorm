"""Planner structure and actual execution are separate contracts."""

from dataclasses import FrozenInstanceError
import gc
import warnings
from pathlib import Path

import pytest
from blog.models import Comment, Post, Tag, User

import monorm


def test_inspection_is_typed_repeatable_and_deeply_immutable():
    query = Post.objects.load(Post.author)
    result = query.inspect()
    assert isinstance(result, monorm.QueryInspection)
    assert result == monorm.QueryInspection(1, False, (monorm.StatementInspection(joins_count=1),))
    assert query.inspect() == result
    with pytest.raises(FrozenInstanceError):
        result.statement_count = 2  # type: ignore[misc]
    with pytest.raises(FrozenInstanceError):
        result.statements[0].joins_count = 2  # type: ignore[misc]


def test_nested_relation_filters_count_each_subquery_once():
    result = User.objects.filter(User.posts.comments.body == "hi").inspect()
    assert result.statements[0] == monorm.StatementInspection(set_correlated=2)


def test_nested_subqueries_have_their_own_dependencies():
    # Only the innermost query depends on its enclosing Post query. The Post
    # query itself has no dependency on User, despite containing a correlation.
    comments = monorm.exists(Comment.objects.filter(Comment.post_id == monorm.outer(Post.id)))
    result = User.objects.filter(monorm.exists(Post.objects.filter(comments))).inspect()
    assert result.statements[0] == monorm.StatementInspection(set_correlated=1, set_uncorrelated=1)
    # Same-model aliases must not mistake a local reference for an outer one.
    average = (
        Post.objects.filter(Post.author_id == monorm.outer(Post.author_id)).select(monorm.func.avg(Post.views)).as_scalar()
    )
    inspection = Post.objects.filter(Post.views > average).inspect()
    assert inspection.statements[0] == monorm.StatementInspection(scalar_correlated=1)


def test_ctes_are_counted_separately_from_subqueries():
    recent = Post.objects.filter(Post.views > 5).cte("recent")
    result = Post.objects.from_(recent).inspect()
    assert result.statements[0] == monorm.StatementInspection(cte_count=1)
    totals = Post.objects.select(Post.author_id, monorm.func.count().label("n")).group_by(Post.author_id).cte("totals")
    result = User.objects.filter(User.id.in_(totals.select(totals.c.author_id))).inspect()
    assert result.statements[0] == monorm.StatementInspection(set_uncorrelated=1, cte_count=1)


async def test_empty_parents_skip_planned_prefetches_inspection_sends_no_statements(clean):
    query = User.objects.load(User.posts.comments)
    planned = query.inspect()
    batched = monorm.StatementInspection(has_batching=True)
    assert planned == monorm.QueryInspection(3, True, (monorm.StatementInspection(), batched, batched))
    events = []
    remove = clean.on_query(events.append)
    try:
        assert query.inspect() == planned
        assert events == []
        assert await query == []
    finally:
        remove()
    assert len(events) == 1


async def test_prefetch_template_counts_differ_from_actual_key_batches(clean):
    db = await monorm.connect(clean.url, default=False, _disable=("max_params=2",))
    try:
        await User.objects.insert_many([{"email": f"u{i}@x", "name": f"U{i}"} for i in range(5)])
        query = User.objects.using(db).load(User.posts)
        assert query.inspect().statement_count == 2
        events = []
        remove = db.on_query(events.append)
        try:
            assert len(await query) == 5
        finally:
            remove()
        assert len(events) == 4  # root + three key batches, even with no children
    finally:
        await db.close()


async def test_write_batch_inspection_and_observation(clean):
    statement = Tag.objects.insert_many([{"name": f"t{i}"} for i in range(5)], batch_size=2).returning()
    result = statement.inspect()
    assert result == monorm.QueryInspection(3, True, (monorm.StatementInspection(has_batching=True),) * 3)
    events = []
    remove = clean.on_query(events.append)
    try:
        assert events == []
        tags = await statement
    finally:
        remove()
    assert len(events) == result.statement_count
    upsert = Tag.objects.insert(name="t0").on_conflict(Tag.name, update=False).returning()
    events.clear()
    remove = clean.on_query(events.append)
    try:
        assert upsert.inspect().statement_count == 1
        assert events == []
        assert await upsert is None
    finally:
        remove()
    update = Tag.objects.update_many([{"id": t.id, "name": t.name + "!"} for t in tags], batch_size=2)
    assert update.inspect().statement_count == 3
    assert update.inspect().has_batching
    returned = update.returning()
    assert returned.inspect() == update.inspect()
    events.clear()
    remove = clean.on_query(events.append)
    try:
        assert len(await returned) == 5
    finally:
        remove()
    assert len(events) == 3
    empty = Tag.objects.insert_many([])
    assert empty.inspect() == monorm.QueryInspection(0, False, ())
    assert await empty == 0


async def test_mutations_inspect_generated_subqueries(clean):
    scalar = Comment.objects.filter(Comment.post_id == monorm.outer(Post.id)).select(monorm.func.count()).as_scalar()
    update = Post.objects.all().update(views=scalar)
    assert update.inspect().statements[0] == monorm.StatementInspection(scalar_correlated=1)
    assert await update == 0
    delete = Post.objects.filter(Post.comments.body == "hi").delete().returning()
    assert delete.inspect().statements[0] == monorm.StatementInspection(set_correlated=1)
    assert await delete == []


def test_prepared_inspection_validates_and_binds_parameters():
    query = Post.objects.filter(Post.views > monorm.param("minimum")).prepare()
    assert query.inspect(minimum=5) == Post.objects.filter(Post.views > 5).inspect()
    with pytest.raises(TypeError):
        query.inspect()


def test_inspecting_a_write_is_a_valid_terminal_use():
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        assert Tag.objects.insert_many([{"name": "inspection only"}]).inspect().statement_count == 1
        assert Tag.objects.update_many([]).inspect().statement_count == 0
        assert Tag.objects.all().update(name="inspection only").inspect().statement_count == 1
        assert Tag.objects.filter(Tag.name == "absent").delete().returning().inspect().statement_count == 1
        gc.collect()
    assert caught == []


async def test_default_and_explicit_connection_capabilities_affect_write_batch_inspection(clean, monkeypatch):
    db = await monorm.connect(clean.url, default=False, _disable=("max_params=2",))
    try:
        with monkeypatch.context() as patch:
            patch.setattr(monorm.db, "_default", db)
            result = Tag.objects.insert_many([{"name": f"t{i}"} for i in range(5)]).inspect()
            assert result.statement_count == 3
            assert result.has_batching
        assert Tag.objects.using(db).insert_many([{"name": "a"}, {"name": "b"}, {"name": "c"}]).inspect().statement_count == 2
    finally:
        await db.close()


def test_statement_inspection_fills_zeros_and_is_compared_whole():
    assert monorm.StatementInspection() == monorm.StatementInspection(joins_count=0)
    one = monorm.StatementInspection(joins_count=1, derived_correlated=1)
    assert one != monorm.StatementInspection(joins_count=1, derived_uncorrelated=1)
    lateral = User.objects.select(User.id, monorm.func.count(User.posts), monorm.func.max(User.posts.views)).inspect()
    assert lateral.statements == (monorm.StatementInspection(joins_count=1, derived_correlated=1),)
    assert lateral.statements[0] != monorm.StatementInspection(joins_count=1, derived_uncorrelated=1)
    in_set = User.objects.filter(User.id.in_(Post.objects.select(Post.author_id))).inspect()
    assert in_set.statements == (monorm.StatementInspection(set_uncorrelated=1),)
    assert repr(one) == "StatementInspection(joins_count=1, derived_correlated=1)"
    assert repr(monorm.StatementInspection()) == "StatementInspection()"
    with pytest.raises(TypeError):
        monorm.StatementInspection(False, 1)  # type: ignore[misc]


def test_subquery_shapes_are_reported_per_use():
    posts = Post.objects.filter(Post.published).select(Post.author_id)
    assert User.objects.filter(User.id.in_(posts)).inspect().statements[0] == monorm.StatementInspection(
        set_uncorrelated=1
    )
    scalar = Post.objects.filter(Post.author_id == monorm.outer(User.id)).select(monorm.func.count()).as_scalar()
    assert User.objects.select(User.id, scalar).inspect().statements[0] == monorm.StatementInspection(scalar_correlated=1)
    lateral = User.objects.select(User.id, monorm.func.count(User.posts), monorm.func.max(User.posts.views))
    assert lateral.inspect().statements[0] == monorm.StatementInspection(joins_count=1, derived_correlated=1)
    # A different registry inspects offline even with a PostgreSQL default pool.
    source = Path(__file__).resolve().parents[3].joinpath("examples/sqlite/schema.prisma").read_text()
    sqlite = monorm.loads(source, registry=monorm.Registry(), database={"provider": "sqlite"})["Author"]
    shared = sqlite.objects.select(monorm.func.count(sqlite.books), monorm.func.max(sqlite.books.pages))
    assert shared.inspect().statements[0] == monorm.StatementInspection(scalar_correlated=2)


async def test_sqlite_inspection_and_actual_batched_writes_share_the_same_planner():
    source = Path(__file__).resolve().parents[3].joinpath("examples/sqlite/schema.prisma").read_text()
    registry = monorm.Registry()
    models = monorm.loads(source, registry=registry, database={"provider": "sqlite"})
    Author, Book = models["Author"], models["Book"]
    db = await monorm.connect("sqlite://:memory:", registry=registry, default=False)
    try:
        await db.create_tables()
        events: list[monorm.QueryEvent] = []
        remove = db.on_query(events.append)
        try:
            insert = Author.objects.using(db).insert_many([{"email": f"a{i}", "name": f"A{i}"} for i in range(5)], batch_size=2).returning()
            assert insert.inspect().statement_count == 3
            assert events == []
            authors = await insert
            assert len(events) == 3
            events.clear()
            update = Author.objects.using(db).update_many([{"id": a.id, "name": f"{a.name}!"} for a in authors], batch_size=2).returning()
            assert update.inspect().statement_count == 3
            assert len(await update) == 5
            assert len(events) == 3
            assert Book.objects.using(db).load(Book.author).inspect().statements == (monorm.StatementInspection(joins_count=1),)
            query = Author.objects.using(db).load(Author.books)
            assert query.inspect().statement_count == 2
            assert len(await query) == 5
        finally:
            remove()
    finally:
        await db.close()
