//! The SQL and the code calls of a migration file, in transaction groups.
//!
//! The state before each operation is the replay of the operations before it
//! ([`super::logical::apply`]). A run of schema operations that needs no group of its own renders as one
//! unit. Lowering turns the state before and the state after the run into physical states for the
//! dialect, and the physical differ gives the SQL: PostgreSQL renders each operation, SQLite rebuilds
//! the tables once for the run. The reverse of a run is the diff from its state after to its state before.

use std::collections::BTreeMap;
use std::path::Path;

use super::diff::Op;
use super::logical::{self, LOp, Lowering, State};
use super::ops::{CodeReverse, Forward, MigrationFile, OpKind, Operation, Reverse, RunCode, RunSql};
use super::{pg, sqlite, steps_with, Step};
use crate::dialect::Dialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
}

/// What one operation range runs: the transaction groups in run order.
#[derive(Clone, Debug, Default)]
pub struct Rendered {
    pub groups: Vec<Group>,
}

/// The items that share one transaction (`atomic`), or one item that runs outside a transaction.
#[derive(Clone, Debug)]
pub struct Group {
    pub atomic: bool,
    pub items: Vec<Item>,
}

/// The work of the operations `first` to `last` (numbers from 1).
#[derive(Clone, Debug)]
pub struct Item {
    pub first: usize,
    pub last: usize,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub enum Body {
    Sql(Vec<Step>),
    Code(CodeCall),
}

/// One function for each language, as `file:function`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodeCall {
    pub python: Option<String>,
    pub typescript: Option<String>,
    /// The final table name of each model, by model identity, in the project state at the operation.
    pub tables: BTreeMap<String, String>,
}

impl Rendered {
    pub fn is_empty(&self) -> bool {
        self.groups.iter().all(|g| g.items.is_empty())
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.groups.iter().flat_map(|g| g.items.iter())
    }

    /// The SQL steps of every item, in run order.
    pub fn steps(&self) -> impl Iterator<Item = &Step> {
        self.items().flat_map(|i| match &i.body {
            Body::Sql(s) => s.as_slice(),
            Body::Code(_) => &[],
        })
    }

    /// The operations as text, numbered, for `sqlmigrate` and for a person to read.
    pub fn text(&self, title: &str) -> String {
        let mut out = format!("-- {title}\n\n");
        for g in &self.groups {
            if !g.atomic {
                out.push_str("-- outside a transaction\n");
            }
            for item in &g.items {
                let label = if item.first == item.last { format!("operation {}", item.first) } else { format!("operations {}-{}", item.first, item.last) };
                match &item.body {
                    Body::Sql(steps) => {
                        for s in steps {
                            out.push_str(&format!("-- {label}: {}\n", s.summary));
                            if let Some(w) = &s.warning {
                                out.push_str(&format!("-- WARNING: {w}\n"));
                            }
                            out.push_str(s.sql.trim_end());
                            out.push_str(";\n\n");
                        }
                    }
                    Body::Code(c) => {
                        let list: Vec<String> = [("python", &c.python), ("typescript", &c.typescript)].into_iter().filter_map(|(k, v)| v.as_ref().map(|v| format!("{k} {v}"))).collect();
                        out.push_str(&format!("-- {label}: run code ({})\n\n", list.join(", ")));
                    }
                }
            }
        }
        out
    }
}

#[allow(clippy::large_enum_variant)]
enum Unit {
    /// Schema operations that run as one unit; `atomic` is false for one operation of its own.
    Schema { ops: Vec<LOp>, before: State, after: State, first: usize, last: usize, atomic: bool },
    /// `state` is the project state at the operation: the names of `{{Model}}` come from it.
    Sql { sql: RunSql, number: usize, atomic: bool, state: State },
    Code { code: RunCode, number: usize, atomic: bool, state: State },
    Commit,
}

struct Pending {
    ops: Vec<LOp>,
    before: State,
    first: usize,
    last: usize,
}

fn flush(units: &mut Vec<Unit>, pending: &mut Option<Pending>, state: &State) {
    if let Some(p) = pending.take() {
        units.push(Unit::Schema { ops: p.ops, before: p.before, after: state.clone(), first: p.first, last: p.last, atomic: true });
    }
}

/// The units of `ops`, and `state` moved to the state after them. `number` maps the position of an
/// operation to its number in the file.
fn build(ops: &[Operation], number: &dyn Fn(usize) -> usize, state: &mut State, name: &str) -> Result<Vec<Unit>, String> {
    let mut units = vec![];
    let mut pending: Option<Pending> = None;
    for (i, op) in ops.iter().enumerate() {
        let n = number(i);
        let at = |e: String| format!("{name}: operation {n}: {e}");
        match &op.kind {
            OpKind::Logical(s) if !op.atomic => {
                flush(&mut units, &mut pending, state);
                let before = state.clone();
                logical::apply(state, s);
                units.push(Unit::Schema { ops: vec![s.clone()], before, after: state.clone(), first: n, last: n, atomic: false });
            }
            OpKind::Logical(s) => {
                let p = pending.get_or_insert_with(|| Pending { ops: vec![], before: state.clone(), first: n, last: n });
                p.ops.push(s.clone());
                p.last = n;
                logical::apply(state, s);
            }
            OpKind::RunSql(r) => {
                flush(&mut units, &mut pending, state);
                units.push(Unit::Sql { sql: r.clone(), number: n, atomic: op.atomic, state: state.clone() });
            }
            OpKind::RunCode(r) => {
                if !op.atomic {
                    return Err(at("run_code cannot be \"atomic\": false; code runs in the transaction of its group".into()));
                }
                flush(&mut units, &mut pending, state);
                units.push(Unit::Code { code: r.clone(), number: n, atomic: op.atomic, state: state.clone() });
            }
            OpKind::Commit => {
                flush(&mut units, &mut pending, state);
                units.push(Unit::Commit);
            }
            OpKind::Separate { database, state: changes } => {
                // With no `database` operation nothing runs, so the pending group stays open and is built with the final state.
                if !database.is_empty() {
                    flush(&mut units, &mut pending, state);
                    let mut inner = state.clone();
                    units.extend(build(database, &|_| n, &mut inner, name)?);
                }
                for c in changes { logical::apply_operation(state, c); }
            }
        }
    }
    flush(&mut units, &mut pending, state);
    Ok(units)
}

/// The SQL of one run of logical operations, from the physical states of the project before and after it.
/// The two states go through every pass for the dialect of `lowering`, so what a pass adds (a trigger, a column) is part of the run.
fn schema_steps(lowering: &Lowering, ops: &[LOp], before: &State, after: &State, direction: Direction, atomic: bool, (name, number): (&str, usize)) -> Result<Vec<Step>, String> {
    let at = |e: String| format!("{name}: operation {number}: {e}");
    if ops.is_empty() { return Ok(vec![]); }
    let previous = super::snapshot(&lowering.schema_between(before).map_err(at)?).map_err(at)?;
    let renames = logical::run_renames(before, ops, &lowering.prefixes);
    physical_steps(lowering, &previous, &lowering.schema_between(after).map_err(at)?, &renames, direction, atomic).map_err(at)
}

/// The SQL from the physical state `previous` to the schema `after`, or back. `renames` are the hints of a run; the tags of tables and columns add the rest.
fn physical_steps(lowering: &Lowering, previous: &super::DbSchema, after: &crate::schema::Schema, renames: &super::model::Renames, direction: Direction, atomic: bool) -> Result<Vec<Step>, String> {
    let p = super::prepare_with(after, previous, false, Some(renames))?;
    let online = move |_: &Op| pg::Online { concurrently: !atomic };
    if lowering.dialect == Dialect::Sqlite {
        return match direction {
            Direction::Up => sqlite::steps_with(previous, &p.current, &p.renames, &p.fills),
            Direction::Down => sqlite::steps_with(&p.current, previous, &p.renames.reversed(), &p.down_fills),
        };
    }
    let (up, down) = super::pg_ops(previous, &p)?;
    Ok(match direction {
        Direction::Up => steps_with(&up, &p.current, online),
        Direction::Down => steps_with(&down, previous, online),
    })
}

/// The physical state that the database has after `state` is applied: the lowering for the dialect, as a snapshot.
pub fn lowered(lowering: &Lowering, state: &State) -> Result<super::DbSchema, String> {
    super::snapshot(&lowering.schema_between(state)?)
}

/// The SQL that moves a database from the physical state `stored` to the lowering of `state`, with no migration file:
/// the refresh after a changed setting, prefix or extension output. A table or column that keeps its tag is renamed, not dropped.
pub fn refresh_steps(lowering: &Lowering, stored: &super::DbSchema, state: &State) -> Result<Vec<Step>, String> {
    physical_steps(lowering, stored, &lowering.schema_between(state)?, &super::model::Renames::default(), Direction::Up, true)
}

fn read_sql(dir: &Path, file: &str, name: &str, number: usize) -> Result<String, String> {
    let path = dir.join(file);
    std::fs::read_to_string(&path).map_err(|e| format!("{name}: operation {number}: {}: {e}", path.display()))
}

/// `text` with each `{{Model}}` and `{{Model.field}}` replaced by the final table or column name of `state` under `lowering`.
/// `app` is the app of the history that holds the file: a plain name finds a model of that app first.
fn with_names(lowering: &Lowering, app: &str, state: &State, text: &str) -> Result<String, String> {
    if !text.contains("{{") { return Ok(text.to_owned()); }
    crate::placeholder::Names::of(&lowering.ir(state)?.models).substitute_for(app, text)
}

/// Errors on a placeholder of a `run_sql` in `file` that names no model or field of the project state at its operation.
/// It checks the text of each dialect that has one, as `migrate` resolves it, so a wrong name stops the next file early.
pub fn check_placeholders(lowering: &Lowering, app: &str, name: &str, dir: &Path, file: &MigrationFile, start: &State) -> Result<(), String> {
    let mut state = start.clone();
    for unit in build(&file.operations, &|i| i + 1, &mut state, name)? {
        let Unit::Sql { sql, number, state, .. } = unit else { continue };
        for dialect in super::dialects::DIALECTS {
            let dialect = dialect.name();
            let texts = [
                sql.forward(dialect).ok().and_then(|f| match f { Forward::Noop => None, Forward::Sql(s) => Some(Ok(s)), Forward::File(f) => Some(Err(f)) }),
                sql.reverse(dialect).ok().and_then(|r| match r { Reverse::Noop | Reverse::Missing => None, Reverse::Sql(s) => Some(Ok(s)), Reverse::File(f) => Some(Err(f)) }),
            ];
            for text in texts.into_iter().flatten() {
                let text = match text { Ok(s) => s, Err(f) => read_sql(dir, &f, name, number)? };
                with_names(lowering, app, &state, &text).map_err(|e| format!("{name}: operation {number}: {e}"))?;
            }
        }
    }
    Ok(())
}

fn sql_step(number: usize, text: String) -> Step {
    Step::new(format!("Run SQL (operation {number})"), text, None, vec![])
}

fn item(lowering: &Lowering, app: &str, unit: &Unit, direction: Direction, dir: &Path, name: &str) -> Result<Option<Item>, String> {
    Ok(match unit {
        Unit::Commit => None,
        Unit::Schema { ops, before, after, first, last, atomic } => {
            let steps = schema_steps(lowering, ops, before, after, direction, *atomic, (name, *first))?;
            (!steps.is_empty()).then_some(Item { first: *first, last: *last, body: Body::Sql(steps) })
        }
        Unit::Sql { sql, number, state, .. } => {
            let at = |e: String| format!("{name}: operation {number}: {e}");
            let dialect = lowering.dialect.name();
            let text = match direction {
                Direction::Up => match sql.forward(dialect).map_err(at)? {
                    Forward::Noop => None,
                    Forward::Sql(s) => Some(s),
                    Forward::File(f) => Some(read_sql(dir, &f, name, *number)?),
                },
                Direction::Down => match sql.reverse(dialect).map_err(at)? {
                    Reverse::Noop => None,
                    Reverse::Sql(s) => Some(s),
                    Reverse::File(f) => Some(read_sql(dir, &f, name, *number)?),
                    Reverse::Missing => return Err(format!("{name}: operation {number} (run_sql) has no reverse; add \"reverse_sql\" (or \"reverse_file\"), or \"noop\" if there is nothing to undo")),
                },
            };
            let text = text.map(|t| with_names(lowering, app, state, &t).map_err(at)).transpose()?;
            text.map(|t| Item { first: *number, last: *number, body: Body::Sql(vec![sql_step(*number, t)]) })
        }
        Unit::Code { code, number, state, .. } => {
            let tables = || -> Result<BTreeMap<String, String>, String> {
                let ir = lowering.ir(state).map_err(|e| format!("{name}: operation {number}: {e}"))?;
                Ok(crate::placeholder::Names::of(&ir.models).tables())
            };
            let call = match direction {
                Direction::Up => Some(CodeCall { python: code.python.clone(), typescript: code.typescript.clone(), tables: tables()? }),
                Direction::Down => match &code.reverse {
                    None => return Err(format!("{name}: operation {number} (run_code) has no reverse; add \"reverse\" (or \"noop\" if there is nothing to undo)")),
                    Some(CodeReverse::Noop(_)) => None,
                    Some(CodeReverse::Code(c)) => Some(CodeCall { python: c.python.clone(), typescript: c.typescript.clone(), tables: tables()? }),
                },
            };
            call.map(|c| Item { first: *number, last: *number, body: Body::Code(c) })
        }
    })
}

fn atomic_of(unit: &Unit) -> bool {
    match unit {
        Unit::Schema { atomic, .. } | Unit::Sql { atomic, .. } | Unit::Code { atomic, .. } => *atomic,
        Unit::Commit => true,
    }
}

/// The upper-case words of `sql` outside comments, string literals, quoted names and dollar-quoted bodies.
fn code_words(sql: &str) -> Vec<String> {
    let chars: Vec<char> = sql.chars().collect();
    let (mut words, mut word, mut i) = (vec![], String::new(), 0);
    while i < chars.len() {
        let c = chars[i];
        let skip_to = |from: usize, end: &[char]| (from..chars.len()).find(|&j| chars[j..].starts_with(end)).map_or(chars.len(), |j| j + end.len());
        let skipped = if c == '-' && chars.get(i + 1) == Some(&'-') {
            Some(skip_to(i, &['\n']))
        } else if c == '/' && chars.get(i + 1) == Some(&'*') {
            Some(skip_to(i + 2, &['*', '/']))
        } else if c == '\'' || c == '"' {
            Some(skip_to(i + 1, &[c]))
        } else if c == '$' {
            let tag: String = chars[i + 1..].iter().take_while(|t| t.is_alphanumeric() || **t == '_').collect();
            let open = 1 + tag.chars().count();
            (chars.get(i + open) == Some(&'$') && !tag.starts_with(|t: char| t.is_ascii_digit())).then(|| skip_to(i + open + 1, &chars[i..=i + open]))
        } else {
            None
        };
        if let Some(next) = skipped {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word).to_uppercase());
            }
            i = next;
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word).to_uppercase());
        }
        i += 1;
    }
    if !word.is_empty() {
        words.push(word.to_uppercase());
    }
    words
}

/// Statements that PostgreSQL refuses inside a transaction block.
pub fn needs_no_transaction(sql: &str) -> bool {
    const PAIRS: [(&str, &str); 5] = [("CREATE", "DATABASE"), ("DROP", "DATABASE"), ("ALTER", "SYSTEM"), ("CREATE", "TABLESPACE"), ("DROP", "TABLESPACE")];
    let words = code_words(sql);
    words.iter().any(|w| w == "CONCURRENTLY" || w == "VACUUM") || words.windows(2).any(|w| PAIRS.contains(&(w[0].as_str(), w[1].as_str())))
}

/// The two states before a migration file. They differ only in a project with several histories.
#[derive(Clone, Copy)]
pub struct Start<'a> {
    /// The replay of the files that this file needs. The names in its SQL and code resolve in it.
    pub needs: &'a State,
    /// The replay of every file that the database holds. SQLite writes a whole table again, so it needs what the other histories did to it.
    pub database: &'a State,
}

impl<'a> From<&'a State> for Start<'a> {
    fn from(state: &'a State) -> Self {
        Start { needs: state, database: state }
    }
}

/// Renders operations `range` (numbers from 1, both ends included; all by default) of `file`. `app` is the app of the history of `file`
/// (`""` when no one app owns it). `start` is the logical state before the file, or both states ([`Start`]). The SQL is for the dialect of `lowering`. A reverse that is missing, a file that is missing and a statement
/// that needs `"atomic": false` are errors here, so the caller finds them before it changes anything.
pub fn render<'a>(lowering: &Lowering, app: &str, name: &str, dir: &Path, file: &MigrationFile, start: impl Into<Start<'a>>, direction: Direction, range: Option<(usize, usize)>) -> Result<Rendered, String> {
    let ops = &file.operations;
    let (a, b) = range.unwrap_or((1, ops.len()));
    if ops.is_empty() {
        return Ok(Rendered::default());
    }
    if a < 1 || a > b || b > ops.len() {
        return Err(format!("{name}: operations {a}-{b} are outside 1-{}", ops.len()));
    }
    let units_from = |start: &State| -> Result<Vec<Unit>, String> {
        let mut state = start.clone();
        build(&ops[..a - 1], &|i| i + 1, &mut state, name)?;
        build(&ops[a - 1..b], &|i| a + i, &mut state, name)
    };
    let start = start.into();
    let mut units = units_from(start.needs)?;
    if lowering.dialect == Dialect::Sqlite && start.needs != start.database {
        for (unit, whole) in units.iter_mut().zip(units_from(start.database)?) {
            if matches!(whole, Unit::Schema { .. }) { *unit = whole; }
        }
    }
    let order: Vec<&Unit> = if direction == Direction::Up { units.iter().collect() } else { units.iter().rev().collect() };
    let mut groups = vec![];
    let mut current = Group { atomic: true, items: vec![] };
    for unit in order {
        let made = item(lowering, app, unit, direction, dir, name)?;
        if matches!(unit, Unit::Commit) {
            groups.push(std::mem::replace(&mut current, Group { atomic: true, items: vec![] }));
        } else if !atomic_of(unit) {
            groups.push(std::mem::replace(&mut current, Group { atomic: true, items: vec![] }));
            if let Some(i) = made {
                groups.push(Group { atomic: false, items: vec![i] });
            }
        } else if let Some(i) = made {
            current.items.push(i);
        }
    }
    groups.push(current);
    groups.retain(|g| !g.items.is_empty());
    for g in groups.iter().filter(|g| g.atomic) {
        for i in &g.items {
            if let Body::Sql(steps) = &i.body {
                if let Some(s) = steps.iter().find(|s| needs_no_transaction(&s.sql)) {
                    return Err(format!("{name}: operation {} runs a statement that PostgreSQL refuses inside a transaction ({}); set \"atomic\": false on it", i.first, s.summary));
                }
            }
        }
    }
    Ok(Rendered { groups })
}

#[cfg(test)]
mod tests {
    use super::{build, needs_no_transaction, Unit};
    use crate::migrate::logical::{LOp, State};
    use crate::migrate::ops::{OpKind, Operation};

    fn create(name: &str) -> Operation {
        Operation::logical(LOp::CreateModel { model: serde_json::json!({"name": name}) })
    }

    #[test]
    fn a_separate_with_no_database_list_keeps_the_group_open() {
        let state_only = Operation::new(OpKind::Separate { database: vec![], state: vec![create("c")] });
        let ops = [create("a"), state_only, create("b")];
        let mut state = State::default();
        let units = build(&ops, &|i| i + 1, &mut state, "0001_x").unwrap();
        assert_eq!(units.len(), 1);
        let Unit::Schema { ops, last, .. } = &units[0] else { panic!("one schema unit") };
        assert_eq!((ops.len(), *last), (2, 3));
        assert_eq!(state.models.len(), 3);
    }

    #[test]
    fn an_operation_with_atomic_false_is_a_unit_of_its_own() {
        let alone = Operation { atomic: false, ..create("b") };
        let ops = [create("a"), alone, create("c")];
        let mut state = State::default();
        let units = build(&ops, &|i| i + 1, &mut state, "0001_x").unwrap();
        let shape: Vec<(usize, bool)> = units.iter().map(|u| match u { Unit::Schema { ops, atomic, .. } => (ops.len(), *atomic), _ => (0, true) }).collect();
        assert_eq!(shape, [(1, true), (1, false), (1, true)]);
    }

    #[test]
    fn a_forbidden_statement_is_found_in_code_only() {
        assert!(needs_no_transaction("CREATE INDEX CONCURRENTLY i ON t (a)"));
        assert!(needs_no_transaction("-- note\n  vacuum analyze t"));
        assert!(needs_no_transaction("drop   database  x"));
        assert!(needs_no_transaction("SELECT 1; /* c */ ALTER SYSTEM SET work_mem = '1MB'"));
        assert!(!needs_no_transaction("UPDATE t SET vacuum_at = now()"));
        assert!(!needs_no_transaction("INSERT INTO log (msg) VALUES ('run VACUUM later; CREATE DATABASE')"));
        assert!(!needs_no_transaction("SELECT \"concurrently\" FROM t -- VACUUM"));
        assert!(!needs_no_transaction("DO $body$ BEGIN PERFORM 'VACUUM'; END $body$"));
        assert!(!needs_no_transaction("SELECT $1, 'x'"));
    }
}
