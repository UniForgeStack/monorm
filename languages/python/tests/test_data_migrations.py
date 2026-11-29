"""Code steps: a ``run_code`` operation names ``file.py:run`` (``async def run(db)``) next to the migration file."""

import asyncio
import os
import subprocess
import sys
import time
from pathlib import Path
from urllib.parse import urlsplit, urlunsplit

import pytest
from conftest import DATABASE_URL

import monorm
from monorm import Registry
from monorm.migrations import MigrationError, Migrations, Migrator
from _planned import append_op, write_migration

_url = urlsplit(DATABASE_URL)
DATA_DB = _url.path.lstrip("/") + "_data"
DATA_URL = urlunsplit(_url._replace(path="/" + DATA_DB))

V1 = """
model Author {
  id   BigInt @id @default(autoincrement())
  name String
}
"""

V2 = """
model Author {
  id   BigInt @id @default(autoincrement())
  name String
  slug String @default("")
}
"""

FILL = """
async def run(db):
    # the new column is visible only inside the migration's transaction
    await db.execute("UPDATE author SET slug = lower(name)")
    rows = await db._fetch_text("SELECT count(*) FROM author WHERE slug <> ''")
    assert rows == [("2",)], rows
"""

FAIL = """
async def run(db):
    await db.execute("INSERT INTO extra (id) VALUES (1)")
    raise RuntimeError("data step failed")
"""


@pytest.fixture(scope="module", autouse=True)
async def data_database():
    try:
        admin = await monorm.connect(DATABASE_URL, max_connections=1, default=False, registry=Registry())
    except monorm.DatabaseError as e:
        pytest.skip(f"Postgres not reachable at {DATABASE_URL}: {e}")
    try:
        if not await admin._fetch_text(f"SELECT 1 FROM pg_database WHERE datname = '{DATA_DB}'"):
            await admin.execute(f'CREATE DATABASE "{DATA_DB}"')
    finally:
        await admin.close()


def add_code(migrations: Migrations, migration, file: str, text: str, reverse="noop") -> Path:
    """Adds a Python `run_code` operation (and its script) to a written migration."""
    script = migrations.directory / file
    script.write_text(text)
    append_op(migration, {"run_code": {"python": f"{file}:run", "reverse": reverse}})
    return script


def write_versions(tmp_path: Path) -> Migrations:
    schema = tmp_path / "schema.prisma"
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    migrations = Migrations(tmp_path / "migrations", schema)
    schema.write_text(V1)
    migrations.make()
    schema.write_text(V2)
    second = migrations.make("slug")
    add_code(migrations, second, "0002_slug.py", FILL)
    return migrations


async def test_a_data_step_runs_in_the_migration_transaction(tmp_path):
    migrations = write_versions(tmp_path)
    db = await monorm.connect(DATA_URL, max_connections=2, default=False, registry=Registry())
    try:
        await db.execute("DROP TABLE IF EXISTS author, extra, monorm_migrations, monorm_migration_state CASCADE")
        migrator = Migrator(db, migrations)
        assert [m.name for m in await migrator.upgrade("1")] == ["0001_initial"]
        await db.execute("INSERT INTO author (name) VALUES ('Ann'), ('Bob')")

        # the engine's own runner (and the standalone binary) refuses a data step
        with pytest.raises(MigrationError, match=r"0002_slug: operation 2 runs code"):
            await db._engine.migrate_up(migrations._layout(), None)

        assert [m.name for m in await migrator.upgrade()] == ["0002_slug"]
        assert await db._fetch_text("SELECT slug FROM author ORDER BY id") == [("ann",), ("bob",)]

        # a failing data step rolls back its SQL and is not recorded
        schema = tmp_path / "schema.prisma"
        schema.write_text(V2 + "\nmodel Extra {\n  id BigInt @id\n}\n")
        third = migrations.make("extra")
        add_code(migrations, third, "0003_extra.py", FAIL)
        with pytest.raises(RuntimeError, match="data step failed"):
            await migrator.upgrade()
        assert await db._fetch_text("SELECT to_regclass('extra')") == [(None,)]
        assert [s.applied for s in await migrator.status()] == [True, True, False]
    finally:
        await db.close()


async def test_a_data_step_with_a_sync_run_is_refused(tmp_path):
    migrations = write_versions(tmp_path)
    (migrations.directory / "0002_slug.py").write_text("def run(db):\n    pass\n")
    db = await monorm.connect(DATA_URL, max_connections=2, default=False, registry=Registry())
    try:
        await db.execute("DROP TABLE IF EXISTS author, extra, monorm_migrations, monorm_migration_state CASCADE")
        with pytest.raises(MigrationError, match="needs `async def run"):
            await Migrator(db, migrations).upgrade()
    finally:
        await db.close()


SEED = """
async def run(db):
    await db.execute("INSERT INTO author (name, slug) VALUES ('Ann', '')")
    await db.execute("UPDATE author SET slug = lower(name)")
"""


def test_cli_migrate_runs_data_steps(tmp_path):
    schema = tmp_path / "schema.prisma"
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    migrations = Migrations(tmp_path / "migrations", schema)
    schema.write_text(V1)
    migrations.make()
    schema.write_text(V2)
    second = migrations.make("slug")
    add_code(migrations, second, "0002_slug.py", SEED)

    env = {**os.environ, "MONORM_DATABASE_URL": f"sqlite://{tmp_path / 'app.db'}"}
    base = [sys.executable, "-m", "monorm", "--schema", "schema.prisma", "--dir", "migrations"]

    def monorm_cli(*args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run([*base, *args], cwd=tmp_path, env=env, capture_output=True, text=True)

    done = monorm_cli("migrate")
    assert done.returncode == 0, done.stderr
    assert done.stdout.splitlines() == ["Applied 0001_initial", "Applied 0002_slug"]
    shown = monorm_cli("showmigrations").stdout
    assert "[x] 0001_initial" in shown and "[x] 0002_slug" in shown

    data_migration(migrations, "0003_bad", "data.py", "async def run(db):\n    raise ValueError('bad data')\n")
    failed = monorm_cli("migrate")
    assert failed.returncode == 1
    assert "error: bad data" in failed.stderr


NESTED = """
import monorm


async def run(db):
    async def after():
        # another connection sees the row only after the commit
        other = await monorm.connect(db.url, max_connections=1, default=False, registry=monorm.Registry())
        try:
            await other.execute("INSERT INTO seen (n) SELECT count(*) FROM author")
        finally:
            await other.close()

    async with db.transaction():
        await db.execute("INSERT INTO author (name) VALUES ('Cy')")
    await db.on_commit(after)
"""

ROLLED_BACK = """
async def run(db):
    async def after():
        raise AssertionError("on_commit ran for a rolled-back migration")

    await db.on_commit(after)
    async with db.transaction():
        await db.execute("UPDATE author SET name = name")
    raise RuntimeError("after on_commit")
"""

DATACLASS = """
from __future__ import annotations

from dataclasses import dataclass


@dataclass
class Row:
    name: str


async def run(db):
    await db.execute(f"INSERT INTO author (name) VALUES ('{Row('Dee').name}')")
"""


async def fresh(tmp_path: Path) -> tuple[monorm.Database, Migrations]:
    schema = tmp_path / "schema.prisma"
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    migrations = Migrations(tmp_path / "migrations", schema)
    schema.write_text(V1)
    migrations.make()
    db = await monorm.connect(DATA_URL, max_connections=3, default=False, registry=Registry())
    await db.execute("DROP TABLE IF EXISTS author, extra, seen, monorm_migrations, monorm_migration_state CASCADE; CREATE TABLE seen (n bigint)")
    return db, migrations


def data_migration(migrations: Migrations, name: str, file: str, text: str, sql: str = "SELECT 1") -> Path:
    """Writes the migration `name`: one `run_sql` operation, then a code step in `file`'s language."""
    suffix = Path(file).suffix
    script = migrations.directory / f"{name}{suffix}"
    script.write_text(text)
    language = {".py": "python", ".ts": "typescript"}[suffix]
    code = {"run_code": {language: f"{script.name}:run", "reverse": "noop"}}
    write_migration(migrations.directory, name, [{"run_sql": {"portable": True, "sql": sql, "reverse_sql": "noop"}}, code])
    return script


async def test_a_data_step_can_nest_transactions_and_register_on_commit_callbacks(tmp_path):
    db, migrations = await fresh(tmp_path)
    try:
        data_migration(migrations, "0002_nested", "data.py", NESTED)
        assert [m.name for m in await Migrator(db, migrations).upgrade()] == ["0001_initial", "0002_nested"]
        assert await db._fetch_text("SELECT name FROM author") == [("Cy",)]
        assert await db._fetch_text("SELECT n FROM seen") == [("1",)]

        # a failing data step drops its on_commit callbacks and releases the migration lock
        data_migration(migrations, "0003_rolled_back", "data.py", ROLLED_BACK)
        for _ in range(2):
            with pytest.raises(RuntimeError, match="after on_commit"):
                await asyncio.wait_for(Migrator(db, migrations).upgrade(), 10)
        assert [s.applied for s in await Migrator(db, migrations).status()] == [True, True, False]
    finally:
        await db.close()


async def test_data_steps_are_checked_before_anything_runs(tmp_path):
    db, migrations = await fresh(tmp_path)
    try:
        data_migration(migrations, "0002_ts", "data.ts", "export async function run(db) {}\n")
        with pytest.raises(MigrationError, match=r"0002_ts: operation 2 has no run_code entry for python"):
            await Migrator(db, migrations).upgrade()
        assert await db._fetch_text("SELECT to_regclass('author')") == [(None,)]
    finally:
        await db.close()


async def test_data_module_is_a_real_module(tmp_path):
    db, migrations = await fresh(tmp_path)
    try:
        data_migration(migrations, "0002_dataclass", "data.py", DATACLASS)
        await Migrator(db, migrations).upgrade()
        assert await db._fetch_text("SELECT name FROM author") == [("Dee",)]
    finally:
        await db.close()


SLOW = """
import asyncio


async def run(db):
    await db.execute("INSERT INTO author (name) VALUES ('once')")
    await asyncio.sleep(0.5)
"""


async def test_concurrent_upgrades_run_a_data_step_once(tmp_path):
    db, migrations = await fresh(tmp_path)
    try:
        await Migrator(db, migrations).upgrade()
        data_migration(migrations, "0002_slow", "data.py", SLOW)
        results = await asyncio.gather(Migrator(db, migrations).upgrade(), Migrator(db, migrations).upgrade())
        assert sorted([m.name for m in r] for r in results) == [[], ["0002_slow"]]
        assert await db._fetch_text("SELECT count(*) FROM author") == [("1",)]
    finally:
        await db.close()


def test_cli_migrate_needs_no_schema_file_and_skips_applied_data_steps(tmp_path):
    schema = tmp_path / "schema.prisma"
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    migrations = Migrations(tmp_path / "migrations", schema)
    schema.write_text(V1)
    migrations.make()
    # an applied data step whose import fails today must not stop later migrations
    old = data_migration(migrations, "0002_old", "data.py", "import gone_module\n\nasync def run(db):\n    pass\n")
    env = {**os.environ, "MONORM_DATABASE_URL": f"sqlite://{tmp_path / 'app.db'}"}
    base = [sys.executable, "-m", "monorm", "--schema", "schema.prisma", "--dir", "migrations"]
    old.write_text("async def run(db):\n    pass\n")
    assert subprocess.run([*base, "migrate"], cwd=tmp_path, env=env, capture_output=True, text=True).returncode == 0
    old.write_text("import gone_module\n\nasync def run(db):\n    pass\n")
    data_migration(
        migrations,
        "0003_new",
        "data.py",
        "async def run(db):\n    await db.execute(\"INSERT INTO author (name) VALUES ('x')\")\n",
    )
    schema.unlink()
    done = subprocess.run([*base, "migrate"], cwd=tmp_path, env=env, capture_output=True, text=True)
    assert done.returncode == 0, done.stderr
    assert done.stdout.splitlines() == ["Applied 0003_new"]


async def test_an_edited_data_step_loads_again_in_the_same_process(tmp_path):
    db, migrations = await fresh(tmp_path)
    try:

        def step(v: str) -> str:
            return f"async def run(db):\n    await db.execute(\"INSERT INTO author (name) VALUES ('{v}')\")\n"

        script = data_migration(migrations, "0002_edit", "data.py", step("v1"))
        migrator = Migrator(db, migrations)
        await migrator.upgrade()
        await migrator.downgrade()
        script.write_text(step("v2"))
        later = time.time() + 5  # the bytecode cache compares whole seconds and the size
        os.utime(script, (later, later))
        await migrator.upgrade()
        assert await db._fetch_text("SELECT name FROM author ORDER BY id") == [("v1",), ("v2",)]
    finally:
        await db.close()


@pytest.mark.case("data_migrations::npx_monorm_migrate_with_a_data_step_and_no_database_is_a_usage_error")
def test_cli_migrate_with_a_data_step_and_no_database_is_a_usage_error(tmp_path):
    schema = tmp_path / "schema.prisma"
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    migrations = Migrations(tmp_path / "migrations", schema)
    schema.write_text(V1)
    migrations.make()
    data_migration(migrations, "0002_step", "data.py", "async def run(db):\n    pass\n")
    env = {**os.environ, "MONORM_DATABASE_URL": ""}
    base = [sys.executable, "-m", "monorm", "--schema", "schema.prisma", "--dir", "migrations", "migrate"]
    done = subprocess.run(base, cwd=tmp_path, env=env, capture_output=True, text=True)
    assert done.returncode == 2, done.stderr
    assert "no database" in done.stderr, done.stderr


TABLES = """
async def run(db):
    assert db.table_name("Author") == "blog_author", db.table_name("Author")
    assert db.table_name("Tag") == "tag"
    try:
        db.table_name("Nobody")
    except KeyError as e:
        assert "Author" in str(e), e
    else:
        raise AssertionError("an unknown model must fail")
    await db.execute(f"INSERT INTO {db.table_name('Author')} (name) VALUES ('Ann')")
"""

MAPPED = """
model Author {
  id   BigInt @id @default(autoincrement())
  name String

  @@map("blog_author")
}

model Tag {
  id BigInt @id
}
"""


async def test_a_code_step_finds_a_table_by_model_name(tmp_path, monkeypatch):
    schema = tmp_path / "schema.prisma"
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    monkeypatch.chdir(tmp_path)
    migrations = Migrations(tmp_path / "migrations", schema)
    schema.write_text(MAPPED)
    migrations.make()
    data_migration(migrations, "0002_tables", "data.py", TABLES)
    registry = Registry()
    monorm.loads(MAPPED, registry=registry, database={"provider": "sqlite"})
    db = await monorm.connect(f"sqlite://{tmp_path / 'app.db'}", max_connections=1, default=False, registry=registry)
    try:
        assert [m.name for m in await Migrator(db, migrations).upgrade()] == ["0001_initial", "0002_tables"]
        assert await db._fetch_text("SELECT name FROM blog_author") == [("Ann",)]
        with pytest.raises(RuntimeError, match="inside a run_code operation"):
            db.table_name("Author")
    finally:
        await db.close()
