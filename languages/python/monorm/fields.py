"""Column and relation descriptors used by model classes.

Model modules are generated from the schema (see ``examples/blog``); these classes are
what the generated code is made of.

Column fields are *non-data* descriptors: on the class they return a
:class:`~monorm.expr.ColumnRef` for building queries, while on an instance the value lives
in the instance ``__dict__``, so reading ``user.email`` is a plain attribute lookup.
Relations are data descriptors because they guard access to related objects that were
not loaded (async code can't lazy-load on attribute access).
"""

from __future__ import annotations

import enum
from collections.abc import Callable, Sequence
from typing import TYPE_CHECKING, Any, ClassVar, Generic, Literal, Never, TypeVar, cast, overload

from .errors import NotLoaded
from .expr import ColumnRef, RelationPath

if TYPE_CHECKING:
    from .model import Model
    from .query import ManyRelatedSet, RelatedSet

T = TypeVar("T")
# Related model type; for a nullable to-one relation it is `Target | None`.
M = TypeVar("M")
MM = TypeVar("MM", bound="Model")
P = TypeVar("P", bound="RelationPath[Any]")
OnDelete = Literal["cascade", "set_null", "set_default", "restrict", "no_action"]


class _Missing:
    def __repr__(self) -> str:
        return "MISSING"


MISSING: Any = _Missing()


class Field(Generic[T]):
    """A column. ``T`` is the Python type of its value (``int | None`` if nullable).

    Models normally come from a schema file (``monorm.load`` / generated modules), which
    builds these descriptors from the compiled schema. Everything the database needs
    beyond what Python uses here (indexes, checks, extension types...) stays in the
    schema IR.
    """

    type_name: ClassVar[str]

    name: str
    column: str
    model: type[Model]

    def __init__(
        self,
        *,
        primary_key: bool = False,
        auto_increment: bool = False,
        nullable: bool = False,
        unique: bool = False,
        index: bool = False,
        column: str | None = None,
        default: T | Callable[[], T] = MISSING,
        default_now: bool = False,
        server_default: bool = False,
        client_default: Any = None,
    ) -> None:
        self.primary_key = primary_key
        self.auto_increment = auto_increment
        self.nullable = nullable
        self.unique = unique
        self.index = index
        self._column = column
        self.default = default
        self.default_now = default_now
        # The database computes a default (an SQL expression in the schema).
        self.server_default = server_default
        # The schema's ``@client_default`` IR, which native insert preparation fills.
        self.client_default = client_default
        # The scope extension fills an omitted value from the scope.
        self.scope_filled = False

    def __set_name__(self, owner: type[Model], name: str) -> None:
        self.name = name
        self.column = self._column or name
        self.model = owner

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> ColumnRef[T]: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> T: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> ColumnRef[T] | T:
        if obj is None:
            return ColumnRef(owner, (), self)
        # Only reached when the value is absent from the instance __dict__.
        raise NotLoaded(f"{owner.__name__}.{self.name} was not loaded")

    if TYPE_CHECKING:
        # Instances are read-only. Declared for type checkers only: a runtime __set__
        # would make this a data descriptor and turn every attribute read into a call.
        def __set__(self, obj: object, value: Never) -> None: ...

    @property
    def has_server_value(self) -> bool:
        """True if the database fills the column when the insert leaves it out."""
        literal = self.default is not MISSING and not callable(self.default)
        return self.auto_increment or self.default_now or self.server_default or literal

    @property
    def has_insert_default(self) -> bool:
        """True if native insert preparation or the database fills an omitted value."""
        return self.client_default is not None or self.has_server_value or self.scope_filled

    def ir(self) -> dict[str, Any]:
        out: dict[str, Any] = {"name": self.name, "column": self.column, "type": self.type_name}
        for flag in ("nullable", "primary_key", "auto_increment", "unique", "index", "default_now"):
            if getattr(self, flag):
                out[flag] = True
        if self.default is not MISSING and not callable(self.default):
            out["default"] = self.default
        if self.client_default is not None:
            out["client_default"] = self.client_default
        return out

    def __repr__(self) -> str:
        owner = getattr(self, "model", None)
        where = f"{owner.__name__}.{self.name}" if owner else "unbound"
        return f"<{type(self).__name__} {where}>"


class BigInt(Field[T]):
    type_name = "big_int"


class Integer(Field[T]):
    type_name = "int"


class Float(Field[T]):
    type_name = "float"


class Boolean(Field[T]):
    type_name = "bool"


class String(Field[T]):
    type_name = "string"

    def __init__(self, max_length: int | None = None, **kwargs: Any) -> None:
        super().__init__(**kwargs)
        self.max_length = max_length

    def ir(self) -> dict[str, Any]:
        out = super().ir()
        if self.max_length is not None:
            out["max_length"] = self.max_length
        return out


class Text(Field[T]):
    type_name = "text"


class DateTime(Field[T]):
    """``timestamptz``. Values are timezone-aware ``datetime`` objects."""

    type_name = "date_time"


class Time(Field[T]):
    """A naive ``datetime.time``; Timetz offsets normalize to UTC."""

    type_name = "time"


class Duration(Field[T]):
    """A signed whole number of microseconds: ``datetime.timedelta``. PostgreSQL ``interval``, SQLite ``INTEGER``."""

    type_name = "duration"


class Date(Field[T]):
    type_name = "date"


class Uuid(Field[T]):
    """``uuid``. Values are ``uuid.UUID``; strings are accepted as input."""

    type_name = "uuid"


class Json(Field[T]):
    """``jsonb``. Values are dicts, lists, strings, numbers, booleans or None."""

    type_name = "json"


class Bytes(Field[T]):
    """``bytea`` (SQLite ``BLOB``). Values are ``bytes``; ``bytearray`` and ``memoryview`` are accepted as input."""

    type_name = "bytes"


R = TypeVar("R")


class Nested(Generic[T, R]):
    """A nested field as the generated stub types it: the reference ``R`` on the class, the value ``T`` on an instance."""

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> R: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> T: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> Any:
        raise NotImplementedError("the generated models.py builds nested fields at runtime")


class Decimal(Field[T]):
    """``numeric``. Values are exact ``decimal.Decimal``s; ints, floats and decimal
    strings are accepted as input."""

    type_name = "decimal"


class Array(Field[T]):
    """An array column (``text[]``, ``integer[]``, ...). Values are lists; ``of`` is the
    IR type of the elements and ``enum`` their enum, if any."""

    type_name = "array"

    def __init__(self, of: str, *, enum: str | None = None, **kwargs: Any) -> None:
        super().__init__(**kwargs)
        self.of = of
        self.enum_name = enum

    def ir(self) -> dict[str, Any]:
        out = super().ir()
        out["type"] = self.of
        out["array"] = True
        if self.enum_name is not None:
            out["enum"] = self.enum_name
        return out


class Enum(Field[T]):
    """A column of a schema enum. Values are members of its Python enum class
    (``StrEnum`` or ``IntEnum``); plain stored values are accepted as input too.
    ``stored`` is the IR type the values are stored as."""

    type_name = "enum"

    def __init__(self, enum: str, *, stored: str, **kwargs: Any) -> None:
        super().__init__(**kwargs)
        self.enum_name = enum
        self.stored = stored

    @property
    def enum_class(self) -> type[enum.Enum]:
        return self.model._meta.registry.get_enum(self.enum_name)

    def ir(self) -> dict[str, Any]:
        out = super().ir()
        out["type"] = self.stored
        out["enum"] = self.enum_name
        return out


# IR column type -> descriptor class, for models built from a compiled schema.
BY_TYPE: dict[str, type[Field[Any]]] = {
    c.type_name: c for c in (BigInt, Integer, Float, Boolean, String, Text, DateTime, Date, Time, Duration, Uuid, Json, Decimal, Bytes)
}


# -- relations ----------------------------------------------------------------------------


def key_names(names: str | Sequence[str]) -> tuple[str, ...]:
    return (names,) if isinstance(names, str) else tuple(names)


def key_value(obj: Model, names: tuple[str, ...]) -> Any:
    """The value of a key: one field's value, or a tuple for several fields (``None``
    when a part is ``None``)."""
    if len(names) == 1:
        return obj._field_value(names[0])
    values = tuple(obj._field_value(n) for n in names)
    return None if any(v is None for v in values) else values


def key_items(names: tuple[str, ...], value: Any) -> dict[str, Any]:
    """The field values of a key value."""
    if len(names) == 1:
        return {names[0]: value}
    if value is None:
        return dict.fromkeys(names)
    if not isinstance(value, tuple) or len(value) != len(names):
        raise TypeError(f"a key of {', '.join(names)} is a tuple of {len(names)} values, not {value!r}")
    return dict(zip(names, value, strict=True))


def _ir_names(names: tuple[str, ...]) -> str | list[str]:
    return names[0] if len(names) == 1 else list(names)


class Relation(Generic[M, P]):
    kind: ClassVar[str]

    name: str
    model: type[Model]

    def __init__(self, target: str | type[M]) -> None:
        self._target = target

    def __set_name__(self, owner: type[Model], name: str) -> None:
        self.name = name
        self.model = owner

    @property
    def target(self) -> type[M]:
        if isinstance(self._target, str):
            self._target = self.model._meta.registry.get(self._target)  # type: ignore[assignment]
        return self._target  # type: ignore[return-value]

    @property
    def target_name(self) -> str:
        return self._target if isinstance(self._target, str) else str(getattr(self._target, "_meta").label)

    def ir(self) -> dict[str, Any]:
        raise NotImplementedError

    def _single(self, names: tuple[str, ...], attr: str) -> str:
        if len(names) != 1:
            raise TypeError(f"{self.model.__name__}.{self.name} has a key of several fields; use {attr}_fields")
        return names[0]

    def __repr__(self) -> str:
        return f"<{type(self).__name__} {self.model.__name__}.{self.name} -> {self.target_name}>"


class BelongsTo(Relation[M, P]):
    """To-one relation through a foreign key column on this model.

    ``Post.author = BelongsTo("User", via="author_id")``: ``post.author_id`` holds the
    key, ``post.author`` the related object once loaded with ``load()``.
    """

    kind = "one"

    def __init__(
        self,
        target: str | type[M],
        *,
        via: str | Sequence[str],
        to: str | Sequence[str] | None = None,
        on_delete: OnDelete = "cascade",
    ) -> None:
        super().__init__(target)
        self.via_fields = key_names(via)
        self._to = None if to is None else key_names(to)
        self.on_delete = on_delete

    @property
    def via(self) -> str:
        return self._single(self.via_fields, "via")

    @property
    def to_fields(self) -> tuple[str, ...]:
        return self._to or cast("type[Model]", self.target)._meta.key_names

    @property
    def to(self) -> str:
        return self._single(self.to_fields, "to")

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> P: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> M: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> Any:
        if obj is None:
            return RelationPath(owner, (self.name,), cast("type[Model]", self.target))
        d = obj.__dict__
        key = key_value(cast("Model", obj), self.via_fields)
        if self.name in d:
            related = d[self.name]
            # The engine stores None only when the filter hid the row or the key is None.
            if related is None:
                return None
            if key_value(related, self.to_fields) == key:
                return related
        elif key is None:
            return None
        raise NotLoaded(
            f"{owner.__name__}.{self.name} is not loaded; use "
            f"load({owner.__name__}.{self.name}) or query "
            f"{self.target_name} by {owner.__name__}.{', '.join(self.via_fields)}"
        )

    def __set__(self, obj: Model, value: Never) -> None:
        raise AttributeError(
            f"{self.model.__name__}.{self.name} is read-only; write the key with `await obj.update({self.name}=...)`"
        )

    def ir(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "kind": "one",
            "target": self.target_name,
            "from": _ir_names(self.via_fields),
            "to": _ir_names(self.to_fields),
            "foreign_key": True,
            "on_delete": self.on_delete,
        }


class UnionPath(RelationPath[Any]):
    """A relation whose target model is selected by the source row."""

    __slots__ = ("_relation",)

    def __init__(self, root: type[Model], path: tuple[str, ...], relation: UnionRelation[Any, Any]) -> None:
        super().__init__(root, path, relation.target)
        self._relation = relation

    def of(self, target: type[Model]) -> RelationPath[Any]:
        member = self._relation.member(target)
        return RelationPath(self._root, (*self._path[:-1], member["name"]), target)

    if not TYPE_CHECKING:
        def __getattr__(self, name: str) -> Any:
            raise AttributeError(f"select a target with of() before accessing {name!r}")


class UnionRelation(Relation[M, P]):
    kind = "union"

    def __init__(self, ir: dict[str, Any]) -> None:
        super().__init__(ir["target"])
        self._ir = ir

    @property
    def from_fields(self) -> tuple[str, ...]:
        return tuple(dict.fromkeys(
            name for m in self._ir["members"]
            for name in (*key_names(m["from"]), *(c["field"] for c in m["conditions"] if c["side"] == "source"))
        ))

    def member(self, target: type[Model]) -> dict[str, Any]:
        for member in self._ir["members"]:
            if self.model._meta.registry.get(member["target"]) is target:
                return cast("dict[str, Any]", member)
        raise TypeError(f"{self.model.__name__}.{self.name}: {target.__name__} is not a relation target")

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> P: ...
    @overload
    def __get__(self, obj: Model, owner: type[Any]) -> M | None: ...
    def __get__(self, obj: Model | None, owner: type[Any]) -> Any:
        if obj is None:
            return UnionPath(owner, (self.name,), self)
        if self.name in obj.__dict__:
            return obj.__dict__[self.name]
        first = self._ir["members"][0]
        if all(obj._field_value(c["field"]) is None for c in first["conditions"] if c["side"] == "source"):
            return None
        raise NotLoaded(f"{owner.__name__}.{self.name} is not loaded; use load({owner.__name__}.{self.name})")

    def __set__(self, obj: Model, value: M) -> None:
        from .model import Model

        if not isinstance(value, Model):
            raise TypeError(f"{self.model.__name__}.{self.name}: expected a relation target instance")
        member = self.member(type(value))
        parts = [value._field_value(name) for name in key_names(member["to"])]
        if any(part is None for part in parts):
            raise TypeError(f"{self.model.__name__}.{self.name}: target has no key")
        changes = dict(zip(key_names(member["from"]), parts))
        for c in member["conditions"]:
            if c["side"] == "source":
                changes[c["field"]] = relation_constant(self.model, c)
        obj.__dict__.update(changes)
        obj.__dict__[self.name] = value

    def ir(self) -> dict[str, Any]:
        return self._ir


def relation_constant(model: type[Model], condition: dict[str, Any]) -> Any:
    field = model._meta.fields[condition["field"]]
    return field.enum_class(condition["value"]) if isinstance(field, Enum) else condition["value"]


class HasMany(Relation[MM, P]):
    """To-many relation: rows of ``target`` whose ``via`` column points at this model.

    ``User.posts = HasMany("Post", via="author_id")``. On an instance, ``user.posts``
    is a :class:`~monorm.query.RelatedSet` (a query over the user's posts that also serves
    rows loaded by ``load()``).
    """

    kind = "many"

    def __init__(
        self, target: str | type[MM], *, via: str | Sequence[str], from_: str | Sequence[str] | None = None
    ) -> None:
        super().__init__(target)
        self.via_fields = key_names(via)
        self._from = None if from_ is None else key_names(from_)
        self._conditions: tuple[dict[str, Any], ...] = ()

    @property
    def via(self) -> str:
        return self._single(self.via_fields, "via")

    @property
    def from_fields(self) -> tuple[str, ...]:
        return self._from or self.model._meta.key_names

    @property
    def from_(self) -> str:
        return self._single(self.from_fields, "from")

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> P: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> RelatedSet[MM]: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> Any:
        if obj is None:
            return RelationPath(owner, (self.name,), self.target)
        from .query import RelatedSet

        return RelatedSet(self, obj)  # type: ignore[arg-type]

    def __set__(self, obj: Model, value: Never) -> None:
        raise AttributeError(
            f"{self.model.__name__}.{self.name} is read-only; insert related rows with "
            f"`await {self.model.__name__.lower()}.{self.name}.insert(...)`"
        )

    def ir(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "kind": "many",
            "target": self.target_name,
            "from": _ir_names(self.from_fields),
            "to": _ir_names(self.via_fields),
        }


class HasOne(Relation[M, P]):
    """One-to-one relation whose key is on the other model: ``User.profile`` when
    ``Profile.user_id`` (unique) points at the user. On an instance it is the related
    object, or ``None``, once loaded with ``load()``."""

    kind = "one"

    def __init__(
        self, target: str | type[M], *, via: str | Sequence[str], from_: str | Sequence[str] | None = None
    ) -> None:
        super().__init__(target)
        self.via_fields = key_names(via)
        self._from = None if from_ is None else key_names(from_)

    @property
    def via(self) -> str:
        return self._single(self.via_fields, "via")

    @property
    def from_fields(self) -> tuple[str, ...]:
        return self._from or self.model._meta.key_names

    @property
    def from_(self) -> str:
        return self._single(self.from_fields, "from")

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> P: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> M: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> Any:
        if obj is None:
            return RelationPath(owner, (self.name,), cast("type[Model]", self.target))
        d = obj.__dict__
        if self.name in d:
            return d[self.name]
        raise NotLoaded(f"{owner.__name__}.{self.name} is not loaded; use load({owner.__name__}.{self.name})")

    def __set__(self, obj: Model, value: Never) -> None:
        raise AttributeError(
            f"{self.model.__name__}.{self.name} is read-only; the key is "
            f"{self.target_name}.{', '.join(self.via_fields)}"
        )

    def ir(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "kind": "one",
            "target": self.target_name,
            "from": _ir_names(self.from_fields),
            "to": _ir_names(self.via_fields),
        }


class Linked(Relation[M, P]):
    """Read-only relation over a path of other relations: ``User.commenters`` with
    ``path=("posts", "comments", "author")``. On an instance it is a ``list`` of targets
    (a to-many path) or the target or ``None`` (a path of to-one hops) once loaded with
    ``load()``; before that it raises :class:`~monorm.errors.NotLoaded`."""

    def __init__(self, target: str | type[Any], *, path: Sequence[str], kind: str) -> None:
        super().__init__(target)
        self.path = tuple(path)
        self.kind = kind  # type: ignore[misc]

    @property
    def from_fields(self) -> tuple[str, ...]:
        return self.model._meta.key_names

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> P: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> M: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> Any:
        if obj is None:
            return RelationPath(owner, (self.name,), cast("type[Model]", self.target))
        d = obj.__dict__
        if self.name in d:
            return d[self.name]
        raise NotLoaded(f"{owner.__name__}.{self.name} is not loaded; use load({owner.__name__}.{self.name})")

    def __set__(self, obj: Model, value: Never) -> None:
        raise AttributeError(
            f"{self.model.__name__}.{self.name} is a linked relation and read-only; "
            f"write the rows of its path ({', '.join(self.path)})"
        )

    def ir(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "kind": self.kind,
            "target": self.target_name,
            "from": [],
            "to": [],
            "path": list(self.path),
        }


class ManyToMany(Relation[MM, P]):
    """Many-to-many relation through a join model: ``Post.tags`` when ``PostTag`` rows
    link posts (``source``, its key column) and tags (``target_field``). On an instance,
    ``post.tags`` is a :class:`~monorm.query.ManyRelatedSet`: a query over the post's tags
    that also adds and removes links."""

    kind = "many"

    def __init__(
        self,
        target: str | type[MM],
        *,
        through: str,
        source: str,
        target_field: str,
        from_: str | None = None,
        to: str | None = None,
    ) -> None:
        super().__init__(target)
        self._through = through
        self.source = source
        self.target_field = target_field
        self._from = from_
        self._to = to

    @property
    def through(self) -> type[Model]:
        return self.model._meta.registry.get(self._through)

    @property
    def from_(self) -> str:
        return self._from or self.model._meta.key_name

    @property
    def from_fields(self) -> tuple[str, ...]:
        return (self.from_,)

    @property
    def to(self) -> str:
        return self._to or cast("type[Model]", self.target)._meta.key_name

    @overload
    def __get__(self, obj: None, owner: type[Any]) -> P: ...
    @overload
    def __get__(self, obj: object, owner: type[Any]) -> ManyRelatedSet[MM]: ...
    def __get__(self, obj: object | None, owner: type[Any]) -> Any:
        if obj is None:
            return RelationPath(owner, (self.name,), self.target)
        from .query import ManyRelatedSet

        return ManyRelatedSet(self, obj)  # type: ignore[arg-type]

    def __set__(self, obj: Model, value: Never) -> None:
        raise AttributeError(
            f"{self.model.__name__}.{self.name} is read-only; link rows with "
            f"`await {self.model.__name__.lower()}.{self.name}.add(...)`"
        )

    def ir(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "kind": "many",
            "target": self.target_name,
            "from": self.from_,
            "to": self.to,
            "through": {"model": self._through, "source": self.source, "target": self.target_field},
        }
