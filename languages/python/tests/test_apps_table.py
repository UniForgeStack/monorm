"""`[apps]`: the command line reads the apps of the settings file, and finds an installed package that it names with `app:<package>`."""

from pathlib import Path

import pytest

from monorm.__main__ import main as cli

SHOP = 'model Order {\n id Int @id\n}\n'


def project(root: Path, apps: str) -> None:
    (root / "monorm.toml").write_text(f'[database]\nprovider = "sqlite"\n[apps]\n{apps}')
    (root / "shop.prisma").write_text(SHOP)


def test_the_apps_table_compiles_a_bundled_app_and_names_a_wrong_label(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capfd: pytest.CaptureFixture[str]) -> None:
    monkeypatch.chdir(tmp_path)
    project(tmp_path, 'shop = "shop.prisma"\nauth = "app:monorm-auth"\n')
    assert cli(["check"]) == 0
    # the package declares the label `auth`: the project cannot relabel it
    project(tmp_path, 'shop = "shop.prisma"\nidentity = "app:monorm-auth"\n')
    capfd.readouterr()
    assert cli(["check"]) == 1
    error = capfd.readouterr().err
    assert "`auth`" in error and "`identity`" in error
    # a prefix on an installed app is a setup error
    project(tmp_path, 'shop = "shop.prisma"\nauth = { path = "app:monorm-auth", prefix = "x_" }\n')
    capfd.readouterr()
    assert cli(["check"]) == 2
    assert "not allowed on an installed app" in capfd.readouterr().err


def test_the_migrator_and_the_command_line_share_the_record_names_of_an_apps_project(tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capfd: pytest.CaptureFixture[str]) -> None:
    import asyncio

    import monorm
    from monorm.migrations import Migrations, Migrator

    monkeypatch.chdir(tmp_path)
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n[apps]\nshop = "apps/shop/shop.prisma"\nblog = "apps/blog/blog.prisma"\n')
    for name, model in (("shop", "Order"), ("blog", "Post")):
        (tmp_path / "apps" / name).mkdir(parents=True)
        (tmp_path / "apps" / name / f"{name}.prisma").write_text(f"model {model} {{\n id Int @id\n}}\n")
    assert cli(["makemigrations"]) == 0
    migrations = Migrations("migrations", "apps/shop/shop.prisma")
    names = sorted(m.name for m in migrations.all())
    assert names == ["blog/0001_initial", "shop/0001_initial"]
    # the models of `load` on the settings file give the same histories
    loaded = monorm.Registry()
    monorm.load("monorm.toml", registry=loaded)
    assert sorted(m.name for m in Migrations("migrations", loaded).all()) == names

    def registry() -> monorm.Registry:
        found = monorm.Registry()
        monorm.load("apps/shop/shop.prisma", registry=found)
        return found

    async def status(url: str) -> list[tuple[str, bool]]:
        db = await monorm.connect(url, max_connections=1, default=False, registry=registry())
        try:
            return sorted((s.migration.name, s.applied) for s in await Migrator(db, migrations).status())
        finally:
            await db.close()

    # the command line applies: the Migrator reads the same record names as applied
    url = f"sqlite://{tmp_path}/cli.db"
    assert cli(["--url", url, "migrate"]) == 0
    assert asyncio.run(status(url)) == [("blog/0001_initial", True), ("shop/0001_initial", True)]
    # the Migrator applies: the command line has nothing left to apply
    other = f"sqlite://{tmp_path}/migrator.db"

    async def upgrade() -> list[str]:
        db = await monorm.connect(other, max_connections=1, default=False, registry=registry())
        try:
            return sorted(m.name for m in await Migrator(db, migrations).upgrade())
        finally:
            await db.close()

    assert asyncio.run(upgrade()) == names
    capfd.readouterr()
    assert cli(["--url", other, "migrate"]) == 0
    assert "Applied" not in capfd.readouterr().out
    # a Migrations object cannot write into a project that has one history for each app
    with pytest.raises(Exception, match="makemigrations"):
        migrations.make()
