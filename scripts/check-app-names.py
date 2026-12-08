"""Fail when the dependency direction breaks by name (owner rule 2026-12-05, `DECISIONS.md` dependency-direction).

The core names no admin, no app and no extension; the admin names no app and no extension.
Usage: python3 scripts/check-app-names.py [ROOT]
The app names come from `apps/*/schema.prisma` and the package folders of each app, so a new app needs no edit here.
The extension names come from the same manifests as `check-extension-names.py`, which also owns the core-to-extension rule.
"""

import importlib.util
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("check_extension_names", HERE / "check-extension-names.py")
assert _spec and _spec.loader
ext = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ext)

SUFFIXES = ext.SUFFIXES | {".tsx", ".js", ".mjs"}
CORE_SET = [b for b in ext.SCANNED if b != "crates/admin"]
ADMIN_SET = ["crates/admin/src", "crates/admin/ui/src", "apps/admin", "languages/python/native/src", "languages/js/native/src", "languages/python/monorm", "languages/js/src", "languages/js/admin", "crates/cli/src"]
# Each entry is (file, text on the line, reason). A hit that holds the text in that file passes.
ALLOWED = [
    # The native packaging seam: the one native library of each binding holds the admin as a Cargo feature.
    *[(f"languages/{lang}/native/Cargo.toml", needle, "native packaging seam: the `admin` feature and its dependency") for lang in ("python", "js") for needle in ("monorm-admin", "admin = [")],
    *[(f"languages/{lang}/native/src/lib.rs", needle, "native packaging seam: the `admin` feature gate and `admin::register`") for lang in ("python", "js") for needle in ('feature = "admin"', "monorm_admin::", "admin::register")],
    # TEMPORARY: `monorm admin init` is still wired in the cli crate (a core crate); it leaves when the command table owns it.
    ("crates/cli/src/lib.rs", "admin::", "temporary: the cli crate still hosts `admin init`"),
    # The stub of the one native module lists the admin functions that the native `admin` feature adds.
    ("languages/python/monorm/_native.pyi", "def admin_log(", "native packaging seam: the stub of the native admin functions"),
    # The core package metadata registers the permission commands that the auth app owns, until the app has its own package metadata.
    ("pyproject.toml", "admin_permissions", "registration of the monorm.admin_permissions entry point in the core package metadata"),
    ("languages/js/package.json", "adminPermissions", "registration of adminPermissions in the core package metadata"),
]


def read_apps(root: Path) -> dict[str, dict[str, set[str]]]:
    """Return, for each app folder, its label, its model names and its package names."""
    apps: dict[str, dict[str, set[str]]] = {}
    for schema in sorted(root.glob("apps/*/schema.prisma")):
        text = schema.read_text()
        folder = schema.parent.name
        label = re.search(r'^\s*label\s*=\s*"([^"]+)"', text, re.M)
        packages = {f"monorm_{folder}", f"monorm-{folder}", f"monorm/{folder}"}
        packages |= {p.parent.name for p in (schema.parent / "python").glob("*/__init__.py")}
        apps[folder] = {
            "label": {label.group(1) if label else folder},
            "models": set(re.findall(r"^model\s+(\w+)", text, re.M)),
            "packages": packages,
        }
    return apps


def app_patterns(apps: dict[str, dict[str, set[str]]], skip: str | None = None) -> list[re.Pattern[str]]:
    out: list[re.Pattern[str]] = []
    for folder, app in apps.items():
        if folder == skip:
            continue
        out += [ext.word(p) for p in sorted(app["packages"])]
        for label in app["label"]:
            # `<label>.<Model>`; a bare `auth` does not match.
            out.append(re.compile(rf"""(?<![A-Za-z0-9_.-]){re.escape(label)}\.(?:{'|'.join(map(re.escape, sorted(app['models']))) or '(?!)'})(?![A-Za-z0-9_])"""))
            # The host-function prefix is a string such as "auth.verify": a quote, the label, a dot and a lower case name.
            out.append(re.compile(rf"""["'`]{re.escape(label)}\.[a-z]"""))
            # A relative import of the app folder.
            out.append(re.compile(rf"""["']\.{{1,2}}/{re.escape(label)}[-./"']"""))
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
        or path == "crates/cli/src/admin.rs"
        or (path in ("languages/python/native/src/admin.rs", "languages/js/native/src/admin.rs"))
        or (path.startswith("languages/python/monorm/") and (name == "admin.py" or name.startswith("_admin_")))
        or (path.startswith("languages/js/src/") and "/" not in path[len("languages/js/src/"):] and (name == "admin.ts" or name.startswith("admin-")))
    )


def is_app_file(relative: Path) -> bool:
    return relative.as_posix().startswith(("apps/", "languages/js/src/auth/"))


def allowed(relative: Path, line: str) -> bool:
    return any(str(relative) == f and needle in line for f, needle, _ in ALLOWED)


def scan(root: Path, apps: dict[str, dict[str, set[str]]], extension_names: set[str], extension_features: set[str]) -> tuple[list[str], list[str]]:
    """Return (core hits, admin hits)."""
    core_patterns = [*app_patterns(apps), *ADMIN_PATTERNS]
    admin_patterns = [*app_patterns(apps, skip="admin"), *(ext.word(n) for n in sorted(extension_names))]
    feature_patterns = [ext.word(f) for f in sorted(extension_features)]
    core: list[str] = []
    admin: list[str] = []
    for relative, text in ext.sources(root, CORE_SET, suffixes=SUFFIXES):
        if is_admin_file(relative) or is_app_file(relative) or str(relative) in ext.CATALOGS:
            continue
        for number, line in enumerate(text.splitlines(), 1):
            if any(p.search(line) for p in core_patterns) and not allowed(relative, line):
                core.append(f"{relative}:{number}: {line.strip()}")
        if relative.name == "Cargo.toml":
            for number, line in ext.feature_lines(text):
                if re.match(r"\s*admin\s*=", line) and not allowed(relative, line):
                    core.append(f"{relative}:{number}: {line.strip()}")
    for name in METADATA:
        path = root / name
        if path.is_file():
            for number, line in enumerate(path.read_text().splitlines(), 1):
                if METADATA_PATTERN.search(line) and not allowed(Path(name), line):
                    core.append(f"{name}:{number}: {line.strip()}")
    for relative, text in ext.sources(root, ADMIN_SET, suffixes=SUFFIXES):
        if not is_admin_file(relative):
            continue
        for number, line in enumerate(text.splitlines(), 1):
            if any(p.search(line) for p in admin_patterns) and not allowed(relative, line):
                admin.append(f"{relative}:{number}: {line.strip()}")
        if relative.name == "Cargo.toml":
            for number, line in ext.feature_lines(text):
                if any(p.search(line) for p in feature_patterns):
                    admin.append(f"{relative}:{number}: {line.strip()}")
    return sorted(set(core)), sorted(set(admin))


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
    return 1 if core or admin else 0


if __name__ == "__main__":
    sys.exit(main())
