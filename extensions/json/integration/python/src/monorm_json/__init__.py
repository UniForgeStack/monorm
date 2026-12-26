"""Typed Json fields: a generated type of the validator checks the value on write and on read."""

from __future__ import annotations
from collections.abc import Sequence
from typing import Any
from monorm.adapters import FieldAdapterError


class JsonError(FieldAdapterError):
    """A value that does not match the type of its Json field. It does not hold the value, because the value can be a secret."""

    def __init__(self, message: str, *, model: str = "", field: str = "", issues: Sequence[Any] = ()) -> None:
        super().__init__(message)
        self.model = model
        self.field = field
        self.issues: list[Any] = list(issues)
        """The issues of the validator: each has `path`, `code`, `parameters` and `message`."""


__all__ = ["JsonError"]
