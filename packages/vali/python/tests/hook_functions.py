"""The hooks of the shared cases."""

from __future__ import annotations

from collections.abc import Callable
from typing import Any

from vali import Issue


class Context:
    """`wrong` has the paths of the issues that each hook gives, and `ran` gets the name of each hook that ran."""

    def __init__(self, wrong: dict[str, list[list[str | int]]]) -> None:
        self.wrong = wrong
        self.ran: list[str] = []


def hook(name: str) -> Callable[[Any, Any], list[Issue] | None]:
    def run(value: Any, context: Context) -> list[Issue] | None:
        context.ran.append(name)
        paths = context.wrong.get(name)
        return None if paths is None else [Issue(tuple(path), name, {}, "no") for path in paths]

    return run


first = hook("first")
second = hook("second")
item = hook("item")
other = hook("other")
label = hook("label")
items = hook("items")
both = hook("both")
low = hook("low")
whole = hook("whole")
last = hook("last")
own = hook("own")
