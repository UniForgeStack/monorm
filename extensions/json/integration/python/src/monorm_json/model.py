"""The adapter of a typed Json field: the validator checks each value that is written and types each value that loads."""

from __future__ import annotations
from collections.abc import Callable, Mapping
import json
from functools import cached_property
from types import ModuleType
from typing import Any
from monorm.adapters import register_field_adapter
from . import JsonError


class JsonAdapter:
    """The field adapter of one typed Json field. The type resolves at first use, so a model module can load before its types."""

    def __init__(self, model: str, field: str, type_name: str, module: ModuleType, symbol: str, nullable: bool = True):
        self.model, self.field, self.type_name = model, field, type_name
        self._module, self._symbol, self._nullable = module, symbol, nullable

    @cached_property
    def type(self) -> Any:
        types = getattr(self._module, "__types__", None)
        if not isinstance(types, Mapping):
            raise JsonError(f"{self.model}.{self.field}: {self._module.__name__} is not a generated module of the validator", model=self.model, field=self.field)
        if self._symbol not in types:
            raise JsonError(f"{self.model}.{self.field}: {self._module.__name__} has no type {self._symbol}", model=self.model, field=self.field)
        return types[self._symbol]

    def _run(self, problem: str, work: Callable[[], Any]) -> Any:
        issues: list[Any] = []
        try:
            return work()
        except Exception as error:
            found = getattr(error, "issues", None)
            if isinstance(found, list):
                issues = found
                reason = "; ".join(map(str, found))
            else:
                # The text of another error can hold a part of the value.
                reason = type(error).__name__
        # Outside the `except` block: a chained exception would keep the first error, and that error can hold the value.
        raise JsonError(f"{self.model}.{self.field}: {problem} {self.type_name}: {reason}", model=self.model, field=self.field, issues=issues)

    def validate(self, value: Any) -> Any:
        if value is None:
            return None
        checked = self.type
        return self._run("the value is not a valid", lambda: json.loads(checked.dump_json(checked.parse(value))))

    async def prepare(self, value: Any) -> Any:
        raise JsonError(f"{self.model}.{self.field}: a typed Json value never needs prepare", model=self.model, field=self.field)

    def decode(self, stored: Any) -> Any:
        # The driver gives None for SQL NULL and for a JSON null; a required column has no SQL NULL.
        if stored is None and self._nullable:
            return None
        checked = self.type
        # A row that an older rule accepted must still load, so a read checks the shape only.
        return self._run("the stored JSON does not have the shape of", lambda: checked.parse(stored, shape_only=True))


def install(model: type[Any], fields: Mapping[str, tuple[Mapping[str, Any], bool]]) -> None:
    """The generated-code entry for the `json.type.v1` adapter: `fields` maps a name to its options and nullability."""
    for name, (options, nullable) in fields.items():
        adapter = JsonAdapter(model.__name__, name, options["type"], options["module"], options["symbol"], nullable)
        register_field_adapter(model, name, adapter)
