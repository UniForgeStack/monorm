"""Each example of docs/guides/apps.md, run through the command line the guide names."""

import json
import subprocess
import sys
import textwrap
from pathlib import Path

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
