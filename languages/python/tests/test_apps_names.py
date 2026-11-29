"""Names across apps: an enum or a model that two apps declare with one name stays separate in modules, in the registry and in `@@query_set`."""

import subprocess
import sys
import textwrap
from pathlib import Path

import pytest

TOML = '[database]\nprovider = "sqlite"\n\n[apps]\nshop = "shop/shop.prisma"\ncrm = { path = "crm/crm.prisma", prefix = "crm_" }\n'
FILES = {
    "pyproject.toml": '[project]\nname = "names"\nversion = "0"\n',
    "shop/shop.prisma": 'enum Status {\n  OPEN\n  CLOSED\n}\nmodel Order {\n  id Int @id\n  status Status\n  @@query_set("OrderQueries")\n}\n',
    "crm/crm.prisma": 'enum Status {\n  NEW\n  OLD\n  @@map("crm_status")\n}\nmodel Order {\n  id Int @id\n  status Status\n  @@query_set("OrderQueries")\n}\n',
    "shop/queries.py": "class OrderQueries:\n    pass\n",
    "crm/queries.py": "class OrderQueries:\n    pass\n",
}


def run(cwd: Path, code: str, *args: str, module: str = "") -> subprocess.CompletedProcess[str]:
    command = [sys.executable, *(["-m", module, *args] if module else ["-c", textwrap.dedent(code)])]
    return subprocess.run(command, cwd=cwd, capture_output=True, text=True, timeout=120)


@pytest.fixture(scope="module")
def project(tmp_path_factory: pytest.TempPathFactory) -> Path:
    root = tmp_path_factory.mktemp("apps-names")
    (root / "monorm.toml").write_text(TOML)
    for path, text in FILES.items():
        (root / path).parent.mkdir(exist_ok=True)
        (root / path).write_text(text)
    done = run(root, "", "generate", module="monorm")
    assert done.returncode == 0, done.stderr
    return root


def test_each_app_module_exports_its_own_enum(project: Path) -> None:
    done = run(
        project,
        """
        import sys
        sys.path[:0] = ["shop", "crm"]
        import shop, crm
        assert shop.Status is not crm.Status
        assert [m.name for m in shop.Status] == ["OPEN", "CLOSED"], list(shop.Status)
        assert [m.name for m in crm.Status] == ["NEW", "OLD"], list(crm.Status)
        assert shop.__all__.count("Status") == 1 and crm.__all__.count("Status") == 1
        assert shop.Order.status is not None and crm.Order.status is not None
        """,
    )
    assert done.returncode == 0, done.stderr


def test_define_over_several_apps_keeps_both_enums(project: Path) -> None:
    done = run(
        project,
        """
        import monorm
        models = monorm.load("monorm.toml")
        assert {"shop.Status", "crm.Status", "shop.Order", "crm.Order"} <= set(models), sorted(models)
        assert models["shop.Status"] is not models["crm.Status"]
        assert [m.name for m in models["crm.Status"]] == ["NEW", "OLD"]
        """,
    )
    assert done.returncode == 0, done.stderr


def test_a_query_set_is_found_by_the_model_of_its_own_app(project: Path) -> None:
    for app in ("shop", "crm"):
        text = (project / app / f"{app}.py").read_text()
        assert f'"{app}.queries:OrderQueries"' in text, app
        other = "crm" if app == "shop" else "shop"
        assert f"{other}.queries" not in text, app


def test_a_key_is_an_identity_and_a_plain_name_works_where_it_is_unique(project: Path) -> None:
    done = run(
        project,
        """
        import monorm
        models = monorm.load("monorm.toml")
        assert models["shop.Order"] is not models["crm.Order"]
        try:
            models["Order"]
        except KeyError:
            pass
        else:
            raise AssertionError("two apps declare Order")
        assert "Order" not in models
        """,
    )
    assert done.returncode == 0, done.stderr


def test_a_one_app_project_keys_by_identity_and_by_the_plain_name(tmp_path: Path) -> None:
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema.prisma"\n')
    (tmp_path / "schema.prisma").write_text("model User {\n  id Int @id\n}\n")
    done = run(tmp_path, 'import monorm\nm = monorm.load("monorm.toml")\nassert m["main.User"] is m["User"] and list(m) == ["main.User"], list(m)')
    assert done.returncode == 0, done.stderr


def test_model_methods_are_keyed_by_identity(tmp_path: Path) -> None:
    (tmp_path / "monorm.toml").write_text(TOML)
    for path, text in FILES.items():
        (tmp_path / path).parent.mkdir(exist_ok=True)
        (tmp_path / path).write_text(text)
    done = run(
        tmp_path,
        """
        import monorm
        class Hi:
            def hi(self): return "crm"
        models = monorm.load("monorm.toml", model_methods={"crm.Order": Hi})
        assert hasattr(models["crm.Order"], "hi") and not hasattr(models["shop.Order"], "hi")
        """,
    )
    assert done.returncode == 0, done.stderr


def test_an_ambiguous_plain_name_in_model_methods_is_an_error(tmp_path: Path) -> None:
    (tmp_path / "monorm.toml").write_text(TOML)
    for path, text in FILES.items():
        (tmp_path / path).parent.mkdir(exist_ok=True)
        (tmp_path / path).write_text(text)
    done = run(tmp_path, 'import monorm\nclass Hi: pass\nmonorm.load("monorm.toml", model_methods={"Order": Hi})')
    assert done.returncode != 0 and "Order" in done.stderr and "crm.Order" in done.stderr


def test_generate_of_a_schema_without_apps_writes_the_module_of_the_file_name(tmp_path: Path) -> None:
    (tmp_path / "monorm.toml").write_text('[database]\nprovider = "sqlite"\n')
    (tmp_path / "schema.prisma").write_text("model User {\n  id Int @id\n}\n")
    done = run(tmp_path, "", "generate", module="monorm")
    assert done.returncode == 0, done.stderr
    assert (tmp_path / "schema.py").is_file() and not (tmp_path / "models.py").exists()
