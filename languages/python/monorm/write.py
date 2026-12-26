"""INSERT, UPDATE and DELETE statements.

Writes are explicit statements, never side effects of touching an instance::

    user = await User.objects.insert(email="a@b.c", name="A")
    users = await User.objects.insert_many([{"email": ..., "name": ...}, ...]).returning()
    n = await User.objects.insert_many(rows)
    users = await User.objects.insert_many(rows).returning()
    user = await User.objects.insert(email="a@b.c", name="A2").on_conflict(User.email, update=True).returning()
    n = await User.objects.insert_many(rows).on_conflict(User.email, update=False)
    n = await Post.objects.filter(...).update(views=Post.views + 1)
    posts = await Post.objects.filter(...).update(views=Post.views + 1).returning()
    n = await Post.objects.filter(...).delete()
    n = await Post.objects.update_many([{"id": 1, "title": "a"}, {"id": 2, "title": "b"}])

A statement runs when awaited. ``insert()`` is one ``INSERT ... RETURNING`` that also
fills in database defaults (ids, timestamps) on the returned instance. ``insert_many()``,
upserts, updates and deletes return a row count, and use ``RETURNING`` only when
``.returning()`` asks for the rows.
"""

from __future__ import annotations

import warnings
import json
from collections.abc import Generator, Iterable, Mapping, Sequence
from typing import TYPE_CHECKING, Any, Generic, Literal, NoReturn, TypeVar, overload

from .inspection import QueryInspection, _inspect, _native as _inspection_native
from . import _native
from .expr import ColumnRef, Expression, IRContext, Ordering, Param, SlotParams, _Slot
from .errors import QueryError
from .index import IndexRef
from .fields import BelongsTo, Linked

if TYPE_CHECKING:
    from .model import Model
    from .prepared_write import ManyRows, OneRow, PreparedRows, PreparedSet
    from .query import QuerySet

R_co = TypeVar("R_co", covariant=True)
M = TypeVar("M", bound="Model")

__all__ = [
    "InsertOne",
    "InsertMany",
    "UpsertOne",
    "InsertReturning",
    "CopyInsert",
    "Update",
    "UpdateMany",
    "Delete",
    "Returning",
]


def _no_field(meta: Any, name: str) -> TypeError:
    if isinstance(meta.relations.get(name), Linked):
        return TypeError(f"{meta.name}.{name} is a linked relation: read-only")
    return TypeError(f"{meta.name} has no field {name!r}")


def _key_of(value: Any, name: str) -> Any:
    """The key field ``name`` of a related instance, loaded or private."""
    return value._field_value(name) if hasattr(value, "_field_value") else getattr(value, name)


def _link(rel: BelongsTo[Any, Any], value: Any) -> dict[str, Any]:
    """The foreign key fields that point at ``value`` (``None`` clears them)."""
    if value is None:
        return dict.fromkeys(rel.via_fields)
    return {via: _key_of(value, to) for via, to in zip(rel.via_fields, rel.to_fields, strict=True)}


def _nested_values(meta: Any, key: str, value: Any) -> dict[str, Any] | None:
    """The engine fields a nested value ``key=value`` sets; None when ``key`` is not nested.
    A leaf name of a columns group is rejected: the group is the only way to write it."""
    if (group := meta.nested.get(key)) is not None:
        return dict(group.insert_values(value))
    if (owner := meta.leaf_group.get(key)) is not None:
        raise TypeError(f"{meta.name}.{key} is a part of {owner!r}; set {owner!r} instead")
    return None


class _Call:
    """A callable default that a prepared insert runs per call, not at ``prepare()``."""

    __slots__ = ("fn",)

    def __init__(self, fn: Any) -> None:
        self.fn = fn


def _no_slots(params: Sequence[Any], what: str) -> None:
    if any(isinstance(p, _Slot) for p in params):
        raise QueryError(f"{what} has param() values; call .prepare() and give them in a call")


def prepare_rows(
    model: type[Model], rows: Iterable[Mapping[str, Any]], *, slots: bool = False
) -> tuple[list[str], list[list[Any]], set[str]]:
    """Validates rows and aligns them on one column list. With ``slots``, a ``param()`` is a
    plain column's value (a prepared insert fills it per call), and a callable default stays a
    ``_Call`` for the call to run.

    Returns (fields, rows, provided): the fields any row sets, each row as values in
    that order (``DEFAULT`` where a row leaves a field out), and the fields the caller
    gave explicitly (the default ``on_conflict(..., update=True)`` columns).
    """
    meta = model._meta
    normalized: list[dict[str, Any]] = []
    provided: set[str] = set()
    for row in rows:
        values: dict[str, Any] = {}
        for key, value in row.items():
            if slots and isinstance(value, Param):
                if key not in meta.input_fields and key not in meta.generated:
                    raise TypeError(f"{meta.name}.{key}: param() sets a plain column in a prepared insert")
                values[key] = value
                continue
            if isinstance(value, Expression):
                raise TypeError(f"{meta.name}.{key}: insert takes plain values, not expressions")
            if isinstance(value, Ordering):
                raise TypeError(
                    f"{key}={value!r} is an ordering, for order_by(); write 0 - {value.expr!r} to negate a value"
                )
            if (nested := _nested_values(meta, key, value)) is not None:
                values.update(nested)
            elif key in meta.input_fields or key in meta.generated:
                values[key] = value
            elif isinstance(rel := meta.relations.get(key), BelongsTo):
                values.update(_link(rel, value))
            else:
                raise _no_field(meta, key)
        provided.update(values)
        for name, field in meta.input_fields.items():
            if name in values:
                continue
            if callable(field.default):
                values[name] = _Call(field.default) if slots else field.default()
            elif not (field.has_insert_default or field.nullable):
                raise ValueError(f"{meta.name}.{meta.leaf_group.get(name, name)} is required")
        normalized.append(values)
    fields = [n for n in meta.field_names if any(n in v for v in normalized)]
    aligned = [[v.get(n, _native.DEFAULT) for n in fields] for v in normalized]
    return fields, aligned, provided


def lookup_values(model: type[Model], values: Mapping[str, Any]) -> dict[str, Any]:
    """``get_or_insert``'s lookup by field name: plain, non-null values; a to-one
    relation (``author=user``) gives its key field."""
    meta = model._meta
    out: dict[str, Any] = {}
    for key, value in values.items():
        if isinstance(value, Expression):
            raise TypeError(f"{meta.name}.{key}: get_or_insert takes plain values, not expressions")
        if key in meta.nested:
            raise TypeError(f"get_or_insert: {meta.name}.{key} is a nested field; look up by a plain field of a unique constraint")
        if isinstance(rel := meta.relations.get(key), BelongsTo):
            items = _link(rel, value)
        elif key not in meta.input_fields and key not in meta.generated:
            raise _no_field(meta, key)
        else:
            items = {key: value}
        for key, value in items.items():
            if value is None:
                raise ValueError(
                    f"get_or_insert: {meta.name}.{key} is None; NULL never conflicts, so the row is not unique"
                )
            out[key] = value
    if not out:
        raise TypeError("get_or_insert() needs the fields of a unique constraint")
    return out


class RowExprs:
    """The expression cells of ``update_many`` rows, as the engine takes them: ``shapes`` are the distinct
    lists (one entry per field, an expression's IR or ``None``); row ``i`` has the shape ``shapes[shape_of[i]]``
    and the literal values ``slots[i]`` that the shape's parameters number."""

    __slots__ = ("shapes", "shape_of", "slots")

    def __init__(self) -> None:
        self.shapes: list[list[Any]] = []
        self.shape_of: list[int] = []
        self.slots: list[list[Any]] = []


def prepare_update_rows(
    model: type[Model], rows: Iterable[Mapping[str, Any]]
) -> tuple[list[str], list[list[Any]], RowExprs | None]:
    """Validates ``update_many`` rows: each has the primary key and the same fields, no
    primary key twice. A cell is a plain value or an expression over the model's own columns; the
    key is always plain. Returns (fields, rows, expressions) with the primary key first and the other
    fields in schema order. An expression cell holds ``None`` in its row and its IR in ``expressions``
    (``None`` when no cell is an expression)."""
    meta = model._meta
    pk = meta.key_names
    shown = ", ".join(pk)
    normalized: list[dict[str, Any]] = []
    seen: set[Any] = set()
    fields: set[str] | None = None
    has_expr = False
    for n, row in enumerate(rows):
        values: dict[str, Any] = {}
        for key, value in row.items():
            if isinstance(value, Param):
                raise QueryError(f"update_many: {meta.name}.{key} is {value!r}; a row takes values, and a prepared update_many takes param('rows', fields=...)")
            if isinstance(value, Expression) and (key in meta.nested or key not in (*meta.input_fields, *meta.generated)):
                raise TypeError(f"{meta.name}.{key}: update_many takes plain values, not expressions")
            if key in meta.nested and isinstance(value, Mapping):
                raise TypeError(
                    f"update_many: {meta.name}.{key} is a dict; a dict patches, and update_many only replaces. "
                    f"Pass a {meta.nested[key].nt.name} value, or use update() to patch"
                )
            if (nested := _nested_values(meta, key, value)) is not None:
                values.update(nested)
            elif key in meta.input_fields or key in meta.generated:
                values[key] = value
                has_expr = has_expr or isinstance(value, Expression)
            elif isinstance(rel := meta.relations.get(key), BelongsTo):
                values.update(_link(rel, value))
            else:
                raise _no_field(meta, key)
        if any(isinstance(values.get(k), Expression) for k in pk):
            raise TypeError("update_many: the primary key must be a plain value")
        if any(values.get(k) is None for k in pk):
            raise ValueError(f"update_many row {n} has no {shown}")
        row_key = tuple(values[k] for k in pk)
        if row_key in seen:
            raise ValueError(f"update_many: {shown}={row_key[0] if len(pk) == 1 else row_key!r} appears twice")
        seen.add(row_key)
        keys = set(values)
        if fields is None:
            if keys == set(pk):
                raise ValueError(f"update_many rows need a field to set besides {shown}")
            fields = keys
        elif keys != fields:
            diff = ", ".join(sorted(keys ^ fields))
            raise ValueError(f"update_many rows must set the same fields; row {n} differs in {diff}")
        normalized.append(values)
    if fields is None:
        return [], [], None
    names = [*pk, *(f for f in meta.field_names if f in fields and f not in pk)]
    exprs: RowExprs | None = None
    if has_expr:
        exprs = RowExprs()
        known: dict[str, int] = {}
        for v in normalized:
            slots: list[Any] = []
            ctx = IRContext(model, slots)
            shape = [v[f]._ir(ctx) if isinstance(v[f], Expression) else None for f in names]
            text = json.dumps(shape)
            if (at := known.get(text)) is None:
                at = known[text] = len(exprs.shapes)
                exprs.shapes.append(shape)
            exprs.shape_of.append(at)
            exprs.slots.append(slots)
    return names, [[None if isinstance(v[f], Expression) else v[f] for f in names] for v in normalized], exprs


def _batch_names(model: type[Model], columns: Iterable[Any], what: str) -> list[str]:
    """The plain columns a ``param(..., fields=...)`` names, each once."""
    meta = model._meta
    names = _field_names(model, tuple(columns), what)
    for name in names:
        if name not in meta.input_fields and name not in meta.generated:
            raise TypeError(f"{what}: {meta.name}.{name} is not a plain column; a prepared batch takes plain columns")
    if len(set(names)) != len(names):
        raise TypeError(f"{what}: fields= names a column twice")
    if not names:
        raise TypeError(f"{what}: fields= needs at least one column")
    return names


def insert_batch(model: type[Model], columns: Iterable[Any]) -> tuple[list[str], set[str], dict[str, Any]]:
    """For a prepared ``insert_many(param(..., fields=...))``: the statement's fields in schema
    order, the fields a row gives, and the callable defaults of the fields no row gives."""
    meta = model._meta
    names = _batch_names(model, columns, "insert_many")
    given = set(names)
    calls: dict[str, Any] = {}
    for name, field in meta.input_fields.items():
        if name in given:
            continue
        if callable(field.default):
            calls[name] = field.default
        elif not (field.has_insert_default or field.nullable):
            raise ValueError(f"{meta.name}.{meta.leaf_group.get(name, name)} is required")
    return [n for n in meta.field_names if n in given or n in calls], given, calls


def update_batch(model: type[Model], columns: Iterable[Any]) -> tuple[list[str], int]:
    """For a prepared ``update_many(param(..., fields=...))``: the fields with the primary key
    first, and the size of the key."""
    meta = model._meta
    names = _batch_names(model, columns, "update_many")
    pk = list(meta.key_names)
    if missing := [k for k in pk if k not in names]:
        raise ValueError(f"update_many: fields= needs the primary key ({', '.join(missing)})")
    rest = [f for f in meta.field_names if f in names and f not in pk]
    if not rest:
        raise ValueError(f"update_many rows need a field to set besides {', '.join(pk)}")
    return [*pk, *rest], len(pk)


def assignments(model: type[Model], values: Mapping[str, Any], ctx: IRContext) -> list[dict[str, Any]]:
    """``SET`` items as IR: plain values become parameters, expressions compile in
    ``ctx``. A to-one relation (``author=user``) sets its key column."""
    meta = model._meta
    out = []
    for name, value in values.items():
        if (group := meta.nested.get(name)) is not None:
            out.extend(group.assignments(value, ctx))
            continue
        if (owner := meta.leaf_group.get(name)) is not None:
            raise TypeError(f"{meta.name}.{name} is a part of {owner!r}; set {owner!r} instead")
        rel = meta.relations.get(name)
        for name, value in (_link(rel, value) if isinstance(rel, BelongsTo) else {name: value}).items():
            if name not in meta.input_fields and name not in meta.generated:
                raise _no_field(meta, name)
            if isinstance(value, Ordering):
                raise TypeError(
                    f"{name}={value!r} is an ordering, for order_by(); write 0 - {value.expr!r} to negate a value"
                )
            node = value._ir(ctx) if isinstance(value, Expression) else ctx.param(value)
            out.append({"field": name, "value": node})
    return out


def _field_names(model: type[Model], columns: tuple[ColumnRef[Any], ...], what: str) -> list[str]:
    names = []
    for c in columns:
        if not isinstance(c, ColumnRef) or c._root is not model or c._path:
            raise TypeError(f"{what} expects columns of {model.__name__}, got {c!r}")
        names.append(c._field.name)
    return names


def returning_names(model: type[Model], columns: tuple[Any, ...], what: str = "returning") -> list[str] | None:
    """The stored field names of the columns given to ``returning(...)``; ``None`` for the default selection.
    Only plain columns of the model: a relation, labeled set or path is read with ``monorm.of(rows).load(...)``."""
    from .expr import no_alias
    from .nested import NestedRef

    names: list[str] = []
    for c in columns:
        if not isinstance(c, ColumnRef) or c._root is not model or c._path:
            raise TypeError(
                f"{what}() takes columns of {model.__name__}, got {c!r}; "
                "load relations of the returned rows with monorm.of(rows).load(...)"
            )
        no_alias(c)
        names.extend(c._load_names() if isinstance(c, NestedRef) else [c._field.name])
    if len(set(names)) != len(names):
        raise TypeError(f"{what}() names a field twice")
    return names or None


def _index_names(model: type[Any], index: IndexRef | Sequence[IndexRef] | None) -> list[str] | None:
    if index is None:
        return None
    refs = [index] if isinstance(index, IndexRef) else index
    if not isinstance(refs, (list, tuple)) or not all(isinstance(r, IndexRef) for r in refs):
        raise TypeError(f"on_conflict(index=...) takes {model.__name__}.indexes.<name> or a list of them, got {index!r}")
    foreign = [r for r in refs if r._model is not model]
    if foreign:
        raise TypeError(f"on_conflict(index={foreign[0]!r}) is not an index of {model.__name__}")
    return [r.name for r in refs]


class _Insert:
    __slots__ = (
        "_qs",
        "_fields",
        "_rows",
        "_provided",
        "_conflict",
        "_indexes",
        "_update",
        "_set",
        "_batch_size",
        "_names",
        "_prep",
        "_used",
    )

    def __init__(
        self,
        qs: QuerySet[Any],
        fields: list[str],
        rows: list[list[Any]],
        provided: set[str],
        conflict: list[str] | None = None,
        update: list[str] | None = None,
        set_: tuple[list[dict[str, Any]], list[Any]] | None = None,
        batch_size: int | None = None,
        indexes: list[str] | None = None,
        prep: ManyRows | None = None,
    ) -> None:
        if batch_size is not None and (
            isinstance(batch_size, bool) or not isinstance(batch_size, int) or batch_size < 1
        ):
            raise ValueError("batch_size must be an integer of at least 1")
        self._qs = qs
        self._fields = fields
        self._rows = rows
        self._provided = provided
        self._conflict = conflict
        self._indexes = indexes  # names of the unique indexes the conflict target takes predicates from
        self._update = update  # None: DO NOTHING
        self._set = set_  # DO UPDATE assignments (IR) and their parameters
        self._batch_size = batch_size
        self._names: list[str] | None = None  # returning(...) columns; None: the default selection
        self._prep = prep  # the rows of a prepared insert_many(param(..., fields=...))
        self._used = False

    def _prepared_only(self) -> None:
        """A statement with ``param()`` values runs only through ``prepare()``."""
        if self._prep is not None or any(isinstance(c, (Param, _Call)) for row in self._rows for c in row):
            raise QueryError("a write with param() values runs through .prepare(): call it with the values")
        _no_slots(self._set[1] if self._set else (), "an upsert")

    def _with_conflict(
        self,
        cls: type[Any],
        columns: tuple[ColumnRef[Any], ...],
        index: IndexRef | Sequence[IndexRef] | None,
        update: bool,
        update_fields: Iterable[ColumnRef[Any]] | None,
        update_values: Mapping[str, Any] | None,
    ) -> Any:
        self._used = True
        if self._conflict is not None:
            raise TypeError("on_conflict() is already given")
        model = self._qs.model
        target = _field_names(model, columns, "on_conflict")
        if not target:
            raise TypeError("on_conflict() needs the column(s) of a unique constraint")
        if not isinstance(update, bool):
            raise TypeError(f"on_conflict(update=...) must be True or False, got {update!r}")
        if not update and (update_fields is not None or update_values is not None):
            raise TypeError(
                "on_conflict(update=False) skips conflicting rows; it takes no update_fields or update_values"
            )
        indexes = _index_names(model, index)
        if not update:
            return cls(
                self._qs, self._fields, self._rows, self._provided, target, None, None, self._batch_size, indexes, self._prep
            )
        from .adapters import update_values as adapted

        update_values = adapted(model, update_values, "conflict writes")
        params = SlotParams()
        set_: tuple[list[dict[str, Any]], list[Any]] | None = None
        fields = None if update_fields is None else _field_names(model, tuple(update_fields), "update_fields")
        if fields is not None and not fields:
            raise TypeError("on_conflict(update_fields=[]) updates nothing; use update=False to skip conflicting rows")
        if update_values is not None and not update_values:
            raise TypeError("on_conflict(update_values={}) updates nothing; use update=False to skip conflicting rows")
        if fields is None and update_values is None:
            key = model._meta.key_names
            fields = [
                f
                for f in self._fields
                if f in self._provided and f not in target and f not in key and f not in model._meta.upsert_drop
            ]
        if update_values is not None:
            set_ = (assignments(model, update_values, IRContext(model, params)), params)
            overlap = set(fields or ()) & {a["field"] for a in set_[0]}
            if overlap:
                raise TypeError(
                    f"on_conflict() updates {', '.join(sorted(overlap))} in both update_fields and update_values"
                )
        return cls(
            self._qs, self._fields, self._rows, self._provided, target, fields or [], set_, self._batch_size, indexes, self._prep
        )

    def inspect(self) -> QueryInspection:
        """Inspect planned INSERT batches without executing them."""
        self._used = True
        return self._inspect_returning(isinstance(self, InsertOne))

    def _inspect_returning(self, returning: bool) -> QueryInspection:
        self._prepared_only()
        if not self._rows:
            return QueryInspection(0, False, ())
        options = {
            "conflict": self._conflict,
            "update": self._update,
            "set": self._set[0] if self._set else [],
            "indexes": self._indexes,
            "without_defaults": self._qs._without_defaults,
            "model_fields": self._names,
        }
        from .db import _with_scope

        options_json, params = _with_scope(json.dumps(options), self._set[1] if self._set else [])
        return QueryInspection._from_json(
            _inspection_native(self._qs).inspect_insert(
                self._qs.model._meta.label,
                self._fields,
                self._rows,
                options_json,
                params,
                self._batch_size,
                returning,
            )
        )

    async def _execute(self, returning: bool) -> Any:
        from .db import resolve

        self._prepared_only()
        if not self._rows:
            return [] if returning else 0
        db = resolve(self._qs._db)
        return await db._insert(
            self._qs.model._meta.label,
            self._fields,
            self._rows,
            self._conflict,
            self._update,
            self._set,
            self._qs._db,
            self._batch_size,
            self._indexes,
            returning=returning,
            without_defaults=self._qs._without_defaults,
            model_fields=self._names,
        )

    def __del__(self) -> None:
        if not getattr(self, "_used", True):
            warnings.warn(f"{self!r} was never awaited, so nothing was inserted", RuntimeWarning, stacklevel=2)

    def __repr__(self) -> str:
        clause = ""
        if self._conflict is not None:
            options = [f"update={self._update is not None}"]
            if self._update:
                options.append(f"update_fields=[{', '.join(self._update)}]")
            if self._set and self._set[0]:
                options.append(f"update_values={{{', '.join(a['field'] + ': ...' for a in self._set[0])}}}")
            if self._indexes is not None:
                options.append(f"index=[{', '.join(self._indexes)}]")
            clause = f" on_conflict({', '.join([*self._conflict, *options])})"
        return f"<{type(self).__name__} {self._qs.model.__name__} x{len(self._rows)}{clause}>"


class InsertOne(_Insert, Generic[M]):
    """``await`` gives the inserted instance. ``on_conflict()`` makes it an upsert."""

    __slots__ = ()

    @overload
    def on_conflict(
        self,
        *columns: ColumnRef[Any],
        index: IndexRef | Sequence[IndexRef] | None = None,
        update: Literal[True],
        update_fields: Iterable[ColumnRef[Any]] | None = None,
        update_values: Mapping[str, Any] | None = None,
    ) -> UpsertOne[M]: ...
    @overload
    def on_conflict(
        self,
        *columns: ColumnRef[Any],
        index: IndexRef | Sequence[IndexRef] | None = None,
        update: bool,
        update_fields: Iterable[ColumnRef[Any]] | None = None,
        update_values: Mapping[str, Any] | None = None,
    ) -> UpsertOne[M | None]: ...
    def on_conflict(
        self,
        *columns: ColumnRef[Any],
        index: IndexRef | Sequence[IndexRef] | None = None,
        update: bool,
        update_fields: Iterable[ColumnRef[Any]] | None = None,
        update_values: Mapping[str, Any] | None = None,
    ) -> UpsertOne[Any]:
        """Handle a row that violates the unique constraint on ``columns``. ``index`` is a
        unique index of the model on exactly these columns, or a list of them
        (``Task.indexes.task_one_open``); the predicates of the schema go in the target
        (``ON CONFLICT (...) WHERE ...``). Without ``index``, the one unique schema index
        with exactly these plain columns gives it. If any matching index has no predicate,
        no predicate is sent; two or more matching indexes that are all partial are an error.

        ``update=False`` keeps the existing row (``DO NOTHING``). ``update=True`` updates
        it: ``update_fields`` copy the new values, ``update_values`` set values or
        expressions such as ``{"views": Post.views + excluded(Post.views)}``. With
        neither, every given field except the conflict columns is overwritten, but not a
        field whose write assignment drops it from the upsert. The update also runs the upsert
        write assignments of the model unless the call sets their fields. ``await`` gives the affected-row count; ``.returning()`` the row."""
        return self._with_conflict(UpsertOne, columns, index, update, update_fields, update_values)  # type: ignore[no-any-return]

    def prepare(self) -> PreparedRows[M]:
        """Hold the statement: ``q = qs.insert(a=param("a")).prepare()``, then ``await q(a=1)``
        gives the instance."""
        from .prepared_write import prepare_insert

        self._used = True
        return prepare_insert(self._qs, self, "one")

    def returning(self, *columns: ColumnRef[Any]) -> InsertReturning[M]:
        """Give the instance with only ``columns`` (and the key) loaded; without columns, the
        default selection. Other fields raise ``NotLoaded``."""
        self._names = returning_names(self._qs.model, columns)
        self._used = True
        return InsertReturning(self, one=True)

    def __await__(self) -> Generator[Any, None, M]:
        self._used = True
        return self._one().__await__()

    async def _one(self) -> M:
        objs: list[M] = await self._execute(True)
        return objs[0]


class UpsertOne(_Insert, Generic[R_co]):
    """``insert(...).on_conflict(...)``: ``await`` gives the affected-row count (0 or 1);
    ``.returning()`` the inserted or updated instance (``None`` for a skipped row)."""

    __slots__ = ()

    def prepare(self) -> PreparedRows[int]:
        """Hold the upsert; a call gives the affected-row count. The conflict columns are fixed."""
        from .prepared_write import prepare_insert

        self._used = True
        return prepare_insert(self._qs, self, "count")

    def returning(self, *columns: ColumnRef[Any]) -> InsertReturning[R_co]:
        """``RETURNING`` the row: ``await`` gives the instance, ``None`` when
        ``update=False`` skipped the row. With ``columns``, the instance holds those and the key."""
        self._names = returning_names(self._qs.model, columns)
        self._used = True
        return InsertReturning(self, one=True)

    def __await__(self) -> Generator[Any, None, int]:
        self._used = True
        return self._execute(False).__await__()


class InsertMany(_Insert, Generic[M]):
    """``await`` gives the number of rows inserted or updated; ``.returning()`` the
    instances. Rows beyond the parameter limit, or beyond ``batch_size``, go to further
    statements in one transaction."""

    __slots__ = ()

    def on_conflict(
        self,
        *columns: ColumnRef[Any],
        index: IndexRef | Sequence[IndexRef] | None = None,
        update: bool,
        update_fields: Iterable[ColumnRef[Any]] | None = None,
        update_values: Mapping[str, Any] | None = None,
    ) -> InsertMany[M]:
        """Handle rows that violate the unique constraint on ``columns``. ``index`` is a
        unique index of the model on exactly these columns, or a list of them
        (``Task.indexes.task_one_open``); the predicates of the schema go in the target
        (``ON CONFLICT (...) WHERE ...``). Without ``index``, the one unique schema index
        with exactly these plain columns gives it. If any matching index has no predicate,
        no predicate is sent; two or more matching indexes that are all partial are an error.

        ``update=False`` skips conflicting rows (``DO NOTHING``). ``update=True``
        updates them: ``update_fields`` copy the new values, ``update_values`` set values
        or expressions such as ``{"views": Post.views + excluded(Post.views)}``. With
        neither, every given field except the conflict columns is overwritten."""
        return self._with_conflict(InsertMany, columns, index, update, update_fields, update_values)  # type: ignore[no-any-return]

    def prepare(self) -> PreparedRows[int]:
        """Hold the batch insert: ``insert_many(param("rows", fields=(...))).prepare()``; a call
        takes ``rows=[...]`` and gives the row count."""
        from .prepared_write import prepare_insert

        self._used = True
        return prepare_insert(self._qs, self, "count")

    def returning(self, *columns: ColumnRef[Any]) -> InsertReturning[list[M]]:
        """``RETURNING`` the rows: ``await`` gives the instances in input order; rows
        that ``update=False`` skipped are left out. With ``columns``, each instance holds those and
        the key; without, the default selection."""
        self._names = returning_names(self._qs.model, columns)
        self._used = True
        return InsertReturning(self, one=False)

    def __await__(self) -> Generator[Any, None, int]:
        self._used = True
        return self._execute(False).__await__()


class InsertReturning(Generic[R_co]):
    """An insert with ``.returning()``: ``await`` gives the instance(s)."""

    __slots__ = ("_insert", "_one", "_used")

    def __init__(self, insert: _Insert, *, one: bool) -> None:
        self._insert = insert
        self._one = one
        self._used = False

    def prepare(self) -> PreparedRows[R_co]:
        """Hold the statement; a call gives the instance (``None`` for a skipped upsert row) or the list."""
        from .prepared_write import prepare_insert

        self._used = True
        if not self._one:
            shape = "list"
        else:
            shape = "optional" if isinstance(self._insert, UpsertOne) else "one"
        return prepare_insert(self._insert._qs, self._insert, shape)

    def inspect(self) -> QueryInspection:
        self._used = True
        return self._insert._inspect_returning(True)

    async def _rows(self) -> Any:
        objs: list[Any] = await self._insert._execute(True)
        if self._one:
            return objs[0] if objs else None
        return objs

    def __await__(self) -> Generator[Any, None, R_co]:
        self._used = True
        return self._rows().__await__()

    def __del__(self) -> None:
        if not getattr(self, "_used", True):
            warnings.warn(f"{self!r} was never awaited, so nothing was inserted", RuntimeWarning, stacklevel=2)

    def __repr__(self) -> str:
        return f"{self._insert!r}.returning()"


class CopyInsert(Generic[M]):
    """``insert_many(rows, copy=True)``: a Postgres ``COPY``. ``await`` gives the number
    of rows written; there is no ``RETURNING``, so no instances. Postgres fails the load when
    row-level security applies to the role; use ``insert_many(rows)`` there."""

    __slots__ = ("_qs", "_fields", "_rows", "_used")

    def __init__(self, qs: QuerySet[M], fields: list[str], rows: list[list[Any]]) -> None:
        self._qs = qs
        self._fields = fields
        self._rows = rows
        self._used = False

    def on_conflict(
        self,
        *columns: ColumnRef[Any],
        index: IndexRef | Sequence[IndexRef] | None = None,
        update: bool,
        update_fields: Iterable[ColumnRef[Any]] | None = None,
        update_values: Mapping[str, Any] | None = None,
    ) -> NoReturn:
        self._used = True
        raise TypeError("insert_many(copy=True) can't be combined with on_conflict(); COPY stops at the first conflict")

    async def _count(self) -> int:
        from .db import resolve

        if not self._rows:
            return 0
        n: int = await resolve(self._qs._db)._copy(self._qs.model._meta.label, self._fields, self._rows)
        return n

    def __await__(self) -> Generator[Any, None, int]:
        self._used = True
        return self._count().__await__()

    def __del__(self) -> None:
        if not getattr(self, "_used", True):
            warnings.warn(f"{self!r} was never awaited, so nothing was inserted", RuntimeWarning, stacklevel=2)

    def __repr__(self) -> str:
        return f"<CopyInsert {self._qs.model.__name__} x{len(self._rows)}>"


# -- UPDATE / DELETE -----------------------------------------------------------------------


class _SetStatement(Generic[M]):
    """An UPDATE or DELETE over a query set, compiled (and validated) when created."""

    __slots__ = ("_qs", "_ir", "_params", "_used")
    _verb = ""

    def __init__(self, qs: QuerySet[M], ir: dict[str, Any] | None, params: list[Any]) -> None:
        self._qs = qs
        self._ir = ir  # None: nothing to do (an update without values)
        self._params = params
        self._used = False

    def returning(self, *columns: ColumnRef[Any]) -> Returning[M]:
        """Run with ``RETURNING`` and give the affected rows as instances instead of a
        count. With ``columns``, the instances hold those and the key; without, the default selection."""
        return self._returning(returning_names(self._qs.model, columns))

    def _returning(self, names: list[str] | None) -> Returning[M]:
        self._used = True
        return Returning(self._qs, self._returning_ir(names), self._params)

    def _returning_ir(self, names: list[str] | None) -> dict[str, Any] | None:
        if self._ir is None:
            return None
        ir = {**self._ir, "returning": True}
        if names is not None:
            ir["model_fields"] = names
        return ir

    def prepare(self) -> PreparedSet[int]:
        """Hold the statement; a call binds the ``param()`` values and gives the row count:
        ``await q(id=3, name="x")``."""
        from .prepared_write import PreparedSet

        self._used = True
        return PreparedSet(self._qs, self._ir, self._params)

    def inspect(self) -> QueryInspection:
        """Inspect this mutation without executing it."""
        self._used = True
        _no_slots(self._params, "inspect()")
        return _inspect(self._qs, self._ir, self._params)

    async def _count(self) -> int:
        _no_slots(self._params, "a write")
        if self._ir is None:
            return 0
        n: int = await self._qs._run(self._ir, self._params)
        return n

    def __await__(self) -> Generator[Any, None, int]:
        self._used = True
        return self._count().__await__()

    def __del__(self) -> None:
        if not getattr(self, "_used", True):
            warnings.warn(f"{self!r} was never awaited, so nothing was {self._verb}", RuntimeWarning, stacklevel=2)

    def __repr__(self) -> str:
        return f"<{type(self).__name__} {self._qs!r}>"


class Update(_SetStatement[M]):
    """``await`` gives the number of rows updated; ``.returning()`` the rows."""

    __slots__ = ()
    _verb = "updated"

    @classmethod
    def build(cls, qs: QuerySet[M], values: Mapping[str, Any]) -> Update[M]:
        params = SlotParams()
        ir = qs._mutation_ir("update", params, values, joins=True)
        return cls(qs, ir if ir["set"] else None, params)


class Delete(_SetStatement[M]):
    """``await`` gives the number of rows deleted; ``.returning()`` the rows."""

    __slots__ = ()
    _verb = "deleted"

    @classmethod
    def build(cls, qs: QuerySet[M], *, hard: bool = False) -> Delete[M]:
        params = SlotParams()
        ir = qs._mutation_ir("delete", params)
        if hard:
            ir["hard"] = True
        return cls(qs, ir, params)


class Returning(Generic[M]):
    """An UPDATE or DELETE with ``RETURNING``: ``await`` gives the affected rows."""

    __slots__ = ("_qs", "_ir", "_params", "_used")

    def __init__(self, qs: QuerySet[M], ir: dict[str, Any] | None, params: list[Any]) -> None:
        self._qs = qs
        self._ir = ir
        self._params = params
        self._used = False

    def prepare(self) -> PreparedSet[list[M]]:
        """Hold the statement; a call gives the rows."""
        from .prepared_write import PreparedSet

        self._used = True
        return PreparedSet(self._qs, self._ir, self._params)

    def inspect(self) -> QueryInspection:
        """Inspect this mutation without executing it."""
        self._used = True
        _no_slots(self._params, "inspect()")
        return _inspect(self._qs, self._ir, self._params)

    async def _rows(self) -> list[M]:
        _no_slots(self._params, "a write")
        if self._ir is None:
            return []
        rows: list[M] = await self._qs._run(self._ir, self._params)
        return rows

    def __await__(self) -> Generator[Any, None, list[M]]:
        self._used = True
        return self._rows().__await__()

    def __del__(self) -> None:
        if not getattr(self, "_used", True):
            warnings.warn(f"{self!r} was never awaited, so nothing ran", RuntimeWarning, stacklevel=2)

    def __repr__(self) -> str:
        op = "?" if self._ir is None else self._ir["op"]
        return f"<Returning {op} {self._qs!r}>"


class UpdateMany(Generic[M]):
    """``update_many``: ``await`` gives the number of rows updated; ``.returning()`` the
    rows."""

    __slots__ = ("_qs", "_fields", "_rows", "_batch_size", "_names", "_plan", "_used", "_exprs", "_set_values")

    def __init__(
        self,
        qs: QuerySet[M],
        rows: Iterable[Mapping[str, Any]] | Param,
        batch_size: int | None,
        update_values: Mapping[str, Any] | None = None,
    ) -> None:
        if batch_size is not None and batch_size < 1:
            raise ValueError("batch_size must be at least 1")
        if update_values is not None and not update_values:
            raise TypeError("update_many(update_values={}) sets nothing; leave update_values out")
        self._set_values = update_values
        self._exprs: RowExprs | None = None
        qs._mutation_ir("update", SlotParams(), guard=False)  # rejects sliced and locked query sets
        self._qs = qs
        self._plan: ManyRows | None = None
        if isinstance(rows, Param):
            from .prepared_write import ManyRows

            if rows.fields is None:
                raise TypeError("update_many(param(...)) needs fields=: param('rows', fields=(Model.id, Model.a))")
            self._fields, keys = update_batch(qs.model, rows.fields)
            self._rows: list[list[Any]] = []
            self._plan = ManyRows(qs.model, rows.name, self._fields, self._fields, {}, keys)
        else:
            self._fields, self._rows, self._exprs = prepare_update_rows(qs.model, rows)
        self._batch_size = batch_size
        self._names: list[str] | None = None  # returning(...) columns; None: the default selection
        self._used = False

    def inspect(self) -> QueryInspection:
        self._used = True
        return self._inspect_returning(False)

    def _prepared_only(self) -> None:
        if self._plan is not None:
            raise QueryError("a write with param() values runs through .prepare(): call it with the values")

    def prepare(self) -> PreparedRows[int]:
        """Hold the batch update: ``update_many(param("rows", fields=(Model.id, Model.a))).prepare()``;
        a call takes ``rows=[...]`` and gives the row count."""
        from .prepared_write import prepare_update_many

        self._used = True
        return prepare_update_many(self, "count")

    def _many(self, params: list[Any]) -> _native.NativeMany | None:
        """The expression rows and the ``update_values`` for the engine; their parameters go after the filters'."""
        model = self._qs.model
        sets = assignments(model, self._set_values, IRContext(model, params)) if self._set_values else []
        exprs = self._exprs
        if exprs is None and not sets:
            return None
        shapes = exprs.shapes if exprs else []
        return json.dumps({"update_values": sets, "shapes": shapes}), exprs.shape_of if exprs else [], exprs.slots if exprs else []

    def _inspect_returning(self, returning: bool) -> QueryInspection:
        from .db import _with_scope

        self._prepared_only()
        if not self._rows:
            return QueryInspection(0, False, ())
        params: list[Any] = []
        ir = self._qs._mutation_ir("update", params, guard=False)
        if "with" in ir:
            raise QueryError("update_many() filters can't read CTEs")
        many = self._many(params)
        filters, params = _with_scope(json.dumps(ir["filters"]), params, key="filters")
        return QueryInspection._from_json(
            _inspection_native(self._qs).inspect_update_many(
                self._qs.model._meta.label,
                self._fields,
                self._rows,
                filters,
                params,
                self._batch_size,
                returning,
                model_fields=self._names,
                without_defaults=json.dumps(self._qs._without_defaults),
                many=many,
            )
        )

    async def _run(self, returning: bool) -> Any:
        from .db import resolve

        self._prepared_only()
        if not self._rows:
            return [] if returning else 0
        params: list[Any] = []
        ir = self._qs._mutation_ir("update", params, guard=False)
        if "with" in ir:
            raise QueryError("update_many() filters can't read CTEs")
        many = self._many(params)
        db = resolve(self._qs._db)
        return await db._update_many(
            self._qs.model._meta.label,
            self._fields,
            self._rows,
            ir["filters"],
            params,
            returning,
            self._batch_size,
            self._qs._db,
            self._qs._without_defaults,
            self._names,
            many,
        )

    def returning(self, *columns: ColumnRef[Any]) -> _UpdateManyReturning[M]:
        """Run with ``RETURNING`` and give the updated rows instead of a count. With ``columns``,
        the instances hold those and the key; without, the default selection."""
        self._names = returning_names(self._qs.model, columns)
        self._used = True
        return _UpdateManyReturning(self)

    async def _count(self) -> int:
        n: int = await self._run(False)
        return n

    def __await__(self) -> Generator[Any, None, int]:
        self._used = True
        return self._count().__await__()

    def __del__(self) -> None:
        if not getattr(self, "_used", True):
            warnings.warn(f"{self!r} was never awaited, so nothing was updated", RuntimeWarning, stacklevel=2)

    def __repr__(self) -> str:
        return f"<UpdateMany {self._qs.model.__name__} x{len(self._rows)} ({', '.join(self._fields[1:])})>"


class _UpdateManyReturning(Generic[M]):
    __slots__ = ("_stmt",)

    def __init__(self, stmt: UpdateMany[M]) -> None:
        self._stmt = stmt

    def prepare(self) -> PreparedRows[list[M]]:
        """Hold the batch update; a call gives the updated rows."""
        from .prepared_write import prepare_update_many

        return prepare_update_many(self._stmt, "list")

    def inspect(self) -> QueryInspection:
        return self._stmt._inspect_returning(True)

    async def _rows(self) -> list[M]:
        rows: list[M] = await self._stmt._run(True)
        return rows

    def __await__(self) -> Generator[Any, None, list[M]]:
        return self._rows().__await__()
