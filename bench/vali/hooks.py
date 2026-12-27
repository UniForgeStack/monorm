from __future__ import annotations

from typing import TYPE_CHECKING

from vali import Issue

if TYPE_CHECKING:
    from vali_types import Period


def free(value: str, context: object) -> list[Issue] | None:
    return [Issue((), "reserved", {}, "a reserved name")] if value == "admin" else None


def ordered(value: Period, context: object) -> list[Issue] | None:
    return [Issue((), "order", {}, "start < end")] if value.start >= value.end else None


def few(value: list[str], context: object) -> list[Issue] | None:
    return [Issue((), "count", {}, "too many tags")] if len(value) > 9 else None
