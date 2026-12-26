//! SQLite DDL and snapshot migrations. Structural changes rebuild managed tables.
use super::{diff, model::{Column, DbSchema, Index, Renames, SqlView, Table, Trigger}, pg::ident, Step};
use crate::ir::{Deferrable, OnDelete, TriggerEvent, TriggerTiming};
use crate::schema::Result;
use std::collections::BTreeSet;

fn ids(names: &[String]) -> String { names.iter().map(|n| ident(n)).collect::<Vec<_>>().join(", ") }

fn action(a: OnDelete) -> &'static str {
    match a {
        OnDelete::Cascade => "CASCADE", OnDelete::SetNull => "SET NULL",
        OnDelete::SetDefault => "SET DEFAULT", OnDelete::Restrict => "RESTRICT", OnDelete::NoAction => "NO ACTION",
    }
}

pub fn create_table(t: &Table, name: &str, idempotent: bool) -> String {
    let mut cols = t.columns.iter().map(|c| {
        let mut sql = format!("{} {}", ident(&c.name), c.ty);
        if c.identity { sql.push_str(" PRIMARY KEY AUTOINCREMENT"); }
        if !c.nullable { sql.push_str(" NOT NULL"); }
        if let Some(g) = &c.generated { sql.push_str(&format!(" GENERATED ALWAYS AS ({}) {}", g.sql, if g.stored { "STORED" } else { "VIRTUAL" })); }
        else if let Some(d) = &c.default { sql.push_str(&format!(" DEFAULT ({d})")); }
        sql
    }).collect::<Vec<_>>();
    if !t.columns.iter().any(|c| c.identity) {
        if let Some(pk) = &t.primary_key { cols.push(format!("CONSTRAINT {} PRIMARY KEY ({})", ident(&pk.name), ids(&pk.columns))); }
    }
    for u in &t.uniques { cols.push(format!("CONSTRAINT {} UNIQUE ({})", ident(&u.name), ids(&u.columns))); }
    for c in &t.checks { cols.push(format!("CONSTRAINT {} CHECK ({})", ident(&c.name), c.expr)); }
    for fk in &t.foreign_keys {
        let mut sql = format!("CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})", ident(&fk.name), ids(&fk.columns), ident(&fk.ref_table), ids(&fk.ref_columns));
        if let Some(a) = fk.on_delete { sql.push_str(&format!(" ON DELETE {}", action(a))); }
        if let Some(a) = fk.on_update { sql.push_str(&format!(" ON UPDATE {}", action(a))); }
        match fk.deferrable {
            Some(Deferrable::Immediate) => sql.push_str(" DEFERRABLE INITIALLY IMMEDIATE"),
            Some(Deferrable::Deferred) => sql.push_str(" DEFERRABLE INITIALLY DEFERRED"), None => {}
        }
        cols.push(sql);
    }
    format!("CREATE TABLE {}{} (\n    {}\n)", if idempotent { "IF NOT EXISTS " } else { "" }, ident(name), cols.join(",\n    "))
}

fn index(t: &str, ix: &Index, idempotent: bool) -> String {
    let keys = ix.keys.iter().map(|k| {
        let mut sql = k.column.as_ref().map(|c| ident(c)).unwrap_or_else(|| format!("({})", k.expr.as_deref().unwrap_or("")));
        if let Some(c) = &k.collation { sql.push_str(&format!(" COLLATE {}", ident(c))); }
        if k.desc { sql.push_str(" DESC"); }
        sql
    }).collect::<Vec<_>>().join(", ");
    let mut sql = format!("CREATE {}INDEX {}{} ON {} ({keys})", if ix.unique { "UNIQUE " } else { "" }, if idempotent { "IF NOT EXISTS " } else { "" }, ident(&ix.name), ident(t));
    if let Some(w) = &ix.where_ { sql.push_str(&format!(" WHERE {w}")); }
    sql
}

pub fn trigger(t: &str, tr: &Trigger, idempotent: bool) -> String {
    // Trigger names are global in SQLite; qualify the schema-local name by its table.
    let name = super::model::object_name(&[t, &tr.name, "trigger"]);
    let timing = match tr.timing { TriggerTiming::Before => "BEFORE", TriggerTiming::After => "AFTER", TriggerTiming::InsteadOf => "INSTEAD OF" };
    let event = match tr.events[0] {
        TriggerEvent::Insert => "INSERT".into(), TriggerEvent::Delete => "DELETE".into(),
        TriggerEvent::Update if !tr.update_of.is_empty() => format!("UPDATE OF {}", ids(&tr.update_of)),
        TriggerEvent::Update => "UPDATE".into(), TriggerEvent::Truncate => unreachable!("validated schema"),
    };
    let when = tr.when.as_ref().map(|w| format!(" WHEN ({w})")).unwrap_or_default();
    let body = tr.body.as_deref().unwrap_or("").trim();
    format!("CREATE TRIGGER {}{} {timing} {event} ON {} FOR EACH ROW{when} BEGIN\n{};\nEND", if idempotent { "IF NOT EXISTS " } else { "" }, ident(&name), ident(t), body.trim_end_matches(';'))
}

fn create_view(v: &SqlView, idempotent: bool) -> String {
    format!("CREATE VIEW {}{} AS\n{}", if idempotent { "IF NOT EXISTS " } else { "" }, ident(&v.name), v.body)
}

/// All views of `views`, each after the views it reads.
fn ordered(views: &[SqlView]) -> Vec<&SqlView> {
    diff::view_order(views, &views.iter().map(|v| v.name.as_str()).collect())
}

pub fn create_all(db: &DbSchema, idempotent: bool) -> Vec<String> {
    let mut sql = db.tables.iter().filter(|t| t.managed).map(|t| create_table(t, &t.name, idempotent)).collect::<Vec<_>>();
    for t in db.tables.iter().filter(|t| t.managed) {
        sql.extend(t.indexes.iter().map(|ix| index(&t.name, ix, idempotent)));
        sql.extend(t.triggers.iter().map(|tr| trigger(&t.name, tr, idempotent)));
    }
    sql.extend(ordered(&db.views).into_iter().map(|v| create_view(v, idempotent)));
    sql
}

fn json_fill_sql(op: &diff::Op) -> String {
    use super::json_sql::{sqlite, Act};
    match op {
        diff::Op::BackfillJson { table, column, path, lists, value } => {
            let (holder, last) = path.split_at(path.len() - 1);
            sqlite(table, column, holder, lists, &Act::Fill { key: &last[0], value })
        }
        diff::Op::RenameJsonKey { table, column, holder, lists, from, to } => sqlite(table, column, holder, lists, &Act::Rename { from, to }),
        _ => unreachable!("json_backfills and json_key_renames yield only these two"),
    }
}

/// The line that adds a lost column again. It is nullable: the rebuild after it restores the constraints.
fn add_column(t: &Table, c: &Column) -> String {
    let (table, column) = (ident(&t.name), ident(&c.name));
    let add = format!("ALTER TABLE {table} ADD COLUMN {column} {}", c.ty);
    match (&c.generated, &c.default) {
        (Some(g), _) => format!("{add} GENERATED ALWAYS AS ({}) VIRTUAL", g.sql),
        (None, Some(d)) if !c.nullable => format!("{add}; UPDATE {table} SET {column} = ({d})"),
        (None, None) if !c.nullable => format!("{add}; then set a value in each row, because the column is NOT NULL"),
        _ => add,
    }
}

/// Stop before the copy of `t` when the columns of the database are not the columns of the state: the copy
/// cannot read a lost column, and it would drop a column that only the database has.
fn column_guard(t: &Table) -> [String; 4] {
    use super::model::quote_literal;
    let lost = t.columns.iter().enumerate().map(|(i, c)| {
        let message = format!("table {} has no column {}, add it again: {}", t.name, c.name, add_column(t, c));
        format!(",\n    CONSTRAINT {} CHECK (lost <> {i})", ident(&message))
    }).collect::<String>();
    let columns = t.columns.iter().enumerate().map(|(i, c)| format!("({i}, {})", quote_literal(&c.name))).collect::<Vec<_>>().join(", ");
    let names = t.columns.iter().map(|c| quote_literal(&c.name)).collect::<Vec<_>>().join(", ");
    let table = quote_literal(&t.name);
    let unmanaged = ident(&format!("monorm_unmanaged_column in table {}, declare it or drop it", t.name));
    [
        format!("CREATE TEMP TABLE __orm_column_guard (lost INTEGER, name TEXT,\n    CONSTRAINT {unmanaged} CHECK (name IS NULL){lost})"),
        format!("INSERT INTO __orm_column_guard (lost) SELECT column1 FROM (VALUES {columns}) WHERE EXISTS (SELECT 1 FROM pragma_table_xinfo({table})) AND column2 COLLATE NOCASE NOT IN (SELECT name FROM pragma_table_xinfo({table}))"),
        format!("INSERT INTO __orm_column_guard (name) SELECT name FROM pragma_table_xinfo({table}) WHERE name COLLATE NOCASE NOT IN ({names})"),
        "DROP TABLE __orm_column_guard".into(),
    ]
}

pub fn steps(from: &DbSchema, to: &DbSchema, renames: &Renames) -> Result<Vec<Step>> {
    steps_with(from, to, renames, &[])
}

/// The value that a `Date` or `Time` column keeps when its default stops to store the full timestamp:
/// only a text of exactly the form of `CURRENT_TIMESTAMP` loses its other part.
fn clock_part(old: Option<&str>, new: Option<&str>, value: &str) -> Option<String> {
    use crate::ir::ColType;
    if old != Some(super::model::sqlite_now(ColType::DateTime)) { return None }
    let part = match new? {
        d if d == super::model::sqlite_now(ColType::Date) => format!("substr({value}, 1, 10)"),
        d if d == super::model::sqlite_now(ColType::Time) => format!("substr({value}, 12) || '.000000'"),
        _ => return None,
    };
    let form = "dddd-dd-dd dd:dd:dd".replace('d', "[0-9]");
    Some(format!("CASE WHEN {value} GLOB '{form}' THEN {part} ELSE {value} END"))
}

/// `fills` are the data ops on json columns (`diff::json_key_renames`, `diff::json_backfills`), run after the rebuild.
pub fn steps_with(from: &DbSchema, to: &DbSchema, renames: &Renames, fills: &[diff::Op]) -> Result<Vec<Step>> {
    let (ignored, projected) = diff::migration_pair(from, to, renames);
    let (from, to) = projected.as_ref().map_or((from, to), |(o, n)| (o, n));
    let filled = fills.iter().map(|op| match op {
        diff::Op::BackfillJson { table, .. } | diff::Op::RenameJsonKey { table, .. } => table.as_str(),
        _ => unreachable!("json_backfills and json_key_renames yield only these two"),
    }).collect::<BTreeSet<_>>();
    let fills = fills.iter().map(json_fill_sql).collect::<Vec<_>>();
    // The order of the tables is not a change: a move between apps renames a model and reorders the state.
    if from.tables.len() == to.tables.len() && from.tables.iter().all(|t| to.tables.contains(t)) {
        // No table changes: only the views that changed drop and come back.
        let mut steps = vec![];
        for op in diff::with_views(from, to, vec![]) {
            match op {
                diff::Op::DropView { name, .. } => steps.push(Step::new(format!("drop view {name}"), format!("DROP VIEW {}", ident(&name)), None, vec![])),
                diff::Op::CreateView(v) => steps.push(Step::new(format!("create view {}", v.name), create_view(&v, false), None, vec![])),
                _ => unreachable!("with_views adds only view operations to an empty plan; SQLite has no materialized view index"),
            }
        }
        if !fills.is_empty() { steps.push(Step::new("Rename and fill subfields of json columns".into(), fills.join(";\n"), None, vec![])); }
        return Ok(steps);
    }
    // A rename hint applies only when the current name is new and the hinted name exists, as in `diff::diff`;
    // a hint kept after its migration must not redirect the copy.
    let source = |t: &Table| from.tables.iter().find(|o| o.name == t.name).or_else(|| {
        renames.tables.get(&t.name).and_then(|h| from.tables.iter().find(|o| &o.name == h)).filter(|o| !to.tables.iter().any(|n| n.name == o.name))
    });
    // An unchanged table stays: a rebuild copies only what the state knows, and the database can differ from it (see `drift`).
    let built: Vec<&Table> = to.tables.iter().filter(|t| source(t) != Some(*t)).collect();
    let dropped: Vec<&Table> = from.tables.iter().filter(|o| !to.tables.contains(o)).collect();
    // The triggers of a table that stays which must drop before the rebuild and come back after it: SQLite refuses to rename a table
    // while a trigger names a table or view that does not exist (every view drops), and the fills must not run the triggers of their tables.
    let must_return = |t: &Table, tr: &Trigger| {
        let text = format!("{} {}", tr.when.as_deref().unwrap_or(""), tr.body.as_deref().unwrap_or("")).to_lowercase();
        !built.iter().any(|b| b.name == t.name) && (filled.contains(t.name.as_str()) || built.iter().chain(&dropped).map(|b| &b.name).chain(from.views.iter().chain(&to.views).map(|v| &v.name)).any(|n| text.contains(&n.to_lowercase())))
    };
    let mut sql = vec![];
    // Rebuilding drops objects attached to a table. Refuse objects absent from the
    // previous snapshot rather than silently destroying user-created indexes/triggers.
    if !dropped.is_empty() {
        sql.push("CREATE TEMP TABLE __orm_object_guard (name TEXT CONSTRAINT monorm_unmanaged_index_or_trigger CHECK (name IS NULL))".into());
        for t in &dropped {
            let mut names = t.indexes.iter().map(|ix| super::model::quote_literal(&ix.name)).collect::<Vec<_>>();
            names.extend(t.triggers.iter().map(|tr| super::model::quote_literal(&super::model::object_name(&[&t.name, &tr.name, "trigger"]))));
            let known = if names.is_empty() { String::new() } else { format!(" AND name NOT IN ({})", names.join(", ")) };
            sql.push(format!("INSERT INTO __orm_object_guard SELECT name FROM sqlite_schema WHERE tbl_name = {} AND type IN ('index', 'trigger') AND sql IS NOT NULL{known}", super::model::quote_literal(&t.name)));
        }
        sql.push("DROP TABLE __orm_object_guard".into());
    }
    sql.extend(built.iter().filter_map(|t| source(t)).flat_map(column_guard));
    if !from.tables.is_empty() {
        // A view that the snapshot does not hold breaks the rename below and is not ours to drop.
        sql.push("CREATE TEMP TABLE __orm_view_guard (name TEXT CONSTRAINT monorm_unmanaged_view_in_database_declare_it_or_drop_it CHECK (name IS NULL))".into());
        let mut views: Vec<_> = from.views.iter().map(|v| v.name.as_str()).chain(ignored.iter().copied()).collect();
        views.sort_unstable();
        let known = if views.is_empty() { String::new() } else {
            format!(" AND name NOT IN ({})", views.into_iter().map(super::model::quote_literal).collect::<Vec<_>>().join(", "))
        };
        sql.push(format!("INSERT INTO __orm_view_guard SELECT name FROM sqlite_schema WHERE type = 'view'{known}"));
        sql.push("DROP TABLE __orm_view_guard".into());
    }
    // A managed view reads the old tables. It drops now and comes back over the new ones.
    for v in ordered(&from.views).into_iter().rev() { sql.push(format!("DROP VIEW {}", ident(&v.name))); }
    for t in from.tables.iter().filter(|t| to.tables.contains(t)) {
        sql.extend(t.triggers.iter().filter(|tr| must_return(t, tr)).map(|tr| format!("DROP TRIGGER IF EXISTS {}", ident(&super::model::object_name(&[&t.name, &tr.name, "trigger"])))));
    }
    // Foreign keys must be disabled BEFORE the runner starts the migration transaction.
    // Retain AUTOINCREMENT high-water marks even when their highest rows were deleted.
    let sequence = dropped.iter().any(|t| t.columns.iter().any(|c| c.identity));
    if sequence {
        sql.push("CREATE TEMP TABLE __orm_sequence AS SELECT name, seq FROM sqlite_sequence".into());
    }
    for t in &built {
        if t.name.starts_with("__orm_") { return Err("SQLite table names beginning with __orm_ are reserved".into()); }
        let temp = format!("__orm_new_{}", t.name);
        sql.push(create_table(t, &temp, false));
        if let Some(old) = source(t) {
            let old_of = |name: &String| old.column(name).map(|_| name.clone()).or_else(|| renames.renamed_column(t, old, name).cloned());
            let copied = super::nested_copy::copies(old, t, to.dialect)?;
            // The database computes a generated column; an INSERT cannot name it.
            let copied_columns = t.columns.iter().filter(|c| c.generated.is_none()).collect::<Vec<_>>();
            let values = copied_columns.iter().map(|c| {
                if let Some(col) = old_of(&c.name) {
                    let value = super::nested_copy::old_column(to.dialect, old, &col);
                    return clock_part(old.column(&col).and_then(|o| o.default.as_deref()), c.default.as_deref(), &value).unwrap_or(value);
                }
                if let Some((_, e)) = copied.iter().find(|(n, _)| *n == c.name) { return e.clone() }
                match t.backfill(&c.name) {
                    Some(b) => {
                        let present = b.others.iter().filter_map(old_of).map(|o| format!("{} IS NOT NULL", super::nested_copy::old_column(to.dialect, old, &o))).collect::<Vec<_>>().join(" OR ");
                        if present.is_empty() { "NULL".into() } else { format!("CASE WHEN {present} THEN {} END", b.value) }
                    }
                    None => c.default.clone().unwrap_or_else(|| "NULL".into()),
                }
            }).collect::<Vec<_>>().join(", ");
            sql.push(format!("INSERT INTO {} ({}) SELECT {values} FROM {}", ident(&temp), ids(&copied_columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>()), ident(&old.name)));
        }
    }
    for old in &dropped { sql.push(format!("DROP TABLE {}", ident(&old.name))); }
    for t in &built {
        sql.push(format!("ALTER TABLE {} RENAME TO {}", ident(&format!("__orm_new_{}", t.name)), ident(&t.name)));
        if sequence && t.columns.iter().any(|c| c.identity) {
            let old_name = source(t).map_or(&t.name, |o| &o.name);
            sql.push(format!("UPDATE sqlite_sequence SET seq = MAX(seq, COALESCE((SELECT seq FROM __orm_sequence WHERE name = {}), 0)) WHERE name = {}", super::model::quote_literal(old_name), super::model::quote_literal(&t.name)));
        }
        sql.extend(t.indexes.iter().map(|ix| index(&t.name, ix, false)));
    }
    sql.extend(fills);
    // SQLite resolves the tables of a trigger body when it creates the trigger.
    for t in &to.tables {
        let whole = built.iter().any(|b| b.name == t.name);
        sql.extend(t.triggers.iter().filter(|tr| whole || must_return(t, tr)).map(|tr| trigger(&t.name, tr, false)));
    }
    sql.extend(ordered(&to.views).into_iter().map(|v| create_view(v, false)));
    if sequence { sql.push("DROP TABLE __orm_sequence".into()); }
    let ops = diff::diff(from, to, renames)?;
    let warnings = ops.iter().filter_map(|op| op.warning()).collect::<Vec<_>>();
    let destructive = diff::destructive_ops(&ops).into_iter().flatten().collect();
    Ok(vec![Step::new("Rebuild SQLite schema and preserve existing rows".into(), sql.join(";\n"), if warnings.is_empty() { None } else { Some(warnings.join("; ")) }, destructive)])
}
