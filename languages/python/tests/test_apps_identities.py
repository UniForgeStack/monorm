"""`identities`, `makemigrations` and `migrate` on an empty database for the schemas with a `ContentType` field, through the command line.

In a project with `[apps]` the frozen identities are in the first file of the project history, and the models are in the files of the apps."""

import json
from collections.abc import AsyncIterator, Callable
from pathlib import Path
from urllib.parse import urlsplit, urlunsplit

import pytest
from conftest import DATABASE_URL

import monorm
from monorm.__main__ import main as cli

POST = 'model Post {\n id Int @id\n@@map("ai_posts")\n}\n'
TAG = 'model Tag {\n id Int @id\n kind ContentType\n@@map("ai_tags")\n}\n'
PHOTO = 'model Photo {\n id Int @id\n kind ContentType\n@@map("ai_photos")\n}\n'
# the project history runs first, then each app in the order of its label
SHAPES = {
    "single": {"schema.prisma": POST + TAG},
    "one app": {"a/a.prisma": POST + TAG},
    "two apps": {"a/a.prisma": TAG, "b/b.prisma": POST},
}

_url = urlsplit(DATABASE_URL)
NAME = _url.path.lstrip("/") + "_apps_identities"
POSTGRES = urlunsplit(_url._replace(path="/" + NAME))

Run = Callable[..., tuple[int, str]]


async def execute(url: str, sql: str) -> None:
    registry = monorm.Registry()
    monorm.loads("model Unused { id Int @id }", registry=registry, database={"provider": "sqlite" if url.startswith("sqlite") else "postgresql"})
    db = await monorm.connect(url, max_connections=1, default=False, registry=registry)
    try:
        await db.execute(sql)
    finally:
        await db.close()


@pytest.fixture(params=["sqlite", "postgresql"])
async def url(request: pytest.FixtureRequest, tmp_path: Path) -> AsyncIterator[str]:
    """An empty database."""
    if request.param == "sqlite":
        yield f"sqlite://{tmp_path}/x.db"
        return
    try:
        admin = await monorm.connect(DATABASE_URL, max_connections=1, default=False, registry=monorm.Registry())
    except monorm.DatabaseError as e:
        pytest.skip(f"Postgres not reachable at {DATABASE_URL}: {e}")
    try:
        if not await admin.fetch(f"SELECT 1 FROM pg_database WHERE datname = '{NAME}'"):
            await admin.execute(f'CREATE DATABASE "{NAME}"')
    finally:
        await admin.close()
    await execute(POSTGRES, "DROP SCHEMA public CASCADE; CREATE SCHEMA public")
    yield POSTGRES


@pytest.fixture
def run(url: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capfd: pytest.CaptureFixture[str]) -> Run:
    monkeypatch.chdir(tmp_path)

    def call(*args: str) -> tuple[int, str]:
        capfd.readouterr()
        code = cli(["--url", url, *args])
        return code, "".join(capfd.readouterr())

    return call


def write(root: Path, url: str, files: dict[str, str]) -> None:
    provider = "sqlite" if url.startswith("sqlite") else "postgresql"
    apps = [name for name in files if "/" in name and name.endswith(".prisma")]
    table = "[apps]\n" + "".join(f'{name[0]} = "{name}"\n' for name in apps) if apps else ""
    (root / "monorm.toml").write_text(f'[database]\nprovider = "{provider}"\n{table}')
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text)


def history(root: Path) -> dict[str, str]:
    return {str(p.relative_to(root)): p.read_text() for p in sorted(root.rglob("0*.json"))}


def ok(result: tuple[int, str]) -> str:
    code, output = result
    assert code == 0, output
    assert "does not lower" not in output
    return output


@pytest.mark.parametrize("shape", SHAPES)
async def test_the_first_migration_with_a_content_type_runs_on_an_empty_database(shape: str, url: str, run: Run, tmp_path: Path) -> None:
    write(tmp_path, url, SHAPES[shape])
    for command in ("identities", "makemigrations", "migrate"):
        ok(run(command))
    files = history(tmp_path)
    # an applied history stays as it is: no new file, no SQL and no difference
    for command in (["makemigrations", "--check"], ["migrate"], ["drift"]):
        ok(run(*command))
    assert history(tmp_path) == files
    await execute(url, "INSERT INTO ai_tags (id, kind) VALUES (1, 2)")
    with pytest.raises(monorm.IntegrityError):
        await execute(url, "INSERT INTO ai_tags (id, kind) VALUES (2, 99)")
    ok(run("rollback", "--to", "zero", "--allow-destructive"))
    with pytest.raises(monorm.DatabaseError):
        await execute(url, "SELECT id FROM ai_tags")
    ok(run("migrate"))
    ok(run("makemigrations", "--check"))
    await execute(url, "INSERT INTO ai_tags (id, kind) VALUES (1, 1)")


async def test_a_later_migration_adds_a_model_to_the_identities(url: str, run: Run, tmp_path: Path) -> None:
    write(tmp_path, url, SHAPES["two apps"])
    for command in ("identities", "makemigrations", "migrate"):
        ok(run(command))
    first = history(tmp_path)
    write(tmp_path, url, {"a/a.prisma": TAG, "b/b.prisma": POST + PHOTO})
    for command in ("identities", "makemigrations", "migrate"):
        ok(run(command))
    files = history(tmp_path)
    assert len(files) > len(first)
    assert {name: files[name] for name in first} == first
    ok(run("makemigrations", "--check"))
    ok(run("drift"))
    await execute(url, "INSERT INTO ai_photos (id, kind) VALUES (1, 3)")
    await execute(url, "INSERT INTO ai_tags (id, kind) VALUES (1, 3)")
    # no row can keep the value that the rollback takes away
    await execute(url, "DELETE FROM ai_tags")
    # the whole history runs on an empty database too
    ok(run("rollback", "--to", "zero", "--allow-destructive"))
    ok(run("migrate"))
    ok(run("drift"))
    await execute(url, "INSERT INTO ai_tags (id, kind) VALUES (1, 3)")


async def test_a_changed_table_keeps_the_new_identities(url: str, run: Run, tmp_path: Path) -> None:
    def tag(note: str) -> str:
        return TAG.replace("@@map", f"note {note}\n@@map")

    write(tmp_path, url, {"a/a.prisma": tag("Int?"), "b/b.prisma": POST})
    for command in ("identities", "makemigrations", "migrate"):
        ok(run(command))
    # SQLite builds a changed table again: before, in and after the run that adds an identity
    for note, more, kind in (("Int @default(0)", "", 2), ("Int?", PHOTO, 3), ("Int @default(0)", PHOTO, 3)):
        write(tmp_path, url, {"a/a.prisma": tag(note), "b/b.prisma": POST + more})
        for command in ("identities", "makemigrations", "migrate", "drift"):
            ok(run(command))
        ok(run("makemigrations", "--check"))
        await execute(url, f"INSERT INTO ai_tags (id, kind) VALUES (1, {kind})")
        await execute(url, "DELETE FROM ai_tags")
    ok(run("rollback", "--to", "zero", "--allow-destructive"))
    ok(run("migrate"))
    ok(run("drift"))


@pytest.mark.parametrize("cycle", [False, True])
async def test_a_changed_enum_of_an_app_reaches_the_tables_of_another_app(cycle: bool, url: str, run: Run, tmp_path: Path) -> None:
    def files(values: str, owner: str, note: str, more: str) -> dict[str, str]:
        return {
            "a/a.prisma": f"enum Level {{\n{values}\n}}\nmodel Owner {{\n id Int @id\n{owner}@@map(\"ai_owners\")\n}}\n",
            "b/b.prisma": f'model Item {{\n id Int @id\n level a.Level\n note {note}\n@@map("ai_items")\n}}\n'
            f'model Fixed {{\n id Int @id\n level a.Level\n@@map("ai_fixed")\n}}\n{more}',
        }

    write(tmp_path, url, files(" Low", "", "Int?", ""))
    ok(run("makemigrations"))
    ok(run("migrate"))
    # the changed table of b needs the new enum of a, and in a cycle a also needs the new model of b
    owner = " part_id Int?\n part b.Part? @relation(fields: [part_id], references: [id])\n" if cycle else ""
    part = 'model Part {\n id Int @id\n@@map("ai_parts")\n}\n' if cycle else ""
    write(tmp_path, url, files(" Low\n High", owner, "Int @default(0)", part))
    for command in ("makemigrations", "migrate", "drift"):
        ok(run(command))
    ok(run("makemigrations", "--check"))
    for table in ("ai_items", "ai_fixed"):
        await execute(url, f"INSERT INTO {table} (id, level) VALUES (1, 'High')")
        await execute(url, f"DELETE FROM {table}")
    ok(run("rollback", "--to", "zero", "--allow-destructive"))
    ok(run("migrate"))
    ok(run("drift"))


async def test_a_file_keeps_the_table_changes_that_it_does_not_know(url: str, run: Run, tmp_path: Path) -> None:
    sqlite = url.startswith("sqlite")
    # triggers on tables that do not change: one names a table that SQLite builds again, one a view that drops for that time
    trigger = ' @@trigger(post, when: after, operation: insert, func: "INSERT INTO ai_posts (id) VALUES (NEW.id)")\n' if sqlite else ""
    count = ' @@trigger(count, when: after, operation: insert, func: "UPDATE ai_notes SET n = (SELECT count(*) FROM ai_ids) WHERE id = NEW.id")\n' if sqlite else ""
    audit = f'model Audit {{\n id Int @id\n{trigger}@@map("ai_audits")\n}}\n'
    note = f'model Note {{\n id Int @id\n n Int?\n{count}@@map("ai_notes")\n}}\nview PostId {{\n id Int @id\n@@map("ai_ids")\n}}\n'

    def files(extra: str, size: str) -> dict[str, str]:
        return {
            "a/a.prisma": f'model Tag {{\n id Int @id\n{extra}@@map("ai_tags")\n}}\n',
            "b/b.prisma": f'model Post {{\n id Int @id\n tag_id Int?\n tag a.Tag? @relation(fields: [tag_id], references: [id])\n{size}@@map("ai_posts")\n}}\n{audit}{note}',
            f"b/views/{'main' if sqlite else 'public'}/PostId.sql": "SELECT id FROM ai_posts",
        }

    write(tmp_path, url, files("", ""))
    # the trigger is SQL for one database, so `makemigrations` warns about the other one
    code, output = run("makemigrations")
    assert code == 0, output
    ok(run("migrate"))
    # the new file of b depends on the first file of a, not on the file that adds the column
    write(tmp_path, url, files(" extra Int?\n", " size Int @default(0)\n"))
    code, output = run("makemigrations")
    assert code == 0, output
    ok(run("migrate"))
    ok(run("drift"))
    await execute(url, "INSERT INTO ai_tags (id, extra) VALUES (1, 7)")
    await execute(url, "INSERT INTO ai_posts (id, tag_id) VALUES (1, 1)")
    with pytest.raises(monorm.IntegrityError):
        await execute(url, "INSERT INTO ai_posts (id, tag_id) VALUES (2, 9)")
    if sqlite:
        await execute(url, "INSERT INTO ai_audits (id) VALUES (3)")
        with pytest.raises(monorm.IntegrityError):
            await execute(url, "INSERT INTO ai_posts (id) VALUES (3)")
        await execute(url, "INSERT INTO ai_notes (id) VALUES (2)")
        with pytest.raises(monorm.IntegrityError):
            await execute(url, "INSERT INTO ai_notes (id) SELECT n FROM ai_notes WHERE n = 2")
    ok(run("rollback", "--to", "zero", "--allow-destructive"))
    ok(run("migrate"))
    ok(run("drift"))


@pytest.mark.parametrize("url", ["sqlite"], indirect=True)
async def test_a_table_copy_stops_when_the_columns_differ_from_the_state(url: str, run: Run, tmp_path: Path) -> None:
    def files(note: str) -> dict[str, str]:
        return {"a/a.prisma": f'model Tag {{\n id Int @id\n extra String?\n{note}@@map("ai_tags")\n}}\n'}

    write(tmp_path, url, files(""))
    ok(run("makemigrations"))
    ok(run("migrate"))
    # release 0.1.7 built the table again without a column that another file had added
    await execute(url, "INSERT INTO ai_tags (id, extra) VALUES (1, 'x'), (2, 'y')")
    await execute(url, "ALTER TABLE ai_tags DROP COLUMN extra")
    code, output = run("drift")
    assert code != 0 and "extra" in output, output
    write(tmp_path, url, files(" note String?\n"))
    ok(run("makemigrations"))
    code, output = run("migrate")
    repair = 'ALTER TABLE "ai_tags" ADD COLUMN "extra" TEXT'
    assert code != 0 and f"table ai_tags has no column extra, add it again: {repair}" in output, output
    await execute(url, repair)
    await execute(url, "ALTER TABLE ai_tags ADD COLUMN mine TEXT")
    code, output = run("migrate")
    assert code != 0 and "monorm_unmanaged_column in table ai_tags" in output, output
    await execute(url, "ALTER TABLE ai_tags DROP COLUMN mine")
    ok(run("migrate"))
    ok(run("drift"))
    # both rows are there, and no copy wrote the name of the column as its value
    await execute(url, "CREATE TABLE ai_empty (n INTEGER CHECK (n = 2))")
    await execute(url, "INSERT INTO ai_empty SELECT count(*) FROM ai_tags WHERE extra IS NULL")


async def test_files_without_a_dependency_on_the_enum_users_give_the_same_tables(url: str, run: Run, tmp_path: Path) -> None:
    def files(values: str, kind: str) -> dict[str, str]:
        return {
            "a/a.prisma": f"enum Level {{\n{values}\n}}\n",
            "b/b.prisma": f'model Item {{\n id Int @id\n level a.Level\n@@map("ai_items")\n}}\nmodel Log {{\n id Int @id\n{kind}@@map("ai_logs")\n}}\n',
        }

    write(tmp_path, url, files(" Low", ""))
    ok(run("makemigrations"))
    write(tmp_path, url, files(" Low\n High", " level a.Level @default(High)\n"))
    ok(run("makemigrations"))
    # an older version wrote no dependency from the enum change to the table of b
    file = next((tmp_path / "a/migrations").glob("0002*.json"))
    content = json.loads(file.read_text())
    assert content.pop("dependencies") == ["b/0001_initial"]
    file.write_text(json.dumps(content))
    for command in (["migrate"], ["drift"], ["makemigrations", "--check"], ["rollback", "--to", "zero", "--allow-destructive"], ["migrate"], ["drift"]):
        ok(run(*command))
    await execute(url, "INSERT INTO ai_items (id, level) VALUES (1, 'High')")


@pytest.mark.parametrize("together", [False, True])
async def test_a_changed_enum_and_the_changes_of_other_apps_all_stay(together: bool, url: str, run: Run, tmp_path: Path) -> None:
    def files(member: str, other: str, kind: str, more: str) -> dict[str, str]:
        return {
            "a/a.prisma": f"enum Ea {{\n open\n done\n{member}@@storage(text)\n}}\n",
            "b/b.prisma": f'model Jb {{\n id Int @id\n kind a.Ea\n{other}@@map("ai_jb")\n}}\n{more}',
            "c/c.prisma": f'model Jc {{\n id Int @id\n{kind}@@map("ai_jc")\n}}\n',
        }

    late, other, kind = " late\n", " other a.Ea?\n", " k a.Ea?\n"
    more = 'model Kb {\n id Int @id\n@@map("ai_kb")\n}\n'
    changes = [files(late, other, kind, "")] if together else [files(late, "", "", ""), files(late, "", "", more)]
    for change in [files("", "", "", ""), *changes]:
        write(tmp_path, url, change)
        for command in ("makemigrations", "migrate", "drift"):
            ok(run(command))
    values = "INSERT INTO ai_jb (id, kind, other) VALUES (1, 'late', 'late')" if together else "INSERT INTO ai_jb (id, kind) VALUES (1, 'late')"
    await execute(url, values)
    if together:
        await execute(url, "INSERT INTO ai_jc (id, k) VALUES (1, 'late')")
    await execute(url, "DELETE FROM ai_jb")
    await execute(url, "DELETE FROM ai_jc")
    # the same files on an empty database
    ok(run("rollback", "--to", "zero", "--allow-destructive"))
    ok(run("migrate"))
    ok(run("drift"))
    await execute(url, values)


async def test_a_history_that_ends_with_stale_identities_is_refused(url: str, run: Run, tmp_path: Path) -> None:
    write(tmp_path, url, SHAPES["two apps"])
    ok(run("identities"))
    ok(run("makemigrations"))
    # the identities name b.Post, and no file creates it
    file = tmp_path / "b/migrations/0001_initial.json"
    content = json.loads(file.read_text())
    content["operations"] = [op for op in content["operations"] if "create_model" not in op]
    file.write_text(json.dumps(content))
    # a target before the end is refused too: the files after it cannot repair the identities
    for target in ([], ["project/0001_initial"]):
        code, output = run("migrate", *target)
        assert code == 1, output
        assert "stale identity manifest" in output
        with pytest.raises(monorm.DatabaseError):
            await execute(url, "SELECT id FROM ai_tags")


async def test_a_target_between_the_identities_and_the_models_is_applied(url: str, run: Run, tmp_path: Path) -> None:
    write(tmp_path, url, SHAPES["two apps"])
    ok(run("identities"))
    ok(run("makemigrations"))
    ok(run("migrate", "project/0001_initial"))
    ok(run("migrate"))
    ok(run("drift"))
    await execute(url, "INSERT INTO ai_tags (id, kind) VALUES (1, 1)")
