"""Async field adapters: one write pipeline for fields whose value needs I/O before the SQL.

A write runs ``validate`` (sync, no I/O) for every adapted value, then ``await prepare`` for each value
that needs it, then the SQL. ``decode`` runs on read. An extension registers an adapter with
:func:`register_field_adapter` and relies on the pipeline.

The ORM never deletes a prepared object. If the SQL fails, the error holds the prepared operation, and
``operation.execute()`` retries the SQL with no new ``prepare`` call.
"""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable, Callable, Generator, Iterable, Mapping
from dataclasses import dataclass
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, Literal, Protocol, TypeVar
from weakref import WeakKeyDictionary

from .expr import IR, Excluded, Expression, Param
from .hooks import PreparedInsert, PreparedUpdate, _prepare_update, decode_field, prepare_insert, prepare_update
from .protection import allow_writes, allowed_writes
from .write import CopyInsert, InsertMany, InsertOne, Returning, Update, UpdateMany, prepare_rows

if TYPE_CHECKING:
    from .model import Model
    from .query import QuerySet

__all__ = [
    "AdapterWriteCancelled",
    "AdapterWriteError",
    "FieldAdapter",
    "FieldAdapterError",
    "Pending",
    "PreparedWrite",
    "register_field_adapter",
]

_T = TypeVar("_T")
CONCURRENCY = 16
V_co = TypeVar("V_co", covariant=True)
S = TypeVar("S")


class FieldAdapterError(ValueError):
    """An adapted value or statement that the pipeline rejects before any ``prepare`` call."""


@dataclass(frozen=True)
class Pending:
    """What ``validate`` returns for a value that needs ``prepare``.

    ``value`` goes to ``prepare``. ``placeholder`` is a stored value of the right type that checks the
    statement before any ``prepare`` call; it is never written."""

    value: Any
    placeholder: Any


class FieldAdapter(Protocol[V_co, S]):
    """The operations of one adapted field. ``S`` is the stored value, ``V_co`` the value the model shows."""

    def validate(self, value: Any) -> S | Pending:
        """Return the stored value, or :class:`Pending` when ``prepare`` must run. Sync, no I/O.
        It must also accept a stored value: ``prepare`` results, and values that ``through_defaults`` writes after a
        ``prepare`` call, go through ``validate`` once more on their way to the insert."""
        ...

    async def prepare(self, value: Any) -> S:
        """Turn the ``value`` of a :class:`Pending` into the stored value."""
        ...

    def decode(self, stored: S) -> V_co:
        """Turn a loaded stored value into the value the model shows. Sync, no I/O."""
        ...


_ADAPTERS: WeakKeyDictionary[type, dict[str, FieldAdapter[Any, Any]]] = WeakKeyDictionary()
_Pending = dict[str, tuple[FieldAdapter[Any, Any], Any]]
_BatchPending = dict[tuple[int, str], tuple[FieldAdapter[Any, Any], Any]]


def register_field_adapter(
    model: type[Model], field: str, adapter: FieldAdapter[Any, Any], methods: Mapping[str, Callable[..., Any]] | None = None
) -> None:
    """Adapt ``model.field``: its writes run the pipeline and its loaded value reads through ``decode``.

    ``methods`` become instance methods; a name that a model member already uses raises ``FieldAdapterError``."""
    from .model import _RESERVED

    registered = _ADAPTERS.setdefault(model, {})
    if field in registered:
        raise FieldAdapterError(f"{model.__name__}.{field} already has a field adapter")
    for name in methods or {}:
        if name in _RESERVED or any(name in vars(base) for base in model.__mro__):
            raise FieldAdapterError(f"{model.__name__}.{name}: adapter method collides with a model member")
    decode_field(model, field, adapter.decode)
    registered[field] = adapter
    for name, method in (methods or {}).items():
        setattr(model, name, method)
    # Children that exist already; a later one takes its decoders when its registry is prepared.
    for child in list(model._meta.registry):
        if any(owner is model for owner, _ in child._meta.inherited or ()):
            decode_inherited(child)


def field_adapters(model: type[Model]) -> Mapping[str, FieldAdapter[Any, Any]]:
    """The adapters of ``model`` by field: its own, and the ones of the parent models that store its inherited fields."""
    meta = model._meta
    own = _ADAPTERS.get(model)
    if meta.inherited is None and meta.registry._app_modules:
        meta.registry.prepare()
    if not meta.inherited:
        return own or {}
    found: dict[str, FieldAdapter[Any, Any]] = {}
    for owner, names in meta.inherited:
        registered = _ADAPTERS.get(owner)
        if registered:
            found.update((name, registered[source]) for name, source in names if source in registered)
    if own:
        found.update(own)
    return found


def decode_inherited(model: type[Model]) -> None:
    """Read the inherited adapted fields of ``model`` through the adapters of its parents."""
    if model._meta.inherited:
        for name, adapter in field_adapters(model).items():
            decode_field(model, name, adapter.decode)


class Adapt:
    """``validate`` for a value of one adapted field on a path that runs no ``prepare``."""

    __slots__ = ("_where", "_adapter", "_path")

    def __init__(self, model: type[Model], field: str, adapter: FieldAdapter[Any, Any], path: str) -> None:
        self._where = f"{model.__name__}.{field}"
        self._adapter = adapter
        self._path = path

    def __call__(self, value: Any) -> Any:
        if isinstance(value, Expression):
            raise FieldAdapterError(f"{self._where}: an adapted field takes no expression")
        stored = self._adapter.validate(value)
        if isinstance(stored, Pending):
            raise FieldAdapterError(f"{self._where}: a value that needs prepare is unsupported in {self._path}")
        return stored


class _AdaptedParam(Param):
    """A ``param()`` that sets an adapted field: ``validate`` runs on the value of each call."""

    __slots__ = ("adapt",)

    def __init__(self, source: Param, adapt: Adapt) -> None:
        self.name, self.type, self.fields = source.name, source.type, source.fields
        self.adapt = adapt

    def _slot(self, ctx_params: list[Any], transform: Callable[[Any], Any] | None = None) -> IR:
        return super()._slot(ctx_params, self.adapt)


def adapts(model: type[Model], path: str) -> dict[str, Adapt]:
    """The :class:`Adapt` of each adapted field of ``model``; empty for a model without one."""
    return {name: Adapt(model, name, adapter, path) for name, adapter in field_adapters(model).items()}


def update_values(model: type[Model], values: Mapping[str, Any] | None, path: str) -> Mapping[str, Any] | None:
    """Validate the adapted fields of an ``update_values`` map. ``excluded()`` of the same field stays, because
    the row that it reads went through the adapter."""
    adapters = field_adapters(model)
    if not values or not adapters or not adapters.keys() & values.keys():
        return values
    checked = dict(values)
    for name, value in values.items():
        adapter = adapters.get(name)
        if adapter is None or (isinstance(value, Excluded) and value._column._field.name == name):
            continue
        if isinstance(value, Param):
            checked[name] = _AdaptedParam(value, Adapt(model, name, adapter, "a prepared write"))
        else:
            checked[name] = Adapt(model, name, adapter, path)(value)
    return checked


def split(
    model: type[Model], values: Mapping[str, Any], adapters: Mapping[str, FieldAdapter[Any, Any]] | None = None
) -> tuple[dict[str, Any], _Pending] | None:
    """Validate the adapted values. Return the values that check the statement, and the pending
    ones by field; ``None`` when ``values`` has no adapted field. A ``param()`` validates in each call."""
    if adapters is None:
        adapters = field_adapters(model)
    if not adapters or not adapters.keys() & values.keys():
        return None
    checked = dict(values)
    pending: _Pending = {}
    for name, value in values.items():
        adapter = adapters.get(name)
        if adapter is None:
            continue
        if isinstance(value, Param):
            checked[name] = _AdaptedParam(value, Adapt(model, name, adapter, "a prepared write"))
            continue
        if isinstance(value, Expression):
            raise FieldAdapterError(f"{model.__name__}.{name}: an adapted field takes no expression")
        result = adapter.validate(value)
        if isinstance(result, Pending):
            pending[name] = (adapter, result.value)
            result = result.placeholder
        checked[name] = result
    if pending and any(isinstance(value, Param) for value in values.values()):
        raise FieldAdapterError(f"{model.__name__}.{next(iter(pending))}: a value that needs prepare is unsupported in a prepared write")
    return checked, pending


async def prepare_values(model: type[Model], values: Mapping[str, Any]) -> dict[str, Any]:
    """Run the ``prepare`` calls of the adapted ``values`` once. Return ``values`` with the stored
    values in place of the pending ones."""
    split_values = split(model, values)
    if split_values is None or not split_values[1]:
        return dict(values)
    operation = PreparedWrite(split_values[1])
    await operation.prepare()
    return {**values, **operation.stored}


def split_rows(model: type[Model], rows: Iterable[Mapping[str, Any]]) -> tuple[list[Mapping[str, Any]], _BatchPending]:
    """Validate the adapted values of every row of a batch write. Return the rows that check the
    statement, and the pending values by ``(row index, field)``."""
    adapters = field_adapters(model)
    if not adapters:
        return list(rows), {}
    out: list[Mapping[str, Any]] = []
    pending: _BatchPending = {}
    for index, row in enumerate(rows):
        split_row = split(model, row, adapters)
        if split_row is None:
            out.append(row)
            continue
        checked, row_pending = split_row
        out.append(checked)
        for name, item in row_pending.items():
            pending[(index, name)] = item
    return out, pending


def _fill_rows(rows: Iterable[Mapping[str, Any]], stored: Mapping[tuple[int, str], Any]) -> list[dict[str, Any]]:
    filled = [dict(row) for row in rows]
    for (index, name), value in stored.items():
        filled[index][name] = value
    return filled


class _WriteFailure(BaseException):
    """The operation and the stored values that every failed adapted write carries."""

    def __init__(self, operation: PreparedWrite, message: str):
        super().__init__(message)
        self.operation = operation

    @property
    def stored(self) -> Mapping[Any, Any]:
        return self.operation.stored


class AdapterWriteError(_WriteFailure, Exception):
    """A ``prepare`` call or the SQL failed. ``stored`` holds the values that ``prepare`` produced.
    After every ``prepare`` call finished, ``operation.execute()`` retries the SQL with no new ``prepare`` call."""

    def __init__(self, operation: PreparedWrite):
        super().__init__(operation, "adapted write failed; inspect error.stored and error.operation")


class AdapterWriteCancelled(_WriteFailure, asyncio.CancelledError):
    def __init__(self, operation: PreparedWrite):
        super().__init__(operation, "adapted write cancelled; inspect error.stored and error.operation")


class PreparedWrite:
    """The ``prepare`` calls of one statement, run once. A failed or cancelled ``prepare`` call is final,
    because a stream cannot be replayed.

    A single write keys its values by field and runs the calls in order. A batch write keys them by
    ``(row index, field)`` and runs up to ``limit`` calls at once; after a failure it starts no new
    call, and ``stored`` holds the values of the calls that finished."""

    def __init__(self, pending: Mapping[Any, tuple[FieldAdapter[Any, Any], Any]], limit: int | None = None):
        self._pending = dict(pending)
        # One object in several slots (a shared one-shot stream) prepares once.
        groups: dict[tuple[int, int] | Any, tuple[FieldAdapter[Any, Any], Any, list[Any]]] = {}
        for key, (adapter, value) in self._pending.items():
            scalar = value is None or isinstance(value, (str, bytes, int, float))  # equal scalars are not one object
            groups.setdefault(key if scalar else (id(adapter), id(value)), (adapter, value, []))[2].append(key)
        self._groups = list(groups.values())
        self._limit = limit
        self._stored: dict[Any, Any] = {}
        self._state: Literal["new", "preparing", "ready", "failed"] = "new"
        self._executing = False
        self._statement: Callable[[Mapping[Any, Any]], Awaitable[Any]] | None = None

    @property
    def stored(self) -> Mapping[Any, Any]:
        """The stored values that ``prepare`` produced so far, by field (batch: by row index and field)."""
        return MappingProxyType(self._stored)

    async def prepare(self) -> Mapping[Any, Any]:
        if self._state == "ready":
            return self.stored
        if self._state != "new":
            raise FieldAdapterError("prepare is running or failed; its input cannot be replayed")
        self._state = "preparing"
        try:
            if self._limit is None:
                for adapter, value, keys in self._groups:
                    stored = await adapter.prepare(value)
                    for key in keys:
                        self._stored[key] = stored
            else:
                await self._prepare_concurrently(self._limit)
            self._state = "ready"
            return self.stored
        except BaseException as error:
            self._state = "failed"
            if isinstance(error, asyncio.CancelledError):
                raise AdapterWriteCancelled(self) from error
            if isinstance(error, Exception):
                raise AdapterWriteError(self) from error
            raise

    async def _prepare_concurrently(self, limit: int) -> None:
        slots = asyncio.Semaphore(limit)
        failure: list[BaseException] = []

        async def one(adapter: FieldAdapter[Any, Any], value: Any, keys: list[Any]) -> None:
            async with slots:
                if failure:
                    return
                try:
                    stored = await adapter.prepare(value)
                except BaseException as error:  # a CancelledError raised by one call is a failure too
                    failure.append(error)
                    return
                for key in keys:
                    self._stored[key] = stored

        await asyncio.gather(*(one(adapter, value, keys) for adapter, value, keys in self._groups))
        if failure:
            raise failure[0]

    async def execute(self, statement: Callable[[Mapping[Any, Any]], Awaitable[_T]] | None = None) -> _T:
        """Run ``prepare`` once, then ``statement(stored)``. Without ``statement``, run the last one again."""
        if statement is not None:
            self._statement = statement
        if self._statement is None:
            raise FieldAdapterError("no statement to run")
        if self._executing:
            raise FieldAdapterError("adapted write already executing")
        self._executing = True
        try:
            stored = await self.prepare()
            result: _T = await self._statement(stored)
            return result
        except (AdapterWriteError, AdapterWriteCancelled):
            raise
        except asyncio.CancelledError as error:
            raise AdapterWriteCancelled(self) from error
        except Exception as error:
            raise AdapterWriteError(self) from error
        finally:
            self._executing = False


_NOT_HELD = "a value that needs prepare is unsupported in a prepared write"


class _AdaptedWrite:
    """Shared state and ``await`` of a write whose values need ``prepare``. The statement is an
    ordinary insert or update over the placeholder values, so ``inspect()`` shows the SQL shape and
    runs no ``prepare`` call."""

    _used: bool
    qs: QuerySet[Any]
    checked: dict[str, Any]
    operation: PreparedWrite

    async def run(self) -> Any:
        raise NotImplementedError

    def __await__(self) -> Generator[Any, None, Any]:
        self._used = True
        return self.run().__await__()


class PendingInsert(_AdaptedWrite, InsertOne[Any]):
    """``await`` runs the ``prepare`` calls, then inserts. ``operation`` keeps the stored values for a retry."""

    def __init__(self, qs: QuerySet[Any], checked: dict[str, Any], pending: _Pending):
        self.qs, self.checked = qs, checked
        # Check the statement now; write protection waits for the await, like any lazy write.
        with allow_writes(qs.model):
            prepare_insert(qs, checked)
        self.operation = PreparedWrite(pending)
        super().__init__(qs, *prepare_rows(qs.model, [checked]))

    def on_conflict(self, *columns: Any, **options: Any) -> Any:
        self._used = True
        raise FieldAdapterError("a value that needs prepare is unsupported in conflict writes")

    async def prepare(self) -> None:  # type: ignore[override]
        """Check write protection, then run the ``prepare`` calls now. ``await`` then runs the SQL only."""
        prepare_insert(self.qs, self.checked)
        await self.operation.prepare()

    async def run(self) -> Any:
        prepared: PreparedInsert[Any] = prepare_insert(self.qs, self.checked)
        return await self.operation.execute(lambda stored: prepared.execute({**self.checked, **stored}, self._names))

    async def _execute(self, returning: bool) -> Any:
        """``returning(...)``: the same insert, as a list of the one instance."""
        return [await self.run()]


class PendingUpdate(_AdaptedWrite, Update[Any]):
    """The update of a value that needs ``prepare``: one ``prepare`` call, and the stored value goes to
    every matching row. ``returning()`` gives the rows."""

    def __init__(self, qs: QuerySet[Any], checked: dict[str, Any], pending: _Pending):
        self.qs, self.checked = qs, checked
        with allow_writes(qs.model):
            prepare_update(qs, checked)
        self.operation = PreparedWrite(pending)
        params: list[Any] = []
        super().__init__(qs, qs._mutation_ir("update", params, checked, joins=True), params)

    def _returning(self, names: list[str] | None) -> Returning[Any]:
        self._used = True
        return PendingReturning(self, names)

    def prepare(self) -> Any:
        self._used = True
        raise FieldAdapterError(_NOT_HELD)

    async def run(self, returning: bool = False, names: list[str] | None = None) -> Any:
        prepared: PreparedUpdate[Any] = prepare_update(self.qs, self.checked)
        return await self.operation.execute(
            lambda stored: prepared.execute({**self.checked, **stored}, returning=returning, names=names)
        )


class PendingReturning(Returning[Any]):
    """``PendingUpdate.returning()``: ``await`` gives the rows of the update."""

    __slots__ = ("_update", "_names")

    def __init__(self, update: PendingUpdate, names: list[str] | None):
        super().__init__(update.qs, update._returning_ir(names), update._params)
        self._update = update
        self._names = names

    def prepare(self) -> Any:
        self._used = True
        raise FieldAdapterError(_NOT_HELD)

    def __await__(self) -> Generator[Any, None, Any]:
        self._used = True
        return self._update.run(returning=True, names=self._names).__await__()


class PendingInsertMany(InsertMany[Any]):
    """``insert_many`` with values that need ``prepare``: the calls run in parallel (up to
    :data:`CONCURRENCY`), then one insert stores the stored values. ``inspect()`` shows the statement over
    the placeholder values and runs no ``prepare`` call."""

    def __init__(
        self, qs: QuerySet[Any], rows: list[Mapping[str, Any]], pending: _BatchPending, batch_size: int | None
    ):
        self.rows = rows
        self.operation = PreparedWrite(pending, CONCURRENCY)
        super().__init__(qs, *prepare_rows(qs.model, rows), batch_size=batch_size)

    def on_conflict(self, *columns: Any, **options: Any) -> Any:
        self._used = True
        raise FieldAdapterError("a value that needs prepare is unsupported in conflict writes")

    async def _execute(self, returning: bool) -> Any:
        model = self._qs.model
        model._meta.registry.native().validate_insert(
            model._meta.label, self._fields, self._rows, list(allowed_writes())
        )

        def statement(stored: Mapping[Any, Any]) -> Awaitable[Any]:
            fields, aligned, provided = prepare_rows(model, _fill_rows(self.rows, stored))
            insert: InsertMany[Any] = InsertMany(self._qs, fields, aligned, provided, batch_size=self._batch_size)
            insert._names = self._names
            insert._used = True
            return insert._execute(returning)

        return await self.operation.execute(statement)


class PendingCopyInsert(CopyInsert[Any]):
    """``insert_many(rows, copy=True)`` with values that need ``prepare``: the calls run in parallel (up to
    :data:`CONCURRENCY`), then one ``COPY`` loads the stored values."""

    def __init__(self, qs: QuerySet[Any], rows: list[Mapping[str, Any]], pending: _BatchPending):
        self.rows = rows
        self.operation = PreparedWrite(pending, CONCURRENCY)
        fields, aligned, _ = prepare_rows(qs.model, rows)
        super().__init__(qs, fields, aligned)

    async def _count(self) -> int:
        model = self._qs.model

        def statement(stored: Mapping[Any, Any]) -> Awaitable[int]:
            fields, aligned, _ = prepare_rows(model, _fill_rows(self.rows, stored))
            copy = CopyInsert(self._qs, fields, aligned)
            copy._used = True
            return copy._count()

        return await self.operation.execute(statement)


class PendingUpdateMany(UpdateMany[Any]):
    """``update_many`` with values that need ``prepare``: the calls run in parallel (up to
    :data:`CONCURRENCY`), then the update stores the stored values."""

    def __init__(
        self,
        qs: QuerySet[Any],
        rows: list[Mapping[str, Any]],
        pending: _BatchPending,
        batch_size: int | None,
        update_values: Mapping[str, Any] | None = None,
    ):
        self.rows = rows
        self.operation = PreparedWrite(pending, CONCURRENCY)
        super().__init__(qs, rows, batch_size, update_values)

    async def _run(self, returning: bool) -> Any:
        key = self._qs.model._meta.key_names
        if self._rows:
            with_values = {name: value for name, value in self.rows[0].items() if name not in key}
            _prepare_update(self._qs, with_values, guard=False)
        self._inspect_returning(False)  # rejects a bad row or a CTE before any upload

        def statement(stored: Mapping[Any, Any]) -> Awaitable[Any]:
            update = UpdateMany(self._qs, _fill_rows(self.rows, stored), self._batch_size, self._set_values)
            update._names = self._names
            update._used = True
            return update._run(returning)

        return await self.operation.execute(statement)


# The adapters of one extension, over every module of the registry: one call configures them all, also
# the adapters of a module imported later.
_group: dict[str, list[Any]] = {}
_group_calls: dict[str, dict[str, tuple[tuple[Any, ...], dict[str, Any]]]] = {}


def adapter_group_add(key: str, adapter: Any) -> None:
    _group.setdefault(key, []).append(adapter)
    for method, (args, kwargs) in _group_calls.get(key, {}).items():
        getattr(adapter, method)(*args, **kwargs)


def adapter_group_call(key: str, method: str, args: tuple[Any, ...], kwargs: dict[str, Any]) -> None:
    _group_calls.setdefault(key, {})[method] = (args, kwargs)
    for adapter in _group.get(key, []):
        getattr(adapter, method)(*args, **kwargs)
