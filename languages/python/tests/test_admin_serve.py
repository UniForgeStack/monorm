"""`python -m monorm admin`: the server of a project on SQLite, started as a process of its own."""

import json
import os
import shutil
import signal
import subprocess
import sys
import urllib.request

import pytest

from monorm.__main__ import main as cli

SECRET = "s" * 40
INSTALLED = 'user_model = "auth.User"\n\n[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema.prisma"\nauth = "app:monorm-auth"\nadmin = "app:monorm-admin"\n\n'
# `[apps]` lists the app that provides the identity, as `admin init` needs it
SETTINGS = '[database]\nprovider = "sqlite"\n\n[apps]\nmain = "schema.prisma"\nauth = "app:monorm-auth"\n'
ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
SCHEMA = 'model Book {\n  id    BigInt @id @default(autoincrement())\n  title String\n\n  @@map("books")\n}\n'


def project(tmp_path, monkeypatch, migrate=True, settings=SETTINGS):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "monorm.toml").write_text(settings)
    monkeypatch.chdir(tmp_path)
    assert cli(["admin", "init"]) == 0
    assert cli(["generate"]) == 0
    assert cli(["makemigrations"]) == 0
    url = f"sqlite://{tmp_path}/admin.db"
    if migrate:
        assert cli(["migrate", "--url", url]) == 0
    return url


def start(tmp_path, url, **env):
    environ = {**os.environ, "MONORM_ADMIN_PORT": "0", "MONORM_DATABASE_URL": url or "", "MONORM_ADMIN_SECRET": SECRET, "PYTHONPATH": ROOT, **env}
    return subprocess.Popen([sys.executable, "-m", "monorm", "admin"], cwd=tmp_path, env=environ, stderr=subprocess.PIPE, text=True)


def listening(proc):
    """The URL from the `listening` log line."""
    for line in proc.stderr:
        entry = json.loads(line)
        if entry["msg"] == "listening":
            return entry["url"]
    raise AssertionError("the server ended without a listening line")


def get(url):
    try:
        with urllib.request.urlopen(url, timeout=10) as response:
            return response.status, dict(response.headers), response.read().decode()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read().decode()


def run_to_end(proc):
    err = proc.stderr.read()
    return proc.wait(timeout=30), err


def test_monorm_admin_serves_health_with_a_request_id_and_stops_on_sigterm(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    proc = start(tmp_path, url)
    try:
        base = listening(proc)
        assert get(f"{base}/healthz")[0] == 200
        assert get(f"{base}/readyz")[0] == 200
        status, headers, _ = get(f"{base}/admin/api/resources")
        assert status == 401 and len(headers["x-request-id"]) > 0
    finally:
        proc.send_signal(signal.SIGTERM)
    code, err = run_to_end(proc)
    assert code == 0, err
    assert '"request_id"' in err


def test_monorm_admin_fails_with_a_clear_error_when_the_admin_tables_are_absent(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch, migrate=False)
    code, err = run_to_end(start(tmp_path, url))
    assert code == 1
    assert err.startswith("error: the admin table ") and "run makemigrations and migrate" in err, err


def test_monorm_admin_exits_2_without_a_long_enough_secret(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    for secret in ("", "short"):
        code, err = run_to_end(start(tmp_path, url, MONORM_ADMIN_SECRET=secret))
        assert code == 2 and "MONORM_ADMIN_SECRET" in err, err
    environ = {k: v for k, v in os.environ.items() if k != "MONORM_ADMIN_SECRET"}
    proc = subprocess.Popen([sys.executable, "-m", "monorm", "admin"], cwd=tmp_path, env={**environ, "MONORM_DATABASE_URL": url, "PYTHONPATH": ROOT}, stderr=subprocess.PIPE, text=True)
    code, err = run_to_end(proc)
    assert code == 2 and "MONORM_ADMIN_SECRET" in err, err


def test_monorm_admin_names_the_wrong_setting_and_the_missing_database(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    code, err = run_to_end(start(tmp_path, ""))
    assert code == 1 and "MONORM_DATABASE_URL" in err, err
    (tmp_path / "monorm.toml").write_text(INSTALLED + '[admin]\napp = "admin:admin"\nthreads = 4\n')
    code, err = run_to_end(start(tmp_path, url))
    assert code == 2 and "`admin.threads` is not a setting" in err, err
    (tmp_path / "monorm.toml").write_text(INSTALLED + '[admin]\napp = "admin:nothing"\n')
    code, err = run_to_end(start(tmp_path, url))
    assert code == 1 and "admin.app `admin:nothing`" in err, err


def test_the_url_variable_of_the_database_table_connects_the_admin(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    (tmp_path / "monorm.toml").write_text(INSTALLED.replace('provider = "sqlite"', 'provider = "sqlite"\nurl_env = "APP_DATABASE_URL"') + '[admin]\napp = "admin:admin"\n')
    code, err = run_to_end(start(tmp_path, "", APP_DATABASE_URL=""))
    assert code == 1 and "APP_DATABASE_URL" in err, err
    proc = start(tmp_path, "", APP_DATABASE_URL=url)
    try:
        assert get(f"{listening(proc)}/readyz")[0] == 200
    finally:
        proc.send_signal(signal.SIGTERM)
    assert run_to_end(proc)[0] == 0


def test_the_setup_hook_connects_the_database_instead_of_the_environment(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    (tmp_path / "hooks.py").write_text(f"import monorm\n\nasync def setup():\n    await monorm.connect({url!r})\n")
    (tmp_path / "monorm.toml").write_text(INSTALLED + '[admin]\napp = "admin:admin"\nsetup = "hooks:setup"\n')
    proc = start(tmp_path, "")
    try:
        assert get(f"{listening(proc)}/readyz")[0] == 200
    finally:
        proc.send_signal(signal.SIGTERM)
    assert run_to_end(proc)[0] == 0


def test_the_base_path_of_the_settings_file_wins_over_the_option_of_the_object(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    source = (tmp_path / "admin.py").read_text()
    assert "admin = Admin(identity=IDENTITY)" in source
    (tmp_path / "admin.py").write_text(source.replace("admin = Admin(identity=IDENTITY)", 'admin = Admin(identity=IDENTITY, base_path="/object")'))
    (tmp_path / "monorm.toml").write_text(INSTALLED + '[admin]\napp = "admin:admin"\nbase_path = "/bundler/admin"\n')
    proc = start(tmp_path, url)
    try:
        base = listening(proc)
        assert get(f"{base}/bundler/admin/api/resources")[0] == 401
        assert get(f"{base}/bundler/admin/")[0] == 200
        assert get(f"{base}/object/")[0] != 200
    finally:
        proc.send_signal(signal.SIGTERM)
    assert run_to_end(proc)[0] == 0


SWITCHER_TOML = INSTALLED + (
    '[admin]\napp = "admin:admin"\n\n[admin.switcher]\ncurrent = "shop"\n\n'
    '[[admin.switcher.services]]\nkey = "shop"\ntitle = "Shop"\n\n'
    '[[admin.switcher.services]]\nkey = "ops"\ntitle = "Ops"\nurl = "https://ops.example.com/admin"\n\n'
    '[admin.switcher.build]\ncommit = "${SWITCHER_TEST_COMMIT}"\n'
)


def test_the_switcher_table_of_the_settings_file_reaches_the_admin_and_merges_with_the_code(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    source = (tmp_path / "admin.py").read_text()
    (tmp_path / "monorm.toml").write_text(SWITCHER_TOML)
    # the file sets the services and the commit, the code sets another build key: no clash, the server starts
    (tmp_path / "admin.py").write_text(source.replace("admin = Admin(identity=IDENTITY)", 'admin = Admin(identity=IDENTITY, switcher={"build": {"tree": "fedcba9876543210"}})'))
    proc = start(tmp_path, url, SWITCHER_TEST_COMMIT="0123456789abcdef")
    try:
        assert get(f"{listening(proc)}/readyz")[0] == 200
    finally:
        proc.send_signal(signal.SIGTERM)
    assert run_to_end(proc)[0] == 0
    # the same key in the code and in the file is an error that names it
    (tmp_path / "admin.py").write_text(source.replace("admin = Admin(identity=IDENTITY)", 'admin = Admin(identity=IDENTITY, switcher={"current": "ops"})'))
    proc = start(tmp_path, url, SWITCHER_TEST_COMMIT="0123456789abcdef")
    code, err = run_to_end(proc)
    assert code != 0 and "switcher.current" in err and "set it in one place" in err, err
    # the error path of a build key follows the spelling of the host
    (tmp_path / "monorm.toml").write_text(SWITCHER_TOML + 'built_at = "t1"\n')
    (tmp_path / "admin.py").write_text(source.replace("admin = Admin(identity=IDENTITY)", 'admin = Admin(identity=IDENTITY, switcher={"build": {"built_at": "t2"}})'))
    proc = start(tmp_path, url, SWITCHER_TEST_COMMIT="0123456789abcdef")
    code, err = run_to_end(proc)
    assert code != 0 and "switcher.build.built_at is set" in err, err
    (tmp_path / "monorm.toml").write_text(SWITCHER_TOML)
    # a wrong value of the file is checked in Rust
    (tmp_path / "admin.py").write_text(source)
    (tmp_path / "monorm.toml").write_text(SWITCHER_TOML.replace('current = "shop"', 'current = "missing"'))
    proc = start(tmp_path, url, SWITCHER_TEST_COMMIT="0123456789abcdef")
    code, err = run_to_end(proc)
    assert code != 0 and 'switcher.services["shop"]' in err, err


def test_two_processes_run_side_by_side_on_one_database(tmp_path, monkeypatch):
    url = project(tmp_path, monkeypatch)
    first, second = start(tmp_path, url), start(tmp_path, url)
    try:
        a, b = listening(first), listening(second)
        assert a != b
        assert get(f"{a}/readyz")[0] == 200 and get(f"{b}/readyz")[0] == 200
    finally:
        first.send_signal(signal.SIGTERM)
        second.send_signal(signal.SIGTERM)
    assert run_to_end(first)[0] == 0 and run_to_end(second)[0] == 0




def sync_permissions(tmp_path, url):
    environ = {**os.environ, "MONORM_DATABASE_URL": url, "PYTHONPATH": ROOT}
    proc = subprocess.run([sys.executable, "-m", "monorm", "admin", "sync-permissions"], cwd=tmp_path, env=environ, capture_output=True, text=True, timeout=120)
    return proc.returncode, proc.stdout, proc.stderr


def test_monorm_admin_sync_permissions_creates_the_names_and_a_second_run_creates_none(tmp_path, monkeypatch):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "monorm.toml").write_text(SETTINGS)
    monkeypatch.chdir(tmp_path)
    for command in (["admin", "init"], ["generate"], ["makemigrations"]):
        assert cli(command) == 0
    url = f"sqlite://{tmp_path}/admin.db"
    assert cli(["migrate", "--url", url]) == 0
    code, out, err = sync_permissions(tmp_path, url)
    assert code == 0, err
    assert "permissions: 13 created, 0 stale" in out
    code, out, err = sync_permissions(tmp_path, url)
    assert code == 0 and "permissions: 0 created, 0 stale" in out, err


def test_monorm_admin_sync_permissions_names_a_schema_without_auth_models(tmp_path, monkeypatch):
    # `admin init` adds the installed auth app: take it out again, with what it generated
    url = project(tmp_path, monkeypatch, migrate=False)
    settings = tmp_path / "monorm.toml"
    settings.write_text("".join(l for l in settings.read_text().splitlines(keepends=True) if not l.startswith(("auth = ", "user_model"))))
    module = tmp_path / "admin.py"
    module.write_text("".join(l for l in module.read_text().replace("Admin(identity=IDENTITY)", "Admin()").splitlines(keepends=True) if "IDENTITY" not in l and "User" not in l))
    shutil.rmtree(tmp_path / "migrations")
    shutil.rmtree(tmp_path / "monorm_apps")
    for command in (["generate"], ["makemigrations"], ["migrate", "--url", url]):
        assert cli(command) == 0
    code, out, err = sync_permissions(tmp_path, url)
    assert code == 2 and "no auth model Permission" in err, err


def test_monorm_admin_sync_permissions_seeds_the_roles_of_the_admin_and_a_second_run_adds_none(tmp_path, monkeypatch):
    (tmp_path / "schema.prisma").write_text(SCHEMA)
    (tmp_path / "monorm.toml").write_text(SETTINGS)
    monkeypatch.chdir(tmp_path)
    for command in (["admin", "init"], ["generate"], ["makemigrations"]):
        assert cli(command) == 0
    url = f"sqlite://{tmp_path}/admin.db"
    assert cli(["migrate", "--url", url]) == 0
    module = (tmp_path / "admin.py").read_text()
    (tmp_path / "admin.py").write_text(module.replace("admin = Admin(identity=IDENTITY)", 'admin = Admin(identity=IDENTITY, roles={"reader": ["admin.access", "admin.read_*", "auth.read_*"]})'))
    code, out, err = sync_permissions(tmp_path, url)
    assert code == 0 and "roles: 1 created, 6 grants added" in out, (out, err)
    code, out, err = sync_permissions(tmp_path, url)
    assert code == 0 and "roles: 0 created, 0 grants added" in out, (out, err)
