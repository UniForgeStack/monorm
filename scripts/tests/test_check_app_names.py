"""Run scripts/check-app-names.py on a fake tree and read its exit code and output."""

from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "check-app-names.py"
REPO = SCRIPT.parents[1]


def run(root: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, str(SCRIPT), str(root)], capture_output=True, text=True)


class CheckAppNamesTest(unittest.TestCase):
    def tree(self, files: dict[str, str]) -> Path:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: shutil.rmtree(root, ignore_errors=True))
        base = {
            "extensions/x/monorm-extension.toml": 'id = "acme.x"\nlibrary = "acme_x"\n[[attributes]]\nname = "x.tag"\n',
            "apps/auth/schema.prisma": 'app settings {\n  label = "auth"\n}\nmodel User {\n  id Int @id\n}\n',
            "apps/admin/schema.prisma": 'app settings {\n  label = "admin"\n}\nmodel AdminLogEntry {\n  id Int @id\n}\n',
            "crates/core/src/lib.rs": "fn main() {}\n",
            "crates/admin/src/lib.rs": "fn main() {}\n",
            "crates/syntax/Cargo.toml": '[package]\nname = "schema-syntax"\n',
            "crates/vali/Cargo.toml": '[dependencies]\nschema-syntax = { path = "../syntax" }\n',
            "packages/vali/python/native/Cargo.toml": '[dependencies]\nvali = { path = "../../../../crates/vali" }\n',
        }
        for name, text in {**base, **files}.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        return root

    def test_a_clean_tree_passes(self):
        result = run(self.tree({}))
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertIn("apps: admin, auth", result.stdout)

    def test_the_real_tree_passes(self):
        result = run(REPO)
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_core_naming_an_app_model_fails(self):
        result = run(self.tree({"crates/core/src/lib.rs": 'let m = "auth.User";\n'}))
        self.assertEqual(result.returncode, 1)
        self.assertIn("crates/core/src/lib.rs:1:", result.stdout)

    def test_core_naming_an_app_package_fails(self):
        for text in ("import monorm_auth\n", "import monorm_auth.hash\n", "# see monorm-auth\n"):
            result = run(self.tree({"languages/python/monorm/db.py": text}))
            self.assertEqual(result.returncode, 1, text)

    def test_core_naming_a_host_function_string_fails(self):
        result = run(self.tree({"languages/js/src/db.ts": 'const f = "auth.verify";\n'}))
        self.assertEqual(result.returncode, 1)

    def test_a_bare_auth_word_and_a_route_pass(self):
        text = 'let route = "auth/start"; // PostgreSQL auth: trust\nlet auth = auth.clone();\n'
        self.assertEqual(run(self.tree({"crates/core/src/lib.rs": text})).returncode, 0)

    def test_core_naming_the_admin_fails(self):
        for text in ("use monorm_admin::x;\n", "admin::register(m);\n", '#[cfg(feature = "admin")]\n', "AdminFieldView\n", "from ._admin_write import x\n", 'import "./admin.js";\n'):
            result = run(self.tree({"crates/engine/src/lib.rs": text}))
            self.assertEqual(result.returncode, 1, text)

    def test_the_word_admin_alone_passes_in_core(self):
        self.assertEqual(run(self.tree({"crates/core/src/lib.rs": "// the admin reads this\nlet administrator = 1;\n"})).returncode, 0)

    def test_core_test_code_is_skipped(self):
        files = {
            "crates/core/tests/a.rs": 'let m = "auth.User";\n',
            "crates/core/src/lib.rs": 'fn a() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let m = "auth.User"; }\n}\n',
        }
        self.assertEqual(run(self.tree(files)).returncode, 0)

    def test_admin_files_and_app_files_may_name_the_admin_and_the_apps(self):
        files = {
            "languages/python/monorm/admin.py": "import monorm_admin\n",
            "languages/js/src/admin-host.ts": 'import "./admin.js";\n',
            "languages/js/src/auth/methods.ts": 'const m = "auth.User";\n',
            "apps/auth/python/monorm_auth/__init__.py": "import monorm_auth\n",
        }
        self.assertEqual(run(self.tree(files)).returncode, 0)

    def test_the_admin_naming_an_app_fails(self):
        for name, text in (
            ("crates/admin/src/lib.rs", 'let m = "auth.User";\n'),
            ("languages/python/monorm/_admin_host.py", "from monorm_auth import x\n"),
            ("languages/js/src/admin-host.ts", 'const f = "auth.verify";\n'),
            ("crates/admin/ui/src/App.tsx", 'const k = "monorm-auth";\n'),
        ):
            result = run(self.tree({name: text}))
            self.assertEqual(result.returncode, 1, name)
            self.assertIn(f"{name}:1:", result.stdout)

    def test_the_admin_naming_an_extension_fails(self):
        for name, text in (("crates/admin/src/lib.rs", "use acme_x::y;\n"), ("languages/js/src/admin.ts", 'import "acme.x";\n')):
            self.assertEqual(run(self.tree({name: text})).returncode, 1, name)

    def test_the_admin_naming_its_own_app_and_a_route_passes(self):
        text = 'let m = "admin.AdminLogEntry";\nlet route = "auth/callback";\nlet auth = auth.clone();\n'
        self.assertEqual(run(self.tree({"crates/admin/src/lib.rs": text})).returncode, 0)

    def test_the_admin_registration_in_the_metadata_passes_only_in_its_listed_form(self):
        self.assertEqual(run(self.tree({"pyproject.toml": 'auth = "monorm_auth.admin_permissions:store"\n'})).returncode, 0)
        self.assertEqual(run(self.tree({"pyproject.toml": 'other = "adminPermissions"\n'})).returncode, 1)
        self.assertEqual(run(self.tree({"languages/js/package.json": '{"monorm": {"adminPermissions": "x.js"}}\n'})).returncode, 0)

    def test_the_native_admin_feature_fails_in_another_crate_and_passes_in_the_seam(self):
        self.assertEqual(run(self.tree({"crates/engine/Cargo.toml": '[features]\nadmin = []\n'})).returncode, 1)
        self.assertEqual(run(self.tree({"languages/js/native/Cargo.toml": '[features]\nadmin = ["dep:monorm-admin"]\n'})).returncode, 0)

    def test_the_syntax_crate_naming_monorm_fails_in_tests_too(self):
        for name, text in (
            ("crates/syntax/src/lib.rs", "// MonOrm schema\n"),
            ("crates/syntax/src/lib.rs", '#[cfg(test)]\nmod t { const P: &str = "monorm"; }\n'),
            ("crates/syntax/tests/a.rs", "use monorm_core::ir;\n"),
            ("crates/syntax/Cargo.toml", '[package]\nrepository = "https://example.com/monorm"\n'),
        ):
            result = run(self.tree({name: text}))
            self.assertEqual(result.returncode, 1, text)
            self.assertIn(f"{name}:", result.stdout)

    def test_the_syntax_crate_with_a_path_dependency_fails(self):
        for table in ("dependencies", "dev-dependencies", "build-dependencies", "target.'cfg(unix)'.dependencies"):
            result = run(self.tree({"crates/syntax/Cargo.toml": f'[{table}]\nx = {{ path = "../x" }}\n'}))
            self.assertEqual(result.returncode, 1, table)
            self.assertIn("path dependency x", result.stdout)
        clean = '[dependencies]\nserde = { version = "1" }\n'
        self.assertEqual(run(self.tree({"crates/syntax/Cargo.toml": clean})).returncode, 0)

    def test_a_path_dependency_from_the_workspace_fails(self):
        files = {"Cargo.toml": '[workspace.dependencies]\nx = { path = "x" }\n', "crates/syntax/Cargo.toml": "[dependencies]\nx = { workspace = true }\n"}
        self.assertEqual(run(self.tree(files)).returncode, 1)

    def test_a_target_folder_below_the_sources_is_scanned(self):
        self.assertEqual(run(self.tree({"crates/syntax/src/target/a.rs": "// monorm\n"})).returncode, 1)
        self.assertEqual(run(self.tree({"crates/syntax/target/a.rs": "// monorm\n"})).returncode, 0)

    def test_a_missing_syntax_crate_fails(self):
        root = self.tree({})
        (root / "crates/syntax/Cargo.toml").unlink()
        self.assertEqual(run(root).returncode, 1)

    def test_the_validator_crate_naming_monorm_fails(self):
        for name, text in (("crates/vali/src/lib.rs", "// as MonOrm does\n"), ("crates/vali/src/resolve/tests.rs", 'const P: &str = "monorm";\n')):
            result = run(self.tree({name: text}))
            self.assertEqual(result.returncode, 1, text)
            self.assertIn(f"{name}:1:", result.stdout)

    def test_the_validator_crate_depends_on_the_syntax_crate_only(self):
        for dependency in ('x = { path = "../x" }', 'schema-syntax = { path = "../x", package = "x" }'):
            result = run(self.tree({"crates/vali/Cargo.toml": f"[dependencies]\n{dependency}\n"}))
            self.assertEqual(result.returncode, 1, dependency)
            self.assertIn("crates/vali/Cargo.toml: path dependency", result.stdout)

    def test_a_missing_validator_crate_fails(self):
        root = self.tree({})
        (root / "crates/vali/Cargo.toml").unlink()
        self.assertEqual(run(root).returncode, 1)

    def test_the_validator_package_names_no_monorm(self):
        for name in ("README.md", "python/pyproject.toml", "python/vali/a.py", "python/tests/a.py", "python/native/src/lib.rs", "js/package.json", "js/src/a.ts", "js/native/src/lib.rs", "cases/a.json"):
            result = run(self.tree({f"packages/vali/{name}": "MonOrm\n"}))
            self.assertEqual(result.returncode, 1, name)
            self.assertIn(f"packages/vali/{name}:1:", result.stdout)

    def test_the_build_output_of_the_validator_package_is_not_scanned(self):
        files = {f"packages/vali/{name}": "monorm\n" for name in ("python/vali/_native.so", "python/vali/__pycache__/a.pyc", "python/.mypy_cache/a.json", "js/dist/a.js", "js/node_modules/a/a.js", "js/prebuilt/a/vali.node")}
        self.assertEqual(run(self.tree(files)).returncode, 0)

    def test_the_validator_package_depends_on_the_validator_crate_only(self):
        name = "packages/vali/python/native/Cargo.toml"
        result = run(self.tree({name: '[dependencies]\nschema-syntax = { path = "../../../../crates/syntax" }\n'}))
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"{name}: path dependency schema-syntax", result.stdout)


if __name__ == "__main__":
    unittest.main()
