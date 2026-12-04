"""Each example of docs/guides/apps.md, run through the command line the guide names."""

import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import textwrap
import uuid
from pathlib import Path

import pytest

PROJECT_TOML = """[database]
provider = "postgresql"
url_env = "SHOP_DATABASE_URL"
scope_prefix = "tenant"

[apps]
common = "apps/common/common.prisma"
orders = "apps/orders/orders.prisma"
auth = "app:monorm-auth"
"""
COMMON = "model Shop {\n  id Int @id\n  name String\n}\n"
ORDERS = """import "orders_lines.prisma"

model Order {
  id     Int  @id
  shop   Shop @relation(fields: [shopId], references: [id])
  shopId Int
  lines  OrderLine[]
}
"""
ORDER_LINES = "model OrderLine {\n  id Int @id\n  orderId Int\n  order Order @relation(fields: [orderId], references: [id])\n}\n"
SQLITE = '[database]\nprovider = "sqlite"\n\n'


def write(root: Path, files: dict[str, str]) -> None:
    for name, text in files.items():
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text)


def monorm(root: Path, *args: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, "-m", "monorm", *args], cwd=root, capture_output=True, text=True, timeout=120, env=env)


def python(root: Path, code: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, "-c", textwrap.dedent(code)], cwd=root, capture_output=True, text=True, timeout=120)


def build_error(root: Path, toml: str, files: dict[str, str]) -> str:
    write(root, {"monorm.toml": toml, **files})
    done = monorm(root, "compile")
    assert done.returncode != 0, done.stdout
    return done.stdout + done.stderr


def compiled(root: Path) -> dict[str, dict]:
    done = monorm(root, "compile", "-o", "ir.json")
    assert done.returncode == 0, done.stderr
    return {f"{m['app']}.{m['name']}": m for m in json.loads((root / "ir.json").read_text())["models"]}


def history(root: Path, folder: str) -> list[list[str]]:
    return [list(op) for path in sorted((root / folder).glob("*.json")) for op in (o for o in json.loads(path.read_text())["operations"])]


def test_the_project_of_the_guide_builds_and_the_part_file_joins_its_app(tmp_path: Path) -> None:
    write(tmp_path, {"monorm.toml": PROJECT_TOML, "apps/common/common.prisma": COMMON, "apps/orders/orders.prisma": ORDERS, "apps/orders/orders_lines.prisma": ORDER_LINES})
    models = compiled(tmp_path)
    assert {"common.Shop", "orders.Order", "orders.OrderLine", "auth.User"} <= set(models)
    assert [r["name"] for r in models["common.Shop"]["relations"]] == ["order_set"]
    assert models["auth.User"]["table"] == "auth_user" and models["orders.Order"]["table"] == "order"


def test_the_code_imports_each_model_from_the_module_of_its_app(tmp_path: Path) -> None:
    write(tmp_path, {"monorm.toml": PROJECT_TOML, "apps/common/common.prisma": COMMON, "apps/orders/orders.prisma": ORDERS, "apps/orders/orders_lines.prisma": ORDER_LINES})
    assert monorm(tmp_path, "generate").returncode == 0
    done = python(tmp_path, """
        from apps.orders.orders import Order
        from apps.common.common import Shop
        assert (Order._meta.label, Shop._meta.label) == ("orders.Order", "common.Shop")
        """)
    assert done.returncode == 0, done.stderr
    assert (tmp_path / "monorm_apps/auth.py").is_file()


def test_the_app_settings_block_sets_prefix_managed_and_migrations(tmp_path: Path) -> None:
    block = 'app settings {\n  prefix = "ord_"\n  managed = false\n  migrations = "../../db/sales"\n}\n'
    write(tmp_path, {"monorm.toml": SQLITE + '[apps]\norders = "apps/orders/orders.prisma"\n', "apps/orders/orders.prisma": block + "model Order {\n  id Int @id\n}\n"})
    assert compiled(tmp_path)["orders.Order"]["table"] == "ord_order"
    assert monorm(tmp_path, "makemigrations").returncode == 0
    assert (tmp_path / "db/sales").is_dir() and not (tmp_path / "apps/orders/migrations").exists()
    write(tmp_path, {"monorm.toml": SQLITE + '[apps]\norders = { path = "apps/orders/orders.prisma", prefix = "o_" }\n'})
    assert compiled(tmp_path)["orders.Order"]["table"] == "o_order"


def test_drift_unmanaged_warns_for_each_difference_and_strict_exits_one(tmp_path: Path) -> None:
    write(tmp_path, {"monorm.toml": SQLITE + '[apps]\nlegacy = { path = "legacy.prisma", managed = false }\n', "legacy.prisma": "model Account {\n  id Int @id\n  name String\n}\n"})
    url = f"sqlite://{tmp_path / 'legacy.db'}"
    import sqlite3

    with sqlite3.connect(tmp_path / "legacy.db") as db:
        db.execute("CREATE TABLE account (id INTEGER PRIMARY KEY)")
    loose = monorm(tmp_path, "--url", url, "drift", "--unmanaged")
    strict = monorm(tmp_path, "--url", url, "drift", "--unmanaged", "--strict")
    assert loose.returncode == 0 and "name" in loose.stdout + loose.stderr
    assert strict.returncode == 1


def test_two_apps_with_one_model_name_keep_the_name_and_get_two_identities(tmp_path: Path) -> None:
    write(tmp_path, {
        "monorm.toml": SQLITE + '[apps]\norders = "apps/orders/orders.prisma"\nsales = { path = "apps/sales/sales.prisma", prefix = "s_" }\n',
        "apps/orders/orders.prisma": "model Order {\n  id Int @id\n}\n",
        "apps/sales/sales.prisma": "model Order {\n  id Int @id\n}\n",
    })
    models = compiled(tmp_path)
    assert (models["orders.Order"]["name"], models["sales.Order"]["name"]) == ("Order", "Order")
    assert (models["orders.Order"]["table"], models["sales.Order"]["table"]) == ("order", "s_order")
    assert monorm(tmp_path, "generate").returncode == 0
    done = python(tmp_path, "from apps.orders.orders import Order\nfrom apps.sales.sales import Order as SaleOrder\nassert (Order._meta.label, SaleOrder._meta.label) == ('orders.Order', 'sales.Order')")
    assert done.returncode == 0, done.stderr


def test_a_third_app_that_writes_a_plain_name_two_apps_have_must_qualify_it(tmp_path: Path) -> None:
    toml = SQLITE + '[apps]\norders = "o.prisma"\nsales = { path = "s.prisma", prefix = "s_" }\nbilling = "b.prisma"\n'
    files = {"o.prisma": "model Order {\n  id Int @id\n}\n", "s.prisma": "model Order {\n  id Int @id\n}\n",
             "b.prisma": "model Invoice {\n  id Int @id\n  orderId Int\n  order Order @relation(fields: [orderId], references: [id])\n}\n"}
    error = build_error(tmp_path, toml, files)
    assert "Order is ambiguous: write orders.Order or sales.Order" in error
    write(tmp_path, {"b.prisma": files["b.prisma"].replace("order Order", "order orders.Order")})
    assert monorm(tmp_path, "compile").returncode == 0


def test_two_tables_of_one_name_fail_the_build_until_a_prefix_or_a_map_separates_them(tmp_path: Path) -> None:
    files = {"o.prisma": "model Order {\n  id Int @id\n}\n", "s.prisma": "model Order {\n  id Int @id\n}\n"}
    error = build_error(tmp_path, SQLITE + '[apps]\norders = "o.prisma"\nsales = "s.prisma"\n', files)
    assert "orders.Order and sales.Order both use the table `order`" in error
    write(tmp_path, {"s.prisma": 'model Order {\n  id Int @id\n  @@map("sale_order")\n}\n'})
    assert compiled(tmp_path)["sales.Order"]["table"] == "sale_order"


def test_an_installed_app_takes_its_label_as_the_key_and_as_the_table_prefix(tmp_path: Path) -> None:
    write(tmp_path, {"monorm.toml": SQLITE + '[apps]\nauth = "app:monorm-auth"\n'})
    assert compiled(tmp_path)["auth.Role"]["table"] == "auth_role"
    key = build_error(tmp_path, SQLITE + '[apps]\nidentity = "app:monorm-auth"\n', {})
    assert "must be `auth`, not `identity`" in key
    prefix = build_error(tmp_path, SQLITE + '[apps]\nauth = { path = "app:monorm-auth", prefix = "x_" }\n', {})
    assert "prefix" in prefix and "installed app" in prefix


def test_the_label_in_an_app_block_must_equal_the_key_of_the_app(tmp_path: Path) -> None:
    error = build_error(tmp_path, SQLITE + '[apps]\norders = "apps/orders/orders.prisma"\n', {"apps/orders/orders.prisma": 'app settings {\n  label = "sales"\n}\nmodel Order {\n  id Int @id\n}\n'})
    assert "has the label `sales`, which differs from the [apps] key `orders`" in error


def test_a_moved_app_builds_in_a_new_project_with_one_line_and_needs_the_apps_it_names(tmp_path: Path) -> None:
    write(tmp_path, {"old/monorm.toml": SQLITE + '[apps]\ncommon = "apps/common/common.prisma"\norders = "apps/orders/orders.prisma"\n',
                     "old/apps/common/common.prisma": COMMON, "old/apps/orders/orders.prisma": ORDERS.replace('import "orders_lines.prisma"\n\n', "").replace("  lines  OrderLine[]\n", "")})
    old = tmp_path / "old"
    assert monorm(old, "makemigrations").returncode == 0
    new = tmp_path / "new"
    write(new, {"monorm.toml": SQLITE + '[apps]\norders = "apps/orders/orders.prisma"\n'})
    (new / "apps").mkdir(exist_ok=True)
    (new / "apps/orders").mkdir()
    for path in (old / "apps/orders").rglob("*"):
        if path.is_file():
            target = new / path.relative_to(old)
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(path.read_bytes())
    stderr = monorm(new, "compile").stderr
    assert "unknown type Shop" in stderr and "is its app in [apps]?" in stderr
    write(new, {"monorm.toml": SQLITE + '[apps]\ncommon = "apps/common/common.prisma"\norders = "apps/orders/orders.prisma"\n', "apps/common/common.prisma": COMMON})
    assert monorm(new, "compile").returncode == 0
    assert (new / "apps/orders/migrations").is_dir()


def split(root: Path, orders: str, billing: str, extra: str) -> subprocess.CompletedProcess[str]:
    files = {"apps/orders/orders.prisma": "model Order {\n  id Int @id\n}\n\nmodel Invoice {\n  id Int @id\n  total Int\n}\n"}
    write(root, {"monorm.toml": SQLITE + f"[apps]\norders = {orders}\n", **files})
    assert monorm(root, "makemigrations").returncode == 0
    write(root, {"monorm.toml": SQLITE + f"[apps]\norders = {orders}\nbilling = {billing}\n", "apps/orders/orders.prisma": "model Order {\n  id Int @id\n}\n",
                 "apps/billing/billing.prisma": f"model Invoice {{\n  id Int @id\n  total Int\n{extra}}}\n"})
    return monorm(root, "makemigrations")


BILLING = '"apps/billing/billing.prisma"'
ORDERS_ENTRY = '"apps/orders/orders.prisma"'


def with_prefix(prefix: str) -> str:
    return '{ path = "%s", prefix = "%s" }' % (BILLING.strip('"'), prefix)


def test_the_split_without_prefixes_writes_one_move_and_no_sql(tmp_path: Path) -> None:
    assert split(tmp_path, ORDERS_ENTRY, BILLING, "").returncode == 0
    assert history(tmp_path, "apps/billing/migrations") == [["move_model"]]
    assert not list((tmp_path / "apps/orders/migrations").glob("0002*"))


def test_the_split_into_an_app_with_the_same_prefix_writes_one_move(tmp_path: Path) -> None:
    orders = '{ path = "apps/orders/orders.prisma", prefix = "ord_" }'
    assert split(tmp_path, orders, with_prefix("ord_"), "").returncode == 0
    assert history(tmp_path, "apps/billing/migrations") == [["move_model"]]


def test_the_split_out_of_a_prefixed_app_keeps_the_table_with_a_map_and_a_move_and_an_alter(tmp_path: Path) -> None:
    orders = '{ path = "apps/orders/orders.prisma", prefix = "ord_" }'
    assert split(tmp_path, orders, BILLING, '  @@map("ord_invoice")\n').returncode == 0
    assert history(tmp_path, "apps/billing/migrations") == [["move_model"], ["alter_model"]]


def test_the_split_into_an_app_with_another_prefix_creates_a_new_table_and_drops_the_old_one(tmp_path: Path) -> None:
    orders = '{ path = "apps/orders/orders.prisma", prefix = "ord_" }'
    done = split(tmp_path, orders, with_prefix("bill_"), "")
    assert "needs --allow-destructive" in done.stdout + done.stderr
    assert history(tmp_path, "apps/billing/migrations") == [["create_model"]]


def test_identities_rename_keeps_the_content_type_value_of_the_moved_model(tmp_path: Path) -> None:
    write(tmp_path, {"monorm.toml": SQLITE + '[apps]\norders = "apps/orders/orders.prisma"\nbilling = "apps/billing/billing.prisma"\n',
                     "apps/orders/orders.prisma": "model Invoice {\n  id Int @id\n}\n", "apps/billing/billing.prisma": "model Other {\n  id Int @id\n}\n"})
    assert monorm(tmp_path, "identities").returncode == 0
    before = json.loads((tmp_path / "monorm.identities.json").read_text())
    write(tmp_path, {"apps/orders/orders.prisma": "", "apps/billing/billing.prisma": "model Other {\n  id Int @id\n}\n\nmodel Invoice {\n  id Int @id\n}\n"})
    done = monorm(tmp_path, "identities", "--rename", "orders.Invoice=billing.Invoice")
    assert done.returncode == 0 and "billing.Invoice" in done.stdout
    after = json.loads((tmp_path / "monorm.identities.json").read_text())
    renamed = [e for e in after["entries"] if e["model"] == "billing.Invoice"]
    assert [e["id"] for e in renamed] == [e["id"] for e in before["entries"] if e["model"] == "orders.Invoice"]


def test_the_error_table_names_the_datasource_block_the_fix(tmp_path: Path) -> None:
    error = build_error(tmp_path, '[apps]\nmain = "schema.prisma"\n', {"schema.prisma": 'datasource db {\n  provider = "sqlite"\n}\nmodel A {\n  id Int @id\n}\n'})
    assert "datasource is not a schema block; put provider and the other keys under [database]" in error


CHANGELOG = Path(__file__).resolve().parents[3] / "CHANGELOG.md"
FIXTURES = Path(__file__).resolve().parent / "fixtures" / "upgrade_015"
PG_URL = os.environ.get("ORM_TEST_DATABASE_URL", "postgres://postgres:postgres@localhost/orm_test")
AUTH = ["role", "permission", "user", "rolepermission", "user_roles", "user_permissions"]
ADMIN = ["adminlogentry", "userpreference", "adminsessionrevocation"]
ORDERS_SCHEMA = """model Order {
  id    Int @id @default(autoincrement())
  total Int
}

model Ticket {
  id        Int  @id @default(autoincrement())
  author_id Int
  author    User @relation(fields: [author_id], references: [id])
}
"""
# Ids that are not 1, 2, ...; a 0.1.x database has them, and the new counters start at 1.
OLD_ROWS = """
INSERT INTO {role} (id, name) VALUES (3, 'editor'), (7, 'viewer');
INSERT INTO {permission} (id, label, codename, name) VALUES (5, 'orders', 'view_order', 'View order'), (9, 'orders', 'add_order', 'Add order');
INSERT INTO {user} (id, email, username, password) VALUES (4, 'ann@example.com', 'ann', 'hash-a'), (11, 'bob@example.com', 'bob', 'hash-b');
INSERT INTO {rolepermission} (id, role_id, permission_id) VALUES (2, 3, 5), (6, 7, 9);
INSERT INTO {user_roles} (id, user_id, role_id) VALUES (8, 4, 3), (12, 11, 7);
INSERT INTO {user_permissions} (id, user_id, permission_id) VALUES (13, 4, 9);
INSERT INTO {adminlogentry} (id, user_key, action, resource, record_key, record_label, changes) VALUES (21, '4', 'create', 'Order', '1', 'Order 1', NULL);
INSERT INTO {userpreference} (id, user_key, name, value) VALUES (15, '4', 'theme', '"dark"');
INSERT INTO {adminsessionrevocation} (id, sid, until) VALUES (17, 's-1', 100);
INSERT INTO ticket (id, author_id) VALUES (31, 11);
INSERT INTO "order" (id, total) VALUES (41, 5);
"""
# One row for each new table, with no id: the id comes from the counter of the new table.
NEW_ROWS = """
INSERT INTO auth_role (name) VALUES ('new');
INSERT INTO auth_permission (label, codename, name) VALUES ('orders', 'delete_order', 'Delete order');
INSERT INTO auth_user (username, email, password) VALUES ('cy', 'cy@example.com', 'hash-c');
INSERT INTO auth_rolepermission (role_id, permission_id) VALUES (7, 5);
INSERT INTO auth_user_roles (user_id, role_id) VALUES (4, 7);
INSERT INTO auth_user_permissions (user_id, permission_id) VALUES (11, 5);
INSERT INTO admin_adminlogentry (user_key, action, resource, record_key, record_label) VALUES ('4', 'update', 'Order', '1', 'Order 1');
INSERT INTO admin_userpreference (user_key, name, value) VALUES ('4', 'lang', '"en"');
INSERT INTO admin_adminsessionrevocation (sid, until) VALUES ('s-2', 200);
INSERT INTO ticket (author_id) VALUES (4);
"""
COPIED = {"auth_role": 7, "auth_permission": 9, "auth_user": 11, "auth_rolepermission": 6, "auth_user_roles": 12, "auth_user_permissions": 13,
          "admin_adminlogentry": 21, "admin_userpreference": 15, "admin_adminsessionrevocation": 17, "ticket": 31}


def guide_fences(provider: str, layout: str) -> list[tuple[str, str]]:
    """The `sql` and `sh` blocks of the upgrade guide in the CHANGELOG, in order, for one database and one layout."""
    text = CHANGELOG.read_text().split("### Upgrade guide: 0.1.x to apps", 1)[1].split("\n## ", 1)[0]
    fences = []
    for kind, info, block in re.findall(r"^[ ]*```(sql|sh)([^\n]*)\n(.*?)^[ ]*```", text, re.S | re.M):
        tags = info.split()
        assert set(tags) <= {"postgresql", "sqlite", "unprefixed"}, info
        if ({"postgresql", "sqlite"} & set(tags)) not in (set(), {provider}) or ("unprefixed" in tags and layout != "unprefixed"):
            continue
        fences.append((kind, textwrap.dedent(block)))
    return fences


class Upgrade:
    """A project with the database of the 0.1.5 release: its DDL and the one `0001_initial` record, then rows."""

    def __init__(self, root: Path, provider: str, layout: str) -> None:
        self.root, self.provider, self.layout = root, provider, layout
        self.created: list[str] = []
        if provider == "sqlite":
            self.live, self.scratch = str(root / "live.db"), str(root / "scratch.db")
            self.live_url, self.scratch_url = f"sqlite://{self.live}", f"sqlite://{self.scratch}"
        else:
            self.live, self.scratch = (self.database() for _ in range(2))
            self.live_url, self.scratch_url = self.live, self.scratch
        self.env = {**os.environ, "MONORM_DATABASE_URL": self.live_url, "LIVE": self.live, "SCRATCH": self.scratch}
        self.bin = root / "bin"
        write(root, {"bin/monorm": f'#!/bin/sh\nexec "{sys.executable}" -m monorm "$@"\n'})
        (self.bin / "monorm").chmod(0o755)
        self.env["PATH"] = f"{self.bin}{os.pathsep}{os.environ['PATH']}"

    def database(self) -> str:
        name = f"monorm_upgrade_{uuid.uuid4().hex[:8]}"
        subprocess.run(["psql", PG_URL, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-c", f'CREATE DATABASE "{name}"'], check=True)
        self.created.append(name)
        return PG_URL.rsplit("/", 1)[0] + "/" + name

    def drop(self) -> None:
        for name in self.created:
            subprocess.run(["psql", PG_URL, "-X", "-q", "-c", f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)'], check=True)

    def run(self, sql: str, url: str | None = None) -> subprocess.CompletedProcess[str]:
        target = url or self.live
        if self.provider == "sqlite":
            with sqlite3.connect(target.removeprefix("sqlite://")) as db:
                db.executescript("PRAGMA foreign_keys = ON;\n" + sql)
            return subprocess.CompletedProcess([], 0, "", "")
        done = subprocess.run(["psql", target, "-X", "-q", "-1", "-v", "ON_ERROR_STOP=1", "-f", "-"], input=sql, capture_output=True, text=True)
        assert done.returncode == 0, done.stderr
        return done

    def rows(self, query: str, url: str | None = None) -> list[tuple[str, ...]]:
        target = url or self.live
        if self.provider == "sqlite":
            with sqlite3.connect(target.removeprefix("sqlite://")) as db:
                return [tuple(str(v) for v in row) for row in db.execute(query)]
        done = subprocess.run(["psql", target, "-X", "-At", "-F", "|", "-v", "ON_ERROR_STOP=1", "-c", query], capture_output=True, text=True)
        assert done.returncode == 0, done.stderr
        return [tuple(line.split("|")) for line in done.stdout.splitlines()]

    def cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return monorm(self.root, *args, env=self.env)

    def load_old_database(self) -> None:
        fixture = FIXTURES / f"{self.layout}-{self.provider}"
        if self.provider == "sqlite":
            self.run(fixture.with_suffix(".sql").read_text())
        else:
            done = subprocess.run(["psql", self.live, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", str(fixture.with_suffix(".sql"))], capture_output=True, text=True)
            assert done.returncode == 0, done.stderr
        auth, admin = ("auth_", "admin_") if self.layout == "prefixed" else ("", "")
        names = {t: (auth if t in AUTH else admin) + t for t in AUTH + ADMIN}
        names["user"] = names["user"] if self.layout == "prefixed" else '"user"'
        self.run(OLD_ROWS.format(**names))
        if self.provider == "postgresql":
            counters = [(n, "id") for n in names.values()] + [("ticket", "id"), ('"order"', "id")]
            self.run("".join(f"SELECT setval(pg_get_serial_sequence('{n}', '{c}'), (SELECT MAX({c}) FROM {n}));\n" for n, c in counters))

    def write_project(self) -> None:
        write(self.root, {"orders.prisma": ORDERS_SCHEMA, "db/migrations/0001_initial.json": (FIXTURES / f"{self.layout}-{self.provider}.migration.json").read_text(),
                          "monorm.toml": f'[database]\nprovider = "{self.provider}"\n\n[apps]\norders = {{ path = "orders.prisma", migrations = "db/migrations" }}\nauth = "app:monorm-auth"\nadmin = "app:monorm-admin"\n'})

    def run_fence(self, kind: str, block: str) -> None:
        if kind == "sql":
            self.run(block)
            return
        done = subprocess.run(["sh", "-e", "-c", block], cwd=self.root, env=self.env, capture_output=True, text=True, timeout=300)
        assert done.returncode == 0, done.stderr

    def guide(self, skip: str | None = None) -> None:
        """Run the fences as the guide writes them. After the `makemigrations` fence, `migrate` must still refuse the old record."""
        for kind, block in guide_fences(self.provider, self.layout):
            if skip and skip in block:
                continue
            self.run_fence(kind, block)
            if "monorm makemigrations" in block and kind == "sh" and "mv db/migrations" in block:
                done = self.cli("migrate")
                assert done.returncode != 0 and "missing from the directory" in done.stderr, done.stdout + done.stderr


@pytest.fixture(params=[(p, layout) for p in ("sqlite", "postgresql") for layout in ("prefixed", "unprefixed")], ids=lambda c: f"{c[0]}-{c[1]}")
def upgrade(request: pytest.FixtureRequest, tmp_path: Path):
    if shutil.which("sqlite3") is None or shutil.which("psql") is None:
        pytest.skip("the guide blocks need the sqlite3 and psql programs")
    project = Upgrade(tmp_path, *request.param)
    project.load_old_database()
    project.write_project()
    yield project
    project.drop()


def test_the_upgrade_guide_keeps_the_rows_and_the_new_rows_take_new_ids(upgrade: Upgrade) -> None:
    done = upgrade.cli("migrate")
    assert done.returncode != 0 and "version 1 is not supported" in done.stderr
    upgrade.guide()
    assert upgrade.rows("SELECT id, username, email FROM auth_user ORDER BY id") == [("4", "ann", "ann@example.com"), ("11", "bob", "bob@example.com")]
    assert upgrade.rows("SELECT id, name FROM auth_role ORDER BY id") == [("3", "editor"), ("7", "viewer")]
    assert upgrade.rows("SELECT id, role_id, permission_id FROM auth_rolepermission ORDER BY id") == [("2", "3", "5"), ("6", "7", "9")]
    assert upgrade.rows("SELECT id, user_id, role_id FROM auth_user_roles ORDER BY id") == [("8", "4", "3"), ("12", "11", "7")]
    assert upgrade.rows("SELECT id, resource FROM admin_adminlogentry") == [("21", "orders.Order")]
    assert upgrade.rows("SELECT id, sid, until FROM admin_adminsessionrevocation") == [("17", "s-1", "100")]
    assert upgrade.rows('SELECT id, author_id FROM ticket') == [("31", "11")]
    tables = upgrade.rows("SELECT name FROM sqlite_master WHERE type = 'table'" if upgrade.provider == "sqlite" else "SELECT tablename FROM pg_tables WHERE schemaname = 'public'")
    assert {"role", "user", "permission", "rolepermission", "user_roles", "user_permissions", "adminlogentry", "userpreference", "adminsessionrevocation"}.isdisjoint(name for (name,) in tables)
    records = "SELECT name, checksum, ops_done, ops_total FROM monorm_migrations ORDER BY name"
    assert [r[0] for r in upgrade.rows(records)] == ["admin/0001_initial", "auth/0001_initial", "orders/0001_initial", "project/0001_initial"]
    assert upgrade.rows(records) == upgrade.rows(records, upgrade.scratch_url if upgrade.provider == "sqlite" else upgrade.scratch)
    done = upgrade.cli("migrate")
    assert done.returncode == 0 and "Nothing to apply" in done.stdout, done.stdout + done.stderr
    assert upgrade.cli("makemigrations", "--check").returncode == 0
    drift = upgrade.cli("drift")
    assert drift.returncode == 0 and "No drift" in drift.stdout, drift.stdout + drift.stderr
    upgrade.run(NEW_ROWS)
    for table, copied in COPIED.items():
        assert int(upgrade.rows(f"SELECT MAX(id) FROM {table}")[0][0]) > copied, table
    if upgrade.provider == "sqlite":
        target = upgrade.rows("SELECT \"table\" FROM pragma_foreign_key_list('ticket')")
    else:
        target = upgrade.rows("SELECT confrelid::regclass::text FROM pg_constraint WHERE conname = 'ticket_author_id_fkey'")
    assert target == [("auth_user",)]


def test_without_the_setval_step_postgresql_fails_when_the_counter_reaches_a_copied_id(tmp_path: Path) -> None:
    if subprocess.run(["psql", PG_URL, "-X", "-c", "SELECT 1"], capture_output=True).returncode != 0:
        pytest.skip("no PostgreSQL")
    project = Upgrade(tmp_path, "postgresql", "unprefixed")
    try:
        project.load_old_database()
        project.write_project()
        project.guide(skip="setval")
        done = subprocess.run(["psql", project.live, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-c", "INSERT INTO auth_role (name) SELECT 'new' || n FROM generate_series(1, 3) AS n"], capture_output=True, text=True)
        assert done.returncode != 0 and "duplicate key value violates unique constraint" in done.stderr
    finally:
        project.drop()
