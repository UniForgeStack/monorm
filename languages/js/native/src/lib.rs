//! Native engine behind the `monorm` TypeScript package (Node, Bun).
//!
//! The same calls as the Python binding: the schema is sent once (`new Schema(json)`),
//! then one IR document per operation, its literals in a separate array of JS values.
//! Planning (which reads those values) happens in the call; the query runs on Tokio and
//! the promise resolves with the rows packed into one buffer per row set (`pack`), plus
//! how the rows become objects, which the TypeScript runtime builds.
//!
//! Errors are thrown as JS errors whose message starts with `[monorm:<Kind>] `; the
//! runtime turns them into its error classes.

#[cfg(feature = "admin")]
mod admin;
mod convert;
mod js;
mod pack;

#[cfg(any(
    all(feature = "profile-postgres", feature = "profile-sqlite"),
    all(feature = "profile-postgres", feature = "profile-combined"),
    all(feature = "profile-postgres", feature = "profile-tooling"),
    all(feature = "profile-sqlite", feature = "profile-combined"),
    all(feature = "profile-sqlite", feature = "profile-tooling"),
    all(feature = "profile-combined", feature = "profile-tooling")
))]
compile_error!("select exactly one named native profile; use a custom feature build for exact combinations");

use std::path::Path;
use std::sync::Arc;

use napi::bindgen_prelude::{PromiseRaw, ToNapiValue};
use napi::{sys, Env, JsValue, Unknown};
use napi_derive::napi;

use crate::convert::{Conv, JsParams};
use crate::js::{Js, V};
use monorm_core::dialect::Target;
use monorm_core::ir::{self, ValueType};
use monorm_core::{migrate, schema};
use monorm_engine::db::{self, DbError, Driver, ErrorKind, Executor, RowSet};
use monorm_engine::exec::{self, Conflict, Fetched, Outcome};
use monorm_engine::plan::{self, Output, Planner};
use monorm_engine::migrate as engine_migrate;
use monorm_engine::{parse_op, protect, Error, ValidationError};

// -- errors ---------------------------------------------------------------------------------

fn tagged(kind: &str, msg: impl std::fmt::Display) -> napi::Error {
    napi::Error::from_reason(format!("[monorm:{kind}] {msg}"))
}

fn db_kind(e: &DbError) -> &'static str {
    match e.kind {
        ErrorKind::Query => "QueryError",
        ErrorKind::Integrity => "IntegrityError",
        ErrorKind::LockNotAvailable => "LockNotAvailable",
        ErrorKind::TransactionAborted => "TransactionAborted",
        ErrorKind::TransactionTimeout => "TransactionTimeoutError",
        ErrorKind::Other => "DatabaseError",
    }
}

/// A database error; with SQLSTATE fields the tag is `[monorm:<Kind>+] <json>\n<message>`
/// (JSON escapes newlines, so the first line is the whole object).
fn db_tagged(e: DbError) -> napi::Error {
    if e.write_rule().is_some() { return tagged("WriteProtected", e.message); }
    let kind = db_kind(&e);
    if e.sqlstate.is_none() && e.constraint.is_none() && e.detail.is_none() && e.cause.is_none() && e.outcome.is_none() {
        return tagged(kind, e);
    }
    napi::Error::from_reason(format!("[monorm:{kind}+] {}\n{}", db_fields(&e), e.message))
}

/// The JSON line of a database error: SQLSTATE fields, and the `cause` error (kind,
/// message and fields) of a `TransactionAborted`.
fn db_fields(e: &DbError) -> serde_json::Value {
    let mut fields = serde_json::json!({ "sqlstate": e.sqlstate, "constraint": e.constraint, "detail": e.detail });
    if let Some(outcome) = e.outcome {
        fields["outcome"] = outcome.as_str().into();
    }
    if let Some(cause) = &e.cause {
        let mut c = db_fields(cause);
        c["kind"] = db_kind(cause).into();
        c["message"] = cause.message.clone().into();
        fields["cause"] = c;
    }
    fields
}

fn engine_err(e: Error) -> napi::Error {
    match e {
        Error::Query(m) => tagged("QueryError", m),
        Error::Schema(m) => tagged("SchemaError", m),
        Error::Migration(m) => tagged("MigrationError", m),
        Error::Db(e) => db_tagged(e),
        Error::Value(m) => tagged("TypeError", m),
        Error::ReadOnlyModel(m) => tagged("ReadOnlyModel", format!("{m} is a view; it can't be written")),
        Error::WriteProtected(monorm_engine::error::WriteProtection::Database { message: m }) => tagged("WriteProtected", m),
        Error::WriteProtected(monorm_engine::error::WriteProtection::Application { model: m }) => tagged("WriteProtected", format!("{m} is write-protected; write it inside allowWrites([{m}], ...)")),
        Error::ScopeMissing { model, key, message } => scope_tagged("ScopeMissing", serde_json::json!({ "model": model, "key": key }), message),
        Error::ScopeMismatch { model, key, expected, actual } => {
            let message = format!("{model} is scoped by {key}: the scope is {expected}, the write sets {actual}; write inside the scope, or use unscoped({key:?}) to write another scope");
            scope_tagged("ScopeMismatch", serde_json::json!({ "model": model, "key": key, "expected": expected, "actual": actual }), message)
        }
        Error::Validation(v) => validation_tagged(&v),
        Error::Binding(e) => tagged("TypeError", e),
    }
}

/// `[monorm:ValidationError+] <json>\n<message>`, with `{"fields": [[path, [message, ...]], ...], "nonFieldMessages": [...]}`
/// as the JSON: the fields are pairs, because a JS object moves integer-like paths to the front.
/// A scope error: `[monorm:<Kind>+] <json of model, key, ...>\n<message>`.
fn scope_tagged(kind: &str, fields: serde_json::Value, message: String) -> napi::Error {
    napi::Error::from_reason(format!("[monorm:{kind}+] {fields}\n{message}"))
}

fn validation_tagged(v: &ValidationError) -> napi::Error {
    let json = serde_json::json!({ "fields": v.fields(), "nonFieldMessages": v.non_field_messages() });
    napi::Error::from_reason(format!("[monorm:ValidationError+] {json}\n{v}"))
}

/// The paths and messages of a `ValidationError` thrown in JS; `None` for any other value,
/// and for every value while no class is registered.
fn validation_from_js(env: &Env, error: V) -> napi::Result<Option<ValidationError>> {
    let js = Js(env.raw());
    let class = match env.get_instance_data::<Shared>()? {
        Some(Shared { validation: Some(r), .. }) => js.deref(*r)?,
        _ => return Ok(None),
    };
    if !js.instance_of(error, class)? {
        return Ok(None);
    }
    let mut out = ValidationError::new();
    let fields = js.array_from(js.get(error, "fields")?)?;
    for pair in js.elements(fields)? {
        let path = js.string(js.element(pair, 0)?)?;
        for message in js.elements(js.element(pair, 1)?)? {
            out.add(path.clone(), js.string(message)?);
        }
    }
    for message in js.elements(js.get(error, "nonFieldMessages")?)? {
        out.add_non_field_message(js.string(message)?);
    }
    Ok(Some(out))
}

/// The `[auth] password_rules` of the project in `dir` as a JSON list (the default list when it is not set).
/// Throws the text of a wrong setting.
#[napi(js_name = "passwordRules")]
pub fn password_rules(dir: String) -> napi::Result<String> {
    monorm_core::password::json::settings(Path::new(&dir)).map_err(napi::Error::from_reason)
}

/// Runs the built-in password rules (a JSON list of entries) on `password`; `attrs_json` maps a user attribute to its text.
/// Gives the errors as a JSON list of `{code, message, params}`.
#[napi(js_name = "passwordCheck")]
pub fn password_check(rules_json: String, password: String, attrs_json: String) -> napi::Result<String> {
    monorm_core::password::json::check(&rules_json, &password, &attrs_json).map_err(napi::Error::from_reason)
}

/// The help text of each built-in password rule entry, as a JSON list.
#[napi(js_name = "passwordHelp")]
pub fn password_help(rules_json: String) -> napi::Result<String> {
    monorm_core::password::json::help(&rules_json).map_err(napi::Error::from_reason)
}

/// The sha256 (lowercase hex) of the canonical text of a JSON value: keys sorted, no spaces.
#[napi(js_name = "canonicalHash")]
pub fn canonical_hash(json: String) -> napi::Result<String> {
    monorm_core::json_util::text::hash(&json).map_err(napi::Error::from_reason)
}

/// The difference of two JSON objects as a JSON object `{key: {"old": .., "new": ..}}`; a missing side is `null`.
#[napi(js_name = "jsonDiff")]
pub fn json_diff(old: String, new: String) -> napi::Result<String> {
    monorm_core::json_util::text::diff(&old, &new).map_err(napi::Error::from_reason)
}

/// Test hook, the crossing of the binding: reads a JS `ValidationError` into the engine's typed error and
/// throws that error back. Any other value is thrown as it is.
#[napi(js_name = "_testRaiseValidationError")]
pub fn test_raise_validation_error(env: &Env, error: Unknown<'_>) -> napi::Result<()> {
    match validation_from_js(env, error.raw())? {
        Some(v) => Err(engine_err(Error::Validation(v))),
        None => Err(napi::Error::from(error)),
    }
}

/// Test hook: the engine's text of a JS `ValidationError`.
#[napi(js_name = "_testValidationText")]
pub fn test_validation_text(env: &Env, error: Unknown<'_>) -> napi::Result<String> {
    match validation_from_js(env, error.raw())? {
        Some(v) => Ok(v.to_string()),
        None => Err(tagged("TypeError", "expected a ValidationError")),
    }
}

fn query_err(msg: impl std::fmt::Display) -> napi::Error {
    tagged("QueryError", msg)
}

fn schema_err(msg: impl std::fmt::Display) -> napi::Error {
    tagged("SchemaError", msg)
}

// -- shared state -----------------------------------------------------------------------------

/// Per-environment data: the `Decimal` class decimal values are built with, and the
/// `ValidationError` class that thrown errors are read by.
struct Shared {
    decimal: Option<sys::napi_ref>,
    validation: Option<sys::napi_ref>,
}

fn shared(env: &Env) -> napi::Result<&'static mut Shared> {
    if env.get_instance_data::<Shared>()?.is_none() {
        env.set_instance_data(Shared { decimal: None, validation: None }, (), |_| {})?;
    }
    env.get_instance_data::<Shared>()?.ok_or_else(|| napi::Error::from_reason("the per-environment data is missing"))
}

/// The parameter index that marks an open scope key in a statement's `scope` map.
#[napi]
pub const OPEN_INDEX: u32 = monorm_engine::params::OPEN_INDEX as u32;

/// The flag that marks a list-valued scope key in a statement's `scope` map.
#[napi]
pub const LIST_INDEX: u32 = monorm_engine::params::LIST_INDEX as u32;

/// Registers the class decimal values are read as (and recognized by, as parameters):
/// `decimal.js`'s `Decimal`. The runtime calls this once when it loads.
#[napi]
pub fn set_decimal_class(env: &Env, ctor: Unknown<'_>) -> napi::Result<()> {
    let r = Js(env.raw()).reference(ctor.raw())?;
    shared(env)?.decimal = Some(r);
    Ok(())
}

/// Registers the class a thrown error is recognized by (`validation_from_js`): the package's
/// `ValidationError`. The runtime calls this once when it loads.
#[napi]
pub fn set_validation_class(env: &Env, ctor: Unknown<'_>) -> napi::Result<()> {
    let r = Js(env.raw()).reference(ctor.raw())?;
    shared(env)?.validation = Some(r);
    Ok(())
}

fn conv(env: &Env) -> napi::Result<Conv> {
    let js = Js(env.raw());
    let decimal = match env.get_instance_data::<Shared>()? {
        Some(Shared { decimal: Some(r), .. }) => Some(js.deref(*r)?),
        _ => None,
    };
    Ok(Conv { js, decimal })
}

/// A JS value already created, handed back as is.
pub struct Raw(V);

impl ToNapiValue for Raw {
    unsafe fn to_napi_value(_: sys::napi_env, val: Self) -> napi::Result<sys::napi_value> {
        Ok(val.0)
    }
}

fn params(env: &Env, values: Unknown<'_>) -> napi::Result<JsParams> {
    let conv = conv(env)?;
    let values = conv.js.elements(values.raw())?;
    Ok(JsParams { conv, values })
}

// -- results ----------------------------------------------------------------------------------

fn model_name(schema: &schema::Schema, idx: usize) -> Option<String> {
    (idx < schema.models.len()).then(|| schema.model(idx).ir.identity())
}

/// `{n, width, packed}`: the cells of `rows` in one `Buffer` (see `pack`).
fn rows_js(js: Js, rows: &dyn RowSet, types: &[ValueType]) -> napi::Result<V> {
    let packed = pack::pack(rows, types).map_err(db_tagged)?;
    let obj = js.object()?;
    js.set(obj, "n", js.number(rows.len() as f64)?)?;
    js.set(obj, "width", js.number(types.len() as f64)?)?;
    js.set(obj, "packed", js.buffer(&packed)?)?;
    Ok(obj)
}

/// How rows become objects: `{model, joins: [{parent, attr, model, start, pk}]}` for
/// instances (`parent` -1 for the root object), `{model, items: [width | -1]}` for
/// `select()` rows (-1: one value).
fn output_js(js: Js, schema: &schema::Schema, output: &Output) -> napi::Result<V> {
    let obj = js.object()?;
    let name = |idx: usize| -> napi::Result<V> {
        match model_name(schema, idx) {
            Some(n) => js.str(&n),
            None => js.null(),
        }
    };
    match output {
        Output::Instances { model, shape, joins, annotations } => {
            js.set(obj, "model", name(*model)?)?;
            js.set(obj, "shape", shape_js(js, shape.as_ref())?)?;
            let arr = js.array_of(joins.iter().map(|j| {
                let o = js.object()?;
                js.set(o, "parent", js.number(j.parent.map(|p| p as f64).unwrap_or(-1.0))?)?;
                js.set(o, "attr", js.str(&j.attr)?)?;
                js.set(o, "model", name(j.model)?)?;
                js.set(o, "start", js.number(j.start as f64)?)?;
                js.set(o, "pk", js.number(j.pk_pos as f64)?)?;
                js.set(o, "shape", shape_js(js, j.shape.as_ref())?)?;
                js.set(o, "filtered", js.boolean(j.filtered)?)?;
                js.set(o, "unsetWhenAbsent", js.boolean(j.unset_when_absent)?)?;
                Ok(o)
            }))?;
            js.set(obj, "joins", arr)?;
            let annotated = js.array_of(annotations.iter().map(|a| {
                let o = js.object()?;
                js.set(o, "name", js.str(&a.name)?)?;
                js.set(o, "pos", js.number(a.pos as f64)?)?;
                Ok(o)
            }))?;
            js.set(obj, "annotations", annotated)?;
        }
        Output::Rows { model, items } => {
            js.set(obj, "model", name(*model)?)?;
            let arr = js.array_of(items.iter().map(|w| js.number(w.map(|w| w as f64).unwrap_or(-1.0))))?;
            js.set(obj, "items", arr)?;
        }
    }
    Ok(obj)
}

fn prefetched_js(js: Js, schema: &schema::Schema, fetched: &[Fetched]) -> napi::Result<V> {
    js.array_of(fetched.iter().map(|f| {
        let p = &f.plan;
        let o = js.object()?;
        js.set(o, "attr", js.str(&p.attr)?)?;
        js.set(o, "many", js.boolean(p.many)?)?;
        js.set(o, "union", js.boolean(p.union.is_some())?)?;
        if let Some(matches) = &f.matching_parents {
            js.set(o, "matchingParents", js.array_of(matches.iter().map(|&matched| js.boolean(matched)))?)?;
        }
        js.set(o, "unsetWhenAbsent", js.boolean(p.unset_when_absent)?)?;
        js.set(o, "keyPos", js.array_of(p.key_pos.iter().map(|&k| js.number(k as f64)))?)?;
        js.set(o, "childKeyPos", js.array_of(p.child_key_pos.iter().map(|&k| js.number(k as f64)))?)?;
        js.set(o, "names", js.array_of(p.names.iter().map(|n| js.str(n)))?)?;
        js.set(o, "back", match &p.back {
            Some(b) => js.str(b)?,
            None => js.null()?,
        })?;
        js.set(o, "rows", rows_js(js, f.rows.as_ref(), &p.types)?)?;
        js.set(o, "output", output_js(js, schema, &p.output)?)?;
        js.set(o, "children", prefetched_js(js, schema, &f.children)?)?;
        Ok(o)
    }))
}

/// The JS result of an operation: `{rows, output, prefetched}` for a select, a number
/// for a count or a write without `RETURNING`, a boolean for exists, `{model, rows}` for
/// rows a write returned.
fn outcome_js(env: &Env, schema: &schema::Schema, out: Outcome) -> napi::Result<Raw> {
    monorm_engine::result_check::emit(&monorm_engine::result_check::diagnostics(&schema.result_checks, &out).map_err(db_tagged)?);
    let js = Js(env.raw());
    Ok(Raw(match out {
        Outcome::Select(s) => {
            let o = js.object()?;
            js.set(o, "rows", rows_js(js, s.rows.as_ref(), &s.plan.types)?)?;
            js.set(o, "output", output_js(js, schema, &s.plan.output)?)?;
            js.set(o, "prefetched", prefetched_js(js, schema, &s.prefetched)?)?;
            o
        }
        Outcome::Count(n) => js.number(n as f64)?,
        Outcome::Exists(b) => js.boolean(b)?,
        Outcome::Affected(n) => js.number(n as f64)?,
        Outcome::Prefetched { parents, prefetched } => {
            let o = js.object()?;
            let model = parents_model(schema, &prefetched);
            js.set(o, "rows", rows_js(js, parents.as_ref(), &model)?)?;
            js.set(o, "prefetched", prefetched_js(js, schema, &prefetched)?)?;
            o
        }
        Outcome::Rows { model, rows, types, shape } => {
            let o = js.object()?;
            js.set(o, "model", match model_name(schema, model) {
                Some(n) => js.str(&n)?,
                None => js.null()?,
            })?;
            js.set(o, "rows", rows_js(js, rows.as_ref(), &types)?)?;
            js.set(o, "shape", shape_js(js, shape.as_ref())?)?;
            o
        }
    }))
}

/// The column types of parent key rows: only the key columns the prefetches read are
/// set, so every other cell is read as its own `NULL`'s type.
fn parents_model(_schema: &schema::Schema, prefetched: &[Fetched]) -> Vec<ValueType> {
    let columns = prefetched.iter().flat_map(|f| {
        f.plan.key_pos.iter().copied().zip(f.plan.key_type.iter().copied())
            .chain(f.plan.source_conditions.iter().map(|c| (c.position, c.ty)))
    });
    let width = columns.clone().map(|(pos, _)| pos + 1).max().unwrap_or(0);
    let mut types = vec![ValueType { ty: ir::ColType::Bool, array: false, enum_idx: None }; width];
    for (pos, ty) in columns {
        types[pos] = ty;
    }
    types
}

/// Insert / `update_many` rows (arrays aligned with `fields`) as bind values of the
/// fields' types; `undefined` (when `defaults`) is the column's default.
fn convert_rows(
    env: &Env,
    schema: &schema::Schema,
    model: &str,
    fields: &[String],
    rows: Unknown<'_>,
    defaults: bool,
) -> napi::Result<Vec<Vec<Option<sea_query::Value>>>> {
    let types = exec::field_types(schema, model, fields).map_err(engine_err)?;
    convert_cells(env, &types, rows, defaults)
}

/// `rows` (arrays aligned with `types`) as bind values; `undefined` is `None` (the column's
/// default) when `defaults`.
fn convert_cells(
    env: &Env,
    types: &[ValueType],
    rows: Unknown<'_>,
    defaults: bool,
) -> napi::Result<Vec<Vec<Option<sea_query::Value>>>> {
    let c = conv(env)?;
    let mut out = vec![];
    for row in c.js.elements(rows.raw())? {
        let items = c.js.elements(row)?;
        if items.len() != types.len() {
            return Err(query_err("row length does not match fields"));
        }
        let mut values = Vec::with_capacity(items.len());
        for (item, ty) in items.into_iter().zip(types) {
            let undefined = c.js.type_of(item)? == sys::ValueType::napi_undefined;
            values.push(if defaults && undefined { None } else { Some(c.value(item, Some(*ty)).map_err(engine_err)?) });
        }
        out.push(values);
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn update_many_plan(
    env: &Env,
    schema: &schema::Schema,
    target: Target,
    model: &str,
    fields: &[String],
    rows: Unknown<'_>,
    filters_json: &str,
    params_: Unknown<'_>,
    returning: bool,
    model_fields: Option<&[String]>,
    batch_size: Option<u32>,
    without_defaults: &str,
    extras: &exec::ManyExtras,
) -> napi::Result<(Vec<sea_query::UpdateStatement>, exec::UpdateMany)> {
    let values = convert_rows(env, schema, model, fields, rows, false)?
        .into_iter()
        .map(|r| r.into_iter().map(|v| v.expect("no defaults in update_many")).collect())
        .collect();
    let (filters, scope) = monorm_engine::params::scoped_filters(filters_json).map_err(engine_err)?;
    let p = params(env, params_)?;
    let p = monorm_engine::params::Scoped { params: &p, scope: &scope };
    exec::plan_update_many_with(schema, target, model, fields, values, extras, &filters, &p, returning, model_fields, batch_size.map(|n| n as usize), &serde_json::from_str(without_defaults).map_err(|e| query_err(format!("invalid bypass: {e}")))?)
        .map_err(engine_err)
}

/// What an `updateMany` adds to its plain rows: `[json, shapeOf, slots]`, read by
/// `ManyExtras::from_json`.
fn many_extras(env: &Env, many: &Option<Unknown<'_>>) -> napi::Result<exec::ManyExtras> {
    let Some(many) = many else { return Ok(Default::default()) };
    let c = conv(env)?;
    if c.js.type_of(many.raw())? != sys::ValueType::napi_object {
        return Ok(Default::default());
    }
    let parts = c.js.elements(many.raw())?;
    let [json, shape_of, slots] = parts.as_slice() else { return Err(query_err("invalid update_many expressions")) };
    let json = c.js.string(*json)?;
    let shape_of = c.js.elements(*shape_of)?.into_iter().map(|at| Ok(c.js.f64(at)? as usize)).collect::<napi::Result<Vec<_>>>()?;
    let slots = c.js.elements(*slots)?.into_iter()
        .map(|row| c.js.elements(row)?.into_iter().map(|v| c.value(v, None).map_err(engine_err)).collect::<napi::Result<Vec<_>>>())
        .collect::<napi::Result<Vec<_>>>()?;
    exec::ManyExtras::from_json(&json, &shape_of, slots).map_err(engine_err)
}

fn inspection_json(result: monorm_engine::inspect::Inspection) -> napi::Result<String> {
    serde_json::to_string(&result).map_err(query_err)
}

fn inspect_operation(env: &Env, schema: &schema::Schema, target: Target, op_json: &str, params_: Unknown<'_>) -> napi::Result<String> {
    let op = parse_op(op_json).map_err(engine_err)?;
    let plan = Planner::plan(schema, target, &op, &params(env, params_)?).map_err(engine_err)?;
    inspection_json(monorm_engine::inspect::Inspection::plans(&[plan], false))
}

#[allow(clippy::too_many_arguments)]
fn inspect_insert(env: &Env, schema: &schema::Schema, target: Target, model: &str, fields: &[String], rows: Unknown<'_>,
    options: &str, params_: Unknown<'_>, batch_size: Option<u32>, returning: bool) -> napi::Result<String> {
    let opts: monorm_engine::inspect::InsertOptions = serde_json::from_str(options).map_err(query_err)?;
    let conflict = opts.conflict.map(|target| match opts.update {
        Some(update) => Conflict::Update { target, index: monorm_engine::exec::index_target(opts.indexes), update, set: opts.set },
        None => Conflict::Nothing { target, index: monorm_engine::exec::index_target(opts.indexes) },
    });
    let values = convert_rows(env, schema, model, fields, rows, true)?;
    let p = params(env, params_)?;
    let scoped = monorm_engine::params::Scoped { params: &p, scope: &opts.scope };
    let plans = exec::plan_inserts(schema, target, model, fields, values, conflict, &scoped, batch_size.map(|n| n as usize), returning, opts.model_fields.as_deref(), &opts.without_defaults).map_err(engine_err)?;
    let batching = plans.len() > 1;
    inspection_json(monorm_engine::inspect::Inspection::plans(&plans, batching))
}

#[allow(clippy::too_many_arguments)]
fn inspect_updates(env: &Env, schema: &schema::Schema, target: Target, model: &str, fields: &[String], rows: Unknown<'_>,
    filters_json: &str, params_: Unknown<'_>, batch_size: Option<u32>, returning: bool, model_fields: Option<Vec<String>>, without_defaults: &str, many: &Option<Unknown<'_>>) -> napi::Result<String> {
    let (stmts, _) = update_many_plan(env, schema, target, model, fields, rows, filters_json, params_, returning, model_fields.as_deref(), batch_size, without_defaults, &many_extras(env, many)?)?;
    let batching = stmts.len() > 1;
    inspection_json(monorm_engine::inspect::Inspection::new(stmts.into_iter().map(|s| {
        use sea_query::QueryStatementBuilder;
        monorm_engine::inspect::statement(&s.into_sub_query_statement(), batching)
    }).collect()))
}

// -- schema -----------------------------------------------------------------------------------

/// The compiled schema. Usable without a connection, e.g. to render SQL.
#[napi(js_name = "Schema")]
pub struct JsSchema {
    inner: Arc<schema::Schema>,
    migrations: Arc<Migratable>,
}

/// The logical stage of one compile, with the compiled schema JSON. It stays opaque to JavaScript, which
/// only hands it back to `Schema`.
#[napi(js_name = "Staged")]
pub struct JsStaged {
    project: Arc<migrate::logical::Project>,
    ir: String,
}

#[napi]
impl JsStaged {
    /// The compiled schema JSON, as `compileSchema` returns it.
    #[napi(getter)]
    pub fn ir(&self) -> String {
        self.ir.clone()
    }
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

    fn project(&self) -> napi::Result<Arc<migrate::logical::Project>> {
        let built = self.project.get_or_init(|| match &self.source {
            Some(ir) => migrate::logical::Project::of_lowered(ir).map(Arc::new),
            None => Err("this schema carries no logical stage".into()),
        });
        built.clone().map_err(schema_err)
    }
}

impl JsSchema {
    fn build(mut ir: ir::SchemaIr, packages: Option<std::collections::BTreeMap<String, String>>, project: Option<Arc<migrate::logical::Project>>) -> napi::Result<Self> {
        monorm_core::behavior::prepare(&mut ir, Some("typescript")).map_err(schema_err)?;
        let migrations = match project {
            Some(project) => Migratable::ready(project),
            None => Migratable::of_ir(ir.clone()),
        };
        let inner = match packages {
            Some(packages) => {
                let packages = packages.into_iter().map(|(id, dir)| (id, std::path::PathBuf::from(dir))).collect();
                schema::Schema::from_ir_with_packages(ir, &packages)
            }
            None => schema::Schema::from_ir_unbound(ir),
        }
        .map_err(schema_err)?;
        db::require_dialect(inner.dialect).map_err(|e| schema_err(e.to_string()))?;
        Ok(JsSchema { inner: Arc::new(inner), migrations: Arc::new(migrations) })
    }
}

#[napi]
impl JsSchema {
    /// `Engine.prepareRead` without a connection: `sql()` and `inspect()` only.
    #[napi]
    pub fn prepare_read(&self, op_json: String, n: u32, declared: Vec<Option<String>>) -> napi::Result<PreparedRead> {
        prepared_read(&self.inner, Target::new(self.inner.dialect), &op_json, n, &declared, None)
    }

    /// `Engine.prepareWrite` without a connection: `sql()` and `inspect()` only.
    #[napi]
    pub fn prepare_write(&self, op_json: String, n: u32, declared: Vec<Option<String>>) -> napi::Result<PreparedWrite> {
        prepared_write(&self.inner, Target::new(self.inner.dialect), &op_json, n, &declared, None, None)
    }

    /// `Engine.prepareInsert` without a connection.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_insert(&self, model: String, fields: Vec<String>, options: String, n: u32, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<u32>) -> napi::Result<PreparedRows> {
        prepared_rows(&self.inner, Target::new(self.inner.dialect), "insert", &model, fields, &options, returning, batch_size, n, &declared, None, None)
    }

    /// `Engine.prepareUpdateMany` without a connection.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_update_many(&self, model: String, fields: Vec<String>, options: String, n: u32, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<u32>) -> napi::Result<PreparedRows> {
        prepared_rows(&self.inner, Target::new(self.inner.dialect), "update_many", &model, fields, &options, returning, batch_size, n, &declared, None, None)
    }

    /// The static read flags of each model (JSON `{model: {filtered, fields, related}}`).
    #[napi]
    pub fn read_flags(&self) -> String {
        plan::read_flags_json(&self.inner).to_string()
    }

    /// The order the engine uses for a select IR document (JSON `[{field, desc, nulls}]`).
    #[napi]
    pub fn effective_order(&self, select_json: String) -> napi::Result<String> {
        plan::effective_order_json(&self.inner, &select_json).map(|v| v.to_string()).map_err(engine_err)
    }

    /// The filter defaults of a select IR document (JSON `[{source, name, expr, active}]`).
    #[napi]
    pub fn current_filter(&self, select_json: String) -> napi::Result<String> {
        plan::current_filter_json(&self.inner, &select_json).map(|v| v.to_string()).map_err(engine_err)
    }

    /// Inspect planned templates without executing or collecting statement events.
    #[napi]
    pub fn inspect(&self, env: &Env, op_json: String, params_: Unknown<'_>) -> napi::Result<String> {
        inspect_operation(env, &self.inner, Target::new(self.inner.dialect), &op_json, params_)
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn inspect_insert(&self, env: &Env, model: String, fields: Vec<String>, rows: Unknown<'_>, options: String,
        params_: Unknown<'_>, batch_size: Option<u32>, returning: bool) -> napi::Result<String> {
        inspect_insert(env, &self.inner, Target::new(self.inner.dialect), &model, &fields, rows, &options, params_, batch_size, returning)
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn inspect_update_many(&self, env: &Env, model: String, fields: Vec<String>, rows: Unknown<'_>, filters_json: String,
        params_: Unknown<'_>, batch_size: Option<u32>, returning: bool, without_defaults: String, model_fields: Option<Vec<String>>, many: Option<Unknown<'_>>) -> napi::Result<String> {
        inspect_updates(env, &self.inner, Target::new(self.inner.dialect), &model, &fields, rows, &filters_json, params_, batch_size, returning, model_fields, &without_defaults, &many)
    }

    /// Converts and plans a single-row insert without SQL or I/O (`prepareInsert`); the
    /// write protection check runs here too, before a caller's own I/O.
    #[napi]
    pub fn validate_insert(&self, env: &Env, model: String, fields: Vec<String>, rows: Unknown<'_>, allowed: Vec<String>) -> napi::Result<()> {
        protect::Writable::insert(&self.inner, &model, None).and_then(|check| check.check(&self.inner, &allowed)).map_err(engine_err)?;
        let values = convert_rows(env, &self.inner, &model, &fields, rows, true)?;
        exec::plan_insert(&self.inner, Target::new(self.inner.dialect), &model, &fields, values, None, &monorm_engine::NoParams, &ir::Bypass::default()).map_err(engine_err)?;
        Ok(())
    }

    /// Plans an update without SQL or I/O; true when its filters pin one row by a
    /// non-null primary key or unique field (`prepareUpdate`).
    #[napi]
    pub fn unique_row_update(&self, env: &Env, op_json: String, params_: Unknown<'_>, allowed: Vec<String>) -> napi::Result<bool> {
        let op = parse_op(&op_json).map_err(engine_err)?;
        protect::Writable::operation(&self.inner, &op).and_then(|check| check.check(&self.inner, &allowed)).map_err(engine_err)?;
        let p = params(env, params_)?;
        plan::unique_row_update(&self.inner, Target::new(self.inner.dialect), &op, &p).map_err(engine_err)
    }

    /// `staged` is the logical stage that the compile of `schema_json` left: migrations lower from it, so
    /// the SQL that the compiler and the extensions made stays portable.
    #[napi(constructor)]
    pub fn new(schema_json: String, packages: Option<std::collections::BTreeMap<String, String>>, staged: Option<&JsStaged>) -> napi::Result<Self> {
        let ir: ir::SchemaIr =
            ir::SchemaIr::from_json(&schema_json).map_err(schema_err)?;
        Self::build(ir, packages, staged.map(|s| s.project.clone()))
    }

    /// The schema file `path`, compiled for its own dialect and checked on each other one: it carries the
    /// logical form that migrations lower from.
    #[napi(factory)]
    pub fn from_file(env: &Env, path: String, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>) -> napi::Result<Self> {
        let installed = installed(apps, extensions)?;
        let compiled = migrate::dialects::compile(std::path::Path::new(&path), &installed).map_err(schema_err)?;
        emit_warnings(env, &compiled.compiled)?;
        for warning in &compiled.warnings {
            Js(env.raw()).emit_warning(warning, "SchemaWarning")?;
        }
        let (ir, _) = monorm_core::dsl::check(compiled.compiled.ir).map_err(schema_err)?;
        Self::build(ir, None, Some(Arc::new(compiled.project)))
    }

    /// SQL for an operation with parameters inlined. For debugging and tests only.
    #[napi]
    pub fn sql(&self, env: &Env, op_json: String, params_: Unknown<'_>) -> napi::Result<String> {
        let op = parse_op(&op_json).map_err(engine_err)?;
        let target = Target::new(self.inner.dialect);
        let p = params(env, params_)?;
        let plan = Planner::plan(&self.inner, target, &op, &p).map_err(engine_err)?;
        Ok(exec::sql(target, &plan))
    }

    /// SQL for an operation with its parameter placeholders: the statement shape.
    #[napi]
    pub fn statement(&self, env: &Env, op_json: String, params_: Unknown<'_>) -> napi::Result<String> {
        let op = parse_op(&op_json).map_err(engine_err)?;
        let target = Target::new(self.inner.dialect);
        let p = params(env, params_)?;
        let plan = Planner::plan(&self.inner, target, &op, &p).map_err(engine_err)?;
        Ok(exec::statement(target, &plan))
    }

    /// The SQL of `update_many` (one statement per batch), parameters inlined.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn update_many_sql(
        &self,
        env: &Env,
        model: String,
        fields: Vec<String>,
        rows: Unknown<'_>,
        filters_json: String,
        params_: Unknown<'_>,
        batch_size: Option<u32>,
        disable: Vec<String>,
        many: Option<Unknown<'_>>,
    ) -> napi::Result<Vec<String>> {
        let target = Target::new(self.inner.dialect).without(&disable).map_err(query_err)?;
        let (stmts, _) =
            update_many_plan(env, &self.inner, target, &model, &fields, rows, &filters_json, params_, false, None, batch_size, "false", &many_extras(env, &many)?)?;
        Ok(stmts.iter().map(|s| db::to_string(target.dialect, s)).collect())
    }

    /// Idempotent DDL for the whole schema, in dependency order.
    #[napi]
    pub fn ddl(&self) -> napi::Result<Vec<String>> {
        migrate::create_all(&self.inner).map_err(schema_err)
    }

    /// The next migration for the migrations directory `dir`, without writing: JSON
    /// `{name, operations: [{summary, warning, destructive, atomic}]}`; no operations when nothing changed.
    #[napi]
    pub fn plan_migration(&self, dir: String, template: Option<String>, online: Option<bool>, name: Option<String>) -> napi::Result<String> {
        let template = name_template(template.as_deref())?;
        let opts = migrate::files::MakeOptions { name: name.as_deref(), template: &template, online: online.unwrap_or(false), ..Default::default() };
        let (name, file) = migrate::files::next(std::path::Path::new(&dir), &*self.migrations.project()?, &opts).map_err(schema_err)?;
        let ops: Vec<_> = file
            .operations
            .iter()
            .map(|o| serde_json::json!({"summary": o.summary(), "warning": o.warning(), "destructive": o.destructive(), "atomic": o.atomic}))
            .collect();
        Ok(serde_json::json!({"name": name, "operations": ops}).to_string())
    }

    /// Writes the next migration into `dir`; returns its name, or null when nothing changed
    /// (and not `empty`).
    #[napi]
    pub fn make_migration(&self, dir: String, name: Option<String>, empty: Option<bool>, online: Option<bool>, baseline: Option<bool>, template: Option<String>) -> napi::Result<Option<String>> {
        let template = name_template(template.as_deref())?;
        let opts = migrate::files::MakeOptions { name: name.as_deref(), template: &template, empty: empty.unwrap_or(false), online: online.unwrap_or(false) };
        let project = self.migrations.project()?;
        let made = migrate::files::make(std::path::Path::new(&dir), &project, &opts).map_err(schema_err)?;
        if baseline.unwrap_or(false) {
            migrate::files::make_baseline_rules(std::path::Path::new(&dir), &project, &template).map_err(schema_err)?;
        }
        Ok(made.map(|(entry, _)| entry.name))
    }

    /// Folds the migrations of `dir` up to `to` into one file that lists them in `replaces`: `[name, path]`.
    #[napi]
    pub fn squash_migration(&self, dir: String, to: String, name: Option<String>, template: Option<String>) -> napi::Result<Vec<String>> {
        let template = name_template(template.as_deref())?;
        let (entry, _) = migrate::files::squash(std::path::Path::new(&dir), &to, name.as_deref(), &template).map_err(|m| tagged("MigrationError", m))?;
        Ok(vec![entry.name, entry.path.to_string_lossy().into_owned()])
    }

    /// The numbered operations of the migration `name` of `dir` with their SQL for this schema's dialect
    /// (what `sqlmigrate` prints).
    #[napi]
    pub fn sqlmigrate(&self, dir: String, name: String, down: Option<bool>, dialect: Option<String>) -> napi::Result<String> {
        let direction = if down.unwrap_or(false) { migrate::render::Direction::Down } else { migrate::render::Direction::Up };
        let project = self.migrations.project()?;
        let lowering = project.lowering.for_dialect_name(dialect.as_deref()).map_err(schema_err)?;
        migrate::render_migration(&lowering, std::path::Path::new(&dir), &name, direction).map_err(schema_err)
    }
}

fn name_template(template: Option<&str>) -> napi::Result<migrate::files::NameTemplate> {
    match template {
        Some(t) => migrate::files::NameTemplate::parse(t).map_err(schema_err),
        None => Ok(Default::default()),
    }
}

// -- transactions -------------------------------------------------------------------------------

/// A database transaction (or savepoint, when nested).
#[napi]
pub struct Transaction {
    inner: Arc<dyn db::Transaction>,
}

#[napi]
impl Transaction {
    #[napi]
    pub fn commit<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let tx = self.inner.clone();
        env.spawn_future(async move { tx.commit().await.map_err(db_tagged) })
    }

    #[napi]
    pub fn rollback<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let tx = self.inner.clone();
        env.spawn_future(async move { tx.rollback().await.map_err(db_tagged) })
    }

    /// Marks the transaction failed, as if a statement had failed with `message`.
    #[napi]
    pub fn mark_failed(&self, message: String) {
        self.inner.mark_failed(DbError::other(message));
    }
}

/// The work of one migration in one direction: the transaction groups to run (see `monorm_engine::migrate::Plan`).
#[napi]
pub struct MigrationPlan {
    inner: Arc<engine_migrate::Plan>,
}

#[napi]
impl MigrationPlan {
    #[napi(getter)]
    pub fn name(&self) -> String {
        self.inner.migration.name.clone()
    }

    #[napi(getter)]
    pub fn path(&self) -> String {
        self.inner.migration.path.to_string_lossy().into_owned()
    }

    /// `"up"` or `"down"`.
    #[napi(getter)]
    pub fn direction(&self) -> String {
        match self.inner.direction {
            migrate::render::Direction::Up => "up".into(),
            migrate::render::Direction::Down => "down".into(),
        }
    }

    /// The error text starts with this.
    #[napi(getter)]
    pub fn what(&self) -> String {
        self.inner.what.clone()
    }

    /// JSON `[{atomic, items: [{first, last, entry}]}]`: for each group whether it runs in a transaction,
    /// and its items, `entry` being the `file:function` of a code item (null for SQL) and `tables` the final table name
    /// of each model, by model identity, at that item (empty for SQL).
    #[napi(getter)]
    pub fn groups(&self) -> String {
        let groups: Vec<_> = self
            .inner
            .rendered
            .groups
            .iter()
            .map(|g| {
                let items: Vec<_> = g
                    .items
                    .iter()
                    .map(|i| {
                        let (entry, tables) = match &i.body {
                            migrate::render::Body::Code(c) => (engine_migrate::Host::TypeScript.entry(c).map(str::to_owned), c.tables.clone()),
                            migrate::render::Body::Sql(_) => (None, Default::default()),
                        };
                        serde_json::json!({"first": i.first, "last": i.last, "entry": entry, "tables": tables})
                    })
                    .collect();
                serde_json::json!({"atomic": g.atomic, "items": items})
            })
            .collect();
        serde_json::Value::Array(groups).to_string()
    }
}

/// What a rollback names: the migrations to revert, and an `--ops` slice of one migration.
fn down_args(steps: u32, target: Option<String>, ops_migration: Option<String>, ops: Option<String>) -> napi::Result<(engine_migrate::Down, Option<(String, engine_migrate::Slice)>)> {
    let down = match target {
        Some(t) => engine_migrate::Down::To(t),
        None => engine_migrate::Down::Steps(steps as usize),
    };
    let slice = match (ops_migration, ops) {
        (Some(name), Some(text)) => Some((name, engine_migrate::parse_slice(&text).map_err(engine_err)?)),
        _ => None,
    };
    Ok((down, slice))
}

/// A scope key and the database setting that carries its value.
#[napi(object)]
pub struct ScopeSetting {
    pub key: String,
    pub setting: String,
}

// -- trace ----------------------------------------------------------------------------------------

/// One statement the database ran: `start` in Unix milliseconds, `duration` in milliseconds.
#[napi(object)]
pub struct QueryEvent {
    pub sql: String,
    pub start: f64,
    pub duration: f64,
    pub rows: f64,
    pub error: Option<String>,
    /// The settings in force for the statement: `{ name: value }`.
    pub settings: std::collections::HashMap<String, String>,
}

/// The statements of the engine calls it is passed to, drained by `take()`.
#[napi]
pub struct Trace(monorm_engine::trace::Trace);

#[napi]
impl Trace {
    #[napi(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Trace(monorm_engine::trace::Trace::new())
    }

    /// The events so far, oldest first; the trace is empty afterwards.
    #[napi]
    pub fn take(&self) -> Vec<QueryEvent> {
        self.0
            .take()
            .into_iter()
            .map(|e| QueryEvent {
                sql: e.sql,
                start: e.start.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0,
                duration: e.duration.as_secs_f64() * 1000.0,
                rows: e.rows as f64,
                error: e.error,
                settings: e.settings.into_iter().collect(),
            })
            .collect()
    }
}

/// A held session advisory lock (`db.lock(key, { session: true }, fn)`).
#[napi]
pub struct SessionLock {
    inner: Arc<dyn db::SessionLock>,
    unlock: String,
}

#[napi]
impl SessionLock {
    #[napi]
    pub fn release<'env>(&self, env: &'env Env, trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, ()>> {
        let lock = self.inner.clone();
        let (sql, trace) = (self.unlock.clone(), trace.map(|t| t.0.clone()));
        env.spawn_future(async move {
            monorm_engine::trace::timed(trace.as_ref(), sql, lock.release(), |_| 1).await.map_err(db_tagged)
        })
    }
}

/// `"big_int"` or `"big_int[]"`: the declared type of a prepared parameter.
fn declared_type(name: &str) -> napi::Result<ValueType> {
    let (base, array) = match name.strip_suffix("[]") {
        Some(base) => (base, true),
        None => (name, false),
    };
    let ty: ir::ColType = serde_json::from_value(serde_json::Value::String(base.to_string()))
        .map_err(|_| query_err(format!("param() has no column type {name:?}")))?;
    Ok(ValueType { ty, array, enum_idx: None })
}

fn prepared_read(schema: &Arc<schema::Schema>, target: Target, op_json: &str, n: u32, declared: &[Option<String>],
    driver: Option<Arc<dyn Driver>>) -> napi::Result<PreparedRead> {
    let op = parse_op(op_json).map_err(engine_err)?;
    let declared = declared.iter().map(|d| d.as_deref().map(declared_type).transpose()).collect::<napi::Result<Vec<_>>>()?;
    let inner = monorm_engine::prepared::PreparedRead::prepare(schema, target, &op, n as usize, &declared).map_err(engine_err)?;
    Ok(PreparedRead { inner: Arc::new(inner), driver, schema: schema.clone() })
}

fn declared_types(declared: &[Option<String>]) -> napi::Result<Vec<Option<ValueType>>> {
    declared.iter().map(|d| d.as_deref().map(declared_type).transpose()).collect()
}

fn prepared_write(schema: &Arc<schema::Schema>, target: Target, op_json: &str, n: u32, declared: &[Option<String>],
    driver: Option<Arc<dyn Driver>>, settings: Option<Vec<(String, String)>>) -> napi::Result<PreparedWrite> {
    let op = parse_op(op_json).map_err(engine_err)?;
    let inner = monorm_engine::prepared_write::PreparedWrite::prepare(schema, target, &op, n as usize, &declared_types(declared)?).map_err(engine_err)?;
    let writable = protect::Writable::operation(schema, &op).map_err(engine_err)?;
    Ok(PreparedWrite { inner: Arc::new(inner), driver, settings, schema: schema.clone(), writable })
}

#[allow(clippy::too_many_arguments)]
fn prepared_rows(schema: &Arc<schema::Schema>, target: Target, kind: &str, model: &str, fields: Vec<String>, options: &str,
    returning: bool, batch_size: Option<u32>, n: u32, declared: &[Option<String>], driver: Option<Arc<dyn Driver>>, settings: Option<Vec<(String, String)>>) -> napi::Result<PreparedRows> {
    use monorm_engine::prepared_write::RowsSpec;
    let spec = RowsSpec::from_options(kind, model, fields, options, returning, batch_size.map(|b| b as usize), n as usize, declared_types(declared)?)
        .map_err(engine_err)?;
    let writable = protect::Writable::rows(schema, &spec).map_err(engine_err)?;
    let inner = monorm_engine::prepared_write::PreparedRows::prepare(schema.clone(), target, spec).map_err(engine_err)?;
    Ok(PreparedRows { inner: Arc::new(inner), driver, settings, schema: schema.clone(), writable })
}

// -- prepared reads ---------------------------------------------------------------------------

/// A read planned once (`Engine.prepareRead`): the SQL text and the slot map live in Rust.
#[napi]
pub struct PreparedRead {
    inner: Arc<monorm_engine::prepared::PreparedRead>,
    /// None on a schema without a connection: `sql()` and `inspect()` only.
    driver: Option<Arc<dyn Driver>>,
    schema: Arc<schema::Schema>,
}

#[napi]
impl PreparedRead {
    /// Converts `params_` and runs the held statement, in `tx` when given (see `outcome_js`).
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn run<'env>(&self, env: &'env Env, params_: Unknown<'_>, tx: Option<&Transaction>, trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, Raw>> {
        let call = self.inner.call(&params(env, params_)?).map_err(engine_err)?;
        let conn: Arc<dyn Executor> = match (tx, &self.driver) {
            (Some(tx), _) => tx.inner.clone(),
            (None, Some(driver)) => driver.clone(),
            (None, None) => return Err(query_err("the schema has no connection")),
        };
        let conn = monorm_engine::trace::wrap(conn, trace.map(|t| &t.0));
        let inner = self.inner.clone();
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { inner.run(conn.as_ref(), call).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// The statement of a call with its values inlined.
    #[napi]
    pub fn sql(&self, env: &Env, params_: Unknown<'_>) -> napi::Result<String> {
        let call = self.inner.call(&params(env, params_)?).map_err(engine_err)?;
        Ok(self.inner.sql(&call))
    }

    #[napi]
    pub fn inspect(&self) -> String {
        self.inner.inspection().to_string()
    }
}

// -- prepared writes --------------------------------------------------------------------------

/// An update or a delete planned once (`Engine.prepareWrite`).
#[napi]
pub struct PreparedWrite {
    inner: Arc<monorm_engine::prepared_write::PreparedWrite>,
    /// None on a schema without a connection: `sql()` and `inspect()` only.
    driver: Option<Arc<dyn Driver>>,
    settings: Option<Vec<(String, String)>>,
    schema: Arc<schema::Schema>,
    writable: protect::Writable,
}

#[napi]
impl PreparedWrite {
    /// Checks the write guard (`allowed`), converts `params_` and runs the held statement.
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn run<'env>(&self, env: &'env Env, params_: Unknown<'_>, tx: Option<&Transaction>, allowed: Option<Vec<String>>,
        trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, Raw>> {
        self.writable.check(&self.schema, allowed.as_deref().unwrap_or_default()).map_err(engine_err)?;
        let call = self.inner.call(&params(env, params_)?).map_err(engine_err)?;
        let conn: Arc<dyn Executor> = match (tx, &self.driver, &self.settings) {
            (Some(tx), _, Some(settings)) => db::SettingsTx::wrap(tx.inner.clone(), settings.clone()),
            (Some(tx), _, None) => tx.inner.clone(),
            (None, Some(driver), _) => driver.clone(),
            (None, None, _) => return Err(query_err("the schema has no connection")),
        };
        let conn = monorm_engine::trace::wrap(conn, trace.map(|t| &t.0));
        let inner = self.inner.clone();
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { inner.run(conn.as_ref(), call).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// The statement of a call with its values inlined.
    #[napi]
    pub fn sql(&self, env: &Env, params_: Unknown<'_>) -> napi::Result<String> {
        let call = self.inner.call(&params(env, params_)?).map_err(engine_err)?;
        Ok(self.inner.sql(&call))
    }

    #[napi]
    pub fn inspect(&self) -> String {
        self.inner.inspection().to_string()
    }
}

/// An insert or `updateMany` of rows planned once (`Engine.prepareInsert`,
/// `Engine.prepareUpdateMany`): the statement for a row count is chosen per call.
#[napi]
pub struct PreparedRows {
    inner: Arc<monorm_engine::prepared_write::PreparedRows>,
    driver: Option<Arc<dyn Driver>>,
    settings: Option<Vec<(String, String)>>,
    schema: Arc<schema::Schema>,
    writable: protect::Writable,
}

#[napi]
impl PreparedRows {
    /// Checks the write guard, converts `rows` (arrays aligned with the fields) and runs
    /// the write. `params_` holds the values the conflict `set` reads, then the scope values.
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn run<'env>(&self, env: &'env Env, rows: Unknown<'_>, params_: Unknown<'_>, tx: Option<&Transaction>,
        allowed: Option<Vec<String>>, trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, Raw>> {
        self.writable.check(&self.schema, allowed.as_deref().unwrap_or_default()).map_err(engine_err)?;
        let rows = convert_cells(env, self.inner.field_types(), rows, true)?;
        let conn: Arc<dyn Executor> = match (tx, &self.driver, &self.settings) {
            (Some(tx), _, Some(settings)) => db::SettingsTx::wrap(tx.inner.clone(), settings.clone()),
            (Some(tx), _, None) => tx.inner.clone(),
            (None, Some(driver), _) => driver.clone(),
            (None, None, _) => return Err(query_err("the schema has no connection")),
        };
        let own_tx = tx.is_none();
        let conn = monorm_engine::trace::wrap(conn, trace.map(|t| &t.0));
        let inner = self.inner.clone();
        let schema = self.schema.clone();
        let call = inner.call(&params(env, params_)?, rows).map_err(engine_err)?;
        env.spawn_future_with_callback(
            async move { inner.execute(conn.as_ref(), call, own_tx).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }
}

// -- engine ---------------------------------------------------------------------------------------

#[napi]
pub struct Engine {
    driver: Arc<dyn Driver>,
    target: Target,
    schema: Arc<schema::Schema>,
    migrations: Arc<Migratable>,
    /// The settings of a `with_settings` engine, in force for each statement in a transaction.
    settings: Option<Vec<(String, String)>>,
}

impl Engine {
    /// The lowering of the schema's project, for the migration commands.
    fn lowering(&self) -> napi::Result<migrate::logical::Lowering> {
        Ok(self.migrations.project()?.lowering.clone())
    }

    fn conn(&self, tx: Option<&Transaction>) -> Arc<dyn Executor> {
        match (tx, &self.settings) {
            (Some(tx), Some(settings)) => db::SettingsTx::wrap(tx.inner.clone(), settings.clone()),
            (Some(tx), None) => tx.inner.clone(),
            (None, _) => self.driver.clone(),
        }
    }

    /// `conn(tx)`, recording each statement into `trace` when given.
    fn traced(&self, tx: Option<&Transaction>, trace: Option<&Trace>) -> Arc<dyn Executor> {
        monorm_engine::trace::wrap(self.conn(tx), trace.map(|t| &t.0))
    }

    fn script<'env>(
        &self,
        env: &'env Env,
        statements: Vec<String>,
        tx: Option<&Transaction>,
    ) -> napi::Result<PromiseRaw<'env, ()>> {
        let conn = self.conn(tx);
        let in_tx = tx.is_some();
        env.spawn_future(async move { exec::run_script(conn, statements, in_tx).await.map_err(engine_err) })
    }
}

#[napi]
impl Engine {
    /// Plans a read once (`op_json`: a select, count or exists) for `n` parameters, scope
    /// values included. `declared` holds a parameter's declared type (`"big_int"`, or
    /// `"big_int[]"` for a list) or null.
    #[napi]
    pub fn prepare_read(&self, op_json: String, n: u32, declared: Vec<Option<String>>) -> napi::Result<PreparedRead> {
        prepared_read(&self.schema, self.target, &op_json, n, &declared, Some(self.driver.clone()))
    }

    /// Plans an update or a delete once for `n` parameters, scope values included.
    #[napi]
    pub fn prepare_write(&self, op_json: String, n: u32, declared: Vec<Option<String>>) -> napi::Result<PreparedWrite> {
        prepared_write(&self.schema, self.target, &op_json, n, &declared, Some(self.driver.clone()), self.settings.clone())
    }

    /// Plans an insert (`insertMany`, an upsert) of rows once. `options`: the insert options JSON.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_insert(&self, model: String, fields: Vec<String>, options: String, n: u32, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<u32>) -> napi::Result<PreparedRows> {
        prepared_rows(&self.schema, self.target, "insert", &model, fields, &options, returning, batch_size, n, &declared, Some(self.driver.clone()), self.settings.clone())
    }

    /// Plans `updateMany` once. `options`: `{"filters", "model_fields", "without_defaults"}` JSON.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_update_many(&self, model: String, fields: Vec<String>, options: String, n: u32, declared: Vec<Option<String>>,
        returning: bool, batch_size: Option<u32>) -> napi::Result<PreparedRows> {
        prepared_rows(&self.schema, self.target, "update_many", &model, fields, &options, returning, batch_size, n, &declared, Some(self.driver.clone()), self.settings.clone())
    }

    /// Inspect planned templates without executing or collecting statement events.
    #[napi]
    pub fn inspect(&self, env: &Env, op_json: String, params_: Unknown<'_>) -> napi::Result<String> {
        inspect_operation(env, &self.schema, self.target, &op_json, params_)
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn inspect_insert(&self, env: &Env, model: String, fields: Vec<String>, rows: Unknown<'_>, options: String,
        params_: Unknown<'_>, batch_size: Option<u32>, returning: bool) -> napi::Result<String> {
        inspect_insert(env, &self.schema, self.target, &model, &fields, rows, &options, params_, batch_size, returning)
    }

    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn inspect_update_many(&self, env: &Env, model: String, fields: Vec<String>, rows: Unknown<'_>, filters_json: String,
        params_: Unknown<'_>, batch_size: Option<u32>, returning: bool, without_defaults: String, model_fields: Option<Vec<String>>, many: Option<Unknown<'_>>) -> napi::Result<String> {
        inspect_updates(env, &self.schema, self.target, &model, &fields, rows, &filters_json, params_, batch_size, returning, model_fields, &without_defaults, &many)
    }

    /// Runs one query IR document (see `outcome_js` for what the promise gives).
    #[napi(ts_return_type = "Promise<unknown>")]
    pub fn run<'env>(
        &self,
        env: &'env Env,
        op_json: String,
        params_: Unknown<'_>,
        tx: Option<&Transaction>,
        allowed: Option<Vec<String>>,
        trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, Raw>> {
        let op = parse_op(&op_json).map_err(engine_err)?;
        protect::Writable::operation(&self.schema, &op).and_then(|check| check.check(&self.schema, allowed.as_deref().unwrap_or_default())).map_err(engine_err)?;
        let target = self.target;
        let plan = Planner::plan(&self.schema, target, &op, &params(env, params_)?).map_err(engine_err)?;
        let own_tx = tx.is_none();
        let conn = self.traced(tx, trace);
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { exec::run_in(conn.as_ref(), target, plan, own_tx).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// Runs only the prefetches of a select IR for parent rows the caller has: `keys`
    /// names the root fields they read, `rows` holds those values per parent. The promise
    /// gives `{rows, prefetched}`, `rows` the parents' key rows.
    #[napi(ts_return_type = "Promise<unknown>")]
    #[allow(clippy::too_many_arguments)]
    pub fn prefetch<'env>(
        &self,
        env: &'env Env,
        op_json: String,
        params_: Unknown<'_>,
        keys: Vec<String>,
        rows: Unknown<'_>,
        tx: Option<&Transaction>,
        trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, Raw>> {
        let ir::Operation::Select(q) = parse_op(&op_json).map_err(engine_err)? else {
            return Err(query_err("prefetch() takes a select"));
        };
        let target = self.target;
        let plans = plan::plan_prefetch_only(&self.schema, target, &q, &params(env, params_)?).map_err(engine_err)?;
        let m = self.schema.model(self.schema.model_idx(&q.model).map_err(query_err)?);
        let positions = keys.iter().map(|k| m.field_pos(k).map_err(query_err)).collect::<napi::Result<Vec<_>>>()?;
        let c = conv(env)?;
        let mut values = vec![];
        for row in c.js.elements(rows.raw())? {
            let items = c.js.elements(row)?;
            let mut out = vec![None; m.fields().len()];
            for (item, &pos) in items.into_iter().zip(&positions) {
                out[pos] = Some(c.value(item, Some(m.fields()[pos].value_type())).map_err(engine_err)?);
            }
            values.push(out);
        }
        let conn = self.traced(tx, trace);
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { exec::prefetch(conn.as_ref(), target, Box::new(exec::ValueRows(values)), plans).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// `INSERT ... RETURNING` every column; the promise gives `{model, rows}`, or without
    /// `returning` (default true) the affected-row count.
    ///
    /// `rows` are arrays aligned with `fields` (`undefined`: the column's default). With
    /// `conflict` (unique field names) rows hitting that constraint update the `update`
    /// fields from the new row and apply the `set` assignments (JSON list of
    /// `{"field", "value"}` IR, parameters in `params`), or are skipped if `update` is
    /// null. `conflictIndexes` names the unique indexes whose predicates the conflict
    /// target carries (undefined: the index on exactly the conflict columns). Rows beyond the parameter limit, or beyond `batchSize`, go to further
    /// statements in one transaction (inside `tx` when given). `withoutDefaults` (JSON:
    /// `false`, `true` or a list of names) skips defaults of the model in the DO UPDATE condition.
    #[napi(ts_return_type = "Promise<unknown>")]
    #[allow(clippy::too_many_arguments)]
    pub fn insert<'env>(
        &self,
        env: &'env Env,
        model: String,
        fields: Vec<String>,
        rows: Unknown<'_>,
        conflict: Option<Vec<String>>,
        update: Option<Vec<String>>,
        set: Option<String>,
        params_: Unknown<'_>,
        tx: Option<&Transaction>,
        allowed: Option<Vec<String>>,
        batch_size: Option<u32>,
        conflict_indexes: Option<Vec<String>>,
        trace: Option<&Trace>,
        returning: Option<bool>,
        scope: Option<String>,
        without_defaults: Option<String>,
        model_fields: Option<Vec<String>>,
    ) -> napi::Result<PromiseRaw<'env, Raw>> {
        let returning = returning.unwrap_or(true);
        let without_defaults: ir::Bypass = serde_json::from_str(without_defaults.as_deref().unwrap_or("false")).map_err(|e| query_err(format!("invalid bypass: {e}")))?;
        let set: Vec<ir::Assignment> = match set {
            Some(json) => serde_json::from_str(&json).map_err(|e| query_err(format!("invalid assignment IR: {e}")))?,
            None => vec![],
        };
        let index = monorm_engine::exec::index_target(conflict_indexes);
        let conflict = conflict.map(|target| match update {
            Some(update) => Conflict::Update { target, index, update, set },
            None => Conflict::Nothing { target, index },
        });
        protect::Writable::insert(&self.schema, &model, conflict.as_ref()).and_then(|check| check.check(&self.schema, allowed.as_deref().unwrap_or_default())).map_err(engine_err)?;
        let values = convert_rows(env, &self.schema, &model, &fields, rows, true)?;
        let p = params(env, params_)?;
        let scope = serde_json::from_str(scope.as_deref().unwrap_or("{}")).map_err(|e| query_err(format!("invalid scope IR: {e}")))?;
        let scoped = monorm_engine::params::Scoped { params: &p, scope: &scope };
        let plans = exec::plan_inserts(&self.schema, self.target, &model, &fields, values, conflict, &scoped, batch_size.map(|n| n as usize), returning, model_fields.as_deref(), &without_defaults)
            .map_err(engine_err)?;
        let target = self.target;
        let conn = self.traced(tx, trace);
        let own_tx = tx.is_none();
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { exec::run_inserts(conn.as_ref(), target, plans, own_tx, returning).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// Bulk load with Postgres `COPY` (`insertMany(rows, { copy: true })`); the promise
    /// gives the number of rows written. `rows` are arrays aligned with `fields`.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn copy_insert<'env>(
        &self,
        env: &'env Env,
        model: String,
        fields: Vec<String>,
        rows: Unknown<'_>,
        tx: Option<&Transaction>,
        allowed: Option<Vec<String>>,
        trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, f64>> {
        protect::Writable::insert(&self.schema, &model, None).and_then(|check| check.check(&self.schema, allowed.as_deref().unwrap_or_default())).map_err(engine_err)?;
        let values = convert_rows(env, &self.schema, &model, &fields, rows, true)?;
        let copy = exec::plan_copy(&self.schema, self.target, &model, &fields, values).map_err(engine_err)?;
        let conn = self.traced(tx, trace);
        env.spawn_future(async move { exec::run_copy(conn.as_ref(), copy).await.map(|n| n as f64).map_err(engine_err) })
    }

    /// Updates each row (an array aligned with `fields`, the primary key first) to its
    /// own values, among the rows matching `filtersJson`. Several statements run in one
    /// transaction (inside `tx` when given). Gives the number of rows updated, or
    /// `{model, rows}` with `returning`.
    #[napi(ts_return_type = "Promise<unknown>")]
    #[allow(clippy::too_many_arguments)]
    pub fn update_many<'env>(
        &self,
        env: &'env Env,
        model: String,
        fields: Vec<String>,
        rows: Unknown<'_>,
        filters_json: String,
        params_: Unknown<'_>,
        returning: bool,
        batch_size: Option<u32>,
        tx: Option<&Transaction>,
        without_defaults: Option<String>,
        allowed: Option<Vec<String>>,
        trace: Option<&Trace>,
        model_fields: Option<Vec<String>>,
        many: Option<Unknown<'_>>,
    ) -> napi::Result<PromiseRaw<'env, Raw>> {
        let extras = many_extras(env, &many)?;
        let written: Vec<String> = fields.iter().cloned().chain(extras.written()).collect();
        protect::Writable::update_many(&self.schema, &model, &written).and_then(|check| check.check(&self.schema, allowed.as_deref().unwrap_or_default())).map_err(engine_err)?;
        let (_, um) = update_many_plan(
            env, &self.schema, self.target, &model, &fields, rows, &filters_json, params_, returning, model_fields.as_deref(), batch_size,
            without_defaults.as_deref().unwrap_or("false"), &extras,
        )?;
        let conn = self.traced(tx, trace);
        let own_tx = tx.is_none();
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { exec::run_update_many(conn.as_ref(), um, own_tx).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// Starts a transaction, or a savepoint inside `tx`. `isolation` and `timeout` (seconds)
    /// apply to an outer transaction only; a savepoint rejects them.
    #[napi]
    pub fn begin<'env>(
        &self, env: &'env Env, tx: Option<&Transaction>, isolation: Option<String>, timeout: Option<f64>,
    ) -> napi::Result<PromiseRaw<'env, Transaction>> {
        let conn = self.conn(tx);
        let outer = tx.is_none();
        if !outer && (isolation.is_some() || timeout.is_some()) {
            return Err(tagged("QueryError", "a nested transaction takes no isolation or timeout; it uses those of the outermost transaction"));
        }
        let options = db::TransactionOptions::parse(isolation.as_deref(), timeout).map_err(db_tagged)?;
        env.spawn_future(async move {
            let inner = if outer { db::begin_root(&*conn, options).await } else { conn.begin().await }.map_err(db_tagged)?;
            Ok(Transaction { inner })
        })
    }

    /// Advisory lock on a validated integer key or UTF-8 name, returning a boolean.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn advisory_lock<'env>(
        &self, env: &'env Env, key: String, name: Option<napi::bindgen_prelude::Buffer>,
        exclusive: bool, nowait: bool, tx: &Transaction, trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, bool>> {
        let key = match name {
            Some(name) => monorm_engine::advisory::key(&name),
            None => key.parse::<i64>().map_err(|_| tagged("TypeError", "lock key must fit in 64 bits"))?,
        };
        let conn = self.traced(Some(tx), trace);
        env.spawn_future(async move {
            conn.advisory_lock(key, exclusive, nowait).await.map_err(db_tagged)
        })
    }

    /// This engine on the same pool, with `set_config(name, value, true)` for each setting:
    /// a transaction starts with them, a statement outside one gets a transaction of its own
    /// in the same round trip, and a statement in a transaction that holds other values sets
    /// the changed ones first. `names` is the full set: a name left out goes back to `''`.
    #[napi]
    pub fn with_settings(&self, names: Vec<String>, values: Vec<String>) -> Engine {
        let settings: Vec<(String, String)> = names.into_iter().zip(values).collect();
        let driver: Arc<dyn Driver> = Arc::new(db::WithSettings::new(self.driver.clone(), settings.clone()));
        Engine { driver, target: self.target, schema: self.schema.clone(), migrations: self.migrations.clone(), settings: Some(settings) }
    }

    /// True when a hook reads the scope: `scope()` then accepts any key.
    #[napi]
    pub fn scope_keys_open(&self) -> bool {
        self.schema.scope_keys_open()
    }

    #[napi]
    pub fn write_rule_skips(&self, models: Vec<String>) -> Vec<String> {
        self.schema.write_rule_skips(&models)
    }

    /// The names that `skipTriggers()` accepts.
    #[napi]
    pub fn skippable_triggers(&self) -> Vec<String> {
        self.schema.skippable_triggers().into_iter().collect()
    }

    /// The scope keys that this schema reads or writes: the keys `scope()` accepts.
    #[napi]
    pub fn scope_keys(&self) -> Vec<String> {
        self.schema.scope_keys().into_iter().collect()
    }

    /// The scope keys that an object of the database reads, each with the setting that carries its value.
    #[napi]
    pub fn published_scope_settings(&self) -> Vec<ScopeSetting> {
        self.schema.published_scope_settings().map(|(key, setting)| ScopeSetting { key: key.to_owned(), setting }).collect()
    }

    /// The setting a hard delete sets to `'on'`; empty when the `[database]` table names none.
    #[napi]
    pub fn hard_delete_setting(&self) -> String {
        self.schema.hard_delete_setting().to_owned()
    }

    /// The setting that lists the keys an `unscoped` block opens.
    #[napi]
    pub fn bypass_setting(&self) -> String {
        self.schema.bypass_setting().to_owned()
    }

    /// True when the bypass has the value form: `unscoped()` with no key then opens every key.
    #[napi]
    pub fn bypass_is_value(&self) -> bool {
        self.schema.bypass_is_value()
    }

    /// The text of the bypass setting for an `unscoped` block that opens `open`; an error when the form cannot open only those keys.
    #[napi]
    pub fn bypass_text(&self, open: Vec<String>) -> napi::Result<String> {
        self.schema.bypass_text(&open).map_err(napi::Error::from_reason)
    }

    /// True when a scope key may hold a list of values (`scope_prefix` is set).
    #[napi]
    pub fn scope_list_form(&self) -> bool {
        self.schema.scope_list_form()
    }

    /// The text of a list value for a scope setting; an error when the form has no list or an item cannot be sent.
    #[napi]
    pub fn scope_list_text(&self, key: String, items: Vec<String>) -> napi::Result<String> {
        self.schema.scope_list_text(&key, &items).map_err(napi::Error::from_reason)
    }

    /// Session advisory lock on a pinned connection; `null` when it is not taken.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn session_lock<'env>(
        &self, env: &'env Env, key: String, name: Option<napi::bindgen_prelude::Buffer>,
        exclusive: bool, nowait: bool, timeout_ms: Option<u32>, trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, Option<SessionLock>>> {
        let key = match name {
            Some(name) => monorm_engine::advisory::key(&name),
            None => key.parse::<i64>().map_err(|_| tagged("TypeError", "lock key must fit in 64 bits"))?,
        };
        let driver = self.driver.clone();
        let trace = trace.map(|t| t.0.clone());
        let sql = monorm_engine::advisory::session_sql(key, exclusive, nowait);
        let unlock = monorm_engine::advisory::unlock_sql(key, exclusive);
        env.spawn_future(async move {
            let taken = driver.session_lock(key, exclusive, nowait, timeout_ms.map(u64::from));
            let lock = monorm_engine::trace::timed(trace.as_ref(), sql, taken, |l| l.is_some() as u64).await.map_err(db_tagged)?;
            Ok(lock.map(|inner| SessionLock { inner, unlock }))
        })
    }

    /// Raw SQL escape hatch (one or more statements); gives the rows affected.
    #[napi]
    pub fn execute<'env>(&self, env: &'env Env, sql: String, tx: Option<&Transaction>, trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, f64>> {
        let conn = self.traced(tx, trace);
        env.spawn_future(async move { conn.batch(sql).await.map(|n| n as f64).map_err(db_tagged) })
    }

    /// The query plan of a read IR document (see `exec::explain`), as text.
    #[napi]
    pub fn explain<'env>(
        &self,
        env: &'env Env,
        op_json: String,
        params_: Unknown<'_>,
        analyze: bool,
        tx: Option<&Transaction>,
        trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, String>> {
        let op = parse_op(&op_json).map_err(engine_err)?;
        let target = self.target;
        let plan = Planner::plan(&self.schema, target, &op, &params(env, params_)?).map_err(engine_err)?;
        let conn = self.traced(tx, trace);
        env.spawn_future(async move { exec::explain(conn.as_ref(), target, &plan, analyze).await.map_err(engine_err) })
    }

    /// Raw SQL with parameters (types taken from the values); an array of objects by
    /// column name, cells typed by the database.
    #[napi(ts_return_type = "Promise<Record<string, unknown>[]>")]
    pub fn fetch<'env>(
        &self,
        env: &'env Env,
        sql: String,
        params_: Unknown<'_>,
        tx: Option<&Transaction>,
        trace: Option<&Trace>,
    ) -> napi::Result<PromiseRaw<'env, Raw>> {
        let c = conv(env)?;
        let args = c.js.elements(params_.raw())?.into_iter().map(|v| c.value(v, None)).collect::<monorm_engine::Result<Vec<_>>>().map_err(engine_err)?;
        let conn = self.traced(tx, trace);
        env.spawn_future_with_callback(
            async move { conn.fetch(sql, args).await.map_err(db_tagged) },
            move |env, rows| {
                let c = conv(env)?;
                let js = c.js;
                let out = js.array(rows.len())?;
                for r in 0..rows.len() {
                    let obj = js.object()?;
                    for (col, name) in rows.columns().iter().enumerate() {
                        js.define_own(obj, name, c.cell(rows.cell(r, col).map_err(db_tagged)?)?)?;
                    }
                    js.set_element(out, r as u32, obj)?;
                }
                Ok(Raw(out))
            },
        )
    }

    /// Raw query whose columns are all read as text. For tooling such as the migration
    /// runner, not for application queries.
    #[napi]
    pub fn fetch_text<'env>(
        &self,
        env: &'env Env,
        sql: String,
        tx: Option<&Transaction>,
    ) -> napi::Result<PromiseRaw<'env, Vec<Vec<Option<String>>>>> {
        let conn = self.conn(tx);
        env.spawn_future(async move { conn.query_text(sql).await.map_err(db_tagged) })
    }

    /// Writes one admin log row on `tx` (the connection when null) and returns its id; Rust builds the SQL.
    #[cfg(feature = "admin")]
    #[napi]
    pub fn admin_log<'env>(&self, env: &'env Env, entry_json: String, tx: Option<&Transaction>) -> napi::Result<PromiseRaw<'env, i64>> {
        let (conn, schema) = (self.conn(tx), self.schema.clone());
        env.spawn_future(async move {
            let entry: serde_json::Value = serde_json::from_str(&entry_json).map_err(query_err)?;
            monorm_admin::hostwrite::log_entry(&schema, conn.as_ref(), &entry).await.map_err(query_err)
        })
    }

    #[napi]
    pub fn create_tables<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let stmts = migrate::create_all(&self.schema).map_err(schema_err)?;
        let conn = self.conn(None);
        env.spawn_future(async move { exec::run_schema_script(conn, stmts).await.map_err(engine_err) })
    }

    #[napi]
    pub fn drop_tables<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let stmts = migrate::drop_all(&self.schema).map_err(schema_err)?;
        let conn = self.conn(None);
        env.spawn_future(async move { exec::run_schema_script(conn, stmts).await.map_err(engine_err) })
    }

    /// Empties every model table and restarts identities (test isolation).
    #[napi]
    pub fn truncate_tables<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let stmts = migrate::truncate_all(&self.schema).map_err(schema_err)?;
        let conn = self.conn(None);
        env.spawn_future(async move { exec::run_schema_script(conn, stmts).await.map_err(engine_err) })
    }

    /// `REFRESH MATERIALIZED VIEW [CONCURRENTLY]` for the view model `model`; a `QueryError` for any other model.
    #[napi]
    pub fn refresh<'env>(
        &self,
        env: &'env Env,
        model: String,
        concurrently: bool,
        tx: Option<&Transaction>,
    ) -> napi::Result<PromiseRaw<'env, ()>> {
        let sql = migrate::refresh_statement(&self.schema, &model, concurrently).map_err(|m| tagged("QueryError", m))?;
        self.script(env, vec![sql], tx)
    }

    /// Runs SQL statements in order, in one transaction (Postgres DDL is transactional).
    #[napi]
    pub fn execute_script<'env>(
        &self,
        env: &'env Env,
        statements: Vec<String>,
        tx: Option<&Transaction>,
    ) -> napi::Result<PromiseRaw<'env, ()>> {
        self.script(env, statements, tx)
    }

    /// The migrations of `dir` and whether they are applied: JSON
    /// `[{name, path, applied, appliedAt}]` (see `monorm_engine::migrate`).
    #[napi]
    pub fn migration_status<'env>(&self, env: &'env Env, layout: &MigrationLayout) -> napi::Result<PromiseRaw<'env, String>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        env.spawn_future(async move {
            let out = engine_migrate::status(&*driver, &layout).await.map_err(engine_err)?;
            let rows: Vec<_> = out
                .into_iter()
                .map(|s| serde_json::json!({"name": s.migration.name, "path": s.migration.path, "applied": s.applied, "appliedAt": s.applied_at, "partial": s.partial.map(|(done, total)| serde_json::json!({"done": done, "total": total}))}))
                .collect();
            Ok(serde_json::Value::Array(rows).to_string())
        })
    }

    /// Applies pending migrations (up to `target`); the names applied. With `ops` (`"A-B"`, `"A-"`)
    /// it applies those operations of the one migration `target`. A migration with `run_code` is refused.
    #[napi]
    pub fn migrate_up<'env>(
        &self,
        env: &'env Env,
        layout: &MigrationLayout,
        target: Option<String>,
        allow_destructive: bool,
        ops: Option<String>,
    ) -> napi::Result<PromiseRaw<'env, Vec<String>>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let lowering = self.lowering()?;
        let slice = ops.as_deref().map(engine_migrate::parse_slice).transpose().map_err(engine_err)?;
        env.spawn_future(async move {
            let done = engine_migrate::upgrade(&*driver, &lowering, &layout, target.as_deref(), slice, allow_destructive).await.map_err(engine_err)?;
            Ok(done.into_iter().map(|m| m.name).collect())
        })
    }

    /// The live database as a schema file: JSON `{schema, gaps, steps: [{summary, sql}], views: {path: sql}, database}`
    /// (see `monorm_engine::introspect::pull`).
    #[napi]
    pub fn pull_schema<'env>(&self, env: &'env Env, extensions: Option<std::collections::HashMap<String, String>>) -> napi::Result<PromiseRaw<'env, String>> {
        let driver = self.driver.clone();
        let installed = installed(None, extensions)?;
        env.spawn_future(async move {
            let p = monorm_engine::introspect::pull(&*driver, &installed).await.map_err(engine_err)?;
            Ok(serde_json::json!({"schema": p.schema, "gaps": p.gaps, "steps": p.steps, "views": p.views, "database": p.database.to_toml()}).to_string())
        })
    }

    /// The live database against the newest snapshot of `dir`: JSON
    /// `{migration, steps: [{summary, sql}], gaps}`.
    #[napi]
    pub fn migration_drift<'env>(&self, env: &'env Env, layout: &MigrationLayout, extensions: Option<std::collections::HashMap<String, String>>) -> napi::Result<PromiseRaw<'env, String>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let mut lowering = self.lowering()?;
        // The snapshot may hold declarations that only an installed extension lowers.
        lowering.extensions = installed(None, extensions)?.extensions;
        env.spawn_future(async move {
            let d = monorm_engine::introspect::drift(&*driver, &lowering, &layout).await.map_err(engine_err)?;
            Ok(serde_json::json!({"migration": d.migration, "steps": d.steps, "gaps": d.gaps}).to_string())
        })
    }

    /// Records the first migration of `dir` as applied without running it; its name.
    #[napi]
    pub fn migrate_baseline<'env>(&self, env: &'env Env, layout: &MigrationLayout) -> napi::Result<PromiseRaw<'env, String>> {
        let driver = self.driver.clone();
        let dir = layout.inner.only_dir("baseline").map_err(schema_err)?.to_path_buf();
        env.spawn_future(async move { Ok(engine_migrate::baseline(&*driver, &dir).await.map_err(engine_err)?.name) })
    }

    /// The work `migrateUp` would do for the TypeScript host: one plan for each migration.
    #[napi]
    pub fn migration_plan_up<'env>(
        &self,
        env: &'env Env,
        layout: &MigrationLayout,
        target: Option<String>,
        allow_destructive: bool,
        ops: Option<String>,
        extensions: Option<std::collections::HashMap<String, String>>,
    ) -> napi::Result<PromiseRaw<'env, Vec<MigrationPlan>>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let mut lowering = self.lowering()?;
        lowering.extensions = installed(None, extensions)?.extensions;
        let slice = ops.as_deref().map(engine_migrate::parse_slice).transpose().map_err(engine_err)?;
        env.spawn_future(async move {
            let plans = engine_migrate::plan_up(&*driver, &lowering, &layout, target.as_deref(), slice, Some(engine_migrate::Host::TypeScript), allow_destructive).await.map_err(engine_err)?;
            Ok(plans.into_iter().map(|p| MigrationPlan { inner: Arc::new(p) }).collect())
        })
    }

    /// The refresh of the applied state (`engine_migrate::refresh`): the caller runs it after `migrationPlanUp` and before the groups of its plans.
    #[napi]
    pub fn migration_refresh<'env>(&self, env: &'env Env, layout: &MigrationLayout, allow_destructive: bool, extensions: Option<std::collections::HashMap<String, String>>) -> napi::Result<PromiseRaw<'env, ()>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let mut lowering = self.lowering()?;
        lowering.extensions = installed(None, extensions)?.extensions;
        env.spawn_future(async move {
            engine_migrate::refresh(&*driver, &lowering, &layout, allow_destructive).await.map_err(engine_err)?;
            Ok(())
        })
    }

    /// The work `migrateDown` would do for the TypeScript host. `opsMigration` and `ops` slice one migration.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn migration_plan_down<'env>(
        &self,
        env: &'env Env,
        layout: &MigrationLayout,
        steps: u32,
        target: Option<String>,
        force: bool,
        allow_destructive: bool,
        ops_migration: Option<String>,
        ops: Option<String>,
        extensions: Option<std::collections::HashMap<String, String>>,
    ) -> napi::Result<PromiseRaw<'env, Vec<MigrationPlan>>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let (down, slice) = down_args(steps, target, ops_migration, ops)?;
        let mut lowering = self.lowering()?;
        lowering.extensions = installed(None, extensions)?.extensions;
        env.spawn_future(async move {
            let plans = engine_migrate::plan_down(&*driver, &lowering, &layout, down, slice.as_ref().map(|(n, s)| (n.as_str(), *s)), Some(engine_migrate::Host::TypeScript), force, allow_destructive).await.map_err(engine_err)?;
            Ok(plans.into_iter().map(|p| MigrationPlan { inner: Arc::new(p) }).collect())
        })
    }

    /// Starts group `k` of `plan`, an atomic one: its transaction with the lock taken; null when
    /// another migrator ran the group meanwhile.
    #[napi]
    pub fn migration_begin_group<'env>(&self, env: &'env Env, plan: &MigrationPlan, k: u32, allow_destructive: bool) -> napi::Result<PromiseRaw<'env, Option<Transaction>>> {
        let driver = self.driver.clone();
        let plan = plan.inner.clone();
        env.spawn_future(async move {
            let tx = engine_migrate::begin_group(&*driver, &plan, k as usize, allow_destructive).await.map_err(engine_err)?;
            Ok(tx.map(|inner| Transaction { inner: db::guard(inner) }))
        })
    }

    /// Runs the SQL of item `i` of group `k` in `tx` (from `migrationBeginGroup`).
    #[napi]
    pub fn migration_run_item<'env>(&self, env: &'env Env, tx: &Transaction, plan: &MigrationPlan, k: u32, i: u32) -> napi::Result<PromiseRaw<'env, ()>> {
        let inner = tx.inner.clone();
        let plan = plan.inner.clone();
        env.spawn_future(async move { engine_migrate::run_item(&*inner, &plan.rendered.groups[k as usize].items[i as usize]).await.map_err(engine_err) })
    }

    /// Records the progress of group `k` in `tx` and commits.
    #[napi]
    pub fn migration_finish_group<'env>(&self, env: &'env Env, tx: &Transaction, plan: &MigrationPlan, k: u32) -> napi::Result<PromiseRaw<'env, ()>> {
        let inner = tx.inner.clone();
        let plan = plan.inner.clone();
        env.spawn_future(async move { engine_migrate::finish_group(&*inner, &plan, k as usize).await.map_err(engine_err) })
    }

    /// Runs group `k` of `plan`, one operation outside a transaction (PostgreSQL): false when
    /// another migrator ran it meanwhile.
    #[napi]
    pub fn migration_run_outside<'env>(&self, env: &'env Env, plan: &MigrationPlan, k: u32, allow_destructive: bool) -> napi::Result<PromiseRaw<'env, bool>> {
        let driver = self.driver.clone();
        let plan = plan.inner.clone();
        env.spawn_future(async move { engine_migrate::run_outside(&*driver, &plan, k as usize, allow_destructive).await.map_err(engine_err) })
    }

    /// Moves the progress of a plan with no group to the end of its slice.
    #[napi]
    pub fn migration_record_empty<'env>(&self, env: &'env Env, plan: &MigrationPlan) -> napi::Result<PromiseRaw<'env, ()>> {
        let driver = self.driver.clone();
        let plan = plan.inner.clone();
        env.spawn_future(async move { engine_migrate::record_empty(&*driver, &plan).await.map_err(engine_err) })
    }

    /// Reverts the last `steps` migrations, or every one after `target`; the names reverted. With
    /// `opsMigration` and `ops` it reverts those operations of the one migration.
    #[napi]
    #[allow(clippy::too_many_arguments)]
    pub fn migrate_down<'env>(
        &self,
        env: &'env Env,
        layout: &MigrationLayout,
        steps: u32,
        target: Option<String>,
        force: bool,
        allow_destructive: bool,
        ops_migration: Option<String>,
        ops: Option<String>,
    ) -> napi::Result<PromiseRaw<'env, Vec<String>>> {
        let driver = self.driver.clone();
        let layout = layout.inner.clone();
        let (down, slice) = down_args(steps, target, ops_migration, ops)?;
        let lowering = self.lowering()?;
        env.spawn_future(async move {
            let done = engine_migrate::downgrade(&*driver, &lowering, &layout, down, slice.as_ref().map(|(n, s)| (n.as_str(), *s)), force, allow_destructive).await.map_err(engine_err)?;
            Ok(done.into_iter().map(|m| m.name).collect())
        })
    }

    #[napi]
    pub fn close<'env>(&self, env: &'env Env) -> napi::Result<PromiseRaw<'env, ()>> {
        let driver = self.driver.clone();
        env.spawn_future(async move {
            driver.close().await;
            Ok(())
        })
    }
}

/// `engine = await connect(url, schema, maxConnections, disable)`. `disable` switches
/// capabilities off (`"ilike"`, `"update_from_values"`, ...) so the planner takes its
/// fallback paths.
#[napi]
pub fn connect<'env>(
    env: &'env Env,
    url: String,
    schema: &JsSchema,
    max_connections: u32,
    disable: Vec<String>,
) -> napi::Result<PromiseRaw<'env, Engine>> {
    let migrations = schema.migrations.clone();
    let schema = schema.inner.clone();
    env.spawn_future(async move {
        let driver = db::connect_with_types(&url, max_connections as usize, schema.declared_types()).await.map_err(db_tagged)?;
        if driver.dialect() != schema.dialect {
            driver.close().await;
            return Err(schema_err(format!("schema targets {}, connection uses {}", schema.dialect.name(), driver.dialect().name())));
        }
        let target = Target::new(driver.dialect()).without(&disable).map_err(query_err)?;
        Ok(Engine { driver, target, schema, migrations, settings: None })
    })
}

#[napi]
impl Engine {
    /// Attach local values to an existing shared-key parent.
    #[napi(ts_return_type = "Promise<unknown>")]
    #[allow(clippy::too_many_arguments)]
    pub fn attach<'env>(&self, env: &'env Env, model: String, parent_id: Unknown<'_>, fields: Vec<String>, rows: Unknown<'_>, tx: Option<&Transaction>, allowed: Option<Vec<String>>, trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, Raw>> {
        protect::Writable::insert(&self.schema, &model, None).and_then(|check| check.check(&self.schema, allowed.as_deref().unwrap_or_default())).map_err(engine_err)?;
        let model_idx = self.schema.model_idx(&model).map_err(schema_err)?;
        let identity = conv(env)?.value(parent_id.raw(), Some(self.schema.model(model_idx).pk_field().value_type())).map_err(engine_err)?;
        let values = convert_rows(env, &self.schema, &model, &fields, rows, true)?;
        let plan = monorm_engine::multi_table::prepare_attach(&self.schema, self.target, &model, identity, &fields, values).map_err(engine_err)?;
        let target = self.target;
        let own_tx = tx.is_none();
        let conn = self.traced(tx, trace);
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { monorm_engine::multi_table::run_insert(conn.as_ref(), target, plan, own_tx).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

    /// Attach local values to several existing shared-key parents: `parent_ids[i]` is `[id]` of `rows[i]`.
    #[napi(ts_return_type = "Promise<unknown>")]
    #[allow(clippy::too_many_arguments)]
    pub fn attach_many<'env>(&self, env: &'env Env, model: String, parent_ids: Unknown<'_>, fields: Vec<String>, rows: Unknown<'_>, tx: Option<&Transaction>, allowed: Option<Vec<String>>, trace: Option<&Trace>) -> napi::Result<PromiseRaw<'env, Raw>> {
        protect::Writable::insert(&self.schema, &model, None).and_then(|check| check.check(&self.schema, allowed.as_deref().unwrap_or_default())).map_err(engine_err)?;
        let model_idx = self.schema.model_idx(&model).map_err(schema_err)?;
        let key_type = self.schema.model(model_idx).pk_field().value_type();
        let identities = convert_cells(env, &[key_type], parent_ids, false)?;
        let values = convert_rows(env, &self.schema, &model, &fields, rows, true)?;
        if identities.len() != values.len() {
            return Err(napi::Error::from_reason("attachMany: one parent id for each row"));
        }
        let identities = identities.into_iter().map(|mut id| id.pop().flatten().ok_or_else(|| napi::Error::from_reason("attachMany: a parent id is missing"))).collect::<napi::Result<Vec<_>>>()?;
        let plan = monorm_engine::multi_table::prepare_attach_many(&self.schema, self.target, &model, &fields, identities.into_iter().zip(values).collect()).map_err(engine_err)?;
        let target = self.target;
        let own_tx = tx.is_none();
        let conn = self.traced(tx, trace);
        let schema = self.schema.clone();
        env.spawn_future_with_callback(
            async move { monorm_engine::multi_table::run_insert(conn.as_ref(), target, plan, own_tx).await.map_err(engine_err) },
            move |env, out| outcome_js(env, &schema, out),
        )
    }

}

// -- schema compiler ------------------------------------------------------------------------------

/// Compiles schema-language source to the schema IR (JSON). `path` is where it came
/// from, for error messages and `import` resolution.
#[napi]
pub fn prepare_schema(schema_json: String, context_json: Option<String>) -> napi::Result<String> {
    let mut ir = ir::SchemaIr::from_json(&schema_json).map_err(schema_err)?;
    if let Some(context) = context_json {
        let context = serde_json::from_str(&context).map_err(|e| schema_err(format!("invalid definition context: {e}")))?;
        ir = monorm_core::behavior::merge_definition(context, ir).map_err(schema_err)?;
    }
    monorm_core::behavior::prepare(&mut ir, Some("typescript")).map_err(schema_err)?;
    serde_json::to_string(&ir).map_err(|e| schema_err(e.to_string()))
}

#[napi]
pub fn native_artifact() -> napi::Result<String> {
    serde_json::to_string(&monorm_core::behavior::artifact()).map_err(|e| schema_err(e.to_string()))
}

/// Schema expression warnings go to `process.emitWarning(message, "SchemaWarning")`.
fn emit_warnings(env: &Env, project: &monorm_core::dsl::CompiledProject) -> napi::Result<()> {
    for warning in &project.warnings {
        Js(env.raw()).emit_warning(&warning.to_string(), "SchemaWarning")?;
    }
    Ok(())
}

fn compiled(env: &Env, project: monorm_core::dsl::CompiledProject) -> napi::Result<String> {
    emit_warnings(env, &project)?;
    let (ir, _) = monorm_core::dsl::check(project.ir).map_err(schema_err)?;
    serde_json::to_string(&ir).map_err(schema_err)
}

#[napi]
pub fn compile_schema(env: &Env, source: String, path: Option<String>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<String>) -> napi::Result<String> {
    let apps = installed_with(None, extensions, database.as_deref())?;
    let project = monorm_core::dsl::compile_project_with(&source, path.as_deref().map(std::path::Path::new), &apps).map_err(schema_err)?;
    compiled(env, project)
}

/// `compileSchema` with the logical stage of the compile.
#[napi]
pub fn compile_schema_staged(env: &Env, source: String, path: Option<String>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<String>) -> napi::Result<JsStaged> {
    let apps = installed_with(None, extensions, database.as_deref())?;
    let project = monorm_core::dsl::compile_project_with(&source, path.as_deref().map(std::path::Path::new), &apps).map_err(schema_err)?;
    let logical = project.logical.as_ref().ok_or_else(|| schema_err("this compile mode has no logical stage".to_owned()))?;
    let stage = migrate::logical::Project::of(logical, &project.ir, &apps.extensions).map_err(schema_err)?;
    Ok(JsStaged { project: Arc::new(stage), ir: compiled(env, project)? })
}

/// `npx monorm`: the `monorm` command line (`monorm_cli`). Resolves to the exit code; output
/// goes to the process's stdout / stderr.
#[cfg(feature = "cli")]
#[napi]
pub fn cli<'env>(env: &'env Env, argv: Vec<String>) -> napi::Result<PromiseRaw<'env, i32>> {
    env.spawn_future(async move { Ok(monorm_cli::run(&argv, monorm_cli::Host::Node).await) })
}

/// The schema file of a command line, as the CLI resolves it.
#[cfg(feature = "cli")]
#[napi]
pub fn cli_schema(argv: Vec<String>) -> String {
    monorm_cli::schema_path(&argv).to_string_lossy().into_owned()
}

/// The installed packages that `[apps]` names, as the CLI reads them.
#[cfg(feature = "cli")]
#[napi]
pub fn cli_app_packages(argv: Vec<String>) -> Vec<String> {
    monorm_cli::app_packages(&argv, monorm_cli::Host::Node)
}

/// For `npx monorm migrate`: `[schema, dir, url, target, allowDestructive]` as the CLI resolves
/// them (null for a missing URL or target; "true" or null for the flag), or null for any other
/// command line.
#[cfg(feature = "cli")]
#[napi]
pub fn cli_migrate_args(argv: Vec<String>) -> Option<Vec<Option<String>>> {
    monorm_cli::migrate_args(&argv).map(|(schema, dir, url, target, allow, ops)| {
        vec![Some(schema.to_string_lossy().into_owned()), Some(dir.to_string_lossy().into_owned()), url, target, allow.then(|| "true".to_owned()), ops]
    })
}

/// The histories of a project, for the migrations folder `dir` of the schema file `schema` (see `Layout::for_binding`).
#[napi]
pub struct MigrationLayout {
    inner: migrate::histories::Layout,
}

#[napi]
impl MigrationLayout {
    /// The one folder of a project with no `[apps]`; an error for a call that cannot work on several histories.
    #[napi]
    pub fn only_dir(&self, what: String) -> napi::Result<String> {
        self.inner.only_dir(&what).map(|d| d.to_string_lossy().into_owned()).map_err(schema_err)
    }
}

/// The histories that `new Migrations(dir, schema)` uses: one folder with bare names, or the histories of a project with `[apps]`.
#[napi]
pub fn migration_layout(dir: String, schema: Option<String>, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>) -> napi::Result<MigrationLayout> {
    let inner = match schema {
        Some(schema) => migrate::histories::Layout::for_binding(Path::new(&schema), Path::new(&dir), &installed(apps, extensions)?, Path::new(".")).map_err(schema_err)?,
        None => migrate::histories::Layout::single(Path::new(&dir)),
    };
    Ok(MigrationLayout { inner })
}

/// Migration folders of the layout in order: `[[name, path]]`.
#[napi]
pub fn list_migrations(layout: &MigrationLayout) -> napi::Result<Vec<Vec<String>>> {
    let all = engine_migrate::list(&layout.inner).map_err(engine_err)?;
    Ok(all.into_iter().map(|m| vec![m.name, m.path.to_string_lossy().into_owned()]).collect())
}

/// The checksum of a migration: its canonical JSON and the `.sql` files it names.
#[napi]
pub fn migration_checksum(layout: &MigrationLayout, name: String) -> napi::Result<String> {
    engine_migrate::find(&layout.inner, &name).and_then(|m| m.checksum()).map_err(engine_err)
}

/// A migration file by name or number: `[name, path]`.
#[napi]
pub fn find_migration(layout: &MigrationLayout, name: String) -> napi::Result<Vec<String>> {
    let m = engine_migrate::find(&layout.inner, &name).map_err(engine_err)?;
    Ok(vec![m.name, m.path.to_string_lossy().into_owned()])
}

/// The installed apps and extension manifests that Node found, as the loader reads them.
fn installed(apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>) -> napi::Result<monorm_core::dsl::Installed> {
    installed_with(apps, extensions, None)
}

/// The settings of the project in `dir`; `database` (a JSON table of the `[database]` keys) wins over the file.
fn settings_of(dir: &Path, database: Option<&str>) -> napi::Result<monorm_core::settings::Settings> {
    let mut settings = monorm_core::settings::Settings::load(dir).map_err(schema_err)?;
    if let Some(json) = database {
        let value: serde_json::Value = serde_json::from_str(json).map_err(|e| schema_err(format!("database: {e}")))?;
        settings = settings.with_section("database", value);
    }
    Ok(settings)
}

fn installed_with(apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<&str>) -> napi::Result<monorm_core::dsl::Installed> {
    let mut installed: monorm_core::dsl::Installed = apps.unwrap_or_default().into_iter().map(|(name, file)| (name, file.into())).collect();
    let mut extensions: Vec<_> = extensions.unwrap_or_default().into_iter().map(|(id, file)| (id, file.into())).collect();
    extensions.sort();
    installed.extensions = extensions;
    installed.database = settings_of(Path::new("."), database)?.database().map_err(schema_err)?;
    Ok(installed)
}

#[napi]
pub fn compile_schema_file(env: &Env, path: String, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<String>) -> napi::Result<String> {
    let apps = installed_with(apps, extensions, database.as_deref())?;
    let project = monorm_core::dsl::compile_project_file_with(std::path::Path::new(&path), &apps).map_err(schema_err)?;
    compiled(env, project)
}

/// The installed packages that `[apps]` of the settings in `dir` names (`app:<package>`), in label order.
#[napi]
pub fn project_packages(dir: String) -> napi::Result<Vec<String>> {
    let apps = monorm_core::settings::Settings::load(Path::new(&dir)).and_then(|s| s.apps()).map_err(schema_err)?;
    Ok(apps.into_iter().filter_map(|a| match a.source { monorm_core::settings::AppSource::Installed(package) => Some(package), _ => None }).collect())
}

/// What the compile of the project of the settings in `dir` reads: its `[apps]`, its `[database]` and the installed apps.
fn project_input(dir: &str, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<&str>) -> napi::Result<monorm_core::dsl::Installed> {
    let settings = settings_of(Path::new(dir), database)?;
    let entries = settings.apps().map_err(schema_err)?;
    if entries.is_empty() {
        return Err(schema_err(format!("{}: the settings have no [apps]; list the schema file as an app, e.g. main = \"schema.prisma\"", dir)));
    }
    let mut installed = installed(apps, extensions)?;
    installed.database = settings.database().map_err(schema_err)?;
    installed.project = entries;
    installed.settings_dir = Some(std::path::PathBuf::from(dir));
    Ok(installed)
}

/// Compiles the project of the settings in `dir`: its `[apps]` and its `[database]`.
#[napi]
pub fn compile_project_dir(env: &Env, dir: String, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<String>) -> napi::Result<String> {
    let installed = project_input(&dir, apps, extensions, database.as_deref())?;
    let project = monorm_core::dsl::compile_project_file_with(Path::new(&dir), &installed).map_err(schema_err)?;
    compiled(env, project)
}

/// A staged compile of a schema file or of a project folder: the logical stage, checked on each dialect, and the IR.
fn staged_compile(env: &Env, path: &Path, installed: &monorm_core::dsl::Installed) -> napi::Result<JsStaged> {
    let c = migrate::dialects::compile(path, installed).map_err(schema_err)?;
    for warning in &c.warnings {
        Js(env.raw()).emit_warning(warning, "SchemaWarning")?;
    }
    Ok(JsStaged { project: Arc::new(c.project), ir: compiled(env, c.compiled)? })
}

/// `compileSchemaFile` with the logical stage of the compile, checked on each dialect.
#[napi]
pub fn compile_schema_file_staged(env: &Env, path: String, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<String>) -> napi::Result<JsStaged> {
    staged_compile(env, Path::new(&path), &installed_with(apps, extensions, database.as_deref())?)
}

/// `compileProjectDir` with the logical stage of the compile, checked on each dialect.
#[napi]
pub fn compile_project_dir_staged(env: &Env, dir: String, apps: Option<std::collections::HashMap<String, String>>, extensions: Option<std::collections::HashMap<String, String>>, database: Option<String>) -> napi::Result<JsStaged> {
    staged_compile(env, Path::new(&dir), &project_input(&dir, apps, extensions, database.as_deref())?)
}

/// TypeScript module source for a schema file; the runtime is imported from `runtime`.
#[cfg(feature = "generate-typescript")]
#[napi]
pub fn generate_typescript(
    env: &Env,
    path: String,
    runtime: Option<String>,
    query_sets: Option<std::collections::HashMap<String, String>>,
    model_methods: Option<std::collections::HashMap<String, String>>,
    apps: Option<std::collections::HashMap<String, String>>,
    extensions: Option<std::collections::HashMap<String, String>>,
) -> napi::Result<String> {
    let p = std::path::Path::new(&path);
    let apps = installed(apps, extensions)?;
    let project = monorm_core::dsl::compile_project_file_with(p, &apps).map_err(schema_err)?;
    emit_warnings(env, &project)?;
    let (ir, schema) = monorm_core::dsl::check(project.ir).map_err(schema_err)?;
    let source = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut options = monorm_core::codegen::Options {
        query_sets: query_sets.unwrap_or_default().into_iter().collect(),
        model_methods: model_methods.unwrap_or_default().into_iter().collect(),
        ..Default::default()
    };
    let out_dir = p.parent().unwrap_or(std::path::Path::new("."));
    options.with_schema_classes(&ir, &project.units, monorm_core::codegen::lookup::Language::TypeScript, out_dir).map_err(schema_err)?;
    monorm_core::codegen::typescript::generate_with(&ir, &schema, &source, runtime.as_deref().unwrap_or("monorm"), &options).map_err(schema_err)
}

/// Static packaging compatibility metadata (separate from extension manifests).
#[napi]
pub fn profile_metadata() -> napi::Result<String> {
    let profile = if cfg!(feature = "profile-tooling") { "tooling" }
        else if cfg!(feature = "profile-combined") { "combined" }
        else if cfg!(feature = "profile-postgres") { "postgres" }
        else if cfg!(feature = "profile-sqlite") { "sqlite" }
        else { "custom" };
    serde_json::to_string(&serde_json::json!({
        "abi": 1, "version": env!("CARGO_PKG_VERSION"), "language": "node", "profile": profile,
        "backends": monorm_engine::compiled_backends(),
        "adapters": [],
        "build": serde_json::from_str::<serde_json::Value>(env!("MONORM_BUILD_RECORD")).map_err(|e| schema_err(e.to_string()))?,
        "capabilities": { "cli": cfg!(feature = "cli"),
            "generate-python": cfg!(feature = "generate-python"),
            "generate-typescript": cfg!(feature = "generate-typescript") }
    })).map_err(|e| schema_err(e.to_string()))
}

fn shape_js(js: Js, shape: Option<&monorm_core::behavior::ResultShape>) -> napi::Result<V> {
    let Some(shape) = shape else { return js.null() };
    js.array_of(shape.fields.iter().map(|f| {
        let o = js.object()?;
        js.set(o, "field", js.number(f.field.position as f64)?)?;
        js.set(o, "slot", js.number(f.physical.expect("selected slot") as f64)?)?;
        js.set(o, "public", js.boolean(f.public)?)?;
        Ok(o)
    }))
}
