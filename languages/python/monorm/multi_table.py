"""Explicit multi-table operations; imported only when attach is requested."""

from __future__ import annotations

from collections.abc import Iterable, Mapping
from typing import TYPE_CHECKING, Any, TypeVar, cast

from . import _native
from .adapters import Adapt, adapts
from .expr import Expression
from .protection import allowed_writes

if TYPE_CHECKING:
    from .model import Model
    from .query import QuerySet

M = TypeVar("M", bound="Model")


def _local_values(qs: QuerySet[M], values: Mapping[str, Any], adapters: Mapping[str, Adapt]) -> dict[str, Any]:
    meta = qs.model._meta
    fields = meta.attach_fields
    if fields is None:
        raise TypeError(f"{meta.name} is not a child of a multi-table model")
    local: dict[str, Any] = {}
    for name, value in values.items():
        if name not in fields:
            raise TypeError(f"{meta.name}.{name}: attach accepts only local child fields")
        if isinstance(value, Expression):
            raise TypeError("attach takes plain values, not expressions")
        local[name] = adapters[name](value) if name in adapters else value
    for name, field in fields.items():
        if name in local:
            continue
        if callable(field.default):
            local[name] = field.default()
        elif not (field.has_server_value or field.nullable):
            raise ValueError(f"{meta.name}.{name} is required")
    return local


async def attach(qs: QuerySet[M], parent_id: Any, values: Mapping[str, Any]) -> M:
    from .db import resolve

    meta = qs.model._meta
    local = _local_values(qs, values, adapts(qs.model, "attach"))
    names = list(local)
    db = resolve(qs._db)
    local_rows, tx, allowed = [[local[n] for n in names]], db._tx(), allowed_writes()
    rows = await db._call(
        lambda t: db._engine.attach(meta.label, parent_id, names, local_rows, tx, qs._db, allowed, t),
        ("attach", meta.label, names),
    )
    return cast(M, rows[0])


async def attach_many(qs: QuerySet[M], items: Iterable[tuple[Any, Mapping[str, Any]]]) -> list[M]:
    """Attach child values to many existing parents: one multi-row insert, rows in input order."""
    from .db import resolve

    meta = qs.model._meta
    adapters = adapts(qs.model, "attach")
    pairs = [(parent_id, _local_values(qs, values, adapters)) for parent_id, values in items]
    if not pairs:
        return []
    names = list(dict.fromkeys(name for _, local in pairs for name in local))
    local_rows = [[local.get(n, _native.DEFAULT) for n in names] for _, local in pairs]
    parent_ids = [parent_id for parent_id, _ in pairs]
    db = resolve(qs._db)
    tx, allowed = db._tx(), allowed_writes()
    rows = await db._call(
        lambda t: db._engine.attach_many(meta.label, parent_ids, names, local_rows, tx, qs._db, allowed, t),
        ("attach_many", meta.label, names),
    )
    return cast("list[M]", list(rows))
