"""Finds the schema of each installed app that ``[apps]`` lists as ``app:<package>``.

Used by ``monorm generate``, ``monorm migrate``, ``monorm.load(path)`` and ``Migrations(path)``.
An app declares its schema in an ``monorm.apps`` entry point named like its distribution
(``my-app = "my_app:schema.prisma"``: the package, a colon, the file name; `pyproject.toml` accepts only this form). No app package is imported.
"""

from __future__ import annotations

import importlib.metadata
import importlib.util
import os
from collections.abc import Iterable
from pathlib import Path

from ._native import SchemaError

def _schema_of(name: str) -> Path | None:
    """The schema file of app `name`; None when no such package is installed."""
    matches = [e for e in importlib.metadata.entry_points(group="monorm.apps") if e.name == name]
    if not matches:
        try:
            importlib.metadata.distribution(name)
        except importlib.metadata.PackageNotFoundError:
            return None
        raise SchemaError(
            f'[apps] app:{name}: the `{name}` package declares no schema; '
            f'it needs a `monorm.apps` entry point named `{name}` whose value is `<package>:<schema file>`, such as `my_app:schema.prisma`'
        )
    entry = matches[0]
    module, _, file = entry.value.partition(":")
    top, *inner = module.split(".")
    # find_spec of a top-level package does not run it; it also finds the source of an editable install.
    spec = importlib.util.find_spec(top) if top.isidentifier() and file else None
    roots = list(spec.submodule_search_locations or ()) if spec else []
    path = Path(roots[0], *inner, file) if roots else Path(os.devnull)
    if not path.is_file():
        raise SchemaError(f'[apps] app:{name}: the `monorm.apps` entry point of `{name}` is {entry.value!r}, which is not a schema file in an installed package')
    return path


def resolve_apps(packages: Iterable[str] = ()) -> dict[str, str]:
    """``{package: schema file}`` of each installed package that ``[apps]`` names.
    The name ``*`` stands for every installed app (``monorm admin init`` looks through them for the snippet that wires an app in).
    A package that is not installed is left out: the schema loader reports it."""
    names: list[str] = []
    for name in packages:
        names += sorted({e.name for e in importlib.metadata.entry_points(group="monorm.apps")}) if name == "*" else [name]
    return {name: str(found) for name in dict.fromkeys(names) if (found := _schema_of(name)) is not None}
