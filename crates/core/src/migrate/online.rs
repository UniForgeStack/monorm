//! The online form of a PostgreSQL migration: the operations that lock a table with rows for a long
//! time get `"atomic": false` and run alone, so no transaction holds such a lock longer than one
//! short step.
//!
//! - A new non-unique index on an existing model is built by `CREATE INDEX CONCURRENTLY`, after the
//!   main operations. The operation is `add_index`.
//! - A dropped non-unique index of an existing model goes by `DROP INDEX CONCURRENTLY`, before the main
//!   operations. The operation is `remove_index`.
//!
//! Everything else stays in the main group: a new model, a unique index, a constraint, and an index
//! of a partitioned model. PostgreSQL refuses `CREATE INDEX CONCURRENTLY` on a partitioned table.
//! A user who wants a `NOT VALID` constraint writes the `run_sql` pair by hand.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::logical::{LOp, State};
use super::ops::Operation;

/// `ops` (the diff from `previous`) in online order: the drops, the main operations and the builds.
pub fn online_operations(previous: &State, ops: Vec<LOp>) -> Vec<Operation> {
    let created: HashSet<String> = ops.iter().filter_map(|op| match op { LOp::CreateModel { model } => model.get("name").and_then(Value::as_str).map(str::to_owned), _ => None }).collect();
    let deleted: HashSet<String> = ops.iter().filter_map(|op| match op { LOp::DeleteModel { name } => Some(name.clone()), _ => None }).collect();
    let renamed: HashMap<String, String> = ops.iter().filter_map(|op| match op { LOp::RenameModel { from, to } | LOp::MoveModel { from, to } => Some((to.clone(), from.clone())), _ => None }).collect();
    // The model `name` (a name after the change) as it is before: it exists there, it has a table and the change does not create it again.
    let plain = |name: &str| -> bool {
        if created.contains(name) { return false; }
        let old = renamed.get(name).map_or(name, String::as_str);
        previous.models.iter().find(|m| m.get("name").and_then(Value::as_str) == Some(old))
            .is_some_and(|m| m.get("partition").is_none_or(Value::is_null) && m.get("sql_view").is_none_or(Value::is_null))
    };
    let unique = |index: &Value| index.get("unique").and_then(Value::as_bool).unwrap_or(false);
    let (mut drops, mut main, mut builds) = (vec![], vec![], vec![]);
    for op in ops {
        match &op {
            LOp::AddIndex { model, index } if !unique(index) && plain(model) => builds.push(Operation { atomic: false, ..Operation::logical(op) }),
            LOp::RemoveIndex { model, index } if !unique(index) && plain(model) && !deleted.contains(model) => drops.push(Operation { atomic: false, ..Operation::logical(op) }),
            _ => main.push(Operation::logical(op)),
        }
    }
    let mut out = drops;
    out.extend(main);
    out.extend(builds);
    out
}
