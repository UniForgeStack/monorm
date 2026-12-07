"""`monorm admin init` in a project directory, and the copies of the `app:admin` schema."""

import json
from pathlib import Path

from monorm.__main__ import main as cli

ROOT = Path(__file__).resolve().parents[3]

SCHEMA = 'model Book {\n  id    BigInt @id @default(autoincrement())\n  title String\n\n  @@map("books")\n}\n'

APPS = '[apps]\nmain = "schema.prisma"\n'


def test_the_admin_schema_copies_of_both_packages_match_the_source():
    source = (ROOT / "apps/admin/schema.prisma").read_text()
    assert (ROOT / "apps/admin/python/monorm_admin/schema.prisma").read_text() == source
    assert (ROOT / "languages/js/admin/schema.prisma").read_text() == source
    history = (ROOT / "apps/admin/python/monorm_admin/migrations/0001_initial.json").read_text()
    assert (ROOT / "languages/js/admin/migrations/0001_initial.json").read_text() == history


def test_admin_init_writes_the_module_and_the_settings_and_the_schema_still_checks(tmp_path, capfd, monkeypatch):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "monorm.toml").write_text(APPS)
    monkeypatch.chdir(tmp_path)
    assert cli(["admin", "init", "--models", "books"]) == 0
    out = capfd.readouterr().out
    assert "next: makemigrations, migrate" in out
    module = (tmp_path / "admin.py").read_text()
    assert "from books import Book" in module and "admin.register(Book)" in module
    # `[apps]` lists no identity app: init adds the installed one and prints the line
    assert "admin = Admin(identity=IDENTITY)\n" in module and "from monorm_auth.identity import IDENTITY" in module
    assert 'added `auth = "app:monorm-auth"` to `[apps]`' in out
    assert (tmp_path / "monorm.toml").read_text() == f'{USER}\n[apps]\nauth = "app:monorm-auth"\nadmin = "app:monorm-admin"\nmain = "schema.prisma"\n\n[admin]\napp = "admin:admin"\n'
    assert (tmp_path / "schema.prisma").read_text() == SCHEMA
    assert cli(["check"]) == 0
    assert "ok (10 models)" in capfd.readouterr().out
    assert cli(["admin", "init", "--models", "books"]) == 2
    assert "already have an admin section" in capfd.readouterr().err


USER = 'user_model = "auth.User"\n'
TABLE = 'main = "schema.prisma"\nauth = "app:monorm-auth"\nadmin = "app:monorm-admin"\n'


def test_admin_init_without_apps_writes_the_apps_table_in_each_settings_file(tmp_path, capfd, monkeypatch):
    shapes = {
        "none": (None, "", "monorm.toml", f"{USER}\n[apps]\n{TABLE}\n[admin]\napp = \"admin:admin\"\n"),
        "toml": ("monorm.toml", 'url_env = "X"\n', "monorm.toml", f'{USER}url_env = "X"\n\n[apps]\n{TABLE}\n[admin]\napp = "admin:admin"\n'),
        "empty-table": ("monorm.toml", "[apps]\n", "monorm.toml", f'{USER}\n[apps]\n{TABLE}\n[admin]\napp = "admin:admin"\n'),
        "pyproject": ("pyproject.toml", "[tool.monorm]\n", "pyproject.toml", f'[tool.monorm]\n{USER}\n[tool.monorm.apps]\n{TABLE}\n[tool.monorm.admin]\napp = "admin:admin"\n'),
    }
    for name, (file, text, written, expected) in shapes.items():
        root = tmp_path / name
        root.mkdir()
        (root / "schema.prisma").write_text(SCHEMA)
        if file:
            (root / file).write_text(text)
        monkeypatch.chdir(root)
        assert cli(["admin", "init"]) == 0, name
        out = capfd.readouterr().out
        assert "next: generate, makemigrations, migrate" in out, name
        assert (root / written).read_text() == expected, name
        assert (root / "schema.prisma").read_text() == SCHEMA
        assert cli(["check"]) == 0, name
        assert "ok (" in capfd.readouterr().out
    # the package.json form is a JSON object
    root = tmp_path / "package"
    root.mkdir()
    (root / "schema.prisma").write_text(SCHEMA)
    (root / "package.json").write_text('{\n  "name": "x",\n  "monorm": {\n    "url_env": "X"\n  }\n}\n')
    monkeypatch.chdir(root)
    assert cli(["admin", "init"]) == 0
    value = json.loads((root / "package.json").read_text())["monorm"]
    assert value["apps"] == {"main": "schema.prisma", "auth": "app:monorm-auth", "admin": "app:monorm-admin"}
    assert value["admin"] == {"app": "admin:admin"} and value["userModel"] == "auth.User"


def test_admin_init_registers_the_installed_apps_with_the_config_that_the_identity_app_ships(tmp_path, capfd, monkeypatch):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    monkeypatch.chdir(tmp_path)
    assert cli(["admin", "init"]) == 0
    module = (tmp_path / "admin.py").read_text()
    assert "from schema import Book\n" in module and "from monorm_apps.auth import User\n" in module
    assert "from monorm_auth.identity import IDENTITY\n" in module and "admin = Admin(identity=IDENTITY)\n" in module
    assert 'admin.register(User, {"field_roles": {"password": "password"}, "set_password": True})' in module and "admin.register(Book)\n" in module
    # the roles, permissions and the audit log are built in; the admin app's own tables are no page
    assert "Role" not in module and "Session" not in module and "monorm_apps.admin" not in module
    capfd.readouterr()
    assert cli(["generate"]) == 0
    # the names the module imports exist in the generated files
    assert "User" in (tmp_path / "monorm_apps/auth.py").read_text() and "Book" in (tmp_path / "schema.py").read_text()


def test_admin_init_aliases_a_model_that_two_apps_name(tmp_path, monkeypatch):
    (tmp_path / "schema.prisma").write_text(SCHEMA + 'model User {\n  id   BigInt @id @default(autoincrement())\n  name String\n\n  @@map("site_users")\n}\n')
    monkeypatch.chdir(tmp_path)
    assert cli(["admin", "init"]) == 0
    module = (tmp_path / "admin.py").read_text()
    assert "from monorm_apps.auth import User as auth_User\n" in module
    assert 'admin.register(auth_User, {"field_roles": {"password": "password"}, "set_password": True})' in module and "admin.register(User)\n" in module


def test_admin_init_without_apps_refuses_a_project_with_a_history(tmp_path, capfd, monkeypatch):
    shapes = {"migrations": ("migrations/0001_init/migration.json", []), "models": ("models.py", []), "named": ("books.py", ["--models", "books"])}
    for name, (file, extra) in shapes.items():
        root = tmp_path / name
        (root / file).parent.mkdir(parents=True)
        (root / file).write_text("{}")
        (root / "schema.prisma").write_text(SCHEMA)
        monkeypatch.chdir(root)
        assert cli(["admin", "init", *extra]) != 0, name
        err = capfd.readouterr().err
        assert "Upgrade from 0.1.x" in err and "docs/guides/apps.md" in err, name
        assert not (root / "admin.py").exists() and not (root / "monorm.toml").exists(), name
    # an empty migrations folder is no history
    empty = tmp_path / "empty"
    (empty / "migrations").mkdir(parents=True)
    (empty / "schema.prisma").write_text(SCHEMA)
    monkeypatch.chdir(empty)
    assert cli(["admin", "init"]) == 0


def test_admin_init_refuses_two_apps_that_ship_a_snippet(tmp_path, capfd, monkeypatch):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "other").mkdir()
    (tmp_path / "other/schema.prisma").write_text('app settings {\n  label = "other"\n}\nmodel Thing {\n  id Int @id\n}\n')
    (tmp_path / "other/admin-init.json").write_text(json.dumps({"label": "other", "user_model": "other.Thing"}))
    monkeypatch.chdir(tmp_path)
    assert cli(["admin", "init", "--app", f"other={tmp_path / 'other/schema.prisma'}"]) == 2
    err = capfd.readouterr().err
    assert "more than one installed app ships `admin-init.json`" in err and "monorm-auth" in err and "other" in err
    assert not (tmp_path / "admin.py").exists()
