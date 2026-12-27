from __future__ import annotations

import reprlib
from collections.abc import Callable, Mapping, Sequence
from typing import Any, ClassVar, Generic, Literal, Self, TypeAlias, TypeVar

from . import _native
from ._errors import Gap, error
from ._hooks import caller
from ._unset import UNSET

T = TypeVar("T")
Mode: TypeAlias = Literal["strict", "lax"]


class Type(Generic[T]):
    """One type of a schema. Several threads can use it at the same time."""

    __slots__ = ("_native", "name")

    name: str

    def __init__(self, name: str, native: _native.Type) -> None:
        self.name = name
        self._native = native

    def __repr__(self) -> str:
        return f"<Type {self.name}>"

    def parse(self, value: object, *, mode: Mode | None = None, shape_only: bool = False, context: object = None) -> T:
        """Check a dict, an instance or another value, and give a new value.

        `mode` replaces the mode of the schema. `shape_only` checks the types and skips the rules.
        `context` is the second argument of each hook.
        """
        result: T = self._native.parse(value, None, mode, shape_only, context)
        return result

    def parse_json(self, data: str | bytes, *, mode: Mode | None = None, shape_only: bool = False, context: object = None) -> T:
        """`parse` for JSON text."""
        result: T = self._native.parse_json(data, None, mode, shape_only, context)
        return result

    def dump(self, value: T) -> Any:
        """The value with a dict for each object, by the keys of the data. It checks the types, but not the rules."""
        return self._native.dump(value)

    def dump_json(self, value: T) -> bytes:
        """`dump` as JSON text."""
        return self._native.dump_json(value)

    def json_schema(self, output: bool = False, openapi: bool = False, target: str = "draft-2020-12") -> tuple[dict[str, Any], list[Gap]]:
        """The JSON Schema of the input, or of what `dump_json` gives, and the rules that it does not have.

        `openapi` adds the OpenAPI `discriminator` of a union.
        `target` is `draft-2020-12` or `draft-07`; another one is a `ValueError`.
        """
        schema, gaps = self._native.json_schema(output, openapi, target)
        return schema, [Gap(*gap) for gap in gaps]


class Object:
    """The base of each generated class.

    The constructor does not check its arguments. `dump` and `dump_json` check the types, and `parse` runs all rules.
    """

    __slots__ = ()
    __hash__ = None  # type: ignore[assignment]  # An instance can change.
    __type__: ClassVar[Type[Any]]
    __fields__: ClassVar[tuple[str, ...]]

    @classmethod
    def parse(cls, value: object, *, mode: Mode | None = None, shape_only: bool = False, context: object = None) -> Self:
        """Check a dict or an instance with all rules, and give a new instance.

        `mode` replaces the mode of the schema. `shape_only` checks the types and skips the rules.
        `context` is the second argument of each hook.
        """
        result: Self = cls.__type__._native.parse(value, cls, mode, shape_only, context)
        return result

    @classmethod
    def parse_json(cls, data: str | bytes, *, mode: Mode | None = None, shape_only: bool = False, context: object = None) -> Self:
        """`parse` for JSON text."""
        result: Self = cls.__type__._native.parse_json(data, cls, mode, shape_only, context)
        return result

    @classmethod
    def json_schema(cls, output: bool = False, openapi: bool = False, target: str = "draft-2020-12") -> tuple[dict[str, Any], list[Gap]]:
        """The JSON Schema of the input, or of what `dump_json` gives, and the rules that it does not have."""
        return cls.__type__.json_schema(output, openapi, target)

    def dump(self) -> dict[str, Any]:
        """A dict by the keys of the data. It checks the types, but not the rules."""
        result: dict[str, Any] = self.__type__.dump(self)
        return result

    def dump_json(self) -> bytes:
        """`dump` as JSON text."""
        return self.__type__.dump_json(self)

    def __eq__(self, other: object) -> bool:
        if type(self) is not type(other):
            return NotImplemented
        return all(getattr(self, name, UNSET) == getattr(other, name, UNSET) for name in self.__fields__)

    @reprlib.recursive_repr()
    def __repr__(self) -> str:
        fields = [(name, getattr(self, name, UNSET)) for name in self.__fields__]
        return f"{type(self).__name__}({', '.join(f'{name}={value!r}' for name, value in fields if value is not UNSET)})"


class Module:
    """The schema of one generated module. Only a generated module makes it."""

    __slots__ = ("_schema",)

    def __init__(self, *, format: int, mode: str, extra: str = "ignore", imports: Sequence[str] | None = None, classes: Sequence[type], schema: str, hooks: Callable[[], Mapping[str, Any]] | None = None) -> None:
        if format != _native.FORMAT:
            raise RuntimeError(f"this version of {_native.TOOL} cannot use the generated module: its format is {format}, not {_native.FORMAT}; generate it again")
        self._schema = _native.Schema(schema, mode, extra, None if imports is None else list(imports), list(classes), UNSET, error, caller(hooks or dict))
        for cls in classes:
            if issubclass(cls, Object):
                cls.__fields__ = tuple(cls.__slots__)
                cls.__type__ = self.type(cls.__name__)

    def type(self, name: str) -> Type[Any]:
        return Type(name, self._schema.type(name))
