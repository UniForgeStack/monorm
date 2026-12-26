from __future__ import annotations

import json
import re
from collections.abc import Sequence
from dataclasses import dataclass
from typing import Any


def _place(part: str | int) -> str:
    if isinstance(part, int):
        return f"[{part}]"
    # Another key can have a line break, and one issue is one line.
    return f".{part}" if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", part) else f"[{json.dumps(part)}]"


@dataclass(frozen=True, slots=True)
class Issue:
    """One thing that is wrong with a value. It does not hold the value."""

    path: tuple[str | int, ...]
    """The keys and indexes from the checked value to the wrong part."""
    code: str
    """A stable name, such as `required`, to translate the message."""
    parameters: dict[str, Any]
    message: str
    """English text, without the path."""

    def __str__(self) -> str:
        path = "".join(map(_place, self.path)).removeprefix(".")
        return f"{path}: {self.message}" if path else self.message


class ValidationError(ValueError):
    """All that is wrong with a value. The text has one line for each issue."""

    issues: list[Issue]

    def __init__(self, issues: Sequence[Issue]) -> None:
        self.issues = list(issues)
        super().__init__(self.issues)

    def __str__(self) -> str:
        return "\n".join(map(str, self.issues))


@dataclass(frozen=True, slots=True)
class Gap:
    """A rule of the schema that JSON Schema cannot say."""

    type_name: str
    field: str | None
    rule: str
    reason: str


def error(issues: list[tuple[tuple[str | int, ...], str, dict[str, Any], str]]) -> ValidationError:
    return ValidationError([Issue(*issue) for issue in issues])
