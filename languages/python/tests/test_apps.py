"""The Python seam of apps: one generated module per app, a registry keyed by `label.Model`, and the project hash."""

import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

TOML = '[database]\nprovider = "sqlite"\n\n[apps]\ncommon = "common/common.prisma"\norders = "orders/orders.prisma"\nsales = { path = "sales/sales.prisma", prefix = "s_" }\n'
FILES = {
    "common/common.prisma": 'model Shop {\n  id Int @id\n  name String\n}\n',
    "orders/orders.prisma": 'model Order {\n  id Int @id\n  shopId Int\n  shop Shop @relation(fields: [shopId], references: [id])\n  @@query.filter("shop", shopId > 0)\n}\n',
    "sales/sales.prisma": 'model Customer {\n  id Int @id\n  name String\n  @@history.track\n}\n'
    "model Order {\n  id Int @id\n  customerId Int\n  customer Customer @relation(fields: [customerId], references: [id])\n}\n",
}
def run(cwd: Path, code: str, *args: str, module: str = "") -> subprocess.CompletedProcess[str]:
    command = [sys.executable, *(["-m", module, *args] if module else ["-c", textwrap.dedent(code)])]
    return subprocess.run(command, cwd=cwd, capture_output=True, text=True, timeout=120)


@pytest.fixture(scope="module")
def project(tmp_path_factory: pytest.TempPathFactory) -> Path:
    root = tmp_path_factory.mktemp("apps")
    (root / "monorm.toml").write_text(TOML)
    for path, text in FILES.items():
        (root / path).parent.mkdir(exist_ok=True)
        (root / path).write_text(text)
    done = run(root, "", "generate", module="monorm")
    assert done.returncode == 0, done.stderr
    return root


def test_each_app_gets_a_module_beside_its_entry_file(project: Path) -> None:
    for app, name in [("common", "common"), ("orders", "orders"), ("sales", "sales")]:
        assert (project / app / f"{name}.py").is_file() and (project / app / f"{name}.pyi").is_file()


def test_two_apps_with_one_model_name_work_together(project: Path) -> None:
    done = run(
        project,
        f"""
        import asyncio, sys
        sys.path[:0] = ["common", "orders", "sales"]
        import orders, sales
        from common import Shop
        async def main():
            import monorm
            db = await monorm.connect("sqlite:///" + __import__("os").path.abspath("t.db"))
            await db.create_tables()
            assert (orders.Order._meta.label, sales.Order._meta.label) == ("orders.Order", "sales.Order")
            assert sales.Order._meta.table == "s_order"
            await Shop.objects.insert(id=1, name="s")
            await orders.Order.objects.insert(id=1, shopId=1)
            await sales.Customer.objects.insert(id=1, name="c")
            await sales.Order.objects.insert(id=5, customerId=1)
            assert [o.shopId for o in await orders.Order.objects.filter(orders.Order.shop.name == "s")] == [1]
            assert [o.id for o in await sales.Order.objects.filter(sales.Order.customer.name == "c")] == [5]
            assert monorm.registry.get("sales.Order") is sales.Order
        asyncio.run(main())
        """,
    )
    assert done.returncode == 0, done.stderr


def test_importing_one_app_module_leaves_the_others_out(project: Path) -> None:
    done = run(project, 'import sys; sys.path[:0] = ["common", "orders", "sales"]\nimport orders\nassert "sales" not in sys.modules and "common" not in sys.modules')
    assert done.returncode == 0, done.stderr


def test_the_import_order_does_not_matter(project: Path) -> None:
    for order in ("sales, orders, common", "common, sales, orders", "orders, common, sales"):
        done = run(project, f'import sys; sys.path[:0] = ["common", "orders", "sales"]\nimport {order}\nimport monorm\nassert monorm.registry.get("orders.Order").shop is not None')
        assert done.returncode == 0, (order, done.stderr)


def test_a_miss_imports_the_module_of_the_model(project: Path) -> None:
    done = run(project, 'import sys; sys.path[:0] = ["common", "orders", "sales"]\nimport orders\nimport monorm\nassert monorm.registry.get("common.Shop").__name__ == "Shop"')
    assert done.returncode == 0, done.stderr


def test_an_unknown_model_names_the_app_and_says_run_generate(project: Path) -> None:
    done = run(project, 'import sys; sys.path[:0] = ["common", "orders", "sales"]\nimport orders\nimport monorm\nmonorm.registry.get("orders.Nope")')
    assert "Nope" in done.stderr and "orders" in done.stderr and "generate" in done.stderr


def test_modules_of_different_generations_are_refused(project: Path, tmp_path: Path) -> None:
    (tmp_path / "monorm.toml").write_text(TOML)
    for path, text in FILES.items():
        (tmp_path / path).parent.mkdir(exist_ok=True)
        (tmp_path / path).write_text(text)
    (tmp_path / "common/common.prisma").write_text(FILES["common/common.prisma"] + "model Extra {\n  id Int @id\n}\n")
    assert run(tmp_path, "", "generate", module="monorm").returncode == 0
    old = (project / "orders" / "orders.py").read_text()
    (tmp_path / "orders" / "orders.py").write_text(old)
    done = run(tmp_path, 'import sys; sys.path[:0] = ["common", "orders", "sales"]\nimport sales, orders')
    assert done.returncode != 0 and "generate" in done.stderr and "orders" in done.stderr and "sales" in done.stderr


def test_scope_needs_a_loaded_app_module() -> None:
    done = run(Path("."), "import monorm\nmonorm.scope(shop='a')")
    assert "scope() needs a loaded app module" in done.stderr


def test_the_registry_is_whole_after_connect(project: Path) -> None:
    done = run(
        project,
        f"""
        import asyncio, sys, os
        sys.path[:0] = ["common", "orders", "sales"]
        import orders
        async def main():
            import monorm
            db = await monorm.connect("sqlite:///" + os.path.abspath("t2.db"))
            assert "sales.Order" in sys.modules["sales"].__dict__ or "sales" in sys.modules
            assert monorm.registry.get("sales.Customer") is not None
        asyncio.run(main())
        """,
    )
    assert done.returncode == 0, done.stderr


def test_a_path_part_that_is_not_an_identifier_is_an_error(tmp_path: Path) -> None:
    (tmp_path / "my-pkg").mkdir()
    (tmp_path / "my-pkg" / "__init__.py").write_text("")
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n[apps]\nshop = "my-pkg/shop.prisma"\n')
    (tmp_path / "my-pkg" / "shop.prisma").write_text("model Shop {\n  id Int @id\n}\n")
    done = run(tmp_path, "", "generate", module="monorm")
    assert done.returncode != 0 and "my-pkg" in done.stdout + done.stderr


def test_the_admin_reads_the_installed_app_that_no_module_imported(tmp_path: Path) -> None:
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n\n[apps]\nmain = "main.prisma"\nadmin = "app:monorm-admin"\n')
    (tmp_path / "main.prisma").write_text("model Shop {\n  id Int @id\n  name String\n}\n")
    assert run(tmp_path, "", "generate", module="monorm").returncode == 0
    done = run(
        tmp_path,
        """
        import monorm
        from monorm.admin import Admin
        import main
        admin = Admin()
        admin.register(main.Shop)
        assert "admin.AdminLogEntry" not in monorm.registry._models
        admin._site(monorm.registry)
        assert "admin.AdminLogEntry" in monorm.registry._models
        """,
    )
    assert done.returncode == 0, done.stderr


def test_dash_o_names_the_module_of_the_one_app_that_has_models(tmp_path: Path) -> None:
    # The entry file name `schema-py` is no module name: the app has no models, so it needs none.
    (tmp_path / "schema-py.prisma").write_text("")
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema-py.prisma"\nauth = "app:monorm-auth"\n')
    done = run(tmp_path, "", "generate", "python", "-o", "models.py", module="monorm")
    assert done.returncode == 0, done.stderr
    assert "class User" in (tmp_path / "models.pyi").read_text()
    assert not (tmp_path / "monorm_apps" / "auth.py").exists()
