//! A proof of concept: the Rust engine as a PHP extension.
//!
//! One tokio runtime and one engine `Driver` (a pool of 1) live in the process.
//! `monorm_connect($url)` opens them; `monorm_query($json_ir, $params)` parses a JSON
//! query IR, plans it, runs it and returns the rows as PHP arrays. The `Post` model is
//! fixed in this file: no codegen, no models, no PHP package.
use std::sync::{Arc, OnceLock};

use ext_php_rs::{
    exception::PhpException,
    prelude::*,
    types::ZendHashTable,
    boxed::ZBox,
};
use monorm_core::{
    dialect::Target,
    ir::{Operation, ValueType},
    schema::Schema,
};
use monorm_engine::{
    db::{Cell, Driver},
    exec::{self, Outcome},
    plan::Planner,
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

fn fail(message: impl std::fmt::Display) -> PhpException {
    PhpException::from_message(message.to_string())
}

/// Opens the one runtime and the one connection (a pool of 1). Call it once.
#[php_function]
pub fn monorm_connect(url: String) -> PhpResult<()> {
    if STATE.get().is_some() {
        return Err(fail("monorm_connect was already called"));
    }
    let runtime = Builder::new_current_thread().enable_all().build().map_err(fail)?;
    let db = runtime
        .block_on(monorm_engine::db::connect(&url, 1))
        .map_err(|e| fail(e.message))?;
    let ir = monorm_core::dsl::compile(MODEL, None).map_err(fail)?;
    let schema = Schema::from_ir(ir).map_err(fail)?;
    STATE
        .set(State { runtime, db, schema })
        .map_err(|_| fail("monorm_connect was already called"))
}

/// Runs a JSON query IR (a `select` of `Post`) and returns its rows. `$params` are the
/// integer values of the IR's `param` slots.
#[php_function]
pub fn monorm_query(json_ir: String, params: Option<Vec<i64>>) -> PhpResult<ZBox<ZendHashTable>> {
    let state = STATE.get().ok_or_else(|| fail("call monorm_connect first"))?;
    let params = IntParams(params.unwrap_or_default().into_iter().map(|v| v as i32).collect());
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

#[php_module]
pub fn module(module: ModuleBuilder) -> ModuleBuilder {
    module.function(wrap_function!(monorm_connect)).function(wrap_function!(monorm_query))
}
