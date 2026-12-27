from __future__ import annotations

import importlib.util
import itertools
import subprocess
import sys
from collections.abc import Callable, Iterator
from pathlib import Path
from types import ModuleType

import pytest
from vali._native import fast

Generate = Callable[..., ModuleType]
_names = itertools.count()


def command(folder: Path, *arguments: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, "-m", "vali", *arguments], cwd=folder, capture_output=True, text=True)


def write(folder: Path, schema: str, mode: str = "strict", module: str = "types_module", hooks: str | None = None, settings: str = "") -> Path:
    """Write the schema and the settings, and generate the module."""
    (folder / "types.vali.prisma").write_text(schema)
    (folder / "vali.toml").write_text(f'schema = "types.vali.prisma"\nmode = "{mode}"\n{settings}\n[python]\noutput = "{module}.py"\n' + (f'hooks = "{hooks}"\n' if hooks else ""))
    ran = command(folder, "generate")
    assert ran.returncode == 0, ran.stderr
    return folder / f"{module}.py"


@pytest.fixture(autouse=True)
def switch() -> Iterator[None]:
    """No test leaves the fast path off for the next one."""
    yield
    fast(True)


@pytest.fixture(scope="session")
def generate(tmp_path_factory: pytest.TempPathFactory) -> Iterator[Generate]:
    """A function that generates a module from schema text and imports it."""
    made: list[str] = []

    def run(schema: str, mode: str = "strict", hooks: str | None = None, settings: str = "") -> ModuleType:
        name = f"generated_{next(_names)}"
        path = write(tmp_path_factory.mktemp(name), schema, mode, name, hooks, settings)
        spec = importlib.util.spec_from_file_location(name, path)
        assert spec and spec.loader
        module = importlib.util.module_from_spec(spec)
        # `pickle` finds a class through this table.
        sys.modules[name] = module
        made.append(name)
        spec.loader.exec_module(module)
        return module

    yield run
    for name in made:
        del sys.modules[name]
