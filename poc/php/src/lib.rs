//! A proof of concept: the Rust engine as a PHP extension.
//!
//! One tokio runtime (current-thread) and one engine `Driver` (a pool of 1) live in the process.
//! The `Post` model is fixed in this file: no codegen, no models, no PHP package.
//!
//! Paths (all return the rows as PHP arrays, one `block_on` per fetch):
//! - `monorm_query($json_ir, $params)`: the first PoC path, unchanged. Each call parses the JSON
//!   IR, plans, builds the SQL, runs it and builds the rows with a new key string per cell.
//! - `monorm_prepare($json_ir): int` + `monorm_execute($handle, $params)`: the IR is parsed and
//!   planned once (`PreparedRead`, the engine's public prepare API, as Python's `prepare()`
//!   uses it); a call converts the parameters, runs the held statement and builds the rows
//!   with the column key strings made once.
//! - `monorm_raw_connect($url)`, `monorm_raw_prepare($sql): int`, `monorm_raw_execute($handle,
//!   $params)`: raw tokio-postgres, a statement prepared once, rows decoded straight into PHP
//!   arrays on the same runtime. The Rust counterpart of PDO (driver plus prepared statement).
//! - `monorm_diag_*`: the split of one call into its layers, for the README (not a contender).
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use ext_php_rs::{
    boxed::ZBox,
    exception::PhpException,
    prelude::*,
    types::{ArrayKey, ZendHashTable, ZendStr},
};
use monorm_core::{
    dialect::Target,
    ir::{Operation, ValueType},
    schema::Schema,
};
use monorm_engine::{
    db::{Cell, Driver},
    exec::{self, Outcome, Selected},
    plan::Planner,
    prepared::PreparedRead,
    Params,
};
use tokio::runtime::{Builder, Runtime};

const MODEL: &str = "model Post {\n id Int @id\n title String\n body String @db.Text\n views Int\n @@map(\"poc_post\")\n}";
/// The columns of a returned row, in the model's order.
const COLUMNS: [&str; 4] = ["id", "title", "body", "views"];

struct State {
    runtime: Runtime,
    db: Arc<dyn Driver>,
    schema: Schema,
}

static STATE: OnceLock<State> = OnceLock::new();
static PREPARED: Mutex<Vec<Arc<PreparedRead>>> = Mutex::new(Vec::new());

/// The column key strings, made once. They are interned request strings that PHP never frees
/// while the request runs; this PoC is for `php-cli` (one request per process).
struct Keys([*const ZendStr; 4]);
// PHP here is a single-threaded (NTS) process; the keys are only touched from its thread.
unsafe impl Send for Keys {}
unsafe impl Sync for Keys {}
static KEYS: OnceLock<Keys> = OnceLock::new();

fn key(c: usize) -> ArrayKey<'static> {
    // SAFETY: made in `monorm_connect`, leaked, never freed.
    ArrayKey::ZendString(unsafe { &*KEYS.get().expect("keys exist after monorm_connect").0[c] })
}

/// Integer parameters of a query (`{"t":"param","i":0}` reads the first one).
struct IntParams(Vec<i32>);

impl Params for IntParams {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn value(&self, i: usize, _: Option<ValueType>) -> monorm_engine::Result<sea_query::Value> {
        Ok(self.0[i].into())
    }
    fn text(&self, _: usize) -> monorm_engine::Result<String> {
        Err(monorm_engine::Error::query("this PoC binds integers only"))
    }
    fn count(&self, i: usize) -> monorm_engine::Result<u64> {
        Ok(self.0[i] as u64)
    }
}

fn ints(params: Option<Vec<i64>>) -> IntParams {
    IntParams(params.unwrap_or_default().into_iter().map(|v| v as i32).collect())
}

fn fail(message: impl std::fmt::Display) -> PhpException {
    PhpException::from_message(message.to_string())
}

fn state() -> PhpResult<&'static State> {
    STATE.get().ok_or_else(|| fail("call monorm_connect first"))
}

type Rows = ZBox<ZendHashTable>;

// -- the engine -----------------------------------------------------------------------------

/// Opens the one runtime and the one connection (a pool of 1). Call it once.
#[php_function]
pub fn monorm_connect(url: String) -> PhpResult<()> {
    if STATE.get().is_some() {
        return Err(fail("monorm_connect was already called"));
    }
    let runtime = Builder::new_current_thread().enable_all().build().map_err(fail)?;
    let db = runtime.block_on(monorm_engine::db::connect(&url, 1)).map_err(|e| fail(e.message))?;
    let ir = monorm_core::dsl::compile(MODEL, None).map_err(fail)?;
    let schema = Schema::from_ir(ir).map_err(fail)?;
    let keys = COLUMNS.map(|name| ZendStr::new_interned(name, false).into_raw().cast_const());
    let _ = KEYS.set(Keys(keys));
    STATE.set(State { runtime, db, schema }).map_err(|_| fail("monorm_connect was already called"))
}

/// The first PoC path, unchanged: parse, plan, build the SQL, run, build the rows.
#[php_function]
pub fn monorm_query(json_ir: String, params: Option<Vec<i64>>) -> PhpResult<Rows> {
    let state = state()?;
    let params = ints(params);
    let op = monorm_engine::parse_op(&json_ir).map_err(fail)?;
    if !matches!(op, Operation::Select(_)) {
        return Err(fail("this PoC runs selects only"));
    }
    let db = state.db.as_ref();
    let target = Target::new(db.dialect());
    let plan = Planner::plan(&state.schema, target, &op, &params).map_err(fail)?;
    let outcome = state.runtime.block_on(exec::run(db, target, plan)).map_err(fail)?;
    let Outcome::Select(selected) = outcome else {
        return Err(fail("a select returned no rows"));
    };
    decode_old(&selected)
}

/// The first PoC decode: a key string made per cell (`zend_hash_str_update`).
fn decode_old(selected: &Selected) -> PhpResult<Rows> {
    let mut rows = ZendHashTable::with_capacity(selected.rows.len() as u32);
    for r in 0..selected.rows.len() {
        let mut row = ZendHashTable::with_capacity(COLUMNS.len() as u32);
        for (c, name) in COLUMNS.iter().enumerate() {
            let cell = selected.rows.cell(r, c, selected.plan.types[c]).map_err(|e| fail(e.message))?;
            match cell {
                Cell::Int(v) => row.insert(*name, v as i64),
                Cell::BigInt(v) => row.insert(*name, v),
                Cell::Text(v) => row.insert(*name, v),
                _ => return Err(fail("this PoC reads integers and text only")),
            }
            .map_err(|e| fail(format!("{e:?}")))?;
        }
        rows.push(row).map_err(|e| fail(format!("{e:?}")))?;
    }
    Ok(rows)
}

/// The prepared-path decode: arrays pre-sized, the column keys reused (a refcount, no
/// allocation, no hashing), each string copied once from the row into a PHP string.
fn decode_new(selected: &Selected) -> PhpResult<Rows> {
    let types = &selected.plan.types;
    let mut rows = ZendHashTable::with_capacity(selected.rows.len() as u32);
    for r in 0..selected.rows.len() {
        let mut row = ZendHashTable::with_capacity(COLUMNS.len() as u32);
        for c in 0..COLUMNS.len() {
            let cell = selected.rows.cell(r, c, types[c]).map_err(|e| fail(e.message))?;
            match cell {
                Cell::Int(v) => row.insert(key(c), v as i64),
                Cell::BigInt(v) => row.insert(key(c), v),
                Cell::Text(v) => row.insert(key(c), v),
                _ => return Err(fail("this PoC reads integers and text only")),
            }
            .map_err(|e| fail(format!("{e:?}")))?;
        }
        rows.push(row).map_err(|e| fail(format!("{e:?}")))?;
    }
    Ok(rows)
}

fn count_params(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Object(m) => {
            let own = match (m.get("t").and_then(|t| t.as_str()), m.get("i").and_then(|i| i.as_u64())) {
                (Some("param"), Some(i)) => i as usize + 1,
                _ => 0,
            };
            m.values().map(count_params).fold(own, usize::max)
        }
        serde_json::Value::Array(a) => a.iter().map(count_params).max().unwrap_or(0),
        _ => 0,
    }
}

/// Parses and plans a JSON IR select once (the engine's `PreparedRead`); returns a handle for
/// `monorm_execute`. The SQL text and the slot map are held.
#[php_function]
pub fn monorm_prepare(json_ir: String) -> PhpResult<i64> {
    let state = state()?;
    let op = monorm_engine::parse_op(&json_ir).map_err(fail)?;
    let n = count_params(&serde_json::from_str(&json_ir).map_err(fail)?);
    let target = Target::new(state.db.dialect());
    let read = PreparedRead::prepare(&state.schema, target, &op, n, &vec![None; n]).map_err(fail)?;
    let mut held = PREPARED.lock().unwrap();
    held.push(Arc::new(read));
    Ok(held.len() as i64 - 1)
}

fn prepared(handle: i64) -> PhpResult<Arc<PreparedRead>> {
    PREPARED.lock().unwrap().get(handle as usize).cloned().ok_or_else(|| fail("no such prepared query"))
}

fn selected(outcome: Outcome) -> PhpResult<Box<Selected>> {
    match outcome {
        Outcome::Select(s) => Ok(s),
        _ => Err(fail("a select returned no rows")),
    }
}

/// One PHP call, the whole fetch: convert the parameters, run the held statement with one
/// `block_on`, build the PHP rows.
#[php_function]
pub fn monorm_execute(handle: i64, params: Option<Vec<i64>>) -> PhpResult<Rows> {
    let state = state()?;
    let read = prepared(handle)?;
    let call = read.call(&ints(params)).map_err(fail)?;
    let outcome = state.runtime.block_on(read.run(state.db.as_ref(), call)).map_err(fail)?;
    decode_new(&*selected(outcome)?)
}

// -- raw tokio-postgres ---------------------------------------------------------------------

static RAW: OnceLock<tokio_postgres::Client> = OnceLock::new();
static RAW_STATEMENTS: Mutex<Vec<tokio_postgres::Statement>> = Mutex::new(Vec::new());

/// Opens one raw tokio-postgres connection on the engine's runtime (call `monorm_connect` first).
#[php_function]
pub fn monorm_raw_connect(url: String) -> PhpResult<()> {
    let state = state()?;
    let (client, connection) =
        state.runtime.block_on(tokio_postgres::connect(&url, tokio_postgres::NoTls)).map_err(fail)?;
    state.runtime.spawn(async move {
        let _ = connection.await;
    });
    RAW.set(client).map_err(|_| fail("monorm_raw_connect was already called"))
}

/// Prepares `sql` once on the raw connection; returns a handle for `monorm_raw_execute`.
#[php_function]
pub fn monorm_raw_prepare(sql: String) -> PhpResult<i64> {
    let state = state()?;
    let client = RAW.get().ok_or_else(|| fail("call monorm_raw_connect first"))?;
    let stmt = state.runtime.block_on(client.prepare(&sql)).map_err(fail)?;
    let mut held = RAW_STATEMENTS.lock().unwrap();
    held.push(stmt);
    Ok(held.len() as i64 - 1)
}

fn raw_statement(handle: i64) -> PhpResult<tokio_postgres::Statement> {
    RAW_STATEMENTS.lock().unwrap().get(handle as usize).cloned().ok_or_else(|| fail("no such raw statement"))
}

fn raw_fetch(handle: i64, params: Option<Vec<i64>>) -> PhpResult<Vec<tokio_postgres::Row>> {
    let state = state()?;
    let client = RAW.get().ok_or_else(|| fail("call monorm_raw_connect first"))?;
    let stmt = raw_statement(handle)?;
    let values: Vec<i32> = params.unwrap_or_default().into_iter().map(|v| v as i32).collect();
    let refs: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> =
        values.iter().map(|v| v as &(dyn tokio_postgres::types::ToSql + Sync)).collect();
    state.runtime.block_on(client.query(&stmt, &refs)).map_err(fail)
}

/// The same row shape as the engine: `id`, `title`, `body`, `views` (the statement's column order).
fn raw_decode(rows: &[tokio_postgres::Row]) -> PhpResult<Rows> {
    let mut out = ZendHashTable::with_capacity(rows.len() as u32);
    for r in rows {
        let mut row = ZendHashTable::with_capacity(COLUMNS.len() as u32);
        let pairs = (
            r.try_get::<_, i32>(0).map_err(fail)?,
            r.try_get::<_, &str>(1).map_err(fail)?,
            r.try_get::<_, &str>(2).map_err(fail)?,
            r.try_get::<_, i32>(3).map_err(fail)?,
        );
        let e = |e| fail(format!("{e:?}"));
        row.insert(key(0), pairs.0 as i64).map_err(e)?;
        row.insert(key(1), pairs.1).map_err(e)?;
        row.insert(key(2), pairs.2).map_err(e)?;
        row.insert(key(3), pairs.3 as i64).map_err(e)?;
        out.push(row).map_err(e)?;
    }
    Ok(out)
}

/// One PHP call, the whole fetch on the raw connection.
#[php_function]
pub fn monorm_raw_execute(handle: i64, params: Option<Vec<i64>>) -> PhpResult<Rows> {
    raw_decode(&raw_fetch(handle, params)?)
}

// -- the diagnostic split -------------------------------------------------------------------

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let m = v.len() / 2;
    if v.len() % 2 == 0 { (v[m - 1] + v[m]) / 2.0 } else { v[m] }
}

fn us(a: Instant, b: Instant) -> f64 {
    b.duration_since(a).as_secs_f64() * 1e6
}

fn report(pairs: Vec<(&str, Vec<f64>)>) -> PhpResult<Rows> {
    let mut out = ZendHashTable::new();
    for (name, samples) in pairs {
        out.insert(name, median(samples)).map_err(|e| fail(format!("{e:?}")))?;
    }
    Ok(out)
}

/// One prepared call split into its layers, median µs over `reps` calls (after 50 warm-up calls):
/// `bind` (`PreparedRead::call`), `execute` (the one `block_on`: statement, pool, network, the
/// database, the row set), `decode_new` and `decode_old` (building the PHP rows with the reused
/// keys and the first PoC's per-cell keys), and `free_new` (dropping the rows).
#[php_function]
pub fn monorm_diag_orm(handle: i64, params: Option<Vec<i64>>, reps: i64) -> PhpResult<Rows> {
    let state = state()?;
    let read = prepared(handle)?;
    let p = ints(params);
    let (mut bind, mut execute, mut dec_new, mut dec_old, mut free_new, mut cells) = (vec![], vec![], vec![], vec![], vec![], vec![]);
    for rep in 0..reps + 50 {
        let t0 = Instant::now();
        let call = read.call(&p).map_err(fail)?;
        let t1 = Instant::now();
        let out = state.runtime.block_on(read.run(state.db.as_ref(), call)).map_err(fail)?;
        let t2 = Instant::now();
        let sel = selected(out)?;
        // Reading every cell through the engine's `RowSet::cell`, building nothing.
        let t3 = Instant::now();
        for r in 0..sel.rows.len() {
            for c in 0..COLUMNS.len() {
                std::hint::black_box(sel.rows.cell(r, c, sel.plan.types[c]).map_err(|e| fail(e.message))?);
            }
        }
        let cells_us = us(t3, Instant::now());
        // The two decodes alternate which one goes first, so neither gets the warmer allocator.
        let (new_us, free_us, old_us) = if rep % 2 == 0 {
            let a = Instant::now();
            let rows = decode_new(&sel)?;
            let b = Instant::now();
            drop(rows);
            let c = Instant::now();
            let old = decode_old(&sel)?;
            let d = Instant::now();
            drop(old);
            (us(a, b), us(b, c), us(c, d))
        } else {
            let a = Instant::now();
            let old = decode_old(&sel)?;
            let b = Instant::now();
            drop(old);
            let c = Instant::now();
            let rows = decode_new(&sel)?;
            let d = Instant::now();
            drop(rows);
            let e = Instant::now();
            (us(c, d), us(d, e), us(a, b))
        };
        if rep >= 50 {
            bind.push(us(t0, t1));
            execute.push(us(t1, t2));
            dec_new.push(new_us);
            free_new.push(free_us);
            dec_old.push(old_us);
            cells.push(cells_us);
        }
    }
    report(vec![("bind", bind), ("execute", execute), ("decode_new", dec_new), ("decode_old", dec_old), ("free_new", free_new), ("cells", cells)])
}

/// The raw path split: `execute` (the one `block_on`), `decode`, `free`.
#[php_function]
pub fn monorm_diag_raw(handle: i64, params: Option<Vec<i64>>, reps: i64) -> PhpResult<Rows> {
    let (mut execute, mut decode, mut free, mut cells) = (vec![], vec![], vec![], vec![]);
    for rep in 0..reps + 50 {
        let t0 = Instant::now();
        let rows = raw_fetch(handle, params.clone())?;
        // Reading every cell with tokio-postgres' `try_get`, building nothing.
        let t1 = Instant::now();
        for r in &rows {
            std::hint::black_box((
                r.try_get::<_, i32>(0).map_err(fail)?,
                r.try_get::<_, &str>(1).map_err(fail)?,
                r.try_get::<_, &str>(2).map_err(fail)?,
                r.try_get::<_, i32>(3).map_err(fail)?,
            ));
        }
        let t1b = Instant::now();
        let out = raw_decode(&rows)?;
        let t2 = Instant::now();
        drop(out);
        let t3 = Instant::now();
        if rep >= 50 {
            cells.push(us(t1, t1b));
            execute.push(us(t0, t1));
            decode.push(us(t1b, t2));
            free.push(us(t2, t3));
        }
    }
    report(vec![("execute", execute), ("decode", decode), ("free", free), ("cells", cells)])
}

/// What the unprepared path adds to every call: `parse` (JSON to the operation) and `plan`
/// (the planner), median µs.
#[php_function]
pub fn monorm_diag_plan(json_ir: String, params: Option<Vec<i64>>, reps: i64) -> PhpResult<Rows> {
    let state = state()?;
    let p = ints(params);
    let target = Target::new(state.db.dialect());
    let (mut parse, mut plan) = (vec![], vec![]);
    for rep in 0..reps + 50 {
        let t0 = Instant::now();
        let op = monorm_engine::parse_op(&json_ir).map_err(fail)?;
        let t1 = Instant::now();
        let planned = Planner::plan(&state.schema, target, &op, &p).map_err(fail)?;
        let t2 = Instant::now();
        drop(planned);
        if rep >= 50 {
            parse.push(us(t0, t1));
            plan.push(us(t1, t2));
        }
    }
    report(vec![("parse", parse), ("plan", plan)])
}

#[php_module]
pub fn module(module: ModuleBuilder) -> ModuleBuilder {
    module
        .function(wrap_function!(monorm_connect))
        .function(wrap_function!(monorm_query))
        .function(wrap_function!(monorm_prepare))
        .function(wrap_function!(monorm_execute))
        .function(wrap_function!(monorm_raw_connect))
        .function(wrap_function!(monorm_raw_prepare))
        .function(wrap_function!(monorm_raw_execute))
        .function(wrap_function!(monorm_diag_orm))
        .function(wrap_function!(monorm_diag_raw))
        .function(wrap_function!(monorm_diag_plan))
}
