"""The command table: a package registers a command in the `monorm.commands` entry point group, and the admin command line names no auth app."""

import importlib.metadata
import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

import monorm
from monorm import __main__ as cli
from monorm import _admin_cli, _admin_permissions, _native


class Entry:
    def __init__(self, name, run, value="acme:run"):
        self.name, self._run, self.value = name, run, value

    def load(self):
        return self._run


def register(monkeypatch, *entries):
    monkeypatch.setattr(importlib.metadata, "entry_points", lambda group: list(entries) if group == "monorm.commands" else [])


def test_a_registered_command_runs_with_the_arguments_after_its_name(monkeypatch, tmp_path):
    monkeypatch.chdir(tmp_path)
    seen = []
    register(monkeypatch, Entry("sample", lambda args: seen.append(args) or 7))
    assert cli.main(["sample", "a", "--b"]) == 7
    assert seen == [["a", "--b"]]


def test_a_command_that_gives_no_code_falls_through_to_the_core(monkeypatch, tmp_path, capfd):
    monkeypatch.chdir(tmp_path)
    seen = []
    register(monkeypatch, Entry("sample", lambda args: seen.append(args)))
    assert cli.main(["sample"]) != 0
    assert seen == [[]]
    assert "unknown command sample" in capfd.readouterr().err


def test_the_admin_command_line_imports_no_auth():
    package = Path(monorm.__file__).parent
    for name in ("_admin_cli.py", "_admin_permissions.py", "__main__.py"):
        assert "monorm_auth" not in (package / name).read_text(), name


def test_the_installed_admin_entry_point_names_the_admin_command():
    (entry,) = [e for e in importlib.metadata.entry_points(group="monorm.commands") if e.name == "admin"]
    assert entry.load() is _admin_cli.run


def test_the_native_help_lists_the_admin_command(capfd):
    assert _native.cli(["--help"]) == 0
    out = capfd.readouterr().out
    assert "  admin sync-permissions" in out
    assert out.index("  admin sync-permissions") < out.index("The schema and migrations directory")


def test_two_packages_that_register_one_command_are_an_error(monkeypatch, tmp_path, capfd):
    monkeypatch.chdir(tmp_path)
    register(monkeypatch, Entry("sample", lambda args: 0, "a:run"), Entry("sample", lambda args: 0, "b:run"))
    assert cli.main(["sample"]) == 1
    assert "registered twice" in capfd.readouterr().err


def test_an_admin_command_with_an_unknown_flag_exits_2(capfd):
    assert _admin_cli.run(["--lang", "x"]) == 2
    assert "unknown admin command --lang x" in capfd.readouterr().err


def test_two_packages_that_provide_the_permission_tables_are_an_error(monkeypatch):
    monkeypatch.setattr(importlib.metadata, "entry_points", lambda group: [Entry("a", None, "a:store"), Entry("b", None, "b:store")])
    with pytest.raises(ValueError, match="both provide the permission tables"):
        _admin_permissions._store()


def test_no_package_provides_the_permission_tables(monkeypatch):
    monkeypatch.setattr(importlib.metadata, "entry_points", lambda group: [])
    with pytest.raises(ValueError, match="no package provides the permission tables"):
        _admin_permissions._store()


def test_the_admin_permission_calls_reach_the_registered_store_and_import_no_auth(tmp_path):
    (tmp_path / "fake_store.py").write_text("class S:\n    async def sync(self, names, labels, database):\n        return 'synced'\n\nstore = S()\n")
    script = textwrap.dedent(
        """
        import asyncio, importlib.metadata, sys
        import monorm._admin_cli
        from monorm import _admin_permissions

        class E:
            name, value = "fake", "fake_store:store"

        importlib.metadata.entry_points = lambda group: [E()]
        print(asyncio.run(_admin_permissions.sync(["a.b"], ["a"], None)), "monorm_auth" in sys.modules)
        """
    )
    run = subprocess.run([sys.executable, "-c", script], cwd=tmp_path, env={**__import__("os").environ, "PYTHONPATH": str(tmp_path)}, capture_output=True, text=True)
    assert run.stdout.split() == ["synced", "False"], run.stderr
