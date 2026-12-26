"""One migration history applies on SQLite and on PostgreSQL: the files hold no dialect, the engine lowers them at apply time."""

import json
import re
import subprocess
import sys
from types import SimpleNamespace
from urllib.parse import urlsplit, urlunsplit

import pytest
from _planned import append_op
from conftest import DATABASE_URL

import monorm
from monorm import Registry
from monorm.migrations import Migrations, Migrator

_url = urlsplit(DATABASE_URL)
PORTABLE_DB = _url.path.lstrip("/") + "_portable"
PORTABLE_URL = urlunsplit(_url._replace(path="/" + PORTABLE_DB))

SQLITE = '[database]\nprovider = "sqlite"\n'

# No author-written SQL and no `@db.*` type: every raw fragment of one dialect would fail on the other.
SOURCE = """
enum Status {
  draft
  published
  @@storage(text)
}

enum Level {
  low
  high
}

model Author {
  id         BigInt @id @default(autoincrement())
  name       String
  status     Status @default(draft)
  level      Level  @default(low)
  views      Int    @default(0)

  @@soft_delete.deleted_at
  @@timestamps.updated_at
  @@check(views >= 0, name: "pt_authors_views")
  @@map("pt_authors")
}

model Post {
  id    Int    @id @default(autoincrement())
  title String

  @@history.track
  @@map("pt_posts")
}

model Order {
  id      Int @id @default(autoincrement())
  shop_id Int
  total   Int

  @@scope.by(shop: shop_id)
  @@map("pt_orders")
}
"""

SEED = "INSERT INTO {{Author}} ({{Author.name}}) VALUES ('seed')"
UNSEED = "DELETE FROM {{Author}} WHERE {{Author.name}} = 'seed'"


def registry(source: str, dialect: str = "postgres") -> Registry:
    reg = Registry()
    monorm.loads(source, registry=reg, database={"provider": "sqlite" if dialect == "sqlite" else "postgresql"})
    return reg


async def connect(dialect: str, reg: Registry):
    if dialect == "sqlite":
        return await monorm.connect("sqlite://:memory:", max_connections=1, default=False, registry=reg)
    admin = await monorm.connect(DATABASE_URL, max_connections=1, default=False, registry=Registry())
    try:
        if not await admin._fetch_text(f"SELECT 1 FROM pg_database WHERE datname = '{PORTABLE_DB}'"):
            await admin.execute(f'CREATE DATABASE "{PORTABLE_DB}"')
    finally:
        await admin.close()
    db = await monorm.connect(PORTABLE_URL, max_connections=2, default=False, registry=reg)
    # the history objects (enum types, functions, the bookkeeping table) are per database: start empty
    await db.execute("DROP SCHEMA public CASCADE; CREATE SCHEMA public")
    return db


@pytest.mark.case("portable_migrations::one_history_applies_on_both_dialects")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_one_history_applies_on_both_dialects(tmp_path, dialect, monkeypatch):
    # the history is written once, from the PostgreSQL schema file; a schema file keeps native expressions native
    postgres = tmp_path / "postgres.prisma"
    postgres.write_text(SOURCE)
    history = tmp_path / "migrations"
    Migrations(history, postgres).make()
    data = Migrations(history, postgres).make("seed", empty=True)
    append_op(data, {"run_sql": {"portable": True, "sql": SEED, "reverse_sql": UNSEED}})
    assert not any('"dialect"' in p.read_text() for p in history.glob("*.json"))

    schema = tmp_path / "schema.prisma"
    schema.write_text(SOURCE)
    if dialect == "sqlite":
        (tmp_path / "monorm.toml").write_text(SQLITE)
        monkeypatch.chdir(tmp_path)
    db = await connect(dialect, registry(SOURCE, dialect))
    try:
        migs = Migrations(history, schema)
        migrator = Migrator(db, migs)
        assert [m.name for m in await migrator.upgrade()] == ["0001_initial", "0002_seed"]
        assert not await migrator.drift()
        assert migs.make() is None
        assert await db._fetch_text("SELECT name, status FROM pt_authors") == [("seed", "draft")]
        assert await db._fetch_text("SELECT count(*) FROM pt_orders") == [("0",)]
        assert [m.name for m in await migrator.downgrade(steps=1)] == ["0002_seed"]
        # the soft-delete extension turns the reverse DELETE into a soft delete
        assert await db._fetch_text("SELECT count(*) FROM pt_authors WHERE deleted_at IS NULL") == [("0",)]
    finally:
        await db.close()


@pytest.mark.case("portable_migrations::a_registry_from_loads_writes_the_same_history")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_registry_from_loads_writes_the_same_history(tmp_path, dialect):
    # the compiler and the extensions made all the SQL: no file may hold a dialect tag
    history = tmp_path / "migrations"
    Migrations(history, registry(SOURCE)).make()
    assert not any('"dialect"' in p.read_text() for p in history.glob("*.json"))
    from_file = tmp_path / "postgres.prisma"
    from_file.write_text(SOURCE)
    assert Migrations(tmp_path / "other", from_file).make() is not None
    # a registry from loads() names its one app "main"; a lone schema file has no app label
    def unlabelled(folder):
        return [p.read_text().replace('          "app": "main",\n', "").replace('"main.', '"') for p in sorted(folder.glob("*.json"))]

    assert unlabelled(history) == [p.read_text() for p in sorted((tmp_path / "other").glob("*.json"))]

    reg = registry(SOURCE, dialect)
    db = await connect(dialect, reg)
    try:
        migrator = Migrator(db, Migrations(history, reg))
        assert [m.name for m in await migrator.upgrade()] == ["0001_initial"]
        assert not await migrator.drift()
        await db.execute("INSERT INTO pt_authors (name, level) VALUES ('a', 'high')")
        assert await db._fetch_text("SELECT name, level FROM pt_authors") == [("a", "high")]
        if dialect == "sqlite":
            with pytest.raises(Exception, match="(?i)check"):
                await db.execute("INSERT INTO pt_authors (name, level) VALUES ('b', 'nope')")
    finally:
        await db.close()


def project_dir(tmp_path, name, provider):
    """A project folder with one app `main` on `provider`."""
    folder = tmp_path / name
    folder.mkdir()
    (folder / "monorm.toml").write_text(f'[database]\nprovider = "{provider}"\n[apps]\nmain = "schema.prisma"\n')
    (folder / "schema.prisma").write_text(SOURCE)
    return folder


@pytest.mark.case("portable_migrations::a_registry_from_a_project_folder_writes_a_portable_history")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_registry_from_a_project_folder_writes_a_portable_history(tmp_path, dialect):
    # load() of a folder keeps the logical stage as load() of a file does: the compiler and the extensions made all the SQL
    history = tmp_path / "migrations"
    source = Registry()
    monorm.load(project_dir(tmp_path, "pg", "postgresql"), registry=source)
    assert Migrations(history, source).make() is not None
    assert not any('"dialect"' in p.read_text() for p in history.glob("*.json"))

    reg = Registry()
    monorm.load(project_dir(tmp_path, "target", "sqlite" if dialect == "sqlite" else "postgresql"), registry=reg)
    db = await connect(dialect, reg)
    try:
        migrator = Migrator(db, Migrations(history, reg))
        assert [m.name for m in await migrator.upgrade()] == ["0001_initial"]
        assert not await migrator.drift()
        await db.execute("INSERT INTO pt_authors (name, level) VALUES ('a', 'high')")
        assert await db._fetch_text("SELECT name, level FROM pt_authors") == [("a", "high")]
    finally:
        await db.close()


@pytest.mark.case("portable_migrations::a_native_enum_gains_a_value_on_both_dialects")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_native_enum_gains_a_value_on_both_dialects(tmp_path, dialect):
    history = tmp_path / "migrations"
    Migrations(history, registry(SOURCE)).make()
    wider = SOURCE.replace("  low\n  high\n", "  low\n  mid\n  high\n")
    step = Migrations(history, registry(wider)).make("level")
    assert step is not None
    assert not any('"dialect"' in p.read_text() for p in history.glob("*.json"))

    reg = registry(wider, dialect)
    db = await connect(dialect, reg)
    try:
        migrator = Migrator(db, Migrations(history, reg))
        assert [m.name for m in await migrator.upgrade()] == ["0001_initial", "0002_level"]
        await db.execute("INSERT INTO pt_authors (name, level) VALUES ('a', 'mid')")
        assert not await migrator.drift()
        await db.execute("UPDATE pt_authors SET level = 'low'")
        assert [m.name for m in await migrator.downgrade(steps=1)] == ["0002_level"]
        with pytest.raises(Exception, match="(?i)check|enum|mid"):
            await db.execute("INSERT INTO pt_authors (name, level) VALUES ('b', 'mid')")
    finally:
        await db.close()


@pytest.mark.case("portable_migrations::author_written_sql_keeps_its_dialect")
def test_author_written_sql_keeps_its_dialect(tmp_path):
    # the trigger body is the author's SQL: only it carries a tag, the model around it stays logical
    source = SOURCE + """
model Touch {
  id Int @id @default(autoincrement())

  @@trigger(pt_touch, when: after, operation: insert, func: "SELECT 1")
  @@map("pt_touch")
}
"""
    history = tmp_path / "migrations"
    Migrations(history, registry(source)).make()
    text = (history / "0001_initial.json").read_text()
    assert text.count('"dialect"') == 1
    assert '"dialect": "postgres"' in text


# Two apps with two prefixes and a model that has none: a placeholder names the final table of each.
APPS = """
model Note {
  id   Int    @id @default(autoincrement())
  body String
}
"""
APPS_SEED = [
    ("INSERT INTO {{auth.Role}} ({{auth.Role.name}}) VALUES ('editor')", "DELETE FROM {{Role}} WHERE {{Role.name}} = 'editor'"),
    ("INSERT INTO {{admin.AdminSessionRevocation}} ({{AdminSessionRevocation.sid}}, {{AdminSessionRevocation.until}}) VALUES ('s', 1)", "DELETE FROM {{AdminSessionRevocation}}"),
    ("INSERT INTO {{Note}} ({{Note.body}}) VALUES ('n')", "DELETE FROM {{Note}}"),
]


@pytest.mark.case("portable_migrations::placeholders_name_the_table_of_each_app_prefix")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_placeholders_name_the_table_of_each_app_prefix(tmp_path, dialect, monkeypatch):
    schema = tmp_path / "schema.prisma"
    schema.write_text(APPS)
    provider = "sqlite" if dialect == "sqlite" else "postgresql"
    (tmp_path / "monorm.toml").write_text(
        f'[database]\nprovider = "{provider}"\n\n[apps]\nmain = "schema.prisma"\nauth = "app:monorm-auth"\nadmin = "app:monorm-admin"\n'
    )
    monkeypatch.chdir(tmp_path)
    history = tmp_path / "migrations"
    # a project with [apps] makes its migrations on the command line
    for args in (["makemigrations"], ["makemigrations", "main", "--empty", "--name", "seed"]):
        made = subprocess.run([sys.executable, "-m", "monorm", *args], capture_output=True, text=True, cwd=tmp_path)
        assert made.returncode == 0, made.stderr
    data = SimpleNamespace(path=history / "0002_seed.json")
    # a file that names a model of another app depends on a file of that app
    seed = json.loads(data.path.read_text())
    seed["dependencies"] = ["auth/0001_initial", "admin/0001_initial"]
    data.path.write_text(json.dumps(seed, indent=2) + "\n")
    for up, down in APPS_SEED:
        append_op(data, {"run_sql": {"portable": True, "sql": up, "reverse_sql": down}})
    # the file keeps the placeholders; the engine resolves them at apply time
    assert "{{auth.Role}}" in (history / "0002_seed.json").read_text()

    reg = Registry()
    monorm.load(tmp_path, registry=reg)
    db = await connect(dialect, reg)
    try:
        migrator = Migrator(db, Migrations(history, schema))
        assert [m.name for m in await migrator.upgrade()][-2:] == ["main/0001_initial", "main/0002_seed"]
        assert await db._fetch_text("SELECT name FROM auth_role") == [("editor",)]
        assert await db._fetch_text("SELECT sid FROM admin_adminsessionrevocation") == [("s",)]
        assert await db._fetch_text("SELECT body FROM note") == [("n",)]
        assert [m.name for m in await migrator.downgrade(steps=1)] == ["main/0002_seed"]
        assert await db._fetch_text("SELECT count(*) FROM auth_role") == [("0",)]
    finally:
        await db.close()


def unchecked_enum(members: str = "open done", flag: str = ", check: false", default: str = "open", varchar: int = 20, tail: str = "") -> str:
    """A schema whose enum stands above the expressions that name its members; `open` is stored as `open_v`."""
    lines = "".join('  open @map("open_v")\n' if m == "open" else f"  {m}\n" for m in members.split())
    return f"""
enum Phase {{
{lines}  @@storage(text{flag})
}}

model Job {{
  id     Int   @id
  phase  Phase @default({default}) @db.VarChar({varchar})
  own    Phase @default(open) @check(own != done)
{tail}
  @@check(phase != done | id > 0, name: "pt_jobs_done")
  @@index([id], where: phase == open, name: "pt_jobs_open")
  @@query.defaults(filter: id > 0 | phase == open)
  @@map("pt_jobs")
}}
"""


class History:
    """One history and one database; `on(source)` moves both to a new version of the schema."""

    def __init__(self, tmp_path, dialect):
        self.dir, self.dialect, self.db = tmp_path, dialect, None

    async def on(self, source, name=None):
        """Writes the migration to `source`, without applying it, and connects with its registry."""
        reg = Registry()
        models = monorm.loads(source, registry=reg, database={"provider": "sqlite" if self.dialect == "sqlite" else "postgresql"})
        first = self.db is None
        await self.close()
        if self.dialect == "sqlite":
            self.db = await monorm.connect(f"sqlite://{self.dir / 'pt.db'}", max_connections=1, default=False, registry=reg)
        elif first:
            self.db = await connect(self.dialect, reg)
        else:
            self.db = await monorm.connect(PORTABLE_URL, max_connections=2, default=False, registry=reg)
        if self.dialect == "sqlite":
            (self.dir / "monorm.toml").write_text(SQLITE)
        schema = self.dir / "schema.prisma"
        schema.write_text(source)
        migrations = Migrations(self.dir / "migrations", schema)
        self.job = models["Job"]
        self.jobs = self.job.objects.using(self.db)
        self.migrator = Migrator(self.db, migrations)
        self.warnings = migrations.plan().warnings
        return migrations.make(name)

    async def close(self):
        if self.db is not None:
            await self.db.close()

    async def enum_checks(self):
        sql = "SELECT sql FROM sqlite_master WHERE name = 'pt_jobs'" if self.dialect == "sqlite" else "SELECT string_agg(conname, ' ') FROM pg_constraint WHERE conrelid = 'pt_jobs'::regclass"
        return (await self.db._fetch_text(sql))[0][0].count("_enum_check")

    async def named_items(self):
        """How many of the named check and the named index of the schema are in the database."""
        names = "'pt_jobs_done', 'pt_jobs_open'"
        if self.dialect == "sqlite":
            sql = "SELECT (SELECT count(*) FROM sqlite_master WHERE name = 'pt_jobs_open') + (SELECT count(*) FROM sqlite_master WHERE name = 'pt_jobs' AND sql LIKE '%pt_jobs_done%')"
        else:
            sql = f"SELECT (SELECT count(*) FROM pg_constraint WHERE conname IN ({names})) + (SELECT count(*) FROM pg_indexes WHERE indexname IN ({names}))"
        return int((await self.db._fetch_text(sql))[0][0])


@pytest.fixture
async def history(tmp_path, dialect):
    h = History(tmp_path, dialect)
    yield h
    await h.close()


@pytest.mark.case("portable_migrations::a_member_of_an_enum_with_no_check_needs_no_migration")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_member_of_an_enum_with_no_check_needs_no_migration(history):
    assert await history.on(unchecked_enum("open done late"), "initial") is not None
    await history.migrator.upgrade()
    assert await history.enum_checks() == 0
    await history.jobs.insert_many([{"id": 1}, {"id": 2, "phase": "late"}])
    assert await history.db._fetch_text("SELECT phase FROM pt_jobs ORDER BY id") == [("open_v",), ("late",)]
    for members in ["open done late lost", "lost late done open", "open done"]:
        assert await history.on(unchecked_enum(members)) is None, members
        assert await history.migrator.upgrade() == []
        assert not await history.migrator.drift()
    # `late` left the enum: its row reads back as the plain value
    rows = await history.jobs.order_by(history.job.id)
    assert [(type(r.phase) is str, r.phase) for r in rows] == [(False, "open_v"), (True, "late")]


@pytest.mark.case("portable_migrations::a_member_of_an_int_enum_with_no_check_needs_no_migration")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_member_of_an_int_enum_with_no_check_needs_no_migration(history):
    def source(members):
        return f"enum Level {{\n{members}\n  @@storage(int, check: false)\n}}\nmodel Job {{\n  id Int @id\n  level Level @default(low)\n  @@map(\"pt_jobs\")\n}}\n"
    low, high, top = "  low @value(10)\n", "  high @value(20)\n", "  top @value(30)\n"
    assert await history.on(source(low + high), "initial") is not None
    await history.migrator.upgrade()
    assert await history.enum_checks() == 0
    await history.jobs.insert_many([{"id": 1}, {"id": 2, "level": 20}])
    for members in [low + high + top, top + high + low, low]:
        assert await history.on(source(members)) is None, members
        assert await history.migrator.upgrade() == []
        assert not await history.migrator.drift()
    # `high` left the enum: its row reads back as the plain value
    rows = await history.jobs.order_by(history.job.id)
    assert [(type(r.level) is int, r.level) for r in rows] == [(False, 10), (True, 20)]


@pytest.mark.case("portable_migrations::a_column_of_an_enum_with_no_check_still_migrates")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_column_of_an_enum_with_no_check_still_migrates(history):
    await history.on(unchecked_enum(), "initial")
    await history.migrator.upgrade()
    assert await history.on(unchecked_enum(default="done"), "default") is not None
    await history.migrator.upgrade()
    await history.db.execute("INSERT INTO pt_jobs (id) VALUES (1)")
    assert await history.db._fetch_text("SELECT phase, own FROM pt_jobs") == [("done", "open_v")]
    assert await history.on(unchecked_enum(default="done", varchar=30), "type") is not None
    await history.migrator.upgrade()
    assert not await history.migrator.drift()


@pytest.mark.case("portable_migrations::the_check_of_an_enum_goes_and_comes_back")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_the_check_of_an_enum_goes_and_comes_back(history):
    await history.on(unchecked_enum(flag=""), "initial")
    await history.migrator.upgrade()
    assert await history.enum_checks() == 2
    assert await history.on(unchecked_enum(), "off") is not None
    await history.migrator.upgrade()
    assert await history.enum_checks() == 0
    assert await history.named_items() == 2
    assert await history.on(unchecked_enum()) is None
    await history.db.execute("INSERT INTO pt_jobs (id, phase) VALUES (1, 'lost')")
    await history.on(unchecked_enum(flag=""), "on")
    assert any("fails if existing rows hold a value that is not a member" in w for w in history.warnings), history.warnings
    with pytest.raises(monorm.DatabaseError):
        await history.migrator.upgrade()
    assert await history.enum_checks() == 0
    await history.db.execute("UPDATE pt_jobs SET phase = 'done'")
    await history.migrator.upgrade()
    assert (await history.enum_checks(), await history.named_items()) == (2, 2)
    assert await history.on(unchecked_enum(flag="")) is None
    assert not await history.migrator.drift()


@pytest.mark.case("portable_migrations::a_list_of_an_enum_with_no_check_has_no_check")
@pytest.mark.parametrize("dialect", ["postgres"])
async def test_a_list_of_an_enum_with_no_check_has_no_check(history):
    await history.on(unchecked_enum(tail="  many Phase[] @default([open])"), "initial")
    await history.migrator.upgrade()
    assert await history.enum_checks() == 0
    await history.db.execute("INSERT INTO pt_jobs (id, many) VALUES (1, '{open_v,lost}')")
    assert (await history.jobs.first()).many == ["open_v", "lost"]
    assert await history.on(unchecked_enum("open done late", tail="  many Phase[] @default([open])")) is None
    assert not await history.migrator.drift()


FACTS = {
    "sqlite": [
        "SELECT 'column', m.name, c.name, c.type, c.\"notnull\", c.dflt_value, c.pk, c.hidden FROM sqlite_master m, pragma_table_xinfo(m.name) c WHERE m.type = 'table'",
        "SELECT 'key', m.name, f.\"from\", f.\"table\", f.\"to\", f.on_update, f.on_delete FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type = 'table'",
        "SELECT 'unique', m.name, i.\"unique\", i.partial, (SELECT group_concat(x.name) FROM pragma_index_info(i.name) x) FROM sqlite_master m, pragma_index_list(m.name) i WHERE m.type = 'table'",
        "SELECT 'index', tbl_name, name, sql FROM sqlite_master WHERE type = 'index' AND sql IS NOT NULL",
        "SELECT 'table', name, '', sql FROM sqlite_master WHERE type = 'table'",
    ],
    "postgres": [
        "SELECT 'column', table_name, column_name, data_type, is_nullable, column_default, generation_expression FROM information_schema.columns WHERE table_schema = 'public'",
        "SELECT 'index', tablename, indexname, indexdef FROM pg_indexes WHERE schemaname = 'public'",
        "SELECT 'constraint', conrelid::regclass::text, conname, pg_get_constraintdef(oid) FROM pg_constraint WHERE connamespace = 'public'::regnamespace AND contype <> 'n'",
    ],
}


class TwoApps:
    """Two or more apps, each with its own history, and one database, driven from the command line."""

    def __init__(self, path, dialect, apps="ab"):
        self.dir, self.dialect, self.apps = path, dialect, apps
        self.url = f"sqlite://{path / 'two.db'}" if dialect == "sqlite" else PORTABLE_URL
        provider = "sqlite" if dialect == "sqlite" else "postgresql"
        (path / "monorm.toml").write_text(f'[database]\nprovider = "{provider}"\n\n[apps]\n' + "".join(f'{a} = "{a}/{a}.prisma"\n' for a in apps))

    def run(self, *args):
        return subprocess.run([sys.executable, "-m", "monorm", "--url", self.url, *args], capture_output=True, text=True, cwd=self.dir)

    def ok(self, *args):
        done = self.run(*args)
        assert done.returncode == 0, f"{args}: {done.stdout}{done.stderr}"
        return done.stdout

    def files(self):
        return sorted(str(p.relative_to(self.dir)) for p in self.dir.glob("*/migrations/*.json"))

    def on(self, *sources, flags=()):
        """Moves the database to the schemas and gives the new files; the files hold the whole change."""
        self.sources = sources
        for app, source in zip(self.apps, sources, strict=True):
            (self.dir / app).mkdir(exist_ok=True)
            (self.dir / app / f"{app}.prisma").write_text(source)
        before = self.files()
        self.ok("makemigrations")
        self.ok("migrate", *flags)
        assert "No drift" in self.ok("drift")
        assert "No changes." in self.ok("makemigrations")
        return [f for f in self.files() if f not in before]

    async def sql(self, *statements):
        """The rows of all the statements."""
        db = await monorm.connect(self.url, max_connections=1, default=False, registry=registry("model X {\n  id Int @id\n}\n", self.dialect))
        try:
            return [row for statement in statements for row in await db._fetch_text(statement)]
        finally:
            await db.close()

    async def facts(self):
        """The columns, keys, indexes and checks of the database, without the order of the columns."""
        found = []
        for kind, table, *rest in await self.sql(*FACTS[self.dialect]):
            if kind == "table":
                rest = sorted(set(re.findall(r'CONSTRAINT "\w+"', rest[1]))) + sorted(re.findall(r"CHECK \(.*?\)(?=,|\)$|\s*$| CONSTRAINT)", rest[1], re.S))
            found.append((kind, table, *rest))
        return sorted(found, key=str)

    async def same_as_new(self):
        """The migrated database equals a new one of the same schemas. Empties the PostgreSQL database, so it is the last step."""
        migrated = await self.facts()
        path = self.dir / "new"
        path.mkdir()
        new = await apps_of(path, self.dialect, self.apps)
        new.on(*(source.replace(RENAMED, "") for source in self.sources))
        assert migrated == await new.facts()


async def apps_of(path, dialect, apps="ab"):
    if dialect != "sqlite":
        await (await connect(dialect, Registry())).close()
    return TwoApps(path, dialect, apps)


@pytest.fixture
async def two_apps(tmp_path, dialect):
    return await apps_of(tmp_path, dialect)


def phase(app: str, members: str = "open done", flag: str = "") -> str:
    return f"enum E{app} {{\n" + "".join(f"  {m}\n" for m in members.split()) + f"  @@storage(text{flag})\n}}\n"


def job(app: str, body: str = "") -> str:
    return f"model J{app} {{\n  id Int @id\n  qty Int\n{body}\n}}\n"


def new_model(name: str, body: str) -> str:
    return f"model {name} {{\n  id Int @id\n{body}\n}}\n"


OFF = ", check: false"
RENAMED = '  @@renamed_from("B1")\n'
DOUBLE = "  dbl Int @generated(qty * 2)\n  @@index([qty, dbl])"


@pytest.mark.case("portable_migrations::a_generated_field_and_its_index_follow_the_enum_flags_of_two_apps")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_generated_field_and_its_index_follow_the_enum_flags_of_two_apps(two_apps):
    two_apps.on(phase("a") + job("a"), phase("b") + job("b"))
    # no expression names a member, so no file waits for another
    assert len(two_apps.on(phase("a", flag=OFF) + job("a", DOUBLE), phase("b", flag=OFF) + job("b", DOUBLE))) == 2
    await two_apps.same_as_new()


@pytest.mark.case("portable_migrations::a_generated_field_and_its_index_follow_a_relation_to_the_other_app")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_generated_field_and_its_index_follow_a_relation_to_the_other_app(two_apps):
    two_apps.on(phase("a") + job("a"), phase("b") + job("b"))
    relation = "  nb_id Int?\n  nb Nb? @relation(fields: [nb_id], references: [id])"
    new = "model Nb {\n  id Int @id\n  qty Int\n  @@check(qty > 0)\n}\n"
    assert len(two_apps.on(phase("a", flag=OFF) + job("a", relation), phase("b") + job("b", DOUBLE) + new)) == 2
    await two_apps.same_as_new()


@pytest.mark.case("portable_migrations::the_items_of_a_field_move_with_it_to_a_second_file")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_the_items_of_a_field_move_with_it_to_a_second_file(two_apps):
    two_apps.on(job("a"), job("b"))
    # each app gets a field of a new enum of the other app, so one of the two fields goes to a second file
    items = '  @@index([qty, kind])\n  @@check(kind != done, name: "kind_{0}")\n  @@unique([kind, qty])'
    made = two_apps.on(phase("a") + job("a", "  kind Eb @default(open)\n" + items.format("a")), phase("b") + job("b", "  kind Ea @default(open)\n" + items.format("b")))
    assert len(made) == 3
    await two_apps.same_as_new()


@pytest.mark.case("portable_migrations::the_check_of_a_column_follows_the_enum_of_another_app")
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_the_check_of_a_column_follows_the_enum_of_another_app(two_apps):
    b = job("b", "  kind Ea @default(open)")
    insert = "INSERT INTO jb (id, qty, kind) VALUES ({}, 1, '{}')"

    async def takes(id, kind):
        try:
            await two_apps.sql(insert.format(id, kind))
            return True
        except monorm.IntegrityError:
            return False

    two_apps.on(phase("a"), b)
    assert not await takes(1, "late")
    two_apps.on(phase("a", "open done late"), b)
    assert (await takes(1, "late"), await takes(2, "lost")) == (True, False)
    two_apps.on(phase("a", "open done late", OFF), b)
    assert await takes(2, "lost")
    two_apps.on(phase("a", "open done late lost"), b)
    assert (await takes(3, "lost"), await takes(4, "gone")) == (True, False)
    await two_apps.same_as_new()


@pytest.mark.case("portable_migrations::a_changed_flag_of_an_enum_and_the_changes_of_other_apps_all_stay")
@pytest.mark.parametrize("together", [False, True], ids=["alone", "together"])
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_changed_flag_of_an_enum_and_the_changes_of_other_apps_all_stay(tmp_path, dialect, together):
    apps = await apps_of(tmp_path, dialect, "abc")
    kind = "  kind Ea @default(open)"
    apps.on(phase("a"), job("b", kind), job("c"))
    changed = (job("b", kind + "\n  other Ea?"), job("c", "  k Ea?"))
    if not together:
        apps.on(phase("a", flag=OFF), job("b", kind), job("c"))
    apps.on(phase("a", flag=OFF), *changed)
    # a later change of the same app does not bring the check back
    apps.on(phase("a", flag=OFF), changed[0] + new_model("Kb", "  n Int"), changed[1])
    await apps.sql("INSERT INTO jb (id, qty, kind, other) VALUES (1, 1, 'lost', 'lost')", "INSERT INTO jc (id, qty, k) VALUES (1, 1, 'lost')")
    await apps.same_as_new()


# app `b` before, app `b` after, the insert before, the select after
FREED = {
    "field": (job("b", "  old Int?"), job("b", '  neu Int? @map("old")\n{0}'), "INSERT INTO jb (id, qty, old) VALUES (1, 1, 7)", "SELECT old FROM jb"),
    "two fields": (job("b", "  old Int?\n  x Int?"), job("b", '  x2 Int? @map("old")\n{0}'), "INSERT INTO jb (id, qty, old, x) VALUES (1, 1, 7, 8)", "SELECT old FROM jb"),
    "model": (
        job("b") + new_model("Gone", '  n Int?\n  @@map("t")'),
        job("b", "{0}") + new_model("Fresh", '  n Int?\n  @@map("t")'),
        "INSERT INTO t (id, n) VALUES (1, 7)",
        "SELECT n FROM t",
    ),
}
NA = "  na_id Int?\n  na Na? @relation(fields: [na_id], references: [id])"


@pytest.mark.case("portable_migrations::a_name_that_passes_to_a_new_object_stays_in_one_file")
@pytest.mark.parametrize("cycle", ["enums", "relation"])
@pytest.mark.parametrize("freed", FREED)
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_a_name_that_passes_to_a_new_object_stays_in_one_file(two_apps, freed, cycle):
    before, after, insert, select = FREED[freed]
    two_apps.on(job("a"), before)
    await two_apps.sql(insert)
    # the field `x` goes
    flags = ["--allow-destructive"] if freed == "two fields" else []
    # each app needs a new object of the other app, so the change has three files
    if cycle == "enums":
        made = two_apps.on(phase("a") + job("a", "  kind Eb @default(open)"), phase("b") + after.replace("{0}", "  kind Ea @default(open)"), flags=flags)
    else:
        made = two_apps.on(job("a") + new_model("Na", "  kind Eb"), phase("b") + after.replace("{0}", NA), flags=flags)
    assert len(made) == 3
    assert await two_apps.sql(select) == [("7",)]
    await two_apps.same_as_new()


@pytest.mark.case("portable_migrations::a_changed_enum_and_a_changed_model_that_a_new_model_of_the_same_app_needs")
@pytest.mark.parametrize(("change", "dialect"), [("rename", "sqlite"), ("rename", "postgres"), ("unique field", "sqlite")])
async def test_a_changed_enum_and_a_changed_model_that_a_new_model_of_the_same_app_needs(two_apps, change):
    two_apps.on(phase("a", "open"), new_model("B1", "  k Ea"))
    await two_apps.sql("INSERT INTO b1 (id, k) VALUES (1, 'open')")
    a = phase("a", "open done") + new_model("A2", "  b_id Int\n  b B5 @relation(fields: [b_id], references: [id])")
    if change == "rename":
        two_apps.on(a, new_model("B9", "  k Ea\n" + RENAMED) + new_model("B5", "  b_id Int\n  b B9 @relation(fields: [b_id], references: [id])"))
    else:
        two_apps.on(a, new_model("B1", "  k Ea\n  code Int? @unique") + new_model("B5", "  code Int?\n  b B1? @relation(fields: [code], references: [code])"))
    assert await two_apps.sql(f"SELECT k FROM {'b9' if change == 'rename' else 'b1'}") == [("open",)]
    await two_apps.same_as_new()


@pytest.mark.case("portable_migrations::two_enums_and_two_models_of_two_apps_need_each_other")
@pytest.mark.parametrize("first", [True, False], ids=["first", "later"])
@pytest.mark.parametrize("dialect", ["sqlite", "postgres"])
async def test_two_enums_and_two_models_of_two_apps_need_each_other(two_apps, first):
    if not first:
        two_apps.on(phase("a", "open"), phase("b", "open"))
    # a model can point to itself too
    up = "  up_id Int?\n  up {0}? @relation(fields: [up_id], references: [id])"
    two_apps.on(phase("a") + new_model("P", "  e Eb\n  m_id Int?\n  m M? @relation(fields: [m_id], references: [id])\n" + up.format("P")), phase("b") + new_model("M", "  k Ea\n" + up.format("M")))
    await two_apps.same_as_new()
