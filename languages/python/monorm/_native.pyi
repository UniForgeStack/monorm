"""Native engine (Rust, PyO3). Internal: use the ``monorm`` package API instead."""

from collections.abc import Awaitable, Sequence
from pathlib import Path
from typing import Any, Literal, final

@final
class _Default: ...

DEFAULT: _Default

# What an update_many adds to its plain rows: the JSON document of expressions and update_values,
# the shape of each row, and the slot values of each row.
NativeMany = tuple[str, list[int], list[list[Any]]]
OPEN_INDEX: int
LIST_INDEX: int

class DatabaseError(Exception):
    sqlstate: str | None
    constraint: str | None
    detail: str | None

class IntegrityError(DatabaseError): ...
class LockNotAvailable(DatabaseError): ...
class TransactionAborted(DatabaseError): ...

class TransactionTimeoutError(DatabaseError):
    outcome: Literal["rolled_back", "unknown"] | None
class QueryError(ValueError): ...
class SchemaError(ValueError): ...
class SchemaWarning(UserWarning): ...
class MigrationError(Exception): ...
class ReadOnlyModel(Exception): ...
class WriteProtected(Exception): ...

class ScopeMissing(QueryError):
    model: str
    key: str

class ScopeMismatch(QueryError):
    model: str
    key: str
    expected: str
    actual: str

def password_rules(dir: str) -> str: ...
def password_check(rules_json: str, password: str, attrs_json: str) -> str: ...
def password_help(rules_json: str) -> str: ...
def canonical_hash(json: str) -> str: ...
def json_diff(old: str, new: str) -> str: ...
def _test_raise_validation_error(error: BaseException) -> None: ...
def _test_validation_text(error: BaseException) -> str: ...
def prepare_schema(schema_json: str, context_json: str | None = None) -> str: ...
def native_artifact() -> str: ...
def compile_schema(source: str, path: str | None = None, extensions: dict[str, str] | None = None, label: str | None = None, database: str | None = None) -> str: ...
def compile_schema_file(path: str, apps: dict[str, str] | None = None, extensions: dict[str, str] | None = None, database: str | None = None) -> str: ...
def project_packages(path: str) -> list[str]: ...
def generate_python(path: str, query_sets: dict[str, str] | None = None, model_methods: dict[str, str] | None = None, apps: dict[str, str] | None = None, extensions: dict[str, str] | None = None) -> tuple[str, str]: ...
def cli(argv: list[str]) -> int: ...
def cli_schema(argv: list[str]) -> Path: ...
def cli_app_packages(argv: list[str]) -> list[str]: ...
def cli_migrate_args(argv: list[str]) -> tuple[Path, Path, str | None, str | None, bool, str | None] | None: ...
def migration_layout(
    dir: str, schema: str | None = None, apps: dict[str, str] | None = None, extensions: dict[str, str] | None = None
) -> MigrationLayout: ...
def list_migrations(layout: MigrationLayout) -> list[tuple[str, Path]]: ...
def find_migration(layout: MigrationLayout, name: str) -> tuple[str, Path]: ...
def migration_checksum(layout: MigrationLayout, name: str) -> str: ...

@final
class MigrationLayout:
    """The migration histories of a project: one folder, or one for each app with `[apps]`."""
    def only_dir(self, what: str) -> Path: ...

@final
class PreparedRead:
    """A read planned once: it holds the SQL text and the slot map."""

    def run(
        self,
        params: list[Any],
        tx: Transaction | None = None,
        row_cls: type | None = None,
        db: Any = None,
        trace: Trace | None = None,
    ) -> Awaitable[Any]: ...
    def sql(self, params: list[Any]) -> str: ...
    def inspect(self) -> str: ...

@final
class Schema:
    @staticmethod
    def from_file(path: str, apps: dict[str, str] | None = None, extensions: dict[str, str] | None = None) -> Schema: ...
    def prepare_read(self, op_json: str, n: int, declared: Sequence[str | None]) -> PreparedRead: ...
    def inspect(self, op_json: str, params: list[Any]) -> str: ...
    def inspect_insert(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        options: str,
        params: list[Any],
        batch_size: int | None = None,
        returning: bool = False,
    ) -> str: ...
    def inspect_update_many(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        filters_json: str,
        params: list[Any],
        batch_size: int | None = None,
        returning: bool = False,
        model_fields: list[str] | None = None,
        without_defaults: str = "false",
        many: NativeMany | None = None,
    ) -> str: ...
    def __init__(self, schema_json: str, classes: dict[str, type] | None = None, packages: dict[str, str] | None = None) -> None: ...  # no `packages`: hook bindings stay unresolved
    def validate_insert(self, model: str, fields: list[str], rows: list[list[Any]], allowed: list[str]) -> None: ...
    def unique_row_update(self, op_json: str, params: list[Any], allowed: list[str]) -> bool: ...
    def sql(self, op_json: str, params: list[Any]) -> str: ...
    def read_flags(self) -> str: ...
    def effective_order(self, select_json: str) -> str: ...
    def current_filter(self, select_json: str) -> str: ...
    def statement(self, op_json: str, params: list[Any]) -> str: ...
    def update_many_sql(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        filters_json: str = "[]",
        params: list[Any] = ...,
        batch_size: int | None = None,
        disable: list[str] = ...,
        many: NativeMany | None = None,
    ) -> list[str]: ...
    def ddl(self) -> list[str]: ...
    def plan_migration(
        self, dir: str, template: str | None = None, online: bool = False, name: str | None = None
    ) -> tuple[str, list[tuple[str, str | None, bool, bool]]]: ...
    def make_migration(
        self,
        dir: str,
        name: str | None = None,
        empty: bool = False,
        online: bool = False,
        baseline: bool = False,
        template: str | None = None,
    ) -> str | None: ...
    def sqlmigrate(self, dir: str, name: str, down: bool = False, dialect: str | None = None) -> str: ...
    def squash_migration(self, dir: str, to: str, name: str | None = None, template: str | None = None) -> tuple[str, Path]: ...

@final
class MigrationPlan:
    @property
    def name(self) -> str: ...
    @property
    def path(self) -> Path: ...
    @property
    def direction(self) -> str: ...
    @property
    def what(self) -> str: ...
    @property
    def groups(self) -> list[tuple[bool, list[tuple[int, int, str | None]]]]: ...

@final
class Transaction:
    def commit(self) -> Awaitable[None]: ...
    def rollback(self) -> Awaitable[None]: ...
    def mark_failed(self, message: str, cause: BaseException | None = None) -> None: ...
    def restore_cause(self, error: BaseException) -> None: ...

@final
class Trace:
    def __init__(self) -> None: ...
    def take(self) -> list[tuple[str, float, float, int, str | None, list[tuple[str, str]]]]: ...

@final
class AdminSite:
    @property
    def permissions(self) -> list[str]: ...
    @property
    def handles(self) -> dict[str, str]: ...
    @property
    def labels(self) -> list[str]: ...
    @property
    def warnings(self) -> list[str]: ...
    @property
    def base_path(self) -> str: ...
    @property
    def prefix(self) -> str: ...
    def url(self, resource: str, key_json: str) -> str: ...
    def is_raw(self, path: str) -> bool: ...
    def request(
        self,
        engine: Engine,
        method: str,
        path: str,
        user_json: str | None = None,
        trace: Trace | None = None,
        database: Any = None,
        host: dict[str, Any] | None = None,
        body: str | None = None,
    ) -> Awaitable[tuple[int, str]]: ...
    def request_raw(
        self,
        engine: Engine,
        method: str,
        path: str,
        user_json: str | None = None,
        trace: Trace | None = None,
        database: Any = None,
        host: dict[str, Any] | None = None,
        content_type: str | None = None,
        data: bytes | None = None,
    ) -> Awaitable[tuple[int, list[tuple[str, str]], bytes]]: ...
    def client(
        self,
        engine: Engine,
        database: Any,
        host: dict[str, Any],
        secret: str | None = None,
        options_json: str = "{}",
        trace: Trace | None = None,
    ) -> AdminRouter: ...
    def serve(
        self, engine: Engine, settings_json: str, database: Any, host: dict[str, Any], secret: str | None = None
    ) -> Awaitable[AdminServer]: ...

@final
class AdminRouter:
    def advance_clock(self, secs: int) -> None: ...
    def request(
        self, method: str, path: str, headers: list[tuple[str, str]], body: str | None, ip: str
    ) -> Awaitable[tuple[int, list[tuple[str, str]], str]]: ...

@final
class AdminServer:
    @property
    def address(self) -> str: ...
    def stop(self) -> Awaitable[None]: ...
    def wait(self) -> Awaitable[None]: ...

@final
class AdminConfigBuilder:
    def __init__(self, options_json: str, statement_timeout: float, roles_json: str, spelling: str = "snake") -> None: ...
    def register(self, model: str, keys: list[str]) -> None: ...
    def package(self, name: str, json: str) -> None: ...
    def route(self, method: str, path: str, permission: str | None, callable: bool) -> None: ...
    @staticmethod
    def check_inline(model: str, save: str, style: str) -> None: ...
    def build(self, schema: Schema, late_json: str) -> AdminSite: ...

def admin_site(schema: Schema, config_json: str) -> AdminSite: ...
def admin_settings(dir: str) -> str: ...
def admin_role_grants(patterns: list[str], names: list[str], role: str) -> list[str]: ...

@final
class SessionLock:
    def release(self, trace: Trace | None = None) -> Awaitable[None]: ...

@final
class Engine:
    def prepare_read(self, op_json: str, n: int, declared: Sequence[str | None]) -> PreparedRead: ...
    def inspect(self, op_json: str, params: list[Any]) -> str: ...
    def inspect_insert(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        options: str,
        params: list[Any],
        batch_size: int | None = None,
        returning: bool = False,
    ) -> str: ...
    def inspect_update_many(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        filters_json: str,
        params: list[Any],
        batch_size: int | None = None,
        returning: bool = False,
        model_fields: list[str] | None = None,
        without_defaults: str = "false",
        many: NativeMany | None = None,
    ) -> str: ...
    def prefetch(
        self,
        op_json: str,
        params: list[Any],
        keys: list[str],
        rows: list[list[Any]],
        parents: list[Any],
        tx: Transaction | None = None,
        db: Any = None,
        trace: Trace | None = None,
    ) -> Awaitable[None]: ...
    def run(
        self,
        op_json: str,
        params: list[Any],
        tx: Transaction | None = None,
        row_cls: type | None = None,
        db: Any = None,
        allowed: Sequence[str] = ...,
        trace: Trace | None = None,
    ) -> Awaitable[Any]: ...
    def insert(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        conflict: list[str] | None = None,
        update: list[str] | None = None,
        set: str | None = None,
        params: list[Any] = ...,
        tx: Transaction | None = None,
        db: Any = None,
        allowed: Sequence[str] = ...,
        batch_size: int | None = None,
        conflict_indexes: Sequence[str] | None = None,
        trace: Trace | None = None,
        returning: bool = True,
        scope: str | None = None,
        without_defaults: str = "false",
        model_fields: list[str] | None = None,
    ) -> Awaitable[Any]: ...
    def copy_insert(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        tx: Transaction | None = None,
        allowed: Sequence[str] = ...,
        trace: Trace | None = None,
    ) -> Awaitable[int]: ...
    def attach(
        self,
        model: str,
        parent_id: Any,
        fields: list[str],
        rows: list[list[Any]],
        tx: Transaction | None = None,
        db: Any = None,
        allowed: Sequence[str] = ...,
        trace: Trace | None = None,
    ) -> Awaitable[list[Any]]: ...
    def attach_many(
        self,
        model: str,
        parent_ids: list[Any],
        fields: list[str],
        rows: list[list[Any]],
        tx: Transaction | None = None,
        db: Any = None,
        allowed: Sequence[str] = ...,
        trace: Trace | None = None,
    ) -> Awaitable[list[Any]]: ...
    def update_many(
        self,
        model: str,
        fields: list[str],
        rows: list[list[Any]],
        filters_json: str,
        params: list[Any],
        returning: bool = False,
        batch_size: int | None = None,
        tx: Transaction | None = None,
        db: Any = None,
        without_defaults: str = "false",
        allowed: Sequence[str] = ...,
        trace: Trace | None = None,
        model_fields: list[str] | None = None,
        many: NativeMany | None = None,
    ) -> Awaitable[Any]: ...
    def begin(self, tx: Transaction | None = None, isolation: str | None = None, timeout: float | None = None) -> Awaitable[Transaction]: ...
    def advisory_lock(
        self, key: int, name: bytes | None, exclusive: bool, nowait: bool, tx: Transaction, trace: Trace | None = None
    ) -> Awaitable[bool]: ...
    def write_rule_skips(self, models: list[str]) -> list[str]: ...
    def with_settings(self, names: list[str], values: list[str]) -> Engine: ...
    def scope_keys(self) -> list[str]: ...
    def scope_keys_open(self) -> bool: ...
    def published_scope_settings(self) -> list[tuple[str, str]]: ...
    def bypass_setting(self) -> str: ...
    def hard_delete_setting(self) -> str: ...
    def bypass_is_value(self) -> bool: ...
    def bypass_text(self, open: list[str]) -> str: ...
    def scope_list_form(self) -> bool: ...
    def scope_list_text(self, key: str, items: list[str]) -> str: ...
    def skippable_triggers(self) -> list[str]: ...
    def session_lock(
        self,
        key: int,
        name: bytes | None,
        exclusive: bool,
        nowait: bool,
        timeout_ms: int | None = None,
        trace: Trace | None = None,
    ) -> Awaitable[SessionLock | None]: ...
    def execute(self, sql: str, tx: Transaction | None = None, trace: Trace | None = None) -> Awaitable[int]: ...
    def execute_script(self, statements: list[str], tx: Transaction | None = None) -> Awaitable[None]: ...
    def explain(
        self,
        op_json: str,
        params: list[Any],
        analyze: bool = False,
        tx: Transaction | None = None,
        trace: Trace | None = None,
    ) -> Awaitable[str]: ...
    def fetch(
        self, sql: str, params: list[Any], tx: Transaction | None = None, trace: Trace | None = None
    ) -> Awaitable[list[dict[str, Any]]]: ...
    def fetch_text(self, sql: str, tx: Transaction | None = None) -> Awaitable[list[tuple[str | None, ...]]]: ...
    def admin_log(self, entry_json: str, tx: Transaction | None = None) -> Awaitable[int]: ...
    def create_tables(self) -> Awaitable[None]: ...
    def drop_tables(self) -> Awaitable[None]: ...
    def truncate_tables(self) -> Awaitable[None]: ...
    def refresh(self, model: str, concurrently: bool = False, tx: Transaction | None = None) -> Awaitable[None]: ...
    def migration_status(self, layout: MigrationLayout) -> Awaitable[list[tuple[str, bool, str | None, tuple[int, int] | None]]]: ...
    def migrate_up(
        self,
        layout: MigrationLayout,
        target: str | None = None,
        allow_destructive: bool = False,
        ops: str | None = None,
    ) -> Awaitable[list[str]]: ...
    def migrate_down(
        self,
        layout: MigrationLayout,
        steps: int = 1,
        target: str | None = None,
        force: bool = False,
        allow_destructive: bool = False,
        ops: tuple[str, str] | None = None,
    ) -> Awaitable[list[str]]: ...
    def pull_schema(
        self, extensions: dict[str, str] | None = None
    ) -> Awaitable[tuple[str, list[str], list[tuple[str, str, str | None]], list[tuple[str, str]], str]]: ...
    def migration_drift(
        self, layout: MigrationLayout, extensions: dict[str, str] | None = None
    ) -> Awaitable[tuple[str | None, list[tuple[str, str, str | None]], list[str]]]: ...
    def migrate_baseline(self, layout: MigrationLayout) -> Awaitable[str]: ...
    def migration_plan_up(
        self,
        layout: MigrationLayout,
        target: str | None = None,
        allow_destructive: bool = False,
        ops: str | None = None,
        extensions: dict[str, str] | None = None,
    ) -> Awaitable[list[MigrationPlan]]: ...
    def migration_refresh(
        self, layout: MigrationLayout, allow_destructive: bool = False, extensions: dict[str, str] | None = None
    ) -> Awaitable[None]: ...
    def migration_plan_down(
        self,
        layout: MigrationLayout,
        steps: int = 1,
        target: str | None = None,
        force: bool = False,
        allow_destructive: bool = False,
        ops: tuple[str, str] | None = None,
        extensions: dict[str, str] | None = None,
    ) -> Awaitable[list[MigrationPlan]]: ...
    def migration_begin_group(
        self, plan: MigrationPlan, k: int, allow_destructive: bool = False
    ) -> Awaitable[Transaction | None]: ...
    def migration_run_item(self, tx: Transaction, plan: MigrationPlan, k: int, i: int) -> Awaitable[None]: ...
    def migration_finish_group(self, tx: Transaction, plan: MigrationPlan, k: int) -> Awaitable[None]: ...
    def migration_run_outside(self, plan: MigrationPlan, k: int, allow_destructive: bool = False) -> Awaitable[bool]: ...
    def migration_record_empty(self, plan: MigrationPlan) -> Awaitable[None]: ...
    def close(self) -> Awaitable[None]: ...

def connect(url: str, schema: Schema, max_connections: int = 10, disable: list[str] = ...) -> Awaitable[Engine]: ...

# Exact statically compiled packaging metadata, JSON ABI 1.
def profile_metadata() -> str: ...
