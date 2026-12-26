from __future__ import annotations

import sys
from collections.abc import Callable, Iterable, Mapping
from itertools import islice
from typing import Any

from . import _native
from ._errors import Issue

Found = tuple[tuple[str | int, ...], str, dict[str, Any], str]


def caller(load: Callable[[], Mapping[str, Any]]) -> Callable[[str, object, object], list[Found]]:
    """The function that calls a hook by its name. `load` imports the functions, at the first call."""
    functions: Mapping[str, Any] | None = None

    def call(name: str, value: object, context: object) -> list[Found]:
        nonlocal functions
        if functions is None:
            functions = load()
        return _read(name, functions[name](value, context))

    return call


def _read(name: str, result: object) -> list[Found]:
    if result is None:
        return []
    if hasattr(result, "__await__"):
        # A coroutine that nothing awaits gives a warning.
        if callable(close := getattr(result, "close", None)):
            close()
        raise TypeError(f"the hook `{name}` gave an awaitable object: a hook must be synchronous")
    if isinstance(result, str | bytes | Mapping) or not isinstance(result, Iterable):
        raise TypeError(f"the hook `{name}` must give `None` or a list of `Issue`, not `{type(result).__name__}`")
    # An error has no more issues, and an iterable can have no end.
    return [_issue(name, issue) for issue in islice(result, _native.MAX_ISSUES)]


def _is_part(part: object) -> bool:
    if isinstance(part, str):
        # Half of a surrogate pair is no text in Rust.
        return not any("\ud800" <= letter <= "\udfff" for letter in part)
    return type(part) is int and 0 <= part <= sys.maxsize


def _issue(name: str, issue: object) -> Found:
    if not isinstance(issue, Issue):
        raise TypeError(f"the hook `{name}` must give a list of `Issue`, and one item is `{type(issue).__name__}`")
    path, code, parameters, message = issue.path, issue.code, issue.parameters, issue.message
    if not isinstance(path, tuple) or not all(map(_is_part, path)):
        raise TypeError(f"the hook `{name}`: the path of an issue must be a tuple of names and indexes")
    if not isinstance(code, str) or not isinstance(parameters, dict) or not isinstance(message, str):
        raise TypeError(f"the hook `{name}`: an issue must have a `str` as its code, a `dict` as its parameters and a `str` as its message")
    return path, code, parameters, message
