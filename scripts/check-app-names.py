"""Fail when the dependency direction breaks by name (owner rule 2026-12-05, `DECISIONS.md` dependency-direction).

The core names no admin, no app and no extension; the admin names no app and no extension.
The neutral folders serve a tool outside this project: they name no MonOrm and have no path dependency except the listed ones.
Usage: python3 scripts/check-app-names.py [ROOT]
The app names come from `apps/*/schema.prisma` and the package folders of each app, so a new app needs no edit here.
The extension names come from the same manifests as `check-extension-names.py`, which also owns the core-to-extension rule.
"""

import importlib.util
import re
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("check_extension_names", HERE / "check-extension-names.py")
assert _spec and _spec.loader
ext = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ext)

SUFFIXES = ext.SUFFIXES | {".tsx", ".js", ".mjs"}
# One list of scanned folders: `is_admin_file` sends each file to the admin scan or to the core scan.
ADMIN_FOLDERS = ["crates/admin/src", "crates/admin/ui/src", "apps/admin", "languages/js/admin"]
SCAN = [*(b for b in ext.SCANNED if b != "crates/admin"), *ADMIN_FOLDERS]
# Each entry is (file, text on the line, reason). A hit that holds the text in that file passes.
ALLOWED = [
    # The native packaging seam: the one native library of each binding holds the admin as a Cargo feature.
    *[(f"languages/{lang}/native/Cargo.toml", needle, "native packaging seam: the `admin` feature and its dependency") for lang in ("python", "js") for needle in ("monorm-admin", "admin = [")],
    *[(f"languages/{lang}/native/src/lib.rs", needle, "native packaging seam: the `admin` feature gate and `admin::register`") for lang in ("python", "js") for needle in ('feature = "admin"', "monorm_admin::", "admin::register")],
    # The stub of the one native module lists the admin functions that the native `admin` feature adds.
    ("languages/python/monorm/_native.pyi", "def admin_log(", "native packaging seam: the stub of the native admin functions"),
    # The core package metadata registers the permission commands that the auth app owns, until the app has its own package metadata.
    ("pyproject.toml", "admin_permissions", "registration of the monorm.admin_permissions entry point in the core package metadata"),
    ("languages/js/package.json", "adminPermissions", "registration of adminPermissions in the core package metadata"),
]

# Each folder that names no MonOrm, with the path dependencies that its crates can have.
NEUTRAL: dict[str, set[str]] = {"crates/syntax": set(), "crates/vali": {"schema-syntax"}, "packages/vali": {"vali"}}
# Tools write these below a package folder.
BUILT = {"__pycache__", ".mypy_cache", ".pytest_cache", "node_modules", "dist"}
BUILT_SUFFIXES = {".so", ".pyd", ".node"}


@dataclass(frozen=True)
class App:
    label: str
    models: frozenset[str]
    packages: frozenset[str]


def read_apps(root: Path) -> dict[str, App]:
    """Return, for each app folder, its label, its model names and its package names."""
    apps: dict[str, App] = {}
    for schema in sorted(root.glob("apps/*/schema.prisma")):
        text = schema.read_text()
        folder = schema.parent.name
        label = re.search(r'^\s*label\s*=\s*"([^"]+)"', text, re.M)
        packages = {f"monorm_{folder}", f"monorm-{folder}", f"monorm/{folder}"}
        packages |= {p.parent.name for p in (schema.parent / "python").glob("*/__init__.py")}
        apps[folder] = App(label.group(1) if label else folder, frozenset(re.findall(r"^model\s+(\w+)", text, re.M)), frozenset(packages))
    return apps


def app_patterns(apps: dict[str, App], skip: str | None = None) -> list[re.Pattern[str]]:
    out: list[re.Pattern[str]] = []
    for folder, app in apps.items():
        if folder == skip:
            continue
        out += [ext.word(p) for p in sorted(app.packages)]
        label = re.escape(app.label)
        # `<label>.<Model>`; a bare `auth` does not match.
        out.append(re.compile(rf"""(?<![A-Za-z0-9_.-]){label}\.(?:{'|'.join(map(re.escape, sorted(app.models))) or '(?!)'})(?![A-Za-z0-9_])"""))
        # The host-function prefix is a string such as "auth.verify": a quote, the label, a dot and a lower case name.
        out.append(re.compile(rf"""["'`]{label}\.[a-z]"""))
        # A relative import of the app folder.
        out.append(re.compile(rf"""["']\.{{1,2}}/{label}[-./"']"""))
    return out


ADMIN_PATTERNS = [
    *(ext.word(n) for n in ("monorm_admin", "monorm-admin", "monorm/admin")),
    re.compile(r"(?<![A-Za-z0-9_])admin::"),
    re.compile(r"(?<![A-Za-z0-9])admin_log"),
    re.compile(r"(?<![A-Za-z0-9])AdminFieldView"),
    re.compile(r'feature\s*=\s*"admin"'),
    re.compile(r"""["']\./admin[-./"']"""),
    re.compile(r"from\s+\.\s*_?admin|import\s+_admin"),
    re.compile(r"(?<![A-Za-z0-9])_admin_[a-z]"),
]


# Package metadata of the one wheel and the one tarball. It lists the apps that ship in them, so only the admin registration keys count.
METADATA = ["pyproject.toml", "languages/js/package.json"]
METADATA_PATTERN = re.compile(r"admin[_-]permissions|adminPermissions")


def is_admin_file(relative: Path) -> bool:
    path = relative.as_posix()
    name = relative.name
    return (
        path.startswith(("crates/admin/", "apps/admin/", "languages/js/admin/"))
        or (path in ("languages/python/native/src/admin.rs", "languages/js/native/src/admin.rs"))
        or (path.startswith("languages/python/monorm/") and (name == "admin.py" or name.startswith("_admin_")))
        or (path.startswith("languages/js/src/") and "/" not in path[len("languages/js/src/"):] and (name == "admin.ts" or name.startswith("admin-")))
    )


def is_app_file(relative: Path) -> bool:
    return relative.as_posix().startswith(("apps/", "languages/js/src/auth/"))


def allowed(relative: Path, line: str) -> bool:
    return any(str(relative) == f and needle in line for f, needle, _ in ALLOWED)


def hits(relative: Path, text: str, patterns: list[re.Pattern[str]]) -> list[str]:
    """The lines of `text` that match a pattern and that no allowlist entry covers."""
    return [
        f"{relative}:{number}: {line.strip()}"
        for number, line in enumerate(text.splitlines(), 1)
        if any(p.search(line) for p in patterns) and not allowed(relative, line)
    ]


def scan(root: Path, apps: dict[str, App], extension_names: set[str], extension_features: set[str]) -> tuple[list[str], list[str]]:
    """Return (core hits, admin hits)."""
    core_patterns = [*app_patterns(apps), *ADMIN_PATTERNS]
    admin_patterns = [*app_patterns(apps, skip="admin"), *(ext.word(n) for n in sorted(extension_names))]
    admin_features = [ext.word(f) for f in sorted(extension_features)]
    core: list[str] = []
    admin: list[str] = []
    for relative, text in ext.sources(root, SCAN, suffixes=SUFFIXES):
        if is_admin_file(relative):
            admin += hits(relative, text, admin_patterns)
            if relative.name == "Cargo.toml":
                admin += [f"{relative}:{number}: {line.strip()}" for number, line in ext.feature_lines(text) if any(p.search(line) for p in admin_features)]
        elif not is_app_file(relative) and str(relative) not in ext.CATALOGS:
            core += hits(relative, text, core_patterns)
            if relative.name == "Cargo.toml":
                core += [
                    f"{relative}:{number}: {line.strip()}" for number, line in ext.feature_lines(text)
                    if re.match(r"\s*admin\s*=", line) and not allowed(relative, line)
                ]
    for name in METADATA:
        path = root / name
        if path.is_file():
            core += hits(Path(name), path.read_text(), [METADATA_PATTERN])
    return sorted(set(core)), sorted(set(admin))


def scan_neutral(root: Path, folder: str, dependencies: set[str]) -> list[str]:
    """Return each line of the folder, tests included, that names MonOrm, and each path dependency outside `dependencies`."""
    base = root / folder
    files = [
        path for path in sorted(base.rglob("*"))
        if path.is_file() and path.suffix not in BUILT_SUFFIXES
        and path.relative_to(base).parts[0] != "target" and not BUILT & set(path.relative_to(base).parts)
    ]
    if not any(path.name == "Cargo.toml" for path in files):
        return [f"{folder}: no Cargo.toml found"]
    workspace = root / "Cargo.toml"
    shared = tomllib.loads(workspace.read_text()).get("workspace", {}).get("dependencies", {}) if workspace.is_file() else {}
    out: list[str] = []
    for path in files:
        relative = path.relative_to(root)
        text = path.read_text(errors="replace")
        out += [f"{relative}:{number}: {line.strip()}" for number, line in enumerate(text.splitlines(), 1) if "monorm" in line.lower()]
        if path.name == "Cargo.toml":
            manifest = tomllib.loads(text)
            for table in (manifest, *manifest.get("target", {}).values()):
                for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
                    for name, spec in table.get(kind, {}).items():
                        if isinstance(spec, dict) and spec.get("workspace"):
                            spec = shared.get(name)
                        if isinstance(spec, dict) and "path" in spec and spec.get("package", name) not in dependencies:
                            out.append(f"{relative}: path dependency {name}")
    return out


def main() -> int:
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE.parent
    apps = read_apps(root)
    names, features = ext.read_names(root)
    print("apps:", ", ".join(sorted(apps)))
    if not apps:
        print("error: no app schema found")
        return 1
    core, admin = scan(root, apps, names, features)
    for hit in core:
        print(hit)
    if core:
        print(f"error: {len(core)} core line(s) name an app or the admin")
    for hit in admin:
        print(hit)
    if admin:
        print(f"error: {len(admin)} admin line(s) name an app or an extension")
    neutral = [hit for folder, dependencies in NEUTRAL.items() for hit in scan_neutral(root, folder, dependencies)]
    for hit in neutral:
        print(hit)
    if neutral:
        print(f"error: {len(neutral)} neutral line(s) name MonOrm or add a path dependency")
    return 1 if core or admin or neutral else 0


if __name__ == "__main__":
    sys.exit(main())
