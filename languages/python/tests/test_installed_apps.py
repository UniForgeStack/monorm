"""`app:<package>` in `[apps]`: the Python resolution through the `monorm.apps` entry point.

The fake apps have names that no real app uses, so the tests also pass in a venv that has `monorm-auth` installed.
"""

from pathlib import Path

import pytest

import monorm
from monorm import Registry
from monorm._apps import resolve_apps
from monorm._native import SchemaError
from monorm.migrations import Migrations
from _planned import planned_up

SETTINGS = '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nfixtureauth = "app:monorm-fixture-auth"\n'
POST = "model Post {\n  id Int @id\n}\n"
AUTH = 'app settings {\n  label = "fixtureauth"\n}\nmodel User {\n  id Int @id\n  @@query_set("UserQueries")\n}\n'
BILLING = 'app settings {\n  label = "billing"\n}\nmodel Invoice {\n  id Int @id\n}\n'
COMMON = 'app settings {\n  label = "common"\n}\nmodel Timestamped {\n  created_at DateTime @default(now())\n  @@inherit.abstract\n}\n'
CHILD_POST = 'model Post {\n  id Int @id\n  @@inherit.extends("common.Timestamped")\n}\n'


def install(site: Path, dist: str, schema: str | None, entry: str | None, *, package: str | None = None) -> Path:
    """A package `<package>` with a schema, and a hand-written `<dist>-0.1.dist-info`."""
    package = package or dist.replace("-", "_")
    (site / package).mkdir(parents=True)
    (site / package / "__init__.py").write_text("raise RuntimeError('an app package must not be imported')\n")
    if schema is not None:
        (site / package / "schema.prisma").write_text(schema)
    info = site / f"{package}-0.1.dist-info"
    info.mkdir()
    (info / "METADATA").write_text(f"Metadata-Version: 2.1\nName: {dist}\nVersion: 0.1\n")
    if entry is not None:
        (info / "entry_points.txt").write_text(f"[monorm.apps]\n{dist} = {entry}\n")
    return site / package / "schema.prisma"


@pytest.fixture
def site(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    site = tmp_path / "site-packages"
    site.mkdir()
    monkeypatch.syspath_prepend(str(site))
    return site


def project(tmp_path: Path, settings: str = SETTINGS) -> Path:
    (tmp_path / "schema.prisma").write_text(POST)
    (tmp_path / "monorm.toml").write_text(settings)
    return tmp_path / "monorm.toml"


def test_an_installed_package_that_the_apps_table_names_resolves(site: Path, tmp_path: Path) -> None:
    auth = install(site, "monorm-fixture-auth", AUTH, "monorm_fixture_auth:schema.prisma")
    billing = install(site, "monorm-billing", BILLING, "monorm_billing:schema.prisma")
    assert resolve_apps(["monorm-fixture-auth", "monorm-billing"]) == {"monorm-fixture-auth": str(auth), "monorm-billing": str(billing)}
    models = monorm.load(project(tmp_path, SETTINGS + 'billing = "app:monorm-billing"\n'), registry=Registry())
    assert sorted(models) == ["billing.Invoice", "fixtureauth.User", "main.Post"]
    assert models["fixtureauth.User"]._meta.table == "fixtureauth_user"


def test_an_app_that_is_not_installed_is_left_for_the_loader_to_report(tmp_path: Path, site: Path) -> None:
    assert resolve_apps(["monorm-fixture-auth"]) == {}
    with pytest.raises(SchemaError, match="app `fixtureauth` is `app:monorm-fixture-auth`, which is not installed.*install the `monorm-fixture-auth` package"):
        monorm.load(project(tmp_path), registry=Registry())


def test_an_app_without_schema_metadata_names_the_missing_declaration(site: Path) -> None:
    install(site, "monorm-fixture-auth", AUTH, None)
    with pytest.raises(SchemaError, match="`monorm-fixture-auth` package declares no schema.*monorm.apps"):
        resolve_apps(["monorm-fixture-auth"])


def test_an_app_whose_schema_declaration_names_no_file_is_an_error(site: Path) -> None:
    install(site, "monorm-fixture-auth", None, "monorm_fixture_auth:schema.prisma")
    with pytest.raises(SchemaError, match="monorm_fixture_auth:schema.prisma.*not a schema file"):
        resolve_apps(["monorm-fixture-auth"])


def test_the_command_line_resolves_apps_before_it_runs_a_command(site: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capfd: pytest.CaptureFixture[str]) -> None:
    from monorm.__main__ import main

    monkeypatch.chdir(tmp_path)
    project(tmp_path, SETTINGS + 'billing = "app:monorm-billing"\n')
    assert main(["check"]) == 1
    assert "not installed" in capfd.readouterr().err
    install(site, "monorm-fixture-auth", AUTH, "monorm_fixture_auth:schema.prisma")
    install(site, "monorm-billing", BILLING, None)
    assert main(["check"]) == 1
    assert "`monorm-billing` package declares no schema" in capfd.readouterr().err
    (site / "monorm_billing-0.1.dist-info" / "entry_points.txt").write_text("[monorm.apps]\nmonorm-billing = monorm_billing:schema.prisma\n")
    assert main(["check"]) == 0
    assert "(3 models)" in capfd.readouterr().out


def test_a_project_app_extends_an_abstract_base_of_an_installed_app(site: Path, tmp_path: Path) -> None:
    install(site, "monorm-common", COMMON, "monorm_common:schema.prisma")
    settings = project(tmp_path, '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\ncommon = "app:monorm-common"\n')
    (tmp_path / "schema.prisma").write_text(CHILD_POST)
    models = monorm.load(settings, registry=Registry())
    assert sorted(models) == ["main.Post"]
    assert sorted(models["main.Post"]._meta.fields) == ["created_at", "id"]


# Python names the app like its distribution: `monorm-auth`; the TypeScript package names it `auth`.
def test_the_auth_app_comes_with_monorm_and_needs_no_install(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    apps = resolve_apps(["monorm-auth"])
    assert list(apps) == ["monorm-auth"]
    assert apps["monorm-auth"].endswith(str(Path("monorm_auth") / "schema.prisma"))
    settings = project(tmp_path, '[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nauth = "app:monorm-auth"\n')
    models = monorm.load(settings, registry=Registry())
    assert models["auth.User"]._meta.table == "auth_user"

    settings.write_text('[database]\nprovider = "sqlite"\n[apps]\nmain = "schema.prisma"\nauth = { path = "app:monorm-auth", managed = false }\n')
    monkeypatch.chdir(tmp_path)
    up = planned_up(Migrations(tmp_path / "migrations", tmp_path / "schema.prisma"))
    assert 'CREATE TABLE "__orm_new_post"' in "\n".join(up)
    assert all("auth_" not in sql for sql in up)
