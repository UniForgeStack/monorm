//! Native engine behind the `monorm` Python package.
//!
//! Frontends send the schema once (`Schema(json)`) and then one IR document per
//! operation. Every operation is one FFI crossing returning an awaitable; results come
//! back as a list of tuples built in one pass, in schema field order.

#[cfg(feature = "admin")]
mod admin;
mod build;
mod convert;
mod errors;

#[cfg(any(
    all(feature = "profile-postgres", feature = "profile-sqlite"),
    all(feature = "profile-postgres", feature = "profile-combined"),
    all(feature = "profile-postgres", feature = "profile-tooling"),
    all(feature = "profile-sqlite", feature = "profile-combined"),
    all(feature = "profile-sqlite", feature = "profile-tooling"),
    all(feature = "profile-combined", feature = "profile-tooling")
))]
compile_error!("select exactly one named native profile; use a custom feature build for exact combinations");

use monorm_core::{ir, migrate, schema};

use std::path::PathBuf;
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple};
use pyo3::IntoPyObjectExt;

use crate::build::{Builder, Classes};
use crate::convert::{cell_to_py, py_to_value, PyParams};
use crate::errors::{db_err, engine_err, query_err, schema_err};
use monorm_core::dialect::Target;
use monorm_engine::db::{self, Driver, Executor};
use monorm_engine::exec::{self, Conflict, Outcome};
use monorm_engine::plan::{self, Planner};
use monorm_engine::migrate as engine_migrate;
use monorm_engine::{parse_op, protect};
use monorm_core::ir::Operation;

/// `"big_int"` or `"big_int[]"`: the declared type of a prepared parameter.
fn declared_type(name: &str) -> PyResult<ir::ValueType> {
    let (base, array) = match name.strip_suffix("[]") {
        Some(base) => (base, true),
        None => (name, false),
    };
    let ty: ir::ColType = serde_json::from_value(serde_json::Value::String(base.to_string()))
        .map_err(|_| query_err(format!("param() has no column type {name:?}")))?;
    Ok(ir::ValueType { ty, array, enum_idx: None })
}

fn prepared_read(schema: &schema::Schema, target: Target, op_json: &str, n: usize, declared: &[Option<String>],
    driver: Option<Arc<dyn Driver>>, classes: Arc<Classes>) -> PyResult<PreparedRead> {
    let op = parse_op(op_json).map_err(engine_err)?;
    let declared = declared.iter().map(|d| d.as_deref().map(declared_type).transpose()).collect::<PyResult<Vec<_>>>()?;
    let inner = monorm_engine::prepared::PreparedRead::prepare(schema, target, &op, n, &declared).map_err(engine_err)?;
    Ok(PreparedRead { inner: Arc::new(inner), driver, classes })
}

#[allow(clippy::too_many_arguments)]
fn prepared_write(schema: &Arc<schema::Schema>, target: Target, op_json: &str, n: usize, declared: &[Option<String>],
    driver: Option<Arc<dyn Driver>>, settings: Option<Vec<(String, String)>>, classes: Arc<Classes>) -> PyResult<PreparedWrite> {
    let op = parse_op(op_json).map_err(engine_err)?;
    let declared = declared.iter().map(|d| d.as_deref().map(declared_type).transpose()).collect::<PyResult<Vec<_>>>()?;
    let inner = monorm_engine::prepared_write::PreparedWrite::prepare(schema, target, &op, n, &declared).map_err(engine_err)?;
    let writable = protect::Writable::operation(schema, &op).map_err(engine_err)?;
    Ok(PreparedWrite { inner: Arc::new(inner), schema: schema.clone(), writable, driver, settings, classes })
}

/// The held write of rows. `options` is the insert options JSON (`kind` "insert"), or
/// `{"filters": ..., "model_fields": ..., "without_defaults": ...}` (`kind` "update_many").
#[allow(clippy::too_many_arguments)]
fn prepared_rows(schema: &Arc<schema::Schema>, target: Target, kind: &str, model: &str, fields: Vec<String>, options: &str,
    returning: bool, batch_size: Option<usize>, n: usize, declared: &[Option<String>],
    driver: Option<Arc<dyn Driver>>, settings: Option<Vec<(String, String)>>, classes: Arc<Classes>) -> PyResult<PreparedRows> {
    use monorm_engine::prepared_write::RowsSpec;
    let declared = declared.iter().map(|d| d.as_deref().map(declared_type).transpose()).collect::<PyResult<Vec<_>>>()?;
    let spec = RowsSpec::from_options(kind, model, fields, options, returning, batch_size, n, declared).map_err(engine_err)?;
    let writable = protect::Writable::rows(schema, &spec).map_err(engine_err)?;
    let inner = monorm_engine::prepared_write::PreparedRows::prepare(schema.clone(), target, spec).map_err(engine_err)?;
    Ok(PreparedRows { inner: Arc::new(inner), schema: schema.clone(), writable, driver, settings, classes })
}

fn inspect_operation(schema: &schema::Schema, target: Target, op_json: &str, params: &[Bound<'_, PyAny>]) -> PyResult<String> {
    let op = parse_op(op_json).map_err(engine_err)?;
    let plan = Planner::plan(schema, target, &op, &PyParams(params)).map_err(engine_err)?;
    inspection_json(monorm_engine::inspect::Inspection::plans(&[plan], false))
}
fn inspection_json(result: monorm_engine::inspect::Inspection) -> PyResult<String> {
    serde_json::to_string(&result).map_err(|e| query_err(e.to_string()))
}
#[allow(clippy::too_many_arguments)]
fn inspect_insert(schema: &schema::Schema, target: Target, model: &str, fields: &[String], rows: &Bound<'_, PyList>,
    options: &str, params: &[Bound<'_, PyAny>], batch_size: Option<usize>, returning: bool) -> PyResult<String> {
    let opts: monorm_engine::inspect::InsertOptions = serde_json::from_str(options).map_err(|e| query_err(e.to_string()))?;
    let conflict = opts.conflict.map(|target| match opts.update {
        Some(update) => Conflict::Update { target, index: monorm_engine::exec::index_target(opts.indexes), update, set: opts.set },
        None => Conflict::Nothing { target, index: monorm_engine::exec::index_target(opts.indexes) },
    });
    let values = convert_rows(schema, model, fields, rows, true)?;
    let params = monorm_engine::params::Scoped { params: &PyParams(params), scope: &opts.scope };
    let plans = exec::plan_inserts(schema, target, model, fields, values, conflict, &params, batch_size, returning, opts.model_fields.as_deref(), &opts.without_defaults).map_err(engine_err)?;
    let batching = plans.len() > 1;
    inspection_json(monorm_engine::inspect::Inspection::plans(&plans, batching))
}
#[allow(clippy::too_many_arguments)]
fn inspect_updates(schema: &schema::Schema, target: Target, model: &str, fields: &[String], rows: &Bound<'_, PyList>,
    filters_json: &str, params: &[Bound<'_, PyAny>], batch_size: Option<usize>, returning: bool, model_fields: Option<Vec<String>>, without_defaults: &str, many: &ManyArg<'_>) -> PyResult<String> {
    let (stmts, _) = update_many_plan(schema, target, model, fields, rows, filters_json, params, returning, model_fields.as_deref(), batch_size, without_defaults, &many_extras(many)?)?;
    let batching = stmts.len() > 1;
    inspection_json(monorm_engine::inspect::Inspection::new(stmts.into_iter().map(|s| {
        use sea_query::QueryStatementBuilder;
        monorm_engine::inspect::statement(&s.into_sub_query_statement(), batching)
    }).collect()))
}

/// Marker for "use the column's server default" in insert rows.
#[pyclass(frozen, module = "monorm._native", name = "_Default")]
struct DefaultMarker;

#[pymethods]
impl DefaultMarker {
    fn __repr__(&self) -> &'static str {
        "DEFAULT"
    }
}

/// `rows` (sequences aligned with `fields`) as bind values of the fields' types; the
/// `DEFAULT` marker (when `defaults`) becomes `None`.
fn convert_rows(
    schema: &schema::Schema,
    model: &str,
    fields: &[String],
    rows: &Bound<'_, PyList>,
    defaults: bool,
) -> PyResult<Vec<Vec<Option<sea_query::Value>>>> {
    let types = exec::field_types(schema, model, fields).map_err(engine_err)?;
    convert_cells(&types, rows, defaults)
}

/// `rows` as bind values of `types`; the `DEFAULT` marker (when `defaults`) becomes `None`.
fn convert_cells(types: &[ir::ValueType], rows: &Bound<'_, PyList>, defaults: bool) -> PyResult<Vec<Vec<Option<sea_query::Value>>>> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows.iter() {
        let mut values = Vec::with_capacity(types.len());
        for item in row.try_iter()? {
            let item = item?;
            let ty = types.get(values.len()).copied();
            values.push(if defaults && item.is_instance_of::<DefaultMarker>() {
                None
            } else {
                Some(py_to_value(&item, ty)?)
            });
        }
        if values.len() != types.len() {
            return Err(query_err("row length does not match fields".into()));
        }
        out.push(values);
    }
    Ok(out)
}

/// `update_many`'s statements (see `monorm_engine::exec::plan_update_many_with`).
#[allow(clippy::too_many_arguments)]
fn update_many_plan<'py>(
    schema: &schema::Schema,
    target: Target,
    model: &str,
    fields: &[String],
    rows: &Bound<'py, PyList>,
    filters_json: &str,
    params: &[Bound<'py, PyAny>],
    returning: bool,
    model_fields: Option<&[String]>,
    batch_size: Option<usize>,
    without_defaults: &str,
    extras: &exec::ManyExtras,
) -> PyResult<(Vec<sea_query::UpdateStatement>, exec::UpdateMany)> {
    let values = convert_rows(schema, model, fields, rows, false)?
        .into_iter()
        .map(|r| r.into_iter().map(|v| v.expect("no DEFAULT in update_many")).collect())
        .collect();
    let (filters, scope) = monorm_engine::params::scoped_filters(filters_json).map_err(engine_err)?;
    let params = monorm_engine::params::Scoped { params: &PyParams(params), scope: &scope };
    exec::plan_update_many_with(schema, target, model, fields, values, extras, &filters, &params, returning, model_fields, batch_size, &serde_json::from_str(without_defaults).map_err(|e| query_err(format!("invalid bypass: {e}")))?)
        .map_err(engine_err)
}

/// What an `update_many` adds to its plain rows: `(json, shape_of, slots)`. The JSON is
/// `{"update_values": [...], "shapes": [[expression or null per field], ...]}`; row `i` has shape
/// `shapes[shape_of[i]]` and the slot values `slots[i]`.
type ManyArg<'py> = Option<(String, Vec<usize>, Bound<'py, PyList>)>;

fn many_extras(many: &ManyArg<'_>) -> PyResult<exec::ManyExtras> {
    let Some((json, shape_of, slots)) = many else { return Ok(Default::default()) };
    let slots = (0..shape_of.len())
        .map(|i| slots.get_item(i)?.try_iter()?.map(|v| py_to_value(&v?, None)).collect::<PyResult<Vec<_>>>())
        .collect::<PyResult<Vec<_>>>()?;
    exec::ManyExtras::from_json(json, shape_of, slots).map_err(engine_err)
}

/// The compiled schema. Usable without a connection, e.g. to render SQL.
#[pyclass(frozen, module = "monorm._native", name = "Schema")]
struct PySchema {
    inner: Arc<schema::Schema>,
    classes: Arc<Classes>,
    migrations: Arc<Migratable>,
}

/// The logical stage of one compile. It stays opaque to Python, which only hands it back to `Schema`.
#[pyclass(frozen, module = "monorm._native", name = "Staged")]
struct PyStaged {
    project: Arc<migrate::logical::Project>,
}

/// What the migration commands lower from. A schema file compiles to it for each dialect. The
/// schema of a registry carries one stage only, so its project is built on first use.
struct Migratable {
    project: std::sync::OnceLock<Result<Arc<migrate::logical::Project>, String>>,
    source: Option<ir::SchemaIr>,
}

impl Migratable {
    fn ready(project: Arc<migrate::logical::Project>) -> Self {
        Migratable { project: std::sync::OnceLock::from(Ok(project)), source: None }
    }

    fn of_ir(ir: ir::SchemaIr) -> Self {
        Migratable { project: std::sync::OnceLock::new(), source: Some(ir) }
    }

    fn project(&self) -> PyResult<Arc<migrate::logical::Project>> {
        let built = self.project.get_or_init(|| match &self.source {
            Some(ir) => migrate::logical::Project::of_lowered(ir).map(Arc::new),
            None => Err("this schema carries no logical stage".into()),
        });
        built.clone().map_err(schema_err)
    }
}

impl PySchema {
    fn build(py: Python<'_>, mut ir: ir::SchemaIr, classes: Option<&Bound<'_, PyDict>>, packages: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, project: Option<Arc<migrate::logical::Project>>) -> PyResult<Self> {
        monorm_core::behavior::prepare(&mut ir, Some("python")).map_err(schema_err)?;
        let migrations = match project {
            Some(project) => Migratable::ready(project),
            None => Migratable::of_ir(ir.clone()),
        };
        let inner = match &packages {
            Some(packages) => schema::Schema::from_ir_with_packages(ir, packages),
            None => schema::Schema::from_ir_unbound(ir),
        }
        .map_err(schema_err)?;
        db::require_dialect(inner.dialect).map_err(db_err)?;
        let classes = match classes {
            Some(c) => Classes::new(py, &inner, c)?,
            None => Classes::empty(),
        };
        Ok(PySchema { inner: Arc::new(inner), classes: Arc::new(classes), migrations: Arc::new(migrations) })
    }
}

#[pymethods]
impl PySchema {
    /// `classes` maps model names to the classes queries build instances of.
    #[new]
    /// `packages` maps an extension id to its package directory, for the libraries that the hook bindings name.
    /// Without `packages` the hook bindings stay unresolved: migrations and code generation need no library.
    /// `staged` is the logical stage that the compile of `schema_json` left: migrations lower from it, so the SQL that the compiler and the extensions made stays portable.
    #[pyo3(signature = (schema_json, classes = None, packages = None, staged = None))]
    fn new(py: Python<'_>, schema_json: &str, classes: Option<&Bound<'_, PyDict>>, packages: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, staged: Option<&PyStaged>) -> PyResult<Self> {
        let ir: ir::SchemaIr =
            ir::SchemaIr::from_json(schema_json).map_err(schema_err)?;
        Self::build(py, ir, classes, packages, staged.map(|s| s.project.clone()))
    }

    /// The schema file `path`, compiled for its own dialect and checked on each other one: it carries the
    /// logical form that migrations lower from.
    #[staticmethod]
    #[pyo3(signature = (path, apps = None, extensions = None))]
    fn from_file(py: Python<'_>, path: &str, apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>) -> PyResult<Self> {
        let installed = installed(apps, extensions, None)?;
        let compiled = migrate::dialects::compile(std::path::Path::new(path), &installed).map_err(schema_err)?;
        emit_warnings(py, &compiled.compiled)?;
        let category = py.get_type::<errors::SchemaWarning>();
        for warning in &compiled.warnings {
            let message = std::ffi::CString::new(warning.replace('\0', "")).unwrap_or_default();
            PyErr::warn(py, &category, &message, 1)?;
        }
        let (ir, _) = monorm_core::dsl::check(compiled.compiled.ir).map_err(schema_err)?;
        Self::build(py, ir, None, None, Some(Arc::new(compiled.project)))
    }

    /// `Engine.prepare_read` without a connection: `sql()` and `inspect()` only.
    fn prepare_read(&self, op_json: &str, n: usize, declared: Vec<Option<String>>) -> PyResult<PreparedRead> {
        prepared_read(&self.inner, Target::new(self.inner.dialect), op_json, n, &declared, None, self.classes.clone())
    }

    /// `Engine.prepare_write` without a connection.
    fn prepare_write(&self, op_json: &str, n: usize, declared: Vec<Option<String>>) -> PyResult<PreparedWrite> {
        prepared_write(&self.inner, Target::new(self.inner.dialect), op_json, n, &declared, None, None, self.classes.clone())
    }

    /// `Engine.prepare_insert` without a connection.
    #[pyo3(signature = (model, fields, options, n, declared, returning = false, batch_size = None))]
    #[allow(clippy::too_many_arguments)]
    fn prepare_insert(&self, model: &str, fields: Vec<String>, options: &str, n: usize, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<usize>) -> PyResult<PreparedRows> {
        prepared_rows(&self.inner, Target::new(self.inner.dialect), "insert", model, fields, options, returning, batch_size, n, &declared, None, None, self.classes.clone())
    }

    /// `Engine.prepare_update_many` without a connection.
    #[pyo3(signature = (model, fields, options, n, declared, returning = false, batch_size = None))]
    #[allow(clippy::too_many_arguments)]
    fn prepare_update_many(&self, model: &str, fields: Vec<String>, options: &str, n: usize, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<usize>) -> PyResult<PreparedRows> {
        prepared_rows(&self.inner, Target::new(self.inner.dialect), "update_many", model, fields, options, returning, batch_size, n, &declared, None, None, self.classes.clone())
    }

    /// Converts and plans a single-row insert without SQL or I/O (`monorm.hooks.prepare_insert`).
    /// `allowed`: the write protection check runs here too, before a caller's own I/O.
    fn validate_insert(&self, model: &str, fields: Vec<String>, rows: &Bound<'_, PyList>, allowed: Vec<String>) -> PyResult<()> {
        protect::Writable::insert(&self.inner, model, None).and_then(|check| check.check(&self.inner, &allowed)).map_err(engine_err)?;
        let values = convert_rows(&self.inner, model, &fields, rows, true)?;
        exec::plan_insert(&self.inner, Target::new(self.inner.dialect), model, &fields, values, None, &monorm_engine::NoParams, &ir::Bypass::default()).map_err(engine_err)?;
        Ok(())
    }

    /// Plans an update without SQL or I/O; true when its filters pin one row by a
    /// non-null primary key or unique field (`monorm.hooks.prepare_update`).
    fn unique_row_update(&self, op_json: &str, params: Vec<Bound<'_, PyAny>>, allowed: Vec<String>) -> PyResult<bool> {
        let op = parse_op(op_json).map_err(engine_err)?;
        protect::Writable::operation(&self.inner, &op).and_then(|check| check.check(&self.inner, &allowed)).map_err(engine_err)?;
        plan::unique_row_update(&self.inner, Target::new(self.inner.dialect), &op, &PyParams(&params)).map_err(engine_err)
    }

    /// Planner inspection without executing or observing any statements.
    fn inspect(&self, op_json: &str, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
        inspect_operation(&self.inner, Target::new(self.inner.dialect), op_json, &params)
    }

    #[pyo3(signature = (model, fields, rows, options, params, batch_size = None, returning = false))]
    #[allow(clippy::too_many_arguments)]
    fn inspect_insert(&self, model: &str, fields: Vec<String>, rows: &Bound<'_, PyList>, options: &str,
        params: Vec<Bound<'_, PyAny>>, batch_size: Option<usize>, returning: bool) -> PyResult<String> {
        inspect_insert(&self.inner, Target::new(self.inner.dialect), model, &fields, rows, options, &params, batch_size, returning)
    }

    #[pyo3(signature = (model, fields, rows, filters_json, params, batch_size = None, returning = false, model_fields = None, without_defaults = "false", many = None))]
    #[allow(clippy::too_many_arguments)]
    fn inspect_update_many(&self, model: &str, fields: Vec<String>, rows: &Bound<'_, PyList>, filters_json: &str,
        params: Vec<Bound<'_, PyAny>>, batch_size: Option<usize>, returning: bool, model_fields: Option<Vec<String>>, without_defaults: &str, many: ManyArg<'_>) -> PyResult<String> {
        inspect_updates(&self.inner, Target::new(self.inner.dialect), model, &fields, rows, filters_json, &params, batch_size, returning, model_fields, without_defaults, &many)
    }

    /// SQL for an operation with parameters inlined. For debugging and tests only.
    fn sql(&self, op_json: &str, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
        let op = parse_op(op_json).map_err(engine_err)?;
        let target = Target::new(self.inner.dialect);
        let plan = Planner::plan(&self.inner, target, &op, &PyParams(&params)).map_err(engine_err)?;
        Ok(exec::sql(target, &plan))
    }

    /// SQL for an operation with its parameter placeholders: the statement shape.
    fn statement(&self, op_json: &str, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
        let op = parse_op(op_json).map_err(engine_err)?;
        let target = Target::new(self.inner.dialect);
        let plan = Planner::plan(&self.inner, target, &op, &PyParams(&params)).map_err(engine_err)?;
        Ok(exec::statement(target, &plan))
    }

    /// The SQL of `update_many` (one statement per batch), parameters inlined. For
    /// debugging and tests; `disable` switches capabilities off as in `connect`.
    #[pyo3(signature = (model, fields, rows, filters_json = "[]", params = vec![], batch_size = None, disable = vec![], many = None))]
    #[allow(clippy::too_many_arguments)]
    fn update_many_sql<'py>(
        &self,
        model: &str,
        fields: Vec<String>,
        rows: &Bound<'py, PyList>,
        filters_json: &str,
        params: Vec<Bound<'py, PyAny>>,
        batch_size: Option<usize>,
        disable: Vec<String>,
        many: ManyArg<'py>,
    ) -> PyResult<Vec<String>> {
        let target = Target::new(self.inner.dialect).without(&disable).map_err(query_err)?;
        let (stmts, _) =
            update_many_plan(&self.inner, target, model, &fields, rows, filters_json, &params, false, None, batch_size, "false", &many_extras(&many)?)?;
        Ok(stmts.iter().map(|s| db::to_string(target.dialect, s)).collect())
    }

    /// Idempotent DDL for the whole schema, in dependency order.
    fn ddl(&self) -> PyResult<Vec<String>> {
        migrate::create_all(&self.inner).map_err(schema_err)
    }

    /// The static read flags of each model (JSON `{model: {filtered, fields, related}}`).
    fn read_flags(&self) -> String {
        monorm_engine::plan::read_flags_json(&self.inner).to_string()
    }

    /// The order the engine uses for a select IR document (JSON `[{field, desc, nulls}]`).
    fn effective_order(&self, select_json: &str) -> PyResult<String> {
        monorm_engine::plan::effective_order_json(&self.inner, select_json).map(|v| v.to_string()).map_err(engine_err)
    }

    /// The filter defaults of a select IR document (JSON `[{source, name, expr, active}]`).
    fn current_filter(&self, select_json: &str) -> PyResult<String> {
        monorm_engine::plan::current_filter_json(&self.inner, select_json).map(|v| v.to_string()).map_err(engine_err)
    }

    /// The next migration for the migrations directory `dir`, without writing anything:
    /// `(name, [(summary, warning, destructive, atomic)])`; no operations when nothing changed.
    /// `template` is the `name` setting.
    #[pyo3(signature = (dir, template = None, online = false, name = None))]
    #[allow(clippy::type_complexity)]
    fn plan_migration(&self, dir: &str, template: Option<&str>, online: bool, name: Option<&str>) -> PyResult<(String, Vec<(String, Option<String>, bool, bool)>)> {
        let template = name_template(template)?;
        let opts = migrate::files::MakeOptions { name, template: &template, online, ..Default::default() };
        let (name, file) = migrate::files::next(std::path::Path::new(dir), &*self.migrations.project()?, &opts).map_err(schema_err)?;
        Ok((name, file.operations.iter().map(|o| (o.summary(), o.warning(), o.destructive(), o.atomic)).collect()))
    }

    /// Writes the next migration into `dir`; returns its name, or `None` when nothing changed
    /// (and not `empty`). With `baseline` a second migration follows when the database holds a rule
    /// that a trigger replaces: it drops the rule and creates the trigger.
    #[pyo3(signature = (dir, name = None, empty = false, online = false, baseline = false, template = None))]
    fn make_migration(&self, dir: &str, name: Option<&str>, empty: bool, online: bool, baseline: bool, template: Option<&str>) -> PyResult<Option<String>> {
        let template = name_template(template)?;
        let opts = migrate::files::MakeOptions { name, template: &template, empty, online };
        let project = self.migrations.project()?;
        let made = migrate::files::make(std::path::Path::new(dir), &project, &opts).map_err(schema_err)?;
        if baseline {
            migrate::files::make_baseline_rules(std::path::Path::new(dir), &project, &template).map_err(schema_err)?;
        }
        Ok(made.map(|(entry, _)| entry.name))
    }

    /// Folds the migrations of `dir` up to `to` into one file that lists them in `replaces`: `(name, path)`.
    #[pyo3(signature = (dir, to, name = None, template = None))]
    fn squash_migration(&self, dir: &str, to: &str, name: Option<&str>, template: Option<&str>) -> PyResult<(String, std::path::PathBuf)> {
        let template = name_template(template)?;
        let (entry, _) = migrate::files::squash(std::path::Path::new(dir), to, name, &template).map_err(errors::MigrationError::new_err)?;
        Ok((entry.name, entry.path))
    }

    /// The numbered operations of the migration `name` of `dir` with their SQL for this schema's dialect
    /// (what `sqlmigrate` prints).
    #[pyo3(signature = (dir, name, down = false, dialect = None))]
    fn sqlmigrate(&self, dir: &str, name: &str, down: bool, dialect: Option<&str>) -> PyResult<String> {
        let direction = if down { migrate::render::Direction::Down } else { migrate::render::Direction::Up };
        let project = self.migrations.project()?;
        let lowering = project.lowering.for_dialect_name(dialect).map_err(schema_err)?;
        migrate::render_migration(&lowering, std::path::Path::new(dir), name, direction).map_err(schema_err)
    }
}

fn name_template(template: Option<&str>) -> PyResult<migrate::files::NameTemplate> {
    match template {
        Some(t) => migrate::files::NameTemplate::parse(t).map_err(schema_err),
        None => Ok(Default::default()),
    }
}

/// What a rollback names: the migrations to revert, and an `--ops` slice of one migration.
fn down_args(steps: usize, target: Option<String>, ops: Option<(String, String)>) -> PyResult<(engine_migrate::Down, Option<(String, engine_migrate::Slice)>)> {
    let down = match target {
        Some(t) => engine_migrate::Down::To(t),
        None => engine_migrate::Down::Steps(steps),
    };
    let slice = ops.map(|(name, text)| engine_migrate::parse_slice(&text).map(|s| (name, s))).transpose().map_err(engine_err)?;
    Ok((down, slice))
}

/// The work of one migration in one direction: the transaction groups to run (see `monorm_engine::migrate::Plan`).
#[pyclass(frozen, module = "monorm._native")]
struct MigrationPlan {
    inner: Arc<engine_migrate::Plan>,
}

#[pymethods]
impl MigrationPlan {
    #[getter]
    fn name(&self) -> String {
        self.inner.migration.name.clone()
    }

    #[getter]
    fn path(&self) -> PathBuf {
        self.inner.migration.path.clone()
    }

    #[getter]
    fn direction(&self) -> &'static str {
        match self.inner.direction {
            migrate::render::Direction::Up => "up",
            migrate::render::Direction::Down => "down",
        }
    }

    /// The error text starts with this.
    #[getter]
    fn what(&self) -> String {
        self.inner.what.clone()
    }

    /// `[(atomic, [(first, last, entry, tables)])]`: for each group whether it runs in a transaction, and its
    /// items, `entry` being the `file:function` of a code item (`None` for SQL) and `tables` the final table
    /// name of each model, by model identity, at that item (empty for SQL).
    #[getter]
    #[allow(clippy::type_complexity)]
    fn groups(&self) -> Vec<(bool, Vec<(usize, usize, Option<String>, std::collections::BTreeMap<String, String>)>)> {
        self.inner
            .rendered
            .groups
            .iter()
            .map(|g| {
                let items = g
                    .items
                    .iter()
                    .map(|i| {
                        let (entry, tables) = match &i.body {
                            migrate::render::Body::Code(c) => (engine_migrate::Host::Python.entry(c).map(str::to_owned), c.tables.clone()),
                            migrate::render::Body::Sql(_) => (None, Default::default()),
                        };
                        (i.first, i.last, entry, tables)
                    })
                    .collect();
                (g.atomic, items)
            })
            .collect()
    }
}

/// A database transaction (or savepoint, when nested).
#[pyclass(frozen, module = "monorm._native")]
struct Transaction {
    inner: Arc<dyn db::Transaction>,
    failure: std::sync::Mutex<Option<(String, Py<PyAny>)>>,
}

#[pymethods]
impl Transaction {
    fn commit<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let tx = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move { tx.commit().await.map_err(db_err) })
    }

    fn rollback<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let tx = self.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move { tx.rollback().await.map_err(db_err) })
    }

    /// Marks the transaction failed, as if a statement had failed with `message`.
    #[pyo3(signature = (message, cause = None))]
    fn mark_failed(&self, message: String, cause: Option<Py<PyAny>>) {
        self.inner.mark_failed(db::DbError::other(message.clone()));
        let mut failure = self.failure.lock().unwrap();
        if failure.is_none() {
            if let Some(cause) = cause {
                *failure = Some((message, cause));
            }
        }
    }

    fn __traverse__(&self, visit: pyo3::class::gc::PyVisit<'_>) -> Result<(), pyo3::class::gc::PyTraverseError> {
        if let Some((_, cause)) = &*self.failure.lock().unwrap() {
            visit.call(cause)?;
        }
        Ok(())
    }

    fn __clear__(&self) {
        let failure = self.failure.lock().unwrap().take();
        drop(failure);
    }

    /// Restores an application exception only when the engine reports its string mark,
    /// leaving an earlier database failure's cause intact.
    fn restore_cause(&self, error: &Bound<'_, PyAny>) -> PyResult<()> {
        let failure = self.failure.lock().unwrap().as_ref()
            .map(|(message, original)| (message.clone(), original.clone_ref(error.py())));
        if let Some((message, original)) = failure {
            if error.is_instance_of::<errors::TransactionAborted>() {
                let cause = error.getattr("__cause__")?;
                if cause.get_type().is(error.py().get_type::<errors::DatabaseError>())
                    && cause.str()?.to_str()? == message
                {
                    error.setattr("__cause__", original)?;
                }
            }
        }
        Ok(())
    }
}

/// The statements of the engine calls it is passed to, drained by `take()`.
#[pyclass(frozen, module = "monorm._native")]
struct Trace(monorm_engine::trace::Trace);

#[pymethods]
impl Trace {
    #[new]
    fn new() -> Self {
        Trace(monorm_engine::trace::Trace::new())
    }

    /// `(sql, start, duration, rows, error, settings)` per statement, oldest first: `start` in
    /// Unix seconds, `duration` in seconds, `settings` the `(name, value)` pairs in force.
    /// The trace is empty afterwards.
    #[allow(clippy::type_complexity)]
    fn take(&self) -> Vec<(String, f64, f64, u64, Option<String>, Vec<(String, String)>)> {
        self.0
            .take()
            .into_iter()
            .map(|e| {
                let start = e.start.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
                (e.sql, start, e.duration.as_secs_f64(), e.rows, e.error, e.settings)
            })
            .collect()
    }
}

/// A held session advisory lock (`db.lock(..., session=True)`).
#[pyclass(frozen, module = "monorm._native")]
struct SessionLock {
    inner: Arc<dyn db::SessionLock>,
    unlock: String,
}

#[pymethods]
impl SessionLock {
    #[pyo3(signature = (trace = None))]
    fn release<'py>(&self, py: Python<'py>, trace: Option<&Bound<'py, Trace>>) -> PyResult<Bound<'py, PyAny>> {
        let lock = self.inner.clone();
        let (sql, trace) = (self.unlock.clone(), trace.map(|t| t.get().0.clone()));
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            monorm_engine::trace::timed(trace.as_ref(), sql, lock.release(), |_| 1).await.map_err(db_err)
        })
    }
}

/// A read planned once (`Engine.prepare_read`): the SQL text and the slot map live in Rust.
#[pyclass(frozen, module = "monorm._native")]
struct PreparedRead {
    inner: Arc<monorm_engine::prepared::PreparedRead>,
    /// None on a schema without a connection: `sql()` and `inspect()` only.
    driver: Option<Arc<dyn Driver>>,
    classes: Arc<Classes>,
}

#[pymethods]
impl PreparedRead {
    /// Converts `params` and runs the held statement, in `tx` when given.
    #[pyo3(signature = (params, tx = None, row_cls = None, db = None, trace = None))]
    fn run<'py>(
        &self,
        py: Python<'py>,
        params: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        row_cls: Option<Bound<'py, PyAny>>,
        db: Option<Bound<'py, PyAny>>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let call = self.inner.call(&PyParams(&params)).map_err(engine_err)?;
        let inner = self.inner.clone();
        let conn: Arc<dyn Executor> = match (tx, &self.driver) {
            (Some(tx), _) => tx.get().inner.clone(),
            (None, Some(driver)) => driver.clone(),
            (None, None) => return Err(query_err("the schema has no connection".into())),
        };
        let conn = monorm_engine::trace::wrap(conn, trace.map(|t| &t.get().0));
        let classes = self.classes.clone();
        let row_cls = row_cls.map(Bound::unbind);
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = inner.run(conn.as_ref(), call).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, row_cls))
        })
    }

    /// The statement of a call with its values inlined.
    fn sql(&self, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
        let call = self.inner.call(&PyParams(&params)).map_err(engine_err)?;
        Ok(self.inner.sql(&call))
    }

    fn inspect(&self) -> String {
        self.inner.inspection().to_string()
    }
}

/// An update or a delete planned once (`Engine.prepare_write`).
#[pyclass(frozen, module = "monorm._native")]
struct PreparedWrite {
    inner: Arc<monorm_engine::prepared_write::PreparedWrite>,
    schema: Arc<schema::Schema>,
    writable: protect::Writable,
    driver: Option<Arc<dyn Driver>>,
    settings: Option<Vec<(String, String)>>,
    classes: Arc<Classes>,
}

#[pymethods]
impl PreparedWrite {
    /// Checks the write guard (`allowed`), converts `params` and runs the held statement,
    /// in `tx` when given.
    #[pyo3(signature = (params, tx = None, row_cls = None, db = None, allowed = vec![], trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn run<'py>(
        &self,
        py: Python<'py>,
        params: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        row_cls: Option<Bound<'py, PyAny>>,
        db: Option<Bound<'py, PyAny>>,
        allowed: Vec<String>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.writable.check(&self.schema, &allowed).map_err(engine_err)?;
        let call = self.inner.call(&PyParams(&params)).map_err(engine_err)?;
        let inner = self.inner.clone();
        let conn: Arc<dyn Executor> = match (tx, &self.driver, &self.settings) {
            (Some(tx), _, Some(settings)) => db::SettingsTx::wrap(tx.get().inner.clone(), settings.clone()),
            (Some(tx), _, None) => tx.get().inner.clone(),
            (None, Some(driver), _) => driver.clone(),
            (None, None, _) => return Err(query_err("the schema has no connection".into())),
        };
        let conn = monorm_engine::trace::wrap(conn, trace.map(|t| &t.get().0));
        let classes = self.classes.clone();
        let row_cls = row_cls.map(Bound::unbind);
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = inner.run(conn.as_ref(), call).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, row_cls))
        })
    }

    /// The statement of a call with its values inlined.
    fn sql(&self, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
        let call = self.inner.call(&PyParams(&params)).map_err(engine_err)?;
        Ok(self.inner.sql(&call))
    }

    fn inspect(&self) -> String {
        self.inner.inspection().to_string()
    }
}

/// An insert or `update_many` of rows planned once (`Engine.prepare_insert`,
/// `Engine.prepare_update_many`): the statement for a row count is chosen per call.
#[pyclass(frozen, module = "monorm._native")]
struct PreparedRows {
    inner: Arc<monorm_engine::prepared_write::PreparedRows>,
    schema: Arc<schema::Schema>,
    writable: protect::Writable,
    driver: Option<Arc<dyn Driver>>,
    settings: Option<Vec<(String, String)>>,
    classes: Arc<Classes>,
}

#[pymethods]
impl PreparedRows {
    /// Checks the write guard (`allowed`), converts `rows` (sequences aligned with the
    /// fields) and runs the write. `params` holds the values the conflict `set` reads, then
    /// the scope values.
    #[pyo3(signature = (rows, params, tx = None, db = None, allowed = vec![], trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn run<'py>(
        &self,
        py: Python<'py>,
        rows: &Bound<'py, PyList>,
        params: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        db: Option<Bound<'py, PyAny>>,
        allowed: Vec<String>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.writable.check(&self.schema, &allowed).map_err(engine_err)?;
        let rows = convert_cells(self.inner.field_types(), rows, true)?;
        let conn: Arc<dyn Executor> = match (tx, &self.driver, &self.settings) {
            (Some(tx), _, Some(settings)) => db::SettingsTx::wrap(tx.get().inner.clone(), settings.clone()),
            (Some(tx), _, None) => tx.get().inner.clone(),
            (None, Some(driver), _) => driver.clone(),
            (None, None, _) => return Err(query_err("the schema has no connection".into())),
        };
        let own_tx = tx.is_none();
        let conn = monorm_engine::trace::wrap(conn, trace.map(|t| &t.get().0));
        let inner = self.inner.clone();
        let classes = self.classes.clone();
        let db = db.map(Bound::unbind);
        let call = inner.call(&PyParams(&params), rows).map_err(engine_err)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = inner.execute(conn.as_ref(), call, own_tx).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, None))
        })
    }
}

#[pyclass(frozen, module = "monorm._native")]
struct Engine {
    driver: Arc<dyn Driver>,
    target: Target,
    schema: Arc<schema::Schema>,
    classes: Arc<Classes>,
    migrations: Arc<Migratable>,
    /// The settings of a `with_settings` engine: a statement in a transaction runs with them
    /// in force, and a transaction that changed them puts the old ones back first.
    settings: Option<Vec<(String, String)>>,
}

impl Engine {
    /// The lowering of the schema's project, for the migration commands.
    fn lowering(&self) -> PyResult<migrate::logical::Lowering> {
        Ok(self.migrations.project()?.lowering.clone())
    }

    fn conn(&self, tx: Option<&Bound<'_, Transaction>>) -> Arc<dyn Executor> {
        match (tx, &self.settings) {
            (Some(tx), Some(settings)) => db::SettingsTx::wrap(tx.get().inner.clone(), settings.clone()),
            (Some(tx), None) => tx.get().inner.clone(),
            (None, _) => self.driver.clone(),
        }
    }

    /// `conn(tx)`, recording each statement into `trace` when given.
    fn traced(&self, tx: Option<&Bound<'_, Transaction>>, trace: Option<&Bound<'_, Trace>>) -> Arc<dyn Executor> {
        monorm_engine::trace::wrap(self.conn(tx), trace.map(|t| &t.get().0))
    }

    /// Runs `statements` in order, in one transaction (Postgres DDL is transactional),
    /// or inside `tx`.
    fn run_script<'py>(
        &self,
        py: Python<'py>,
        statements: Vec<String>,
        tx: Option<&Bound<'py, Transaction>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let conn = self.conn(tx);
        let in_tx = tx.is_some();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            exec::run_script(conn, statements, in_tx).await.map_err(engine_err)
        })
    }
}

#[pymethods]
impl Engine {
    /// Plans a read once (`op_json`: a select, count or exists) for `n` parameters, scope
    /// values included. `declared` holds a parameter's declared type (`"big_int"`, or
    /// `"big_int[]"` for a list) or None.
    fn prepare_read(&self, op_json: &str, n: usize, declared: Vec<Option<String>>) -> PyResult<PreparedRead> {
        prepared_read(&self.schema, self.target, op_json, n, &declared, Some(self.driver.clone()), self.classes.clone())
    }

    /// Plans an update or a delete once, for `n` parameters (scope values included).
    fn prepare_write(&self, op_json: &str, n: usize, declared: Vec<Option<String>>) -> PyResult<PreparedWrite> {
        prepared_write(&self.schema, self.target, op_json, n, &declared, Some(self.driver.clone()), self.settings.clone(), self.classes.clone())
    }

    /// Holds an insert of rows (`options`: the `inspect_insert` options JSON).
    #[pyo3(signature = (model, fields, options, n, declared, returning = false, batch_size = None))]
    #[allow(clippy::too_many_arguments)]
    fn prepare_insert(&self, model: &str, fields: Vec<String>, options: &str, n: usize, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<usize>) -> PyResult<PreparedRows> {
        prepared_rows(&self.schema, self.target, "insert", model, fields, options, returning, batch_size, n, &declared, Some(self.driver.clone()), self.settings.clone(), self.classes.clone())
    }

    /// Holds an `update_many` (`options`: `{"filters", "model_fields", "without_defaults"}`).
    #[pyo3(signature = (model, fields, options, n, declared, returning = false, batch_size = None))]
    #[allow(clippy::too_many_arguments)]
    fn prepare_update_many(&self, model: &str, fields: Vec<String>, options: &str, n: usize, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<usize>) -> PyResult<PreparedRows> {
        prepared_rows(&self.schema, self.target, "update_many", model, fields, options, returning, batch_size, n, &declared, Some(self.driver.clone()), self.settings.clone(), self.classes.clone())
    }

    /// Planner inspection without executing or observing any statements.
    fn inspect(&self, op_json: &str, params: Vec<Bound<'_, PyAny>>) -> PyResult<String> {
        inspect_operation(&self.schema, self.target, op_json, &params)
    }

    #[pyo3(signature = (model, fields, rows, options, params, batch_size = None, returning = false))]
    #[allow(clippy::too_many_arguments)]
    fn inspect_insert(&self, model: &str, fields: Vec<String>, rows: &Bound<'_, PyList>, options: &str,
        params: Vec<Bound<'_, PyAny>>, batch_size: Option<usize>, returning: bool) -> PyResult<String> {
        inspect_insert(&self.schema, self.target, model, &fields, rows, options, &params, batch_size, returning)
    }

    #[pyo3(signature = (model, fields, rows, filters_json, params, batch_size = None, returning = false, model_fields = None, without_defaults = "false", many = None))]
    #[allow(clippy::too_many_arguments)]
    fn inspect_update_many(&self, model: &str, fields: Vec<String>, rows: &Bound<'_, PyList>, filters_json: &str,
        params: Vec<Bound<'_, PyAny>>, batch_size: Option<usize>, returning: bool, model_fields: Option<Vec<String>>, without_defaults: &str, many: ManyArg<'_>) -> PyResult<String> {
        inspect_updates(&self.schema, self.target, model, &fields, rows, filters_json, &params, batch_size, returning, model_fields, without_defaults, &many)
    }


    /// Runs one query IR document. Returns, by operation: select -> a list of model
    /// instances (prefetched relations attached), or of `row_cls(values)` rows for
    /// `select(...)` columns; count -> int; exists -> bool; update / delete -> rows
    /// affected (with `returning` -> instances). Instances get `db` as `_db`.
    /// `allowed` names the models the current `allow_writes` scope allows to write.
    #[pyo3(signature = (op_json, params, tx = None, row_cls = None, db = None, allowed = vec![], trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn run<'py>(
        &self,
        py: Python<'py>,
        op_json: &str,
        params: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        row_cls: Option<Bound<'py, PyAny>>,
        db: Option<Bound<'py, PyAny>>,
        allowed: Vec<String>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let op = parse_op(op_json).map_err(engine_err)?;
        protect::Writable::operation(&self.schema, &op).and_then(|check| check.check(&self.schema, &allowed)).map_err(engine_err)?;
        let target = self.target;
        let plan = Planner::plan(&self.schema, target, &op, &PyParams(&params)).map_err(engine_err)?;
        let own_tx = tx.is_none();
        let conn = self.traced(tx, trace);
        let classes = self.classes.clone();
        let row_cls = row_cls.map(Bound::unbind);
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = exec::run_in(conn.as_ref(), target, plan, own_tx).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, row_cls))
        })
    }

    /// Loads the prefetches of a select IR onto `parents`, instances the caller has, with
    /// only the prefetch queries: `keys` names the root fields they read, `rows` holds
    /// those values per parent. Related instances get `db` as `_db`.
    #[pyo3(signature = (op_json, params, keys, rows, parents, tx = None, db = None, trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn prefetch<'py>(
        &self,
        py: Python<'py>,
        op_json: &str,
        params: Vec<Bound<'py, PyAny>>,
        keys: Vec<String>,
        rows: Vec<Vec<Bound<'py, PyAny>>>,
        parents: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        db: Option<Bound<'py, PyAny>>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let Operation::Select(q) = parse_op(op_json).map_err(engine_err)? else {
            return Err(query_err("prefetch() takes a select".into()));
        };
        let target = self.target;
        let plans = plan::plan_prefetch_only(&self.schema, target, &q, &PyParams(&params)).map_err(engine_err)?;
        let values = key_rows(&self.schema, &q.model, &keys, rows.len(), |r, i, ty| py_to_value(&rows[r][i], Some(ty)))?;
        let parents: Vec<Py<PyAny>> = parents.into_iter().map(Bound::unbind).collect();
        let conn = self.traced(tx, trace);
        let classes = self.classes.clone();
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = exec::prefetch(conn.as_ref(), target, Box::new(exec::ValueRows(values)), plans).await.map_err(engine_err)?;
            Python::attach(|py| prefetched_to_py(py, out, &classes, db, parents))
        })
    }

    /// `INSERT ... RETURNING` every column; returns the inserted rows as instances, or
    /// without `returning` the affected-row count.
    ///
    /// With `conflict` (unique field names) rows hitting that constraint update the
    /// `update` fields from the new row and apply the `set` assignments (JSON list of
    /// `{"field", "value"}` IR, parameters in `params`), or are skipped if `update` is
    /// None. `conflict_indexes` names the unique indexes whose predicates the conflict
    /// target carries (None: the index on exactly the conflict columns).
    /// Rows beyond the parameter limit, or beyond `batch_size`, go to further statements
    /// in one transaction (inside `tx` when given). `without_defaults` (JSON: `false`,
    /// `true` or a list of names) skips defaults of the model in the DO UPDATE condition.
    #[pyo3(signature = (model, fields, rows, conflict = None, update = None, set = None, params = vec![], tx = None, db = None, allowed = vec![], batch_size = None, conflict_indexes = None, trace = None, returning = true, scope = None, without_defaults = "false", model_fields = None))]
    #[allow(clippy::too_many_arguments)]
    fn insert<'py>(
        &self,
        py: Python<'py>,
        model: &str,
        fields: Vec<String>,
        rows: &Bound<'py, PyList>,
        conflict: Option<Vec<String>>,
        update: Option<Vec<String>>,
        set: Option<&str>,
        params: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        db: Option<Bound<'py, PyAny>>,
        allowed: Vec<String>,
        batch_size: Option<usize>,
        conflict_indexes: Option<Vec<String>>,
        trace: Option<&Bound<'py, Trace>>,
        returning: bool,
        scope: Option<&str>,
        without_defaults: &str,
        model_fields: Option<Vec<String>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let without_defaults: ir::Bypass = serde_json::from_str(without_defaults).map_err(|e| query_err(format!("invalid bypass: {e}")))?;
        let set: Vec<ir::Assignment> = match set {
            Some(json) => serde_json::from_str(json).map_err(|e| query_err(format!("invalid assignment IR: {e}")))?,
            None => vec![],
        };
        let index = monorm_engine::exec::index_target(conflict_indexes);
        let conflict = conflict.map(|target| match update {
            Some(update) => Conflict::Update { target, index, update, set },
            None => Conflict::Nothing { target, index },
        });
        protect::Writable::insert(&self.schema, model, conflict.as_ref()).and_then(|check| check.check(&self.schema, &allowed)).map_err(engine_err)?;
        let values = convert_rows(&self.schema, model, &fields, rows, true)?;
        let scope = serde_json::from_str(scope.unwrap_or("{}")).map_err(|e| query_err(format!("invalid scope IR: {e}")))?;
        let params = monorm_engine::params::Scoped { params: &PyParams(&params), scope: &scope };
        let plans =
            exec::plan_inserts(&self.schema, self.target, model, &fields, values, conflict, &params, batch_size, returning, model_fields.as_deref(), &without_defaults)
                .map_err(engine_err)?;
        let target = self.target;
        let conn = self.traced(tx, trace);
        let own_tx = tx.is_none();
        let classes = self.classes.clone();
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = exec::run_inserts(conn.as_ref(), target, plans, own_tx, returning).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, None))
        })
    }

    /// Bulk load with Postgres `COPY` (`insert_many(rows, copy=True)`); returns the number
    /// of rows written. `rows` are sequences aligned with `fields`.
    #[pyo3(signature = (model, fields, rows, tx = None, allowed = vec![], trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn copy_insert<'py>(
        &self,
        py: Python<'py>,
        model: &str,
        fields: Vec<String>,
        rows: &Bound<'py, PyList>,
        tx: Option<&Bound<'py, Transaction>>,
        allowed: Vec<String>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        protect::Writable::insert(&self.schema, model, None).and_then(|check| check.check(&self.schema, &allowed)).map_err(engine_err)?;
        let values = convert_rows(&self.schema, model, &fields, rows, true)?;
        let copy = exec::plan_copy(&self.schema, self.target, model, &fields, values).map_err(engine_err)?;
        let conn = self.traced(tx, trace);
        pyo3_async_runtimes::tokio::future_into_py(py, async move { exec::run_copy(conn.as_ref(), copy).await.map_err(engine_err) })
    }

    /// Attach local values to an existing shared-key parent.
    #[pyo3(signature = (model, parent_id, fields, rows, tx = None, db = None, allowed = vec![], trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn attach<'py>(&self, py: Python<'py>, model: &str, parent_id: &Bound<'py, PyAny>, fields: Vec<String>, rows: &Bound<'py, PyList>, tx: Option<&Bound<'py, Transaction>>, db: Option<Bound<'py, PyAny>>, allowed: Vec<String>, trace: Option<&Bound<'py, Trace>>) -> PyResult<Bound<'py, PyAny>> {
        protect::Writable::insert(&self.schema, model, None).and_then(|check| check.check(&self.schema, &allowed)).map_err(engine_err)?;
        let model_idx = self.schema.model_idx(model).map_err(schema_err)?;
        let identity = py_to_value(parent_id, Some(self.schema.model(model_idx).pk_field().value_type()))?;
        let values = convert_rows(&self.schema, model, &fields, rows, true)?;
        let plan = monorm_engine::multi_table::prepare_attach(&self.schema, self.target, model, identity, &fields, values).map_err(engine_err)?;
        let target = self.target;
        let own_tx = tx.is_none();
        let conn = self.traced(tx, trace);
        let classes = self.classes.clone();
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = monorm_engine::multi_table::run_insert(conn.as_ref(), target, plan, own_tx).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, None))
        })
    }

    /// Attach local values to several existing shared-key parents: `parent_ids[i]` owns `rows[i]`.
    #[pyo3(signature = (model, parent_ids, fields, rows, tx = None, db = None, allowed = vec![], trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn attach_many<'py>(&self, py: Python<'py>, model: &str, parent_ids: &Bound<'py, PyList>, fields: Vec<String>, rows: &Bound<'py, PyList>, tx: Option<&Bound<'py, Transaction>>, db: Option<Bound<'py, PyAny>>, allowed: Vec<String>, trace: Option<&Bound<'py, Trace>>) -> PyResult<Bound<'py, PyAny>> {
        protect::Writable::insert(&self.schema, model, None).and_then(|check| check.check(&self.schema, &allowed)).map_err(engine_err)?;
        let model_idx = self.schema.model_idx(model).map_err(schema_err)?;
        let key_type = self.schema.model(model_idx).pk_field().value_type();
        let identities = parent_ids.iter().map(|id| py_to_value(&id, Some(key_type))).collect::<PyResult<Vec<_>>>()?;
        let values = convert_rows(&self.schema, model, &fields, rows, true)?;
        if identities.len() != values.len() {
            return Err(pyo3::exceptions::PyValueError::new_err("attach_many: one parent id for each row"));
        }
        let plan = monorm_engine::multi_table::prepare_attach_many(&self.schema, self.target, model, &fields, identities.into_iter().zip(values).collect()).map_err(engine_err)?;
        let target = self.target;
        let own_tx = tx.is_none();
        let conn = self.traced(tx, trace);
        let classes = self.classes.clone();
        let db = db.map(Bound::unbind);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = monorm_engine::multi_table::run_insert(conn.as_ref(), target, plan, own_tx).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, None))
        })
    }

    /// Updates each row (a sequence aligned with `fields`, the primary key first) to its
    /// own values, among the rows matching `filters_json` (JSON list of filter IR, values
    /// in `params`). Big inputs run as several statements in one transaction (inside `tx`
    /// when given). Returns the number of rows updated, or the rows with `returning`.
    #[pyo3(signature = (model, fields, rows, filters_json, params, returning = false, batch_size = None, tx = None, db = None, without_defaults = "false", allowed = vec![], trace = None, model_fields = None, many = None))]
    #[allow(clippy::too_many_arguments)]
    fn update_many<'py>(
        &self,
        py: Python<'py>,
        model: &str,
        fields: Vec<String>,
        rows: &Bound<'py, PyList>,
        filters_json: &str,
        params: Vec<Bound<'py, PyAny>>,
        returning: bool,
        batch_size: Option<usize>,
        tx: Option<&Bound<'py, Transaction>>,
        db: Option<Bound<'py, PyAny>>,
        without_defaults: &str,
        allowed: Vec<String>,
        trace: Option<&Bound<'py, Trace>>,
        model_fields: Option<Vec<String>>,
        many: ManyArg<'py>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let extras = many_extras(&many)?;
        let written: Vec<String> = fields.iter().cloned().chain(extras.written()).collect();
        protect::Writable::update_many(&self.schema, model, &written).and_then(|check| check.check(&self.schema, &allowed)).map_err(engine_err)?;
        let classes = self.classes.clone();
        let db = db.map(Bound::unbind);
        let (_, um) = update_many_plan(
            &self.schema, self.target, model, &fields, rows, filters_json, &params, returning, model_fields.as_deref(), batch_size, without_defaults, &extras,
        )?;
        let conn = self.traced(tx, trace);
        let own_tx = tx.is_none();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = exec::run_update_many(conn.as_ref(), um, own_tx).await.map_err(engine_err)?;
            Python::attach(|py| outcome_to_py(py, out, &classes, db, None))
        })
    }

    /// Starts a transaction, or a savepoint inside `tx`. `isolation` and `timeout` (seconds)
    /// apply to an outer transaction only; a savepoint rejects them.
    #[pyo3(signature = (tx = None, isolation = None, timeout = None))]
    fn begin<'py>(
        &self, py: Python<'py>, tx: Option<&Bound<'py, Transaction>>, isolation: Option<String>, timeout: Option<f64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let conn = self.conn(tx);
        let outer = tx.is_none();
        if !outer && (isolation.is_some() || timeout.is_some()) {
            return Err(query_err("a nested transaction takes no isolation or timeout; it uses those of the outermost transaction".into()));
        }
        let options = db::TransactionOptions::parse(isolation.as_deref(), timeout).map_err(db_err)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let inner = if outer { db::begin_root(&*conn, options).await } else { conn.begin().await }.map_err(db_err)?;
            Ok(Transaction { inner, failure: Default::default() })
        })
    }

    /// Advisory lock on a validated integer key or UTF-8 name, returning a boolean.
    #[pyo3(signature = (key, name, exclusive, nowait, tx, trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn advisory_lock<'py>(
        &self, py: Python<'py>, key: i64, name: Option<&[u8]>,
        exclusive: bool, nowait: bool, tx: &Bound<'py, Transaction>, trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let key = name.map(monorm_engine::advisory::key).unwrap_or(key);
        let conn = self.traced(Some(tx), trace);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            conn.advisory_lock(key, exclusive, nowait).await.map_err(db_err)
        })
    }

    /// This engine on the same pool, with `set_config(name, value, true)` for each setting:
    /// a transaction starts with them, a statement outside one gets a transaction of its own
    /// in the same round trip, and a statement in a transaction that holds other values sets
    /// the changed ones first. `names` is the full set: a name left out goes back to `''`.
    fn with_settings(&self, names: Vec<String>, values: Vec<String>) -> Engine {
        let settings: Vec<(String, String)> = names.into_iter().zip(values).collect();
        let driver: Arc<dyn Driver> = Arc::new(db::WithSettings::new(self.driver.clone(), settings.clone()));
        Engine { driver, target: self.target, schema: self.schema.clone(), classes: self.classes.clone(), migrations: self.migrations.clone(), settings: Some(settings) }
    }

    /// True when a hook reads the scope: `scope()` then accepts any key.
    fn scope_keys_open(&self) -> bool {
        self.schema.scope_keys_open()
    }

    fn write_rule_skips(&self, models: Vec<String>) -> Vec<String> {
        self.schema.write_rule_skips(&models)
    }

    /// The names that `skip_triggers()` accepts.
    fn skippable_triggers(&self) -> Vec<String> {
        self.schema.skippable_triggers().into_iter().collect()
    }

    /// The scope keys that this schema reads or writes: the keys `scope()` accepts.
    fn scope_keys(&self) -> Vec<String> {
        self.schema.scope_keys().into_iter().collect()
    }

    /// The scope keys that an object of the database reads, each with the setting that carries its value.
    fn published_scope_settings(&self) -> Vec<(String, String)> {
        self.schema.published_scope_settings().map(|(key, setting)| (key.to_owned(), setting)).collect()
    }

    /// The setting a hard delete sets to `'on'`; empty when the `[database]` table names none.
    fn hard_delete_setting(&self) -> String {
        self.schema.hard_delete_setting().to_owned()
    }

    /// The setting that lists the keys an `unscoped` block opens.
    fn bypass_setting(&self) -> String {
        self.schema.bypass_setting().to_owned()
    }

    /// True when the bypass has the value form: `unscoped()` with no key then opens every key.
    fn bypass_is_value(&self) -> bool {
        self.schema.bypass_is_value()
    }

    /// The text of the bypass setting for an `unscoped` block that opens `open`; an error when the form cannot open only those keys.
    fn bypass_text(&self, open: Vec<String>) -> PyResult<String> {
        self.schema.bypass_text(&open).map_err(pyo3::exceptions::PyValueError::new_err)
    }

    /// True when a scope key may hold a list of values (`scope_prefix` is set).
    fn scope_list_form(&self) -> bool {
        self.schema.scope_list_form()
    }

    /// The text of a list value for a scope setting; an error when the form has no list or an item cannot be sent.
    fn scope_list_text(&self, key: &str, items: Vec<String>) -> PyResult<String> {
        self.schema.scope_list_text(key, &items).map_err(pyo3::exceptions::PyValueError::new_err)
    }

    /// Session advisory lock on a pinned connection; `None` when it is not taken.
    #[pyo3(signature = (key, name, exclusive, nowait, timeout_ms = None, trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn session_lock<'py>(
        &self, py: Python<'py>, key: i64, name: Option<&[u8]>,
        exclusive: bool, nowait: bool, timeout_ms: Option<u64>, trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let key = name.map(monorm_engine::advisory::key).unwrap_or(key);
        let driver = self.driver.clone();
        let trace = trace.map(|t| t.get().0.clone());
        let sql = monorm_engine::advisory::session_sql(key, exclusive, nowait);
        let unlock = monorm_engine::advisory::unlock_sql(key, exclusive);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let taken = driver.session_lock(key, exclusive, nowait, timeout_ms);
            let lock = monorm_engine::trace::timed(trace.as_ref(), sql, taken, |l| l.is_some() as u64).await.map_err(db_err)?;
            Ok(lock.map(|inner| SessionLock { inner, unlock }))
        })
    }

    /// Raw SQL escape hatch (one or more statements); returns rows affected.
    #[pyo3(signature = (sql, tx = None, trace = None))]
    fn execute<'py>(
        &self,
        py: Python<'py>,
        sql: String,
        tx: Option<&Bound<'py, Transaction>>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let conn = self.traced(tx, trace);
        pyo3_async_runtimes::tokio::future_into_py(py, async move { conn.batch(sql).await.map_err(db_err) })
    }

    /// The query plan of a read IR document (see `exec::explain`), as text.
    #[pyo3(signature = (op_json, params, analyze = false, tx = None, trace = None))]
    #[allow(clippy::too_many_arguments)]
    fn explain<'py>(
        &self,
        py: Python<'py>,
        op_json: &str,
        params: Vec<Bound<'py, PyAny>>,
        analyze: bool,
        tx: Option<&Bound<'py, Transaction>>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let op = parse_op(op_json).map_err(engine_err)?;
        let target = self.target;
        let plan = Planner::plan(&self.schema, target, &op, &PyParams(&params)).map_err(engine_err)?;
        let conn = self.traced(tx, trace);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            exec::explain(conn.as_ref(), target, &plan, analyze).await.map_err(engine_err)
        })
    }

    /// Raw SQL with parameters (types taken from the values); a list of dicts by
    /// column name, cells typed by the database.
    #[pyo3(signature = (sql, params, tx = None, trace = None))]
    fn fetch<'py>(
        &self,
        py: Python<'py>,
        sql: String,
        params: Vec<Bound<'py, PyAny>>,
        tx: Option<&Bound<'py, Transaction>>,
        trace: Option<&Bound<'py, Trace>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let args = params.iter().map(|p| py_to_value(p, None)).collect::<PyResult<Vec<_>>>()?;
        let conn = self.traced(tx, trace);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let rows = conn.fetch(sql, args).await.map_err(db_err)?;
            Python::attach(|py| {
                let names: Vec<Bound<'_, PyString>> = rows.columns().iter().map(|c| PyString::new(py, c)).collect();
                let out = PyList::empty(py);
                for r in 0..rows.len() {
                    let row = PyDict::new(py);
                    for (c, name) in names.iter().enumerate() {
                        row.set_item(name, cell_to_py(py, rows.cell(r, c).map_err(db_err)?)?)?;
                    }
                    out.append(row)?;
                }
                out.into_py_any(py)
            })
        })
    }

    /// Raw query returning rows of text: every selected column is read as text.
    /// For tooling such as the migration runner, not for application queries.
    #[pyo3(signature = (sql, tx = None))]
    fn fetch_text<'py>(
        &self,
        py: Python<'py>,
        sql: String,
        tx: Option<&Bound<'py, Transaction>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let conn = self.conn(tx);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = conn.query_text(sql).await.map_err(db_err)?;
            Python::attach(|py| {
                let list = PyList::empty(py);
                for row in out {
                    list.append(PyTuple::new(py, row)?)?;
                }
                list.into_py_any(py)
            })
        })
    }

    /// Writes one admin log row on `tx` (the connection when None) and returns its id; Rust builds the SQL.
    #[cfg(feature = "admin")]
    #[pyo3(signature = (entry_json, tx = None))]
    fn admin_log<'py>(&self, py: Python<'py>, entry_json: String, tx: Option<&Bound<'py, Transaction>>) -> PyResult<Bound<'py, PyAny>> {
        let (conn, schema) = (self.conn(tx), self.schema.clone());
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let entry: serde_json::Value = serde_json::from_str(&entry_json).map_err(|e| query_err(e.to_string()))?;
            monorm_admin::hostwrite::log_entry(&schema, conn.as_ref(), &entry).await.map_err(query_err)
        })
    }

    fn create_tables<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let stmts = migrate::create_all(&self.schema).map_err(schema_err)?;
        let conn = self.conn(None);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            exec::run_schema_script(conn, stmts).await.map_err(engine_err)
        })
    }

    fn drop_tables<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let stmts = migrate::drop_all(&self.schema).map_err(schema_err)?;
        let conn = self.conn(None);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            exec::run_schema_script(conn, stmts).await.map_err(engine_err)
        })
    }

    /// Empties every model table and restarts identities (test isolation).
    fn truncate_tables<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let stmts = migrate::truncate_all(&self.schema).map_err(schema_err)?;
        let conn = self.conn(None);
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            exec::run_schema_script(conn, stmts).await.map_err(engine_err)
        })
    }

    /// `REFRESH MATERIALIZED VIEW [CONCURRENTLY]` for the view model `model`; a `QueryError` for any other model.
    #[pyo3(signature = (model, concurrently = false, tx = None))]
    fn refresh<'py>(
        &self,
        py: Python<'py>,
        model: &str,
        concurrently: bool,
        tx: Option<&Bound<'py, Transaction>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let sql = migrate::refresh_statement(&self.schema, model, concurrently).map_err(query_err)?;
        self.run_script(py, vec![sql], tx)
    }

    /// Runs SQL statements in order, in one transaction (Postgres DDL is transactional).
    #[pyo3(signature = (statements, tx = None))]
    fn execute_script<'py>(
        &self,
        py: Python<'py>,
        statements: Vec<String>,
        tx: Option<&Bound<'py, Transaction>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.run_script(py, statements, tx)
    }

    /// `[(name, applied, applied_at, partial)]` for the migrations of `dir`; `partial` is `(done, total)`
    /// operations of a migration that stopped halfway (see `monorm_engine::migrate`).
    fn migration_status<'py>(&self, py: Python<'py>, layout: PyRef<'_, PyLayout>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let out = engine_migrate::status(&*driver, &layout).await.map_err(engine_err)?;
            Ok(out.into_iter().map(|s| (s.migration.name, s.applied, s.applied_at, s.partial)).collect::<Vec<_>>())
        })
    }

    /// Applies pending migrations (up to `target`); the names applied. With `ops` (`"A-B"`, `"A-"`)
    /// it applies those operations of the one migration `target`. A migration with `run_code` is refused.
    #[pyo3(signature = (layout, target = None, allow_destructive = false, ops = None))]
    fn migrate_up<'py>(&self, py: Python<'py>, layout: PyRef<'_, PyLayout>, target: Option<String>, allow_destructive: bool, ops: Option<String>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let lowering = self.lowering()?;
        let slice = ops.as_deref().map(engine_migrate::parse_slice).transpose().map_err(engine_err)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let done = engine_migrate::upgrade(&*driver, &lowering, &layout, target.as_deref(), slice, allow_destructive).await.map_err(engine_err)?;
            Ok(done.into_iter().map(|m| m.name).collect::<Vec<_>>())
        })
    }

    /// The live database as a schema file: `(schema, gaps, [(summary, sql, warning)], [(view path, view SQL)], [database] table)`,
    /// the steps being what a migration from the schema would still change (see `monorm_engine::introspect`).
    #[pyo3(signature = (extensions = None))]
    fn pull_schema<'py>(&self, py: Python<'py>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let installed = installed(None, extensions, None)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let p = monorm_engine::introspect::pull(&*driver, &installed).await.map_err(engine_err)?;
            let views = p.views.into_iter().map(|(path, body)| (path.to_string_lossy().into_owned(), body)).collect::<Vec<_>>();
            Ok((p.schema, p.gaps, p.steps.into_iter().map(|s| (s.summary, s.sql, s.warning)).collect::<Vec<_>>(), views, p.database.to_toml()))
        })
    }

    /// The live database against the newest snapshot of `dir`:
    /// `(migration, [(summary, sql, warning)], gaps)`.
    #[pyo3(signature = (layout, extensions = None))]
    fn migration_drift<'py>(&self, py: Python<'py>, layout: PyRef<'_, PyLayout>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let mut lowering = self.lowering()?;
        // The snapshot may hold declarations that only an installed extension lowers.
        lowering.extensions = installed(None, extensions, None)?.extensions;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let d = monorm_engine::introspect::drift(&*driver, &lowering, &layout).await.map_err(engine_err)?;
            Ok((d.migration, d.steps.into_iter().map(|s| (s.summary, s.sql, s.warning)).collect::<Vec<_>>(), d.gaps))
        })
    }

    /// Records the first migration of `dir` as applied without running it; its name.
    fn migrate_baseline<'py>(&self, py: Python<'py>, layout: PyRef<'_, PyLayout>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let dir = layout.only_dir("baseline")?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            Ok(engine_migrate::baseline(&*driver, &dir).await.map_err(engine_err)?.name)
        })
    }

    /// The work `migrate_up` would do for the Python host: one plan for each migration (see
    /// [`MigrationPlan`]). The caller runs the groups of each plan.
    #[pyo3(signature = (layout, target = None, allow_destructive = false, ops = None, extensions = None))]
    fn migration_plan_up<'py>(&self, py: Python<'py>, layout: PyRef<'_, PyLayout>, target: Option<String>, allow_destructive: bool, ops: Option<String>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let mut lowering = self.lowering()?;
        lowering.extensions = installed(None, extensions, None)?.extensions;
        let slice = ops.as_deref().map(engine_migrate::parse_slice).transpose().map_err(engine_err)?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let plans = engine_migrate::plan_up(&*driver, &lowering, &layout, target.as_deref(), slice, Some(engine_migrate::Host::Python), allow_destructive).await.map_err(engine_err)?;
            Ok(plans.into_iter().map(|p| MigrationPlan { inner: Arc::new(p) }).collect::<Vec<_>>())
        })
    }

    /// The refresh of the applied state (`engine_migrate::refresh`): the caller runs it after `migration_plan_up` and before the groups of its plans.
    #[pyo3(signature = (layout, allow_destructive = false, extensions = None))]
    fn migration_refresh<'py>(&self, py: Python<'py>, layout: PyRef<'_, PyLayout>, allow_destructive: bool, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let mut lowering = self.lowering()?;
        lowering.extensions = installed(None, extensions, None)?.extensions;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            engine_migrate::refresh(&*driver, &lowering, &layout, allow_destructive).await.map_err(engine_err)?;
            Ok(())
        })
    }

    /// The work `migrate_down` would do for the Python host (see `migration_plan_up`). `ops` is
    /// `(migration, "A-B")`.
    #[pyo3(signature = (layout, steps = 1, target = None, force = false, allow_destructive = false, ops = None, extensions = None))]
    #[allow(clippy::too_many_arguments)]
    fn migration_plan_down<'py>(
        &self,
        py: Python<'py>,
        layout: PyRef<'_, PyLayout>,
        steps: usize,
        target: Option<String>,
        force: bool,
        allow_destructive: bool,
        ops: Option<(String, String)>,
        extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let (down, slice) = down_args(steps, target, ops)?;
        let mut lowering = self.lowering()?;
        lowering.extensions = installed(None, extensions, None)?.extensions;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let plans = engine_migrate::plan_down(&*driver, &lowering, &layout, down, slice.as_ref().map(|(n, s)| (n.as_str(), *s)), Some(engine_migrate::Host::Python), force, allow_destructive).await.map_err(engine_err)?;
            Ok(plans.into_iter().map(|p| MigrationPlan { inner: Arc::new(p) }).collect::<Vec<_>>())
        })
    }

    /// Starts group `k` of `plan`, an atomic one: its transaction with the lock taken; `None` when
    /// another migrator ran the group meanwhile. Run the items of the group in it, then `migration_finish_group`.
    #[pyo3(signature = (plan, k, allow_destructive = false))]
    fn migration_begin_group<'py>(&self, py: Python<'py>, plan: &Bound<'py, MigrationPlan>, k: usize, allow_destructive: bool) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let plan = plan.get().inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let tx = engine_migrate::begin_group(&*driver, &plan, k, allow_destructive).await.map_err(engine_err)?;
            Ok(tx.map(|inner| Transaction { inner: db::guard(inner), failure: Default::default() }))
        })
    }

    /// Runs the SQL of item `i` of group `k` in `tx` (from `migration_begin_group`).
    fn migration_run_item<'py>(&self, py: Python<'py>, tx: &Bound<'py, Transaction>, plan: &Bound<'py, MigrationPlan>, k: usize, i: usize) -> PyResult<Bound<'py, PyAny>> {
        let inner = tx.get().inner.clone();
        let plan = plan.get().inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            engine_migrate::run_item(&*inner, &plan.rendered.groups[k].items[i]).await.map_err(engine_err)
        })
    }

    /// Records the progress of group `k` in `tx` and commits.
    fn migration_finish_group<'py>(&self, py: Python<'py>, tx: &Bound<'py, Transaction>, plan: &Bound<'py, MigrationPlan>, k: usize) -> PyResult<Bound<'py, PyAny>> {
        let inner = tx.get().inner.clone();
        let plan = plan.get().inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            engine_migrate::finish_group(&*inner, &plan, k).await.map_err(engine_err)
        })
    }

    /// Runs group `k` of `plan`, one operation outside a transaction (PostgreSQL): false when
    /// another migrator ran it meanwhile.
    #[pyo3(signature = (plan, k, allow_destructive = false))]
    fn migration_run_outside<'py>(&self, py: Python<'py>, plan: &Bound<'py, MigrationPlan>, k: usize, allow_destructive: bool) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let plan = plan.get().inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            engine_migrate::run_outside(&*driver, &plan, k, allow_destructive).await.map_err(engine_err)
        })
    }

    /// Moves the progress of a plan with no group to the end of its slice.
    fn migration_record_empty<'py>(&self, py: Python<'py>, plan: &Bound<'py, MigrationPlan>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let plan = plan.get().inner.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            engine_migrate::record_empty(&*driver, &plan).await.map_err(engine_err)
        })
    }

    /// Reverts the last `steps` migrations, or every one after `target`; the names reverted. With
    /// `ops` (`(migration, "A-B")`) it reverts those operations of the one migration. A migration
    /// with `run_code` is refused.
    #[pyo3(signature = (layout, steps = 1, target = None, force = false, allow_destructive = false, ops = None))]
    #[allow(clippy::too_many_arguments)]
    fn migrate_down<'py>(
        &self,
        py: Python<'py>,
        layout: PyRef<'_, PyLayout>,
        steps: usize,
        target: Option<String>,
        force: bool,
        allow_destructive: bool,
        ops: Option<(String, String)>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let (down, slice) = down_args(steps, target, ops)?;
        let lowering = self.lowering()?;
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            let done = engine_migrate::downgrade(&*driver, &lowering, &layout, down, slice.as_ref().map(|(n, s)| (n.as_str(), *s)), force, allow_destructive).await.map_err(engine_err)?;
            Ok(done.into_iter().map(|m| m.name).collect::<Vec<_>>())
        })
    }

    fn close<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let driver = self.driver.clone();
        pyo3_async_runtimes::tokio::future_into_py(py, async move {
            driver.close().await;
            Ok(())
        })
    }
}

/// The Python result of an operation: instances (prefetched relations attached) or
/// `row_cls` rows for a select, an int for a count or a write without `RETURNING`, a bool
/// for exists, instances for rows a write returned. Instances get `db` as `_db`.
fn outcome_to_py(
    py: Python<'_>,
    out: Outcome,
    classes: &Classes,
    db: Option<Py<PyAny>>,
    row_cls: Option<Py<PyAny>>,
) -> PyResult<Py<PyAny>> {
    monorm_engine::result_check::emit(&monorm_engine::result_check::diagnostics(&classes.checks, &out).map_err(db_err)?);
    let db = db.map(|d| d.into_bound(py));
    let b = Builder::new(py, classes, db.as_ref());
    match out {
        Outcome::Select(s) => {
            let row_cls = row_cls.map(|c| c.into_bound(py));
            let out = b.select(&s.plan.output, s.rows.as_ref(), &s.plan.types, &s.prefetched, row_cls.as_ref())?;
            Ok(out.unbind().into_any())
        }
        Outcome::Count(n) => n.into_py_any(py),
        Outcome::Exists(v) => v.into_py_any(py),
        Outcome::Affected(n) => n.into_py_any(py),
        Outcome::Rows { model, rows, types, shape } => b.model_rows(model, shape.as_ref(), rows.as_ref(), &types)?.into_py_any(py),
        Outcome::Prefetched { .. } => Err(query_err("prefetched rows need their parents".into())),
    }
}

/// Parent rows of `model` for [`exec::prefetch`]: `keys` from `value(row, key, type)`,
/// every other field `NULL`.
fn key_rows(
    schema: &schema::Schema,
    model: &str,
    keys: &[String],
    n: usize,
    value: impl Fn(usize, usize, monorm_core::ir::ValueType) -> PyResult<sea_query::Value>,
) -> PyResult<Vec<Vec<Option<sea_query::Value>>>> {
    let m = schema.model(schema.model_idx(model).map_err(query_err)?);
    let positions = keys.iter().map(|k| m.field_pos(k).map_err(query_err)).collect::<PyResult<Vec<_>>>()?;
    (0..n).map(|r| {
        let mut row = vec![None; m.fields().len()];
        for (i, &pos) in positions.iter().enumerate() {
            row[pos] = Some(value(r, i, m.fields()[pos].value_type())?);
        }
        Ok(row)
    }).collect()
}

/// Attaches the rows of a [`Outcome::Prefetched`] to `parents`.
fn prefetched_to_py(py: Python<'_>, out: Outcome, classes: &Classes, db: Option<Py<PyAny>>, parents: Vec<Py<PyAny>>) -> PyResult<Py<PyAny>> {
    monorm_engine::result_check::emit(&monorm_engine::result_check::diagnostics(&classes.checks, &out).map_err(db_err)?);
    let Outcome::Prefetched { parents: rows, prefetched } = out else {
        return Err(query_err("prefetch gave no prefetched rows".into()));
    };
    let db = db.map(|d| d.into_bound(py));
    let parents: Vec<_> = parents.into_iter().map(|p| p.into_bound(py)).collect();
    Builder::new(py, classes, db.as_ref()).prefetched(&parents, rows.as_ref(), &prefetched)?;
    Ok(py.None())
}

/// Normalize behavioral declarations before building language classes.
#[pyfunction]
#[pyo3(signature = (schema_json, context_json = None))]
fn prepare_schema(schema_json: &str, context_json: Option<&str>) -> PyResult<String> {
    let mut ir = ir::SchemaIr::from_json(schema_json).map_err(schema_err)?;
    if let Some(context) = context_json {
        let context = serde_json::from_str(context).map_err(|e| schema_err(format!("invalid definition context: {e}")))?;
        ir = monorm_core::behavior::merge_definition(context, ir).map_err(schema_err)?;
    }
    monorm_core::behavior::prepare(&mut ir, Some("python")).map_err(schema_err)?;
    serde_json::to_string(&ir).map_err(|e| schema_err(e.to_string()))
}

#[pyfunction]
fn native_artifact() -> PyResult<String> {
    serde_json::to_string(&monorm_core::behavior::artifact()).map_err(|e| schema_err(e.to_string()))
}

/// Compiles schema-language source to the schema IR (JSON). `path` is where it came
/// from, for error messages and `import` resolution. `database` is a JSON table of the `[database]` keys; it wins over the settings file.
#[pyfunction]
#[pyo3(signature = (source, path = None, extensions = None, label = None, database = None))]
fn compile_schema(py: Python<'_>, source: &str, path: Option<&str>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, label: Option<&str>, database: Option<&str>) -> PyResult<String> {
    let mut apps = installed(None, extensions, database)?;
    apps.root_label = label.unwrap_or_default().to_owned();
    let project = monorm_core::dsl::compile_project_with(source, path.map(std::path::Path::new), &apps).map_err(schema_err)?;
    compiled(py, project)
}

/// Schema expression warnings go through `warnings.warn` as `SchemaWarning`.
fn emit_warnings(py: Python<'_>, project: &monorm_core::dsl::CompiledProject) -> PyResult<()> {
    let category = py.get_type::<errors::SchemaWarning>();
    for warning in &project.warnings {
        let message = std::ffi::CString::new(warning.to_string().replace('\0', "")).unwrap_or_default();
        PyErr::warn(py, &category, &message, 1)?;
    }
    Ok(())
}

/// `compile_schema` with the logical stage of the compile.
#[pyfunction]
#[pyo3(signature = (source, path = None, extensions = None, label = None, database = None))]
fn compile_schema_staged(py: Python<'_>, source: &str, path: Option<&str>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, label: Option<&str>, database: Option<&str>) -> PyResult<(String, PyStaged)> {
    let mut apps = installed(None, extensions, database)?;
    apps.root_label = label.unwrap_or_default().to_owned();
    let project = monorm_core::dsl::compile_project_with(source, path.map(std::path::Path::new), &apps).map_err(schema_err)?;
    let logical = project.logical.as_ref().ok_or_else(|| schema_err("this compile mode has no logical stage".into()))?;
    let staged = PyStaged { project: Arc::new(migrate::logical::Project::of(logical, &project.ir, &apps.extensions).map_err(schema_err)?) };
    Ok((compiled(py, project)?, staged))
}

/// `compile_schema_file` with the logical stage of the compile, checked on each dialect.
#[pyfunction]
#[pyo3(signature = (path, apps = None, extensions = None, database = None))]
fn compile_schema_file_staged(py: Python<'_>, path: &str, apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, database: Option<&str>) -> PyResult<(String, PyStaged)> {
    let (installed, entry) = file_input(path, apps, extensions, database)?;
    let c = migrate::dialects::compile(&entry, &installed).map_err(schema_err)?;
    let category = py.get_type::<errors::SchemaWarning>();
    for warning in &c.warnings {
        let message = std::ffi::CString::new(warning.replace('\0', "")).unwrap_or_default();
        PyErr::warn(py, &category, &message, 1)?;
    }
    Ok((compiled(py, c.compiled)?, PyStaged { project: Arc::new(c.project) }))
}

fn compiled(py: Python<'_>, project: monorm_core::dsl::CompiledProject) -> PyResult<String> {
    emit_warnings(py, &project)?;
    let (ir, _) = monorm_core::dsl::check(project.ir).map_err(schema_err)?;
    serde_json::to_string(&ir).map_err(|e| schema_err(e.to_string()))
}

/// The settings of the project in `dir`; `database` (a JSON table of the `[database]` keys) wins over the file.
fn settings_of(dir: &std::path::Path, database: Option<&str>) -> PyResult<monorm_core::settings::Settings> {
    let mut settings = monorm_core::settings::Settings::load(dir).map_err(schema_err)?;
    if let Some(json) = database {
        let value: serde_json::Value = serde_json::from_str(json).map_err(|e| schema_err(format!("database: {e}")))?;
        settings = settings.with_section("database", value);
    }
    Ok(settings)
}

/// The installed apps and extension manifests that Python found, as the loader reads them.
fn installed(apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, database: Option<&str>) -> PyResult<monorm_core::dsl::Installed> {
    let mut installed = monorm_core::dsl::Installed::from(apps.unwrap_or_default());
    installed.extensions = extensions.unwrap_or_default().into_iter().collect();
    installed.database = settings_of(std::path::Path::new("."), database)?.database().map_err(schema_err)?;
    Ok(installed)
}

/// The folder of the project when `path` names a project: a folder, or a settings file. A `.prisma` file is a one-app project.
fn project_dir(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let file = matches!(path.file_name().and_then(|n| n.to_str()), Some("monorm.toml" | "pyproject.toml" | "package.json"));
    if path.is_dir() { return Some(path.to_path_buf()); }
    file.then(|| path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new(".")).to_path_buf())
}

/// The installed packages that the `[apps]` of the project at `path` names; none for a schema file.
#[pyfunction]
fn project_packages(path: &str) -> PyResult<Vec<String>> {
    let Some(dir) = project_dir(std::path::Path::new(path)) else { return Ok(vec![]) };
    let apps = settings_of(&dir, None)?.apps().map_err(schema_err)?;
    Ok(apps.into_iter().filter_map(|a| match a.source { monorm_core::settings::AppSource::Installed(package) => Some(package), _ => None }).collect())
}

/// What the compile of a schema file, or of the project that a settings file or folder holds, reads: the installed apps and the entry file.
fn file_input(path: &str, apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, database: Option<&str>) -> PyResult<(monorm_core::dsl::Installed, std::path::PathBuf)> {
    let target = std::path::Path::new(path);
    Ok(match project_dir(target) {
        Some(dir) => {
            let settings = settings_of(&dir, database)?;
            let entries = settings.apps().map_err(schema_err)?;
            let anchor = monorm_core::settings::anchor(&entries).map(std::path::Path::to_path_buf)
                .ok_or_else(|| schema_err(format!("{}: the settings have no [apps] with a schema file; add one, e.g. main = \"schema.prisma\"", dir.display())))?;
            let mut installed = monorm_core::dsl::Installed::from(apps.unwrap_or_default());
            installed.extensions = extensions.unwrap_or_default().into_iter().collect();
            installed.database = settings.database().map_err(schema_err)?;
            installed.project = entries;
            installed.settings_dir = Some(dir.clone());
            (installed, anchor)
        }
        None => (installed(apps, extensions, database)?, target.to_path_buf()),
    })
}

/// The schema IR (JSON) of a schema file (a one-app project) or of the project that a settings file or folder holds.
#[pyfunction]
#[pyo3(signature = (path, apps = None, extensions = None, database = None))]
fn compile_schema_file(py: Python<'_>, path: &str, apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, database: Option<&str>) -> PyResult<String> {
    let (installed, entry) = file_input(path, apps, extensions, database)?;
    let project = monorm_core::dsl::compile_project_file_with(&entry, &installed).map_err(schema_err)?;
    compiled(py, project)
}

/// `(models.py, models.pyi)` source for a schema file.
#[cfg(feature = "generate-python")]
#[pyfunction]
#[pyo3(signature = (path, query_sets = None, model_methods = None, apps = None, extensions = None))]
fn generate_python(
    py: Python<'_>,
    path: &str,
    query_sets: Option<std::collections::BTreeMap<String, String>>,
    model_methods: Option<std::collections::BTreeMap<String, String>>,
    apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>,
    extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>,
) -> PyResult<(String, String)> {
    let p = std::path::Path::new(path);
    let project = monorm_core::dsl::compile_project_file_with(p, &installed(apps, extensions, None)?).map_err(schema_err)?;
    emit_warnings(py, &project)?;
    let (ir, schema) = monorm_core::dsl::check(project.ir).map_err(schema_err)?;
    let source = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut options = monorm_core::codegen::Options { query_sets: query_sets.unwrap_or_default(), model_methods: model_methods.unwrap_or_default(), ..Default::default() };
    let out_dir = p.parent().unwrap_or(std::path::Path::new("."));
    options.with_schema_classes(&ir, &project.units, monorm_core::codegen::lookup::Language::Python, out_dir).map_err(schema_err)?;
    let g = monorm_core::codegen::python::generate_with(&ir, &schema, &source, &options).map_err(schema_err)?;
    Ok((g.module, g.stub))
}

/// `python -m monorm`: the `monorm` command line (`monorm_cli`), on its own runtime with the GIL
/// released. Gives the exit code; output goes to the process's stdout / stderr.
#[cfg(feature = "cli")]
#[pyfunction]
fn cli(py: Python<'_>, argv: Vec<String>) -> i32 {
    py.detach(|| monorm_cli::run_blocking(&argv, monorm_cli::Host::Python))
}

/// The schema file of a command line, as the CLI resolves it.
#[cfg(feature = "cli")]
#[pyfunction]
fn cli_schema(argv: Vec<String>) -> PathBuf {
    monorm_cli::schema_path(&argv)
}

/// The installed packages that `[apps]` names, as the CLI reads them.
#[cfg(feature = "cli")]
#[pyfunction]
fn cli_app_packages(argv: Vec<String>) -> Vec<String> {
    monorm_cli::app_packages(&argv, monorm_cli::Host::Python)
}

/// For `python -m monorm migrate`: `(schema, dir, url, target, allow_destructive)` as the CLI resolves them,
/// or None for any other command line.
#[cfg(feature = "cli")]
#[pyfunction]
fn cli_migrate_args(argv: Vec<String>) -> Option<monorm_cli::MigrateArgs> {
    monorm_cli::migrate_args(&argv)
}

/// The histories of a project, for the migrations folder `dir` of the schema file `schema` (see `Layout::for_binding`).
#[pyclass(frozen, module = "monorm._native", name = "MigrationLayout")]
struct PyLayout {
    inner: migrate::histories::Layout,
}

#[pymethods]
impl PyLayout {
    /// The one folder of a project with no `[apps]`; an error for a call that cannot work on several histories.
    fn only_dir(&self, what: &str) -> PyResult<PathBuf> {
        self.inner.only_dir(what).map(std::path::Path::to_path_buf).map_err(schema_err)
    }
}

/// The histories that `Migrations(dir, schema)` uses: one folder with bare names, or the histories of a project with `[apps]`.
#[pyfunction]
#[pyo3(signature = (dir, schema = None, apps = None, extensions = None))]
fn migration_layout(dir: PathBuf, schema: Option<&str>, apps: Option<std::collections::BTreeMap<String, std::path::PathBuf>>, extensions: Option<std::collections::BTreeMap<String, std::path::PathBuf>>) -> PyResult<PyLayout> {
    let inner = match schema {
        Some(schema) => migrate::histories::Layout::for_binding(std::path::Path::new(schema), &dir, &installed(apps, extensions, None)?, std::path::Path::new(".")).map_err(schema_err)?,
        None => migrate::histories::Layout::single(&dir),
    };
    Ok(PyLayout { inner })
}

/// Migrations of `layout` in order: `[(name, path)]`.
#[pyfunction]
fn list_migrations(layout: PyRef<'_, PyLayout>) -> PyResult<Vec<(String, PathBuf)>> {
    let all = engine_migrate::list(&layout.inner).map_err(engine_err)?;
    Ok(all.into_iter().map(|m| (m.name, m.path)).collect())
}

/// The checksum of a migration: its canonical JSON and the `.sql` files it names.
#[pyfunction]
fn migration_checksum(layout: PyRef<'_, PyLayout>, name: &str) -> PyResult<String> {
    engine_migrate::find(&layout.inner, name).and_then(|m| m.checksum()).map_err(engine_err)
}

/// A migration file by name or number: `(name, path)`.
#[pyfunction]
fn find_migration(layout: PyRef<'_, PyLayout>, name: &str) -> PyResult<(String, PathBuf)> {
    let m = engine_migrate::find(&layout.inner, name).map_err(engine_err)?;
    Ok((m.name, m.path))
}

/// `engine = await connect(url, schema, max_connections=10)`
///
/// `disable` switches capabilities off (`"ilike"`, `"update_from_values"`, ...), so the
/// planner takes its fallback paths: for tests of SQL other databases will need.
#[pyfunction]
#[pyo3(signature = (url, schema, max_connections = 10, disable = vec![]))]
fn connect<'py>(
    py: Python<'py>,
    url: String,
    schema: &Bound<'py, PySchema>,
    max_connections: u32,
    disable: Vec<String>,
) -> PyResult<Bound<'py, PyAny>> {
    let classes = schema.get().classes.clone();
    let migrations = schema.get().migrations.clone();
    let schema = schema.get().inner.clone();
    pyo3_async_runtimes::tokio::future_into_py(py, async move {
        let driver = db::connect_with_types(&url, max_connections as usize, schema.declared_types()).await.map_err(db_err)?;
        if driver.dialect() != schema.dialect {
            driver.close().await;
            return Err(schema_err(format!("schema targets {}, connection uses {}", schema.dialect.name(), driver.dialect().name())));
        }
        let target = Target::new(driver.dialect()).without(&disable).map_err(query_err)?;
        Ok(Engine { driver, target, schema, classes, migrations, settings: None })
    })
}

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add_function(wrap_pyfunction!(connect, m)?)?;
    m.add_function(wrap_pyfunction!(prepare_schema, m)?)?;
    m.add_function(wrap_pyfunction!(native_artifact, m)?)?;
    m.add_function(wrap_pyfunction!(profile_metadata, m)?)?;
    m.add_function(wrap_pyfunction!(compile_schema, m)?)?;
    m.add_function(wrap_pyfunction!(compile_schema_file, m)?)?;
    m.add_function(wrap_pyfunction!(project_packages, m)?)?;
    m.add_function(wrap_pyfunction!(compile_schema_staged, m)?)?;
    m.add_function(wrap_pyfunction!(compile_schema_file_staged, m)?)?;
    m.add_class::<PyStaged>()?;
    #[cfg(feature = "generate-python")]
    m.add_function(wrap_pyfunction!(generate_python, m)?)?;
    #[cfg(feature = "cli")]
    m.add_function(wrap_pyfunction!(cli, m)?)?;
    #[cfg(feature = "cli")]
    m.add_function(wrap_pyfunction!(cli_migrate_args, m)?)?;
    #[cfg(feature = "cli")]
    m.add_function(wrap_pyfunction!(cli_schema, m)?)?;
    m.add_function(wrap_pyfunction!(cli_app_packages, m)?)?;
    m.add_function(wrap_pyfunction!(migration_layout, m)?)?;
    m.add_function(wrap_pyfunction!(list_migrations, m)?)?;
    m.add_function(wrap_pyfunction!(migration_checksum, m)?)?;
    m.add_function(wrap_pyfunction!(find_migration, m)?)?;
    #[cfg(feature = "admin")]
    admin::register(m)?;
    m.add_class::<PySchema>()?;
    m.add_class::<PyLayout>()?;
    m.add_class::<Engine>()?;
    m.add_class::<PreparedRead>()?;
    m.add_class::<PreparedWrite>()?;
    m.add_class::<PreparedRows>()?;
    m.add_class::<Transaction>()?;
    m.add_class::<MigrationPlan>()?;
    m.add_class::<Trace>()?;
    m.add_class::<SessionLock>()?;
    m.add("DEFAULT", Py::new(py, DefaultMarker)?)?;
    m.add("OPEN_INDEX", monorm_engine::params::OPEN_INDEX)?;
    m.add("LIST_INDEX", monorm_engine::params::LIST_INDEX)?;
    errors::add_defaults(py)?;
    m.add("DatabaseError", py.get_type::<errors::DatabaseError>())?;
    m.add("IntegrityError", py.get_type::<errors::IntegrityError>())?;
    m.add("LockNotAvailable", py.get_type::<errors::LockNotAvailable>())?;
    m.add("TransactionAborted", py.get_type::<errors::TransactionAborted>())?;
    m.add("TransactionTimeoutError", py.get_type::<errors::TransactionTimeoutError>())?;
    m.add("QueryError", py.get_type::<errors::QueryError>())?;
    m.add("ReadOnlyModel", py.get_type::<errors::ReadOnlyModel>())?;
    m.add("WriteProtected", py.get_type::<errors::WriteProtected>())?;
    m.add("ScopeMissing", py.get_type::<errors::ScopeMissing>())?;
    m.add("ScopeMismatch", py.get_type::<errors::ScopeMismatch>())?;
    m.add("SchemaError", py.get_type::<errors::SchemaError>())?;
    m.add("SchemaWarning", py.get_type::<errors::SchemaWarning>())?;
    m.add("MigrationError", py.get_type::<errors::MigrationError>())?;
    m.add_function(wrap_pyfunction!(password_rules, m)?)?;
    m.add_function(wrap_pyfunction!(password_check, m)?)?;
    m.add_function(wrap_pyfunction!(password_help, m)?)?;
    m.add_function(wrap_pyfunction!(canonical_hash, m)?)?;
    m.add_function(wrap_pyfunction!(json_diff, m)?)?;
    m.add_function(wrap_pyfunction!(test_raise_validation_error, m)?)?;
    m.add_function(wrap_pyfunction!(test_validation_text, m)?)?;
    Ok(())
}

/// For tests only: reads a `ValidationError` into the engine's typed error, and raises that error back, the crossing of
/// the binding in both directions. Any other exception comes back unchanged.
#[pyfunction]
#[pyo3(name = "_test_raise_validation_error")]
fn test_raise_validation_error(error: Bound<'_, PyAny>) -> PyResult<()> {
    let error = PyErr::from_value(error);
    Err(match errors::validation_from_py(&error) {
        Some(v) => engine_err(monorm_engine::Error::Validation(v)),
        None => error,
    })
}

/// The `[auth] password_rules` of the project in `dir` as a JSON list (the default list when it is not set).
/// Raises `ValueError` with the text of a wrong setting.
#[pyfunction]
fn password_rules(dir: &str) -> PyResult<String> {
    monorm_core::password::json::settings(std::path::Path::new(dir)).map_err(pyo3::exceptions::PyValueError::new_err)
}

/// Runs the built-in password rules (a JSON list of entries) on `password`; `attrs_json` maps a user attribute to its text.
/// Gives the errors as a JSON list of `{code, message, params}`.
#[pyfunction]
fn password_check(rules_json: &str, password: &str, attrs_json: &str) -> PyResult<String> {
    monorm_core::password::json::check(rules_json, password, attrs_json).map_err(pyo3::exceptions::PyValueError::new_err)
}

/// The help text of each built-in password rule entry, as a JSON list.
#[pyfunction]
fn password_help(rules_json: &str) -> PyResult<String> {
    monorm_core::password::json::help(rules_json).map_err(pyo3::exceptions::PyValueError::new_err)
}

/// The sha256 (lowercase hex) of the canonical text of a JSON value: keys sorted, no spaces.
#[pyfunction]
fn canonical_hash(json: &str) -> PyResult<String> {
    monorm_core::json_util::text::hash(json).map_err(pyo3::exceptions::PyValueError::new_err)
}

/// The difference of two JSON objects as a JSON object `{key: {"old": .., "new": ..}}`; a missing side is `null`.
#[pyfunction]
fn json_diff(old: &str, new: &str) -> PyResult<String> {
    monorm_core::json_util::text::diff(old, new).map_err(pyo3::exceptions::PyValueError::new_err)
}

/// For tests only: the display text that Rust writes for a `ValidationError`.
#[pyfunction]
#[pyo3(name = "_test_validation_text")]
fn test_validation_text(error: Bound<'_, PyAny>) -> PyResult<String> {
    let error = PyErr::from_value(error);
    match errors::validation_from_py(&error) {
        Some(v) => Ok(v.to_string()),
        None => Err(pyo3::exceptions::PyTypeError::new_err("expected a monorm.ValidationError")),
    }
}

/// Static packaging compatibility metadata (separate from extension manifests).
#[pyfunction]
fn profile_metadata() -> PyResult<String> {
    let profile = if cfg!(feature = "profile-tooling") { "tooling" }
        else if cfg!(feature = "profile-combined") { "combined" }
        else if cfg!(feature = "profile-postgres") { "postgres" }
        else if cfg!(feature = "profile-sqlite") { "sqlite" }
        else { "custom" };
    serde_json::to_string(&serde_json::json!({
        "abi": 1, "version": env!("CARGO_PKG_VERSION"), "language": "python", "profile": profile,
        "backends": monorm_engine::compiled_backends(),
        "adapters": [],
        "build": serde_json::from_str::<serde_json::Value>(env!("MONORM_BUILD_RECORD")).map_err(|e| schema_err(e.to_string()))?,
        "capabilities": { "cli": cfg!(feature = "cli"),
            "generate-python": cfg!(feature = "generate-python"),
            "generate-typescript": cfg!(feature = "generate-typescript") }
    })).map_err(|e| schema_err(e.to_string()))
}
