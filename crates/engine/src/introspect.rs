//! Reading a live database into a [`DbSchema`], the model the migration generator
//! diffs, for `monorm pull` and drift detection.
//!
//! Postgres is read from `pg_catalog` for the current schema; SQLite from
//! `sqlite_master` and its `PRAGMA`s. Expressions, defaults and types keep the
//! database's own text (`pg_get_expr`, `format_type`, the declared SQLite type), so a
//! live database is compared with a snapshot through a shadow copy of the snapshot that
//! is read back the same way ([`drift`]), never by text against the snapshot.
//!
//! What a [`DbSchema`] cannot hold (rules, views, generated columns, policies, ...)
//! goes into [`Introspection::gaps`].

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde::Deserialize;

use monorm_core::dialect::Dialect;
use monorm_core::ir::{Deferrable, ForEach, GeneratedIr, Nulls, OnDelete, TriggerEvent, TriggerTiming};
use monorm_core::migrate::model::{
    Check, Column, DbSchema, EnumType, Exclusion, ExclusionElement, Extension, ForeignKey, Function, Index, IndexKey,
    PrimaryKey, Policy, SqlView, Table, Trigger, Unique,
};
use monorm_core::migrate::pull::LiveRule;
use monorm_core::migrate::{diff, Op, Step};

use crate::db::Executor;
use crate::error::{Error, Result};
use crate::migrate::{STATE_TABLE, TABLE as MIGRATIONS_TABLE};

/// A database read into the snapshot model.
#[derive(Debug, Clone, Default)]
pub struct Introspection {
    pub schema: DbSchema,
    /// Objects the schema language can't describe, one line each.
    pub gaps: Vec<String>,
    /// The rules of the database; each one also has a line in `gaps` (see [`rule_gap`]).
    pub rules: Vec<LiveRule>,
    /// `(table, name)` of each trigger that is switched off (`tgenabled` is `D` or `R`).
    pub disabled_triggers: Vec<(String, String)>,
}

/// The gap line of a rule that the schema language cannot say.
pub fn rule_gap(rule: &LiveRule) -> String {
    let disabled = if rule.enabled { "" } else { " (the rule is disabled)" };
    format!("rule {} on {}: rules are not supported, so a database made from this schema behaves differently (a rule can rewrite a statement, e.g. keep rows that a DELETE would remove){disabled}: {}", rule.name, rule.table, monorm_core::migrate::model::normalize_ws(&rule.def))
}

fn bad(e: impl std::fmt::Display) -> Error {
    Error::Migration(format!("introspection: {e}"))
}

/// One JSON value from a query that selects a single JSON column.
async fn json<T: for<'de> Deserialize<'de>>(conn: &dyn Executor, sql: &str) -> Result<T> {
    let rows = conn.query_text(sql.to_owned()).await?;
    let text = rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()).unwrap_or_else(|| "[]".into());
    serde_json::from_str(&text).map_err(bad)
}

/// The live schema of `conn`: Postgres' current schema, or the SQLite database.
pub async fn introspect(conn: &dyn Executor) -> Result<Introspection> {
    introspect_except(conn, &HashSet::new()).await
}

async fn introspect_except(conn: &dyn Executor, ignored: &HashSet<&str>) -> Result<Introspection> {
    match conn.dialect() {
        Dialect::Postgres => postgres(conn, ignored).await,
        Dialect::Sqlite => sqlite(conn, ignored).await,
    }
}

/// Keep external tables in the catalog read so their functions, types and incoming foreign keys can
/// be attributed, but omit their diagnostics.
fn table_gap(gaps: &mut Vec<String>, ignored: &HashSet<&str>, table: &str, message: String) {
    if !ignored.contains(table) { gaps.push(message); }
}

/// A level key of a composed model: a column of `table` that references `parent`.
pub struct LevelKey {
    pub table: String,
    pub column: String,
    pub parent: String,
}

fn literal(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The level keys that have no `ON DELETE CASCADE` to their parent in the live schema, and no
/// effect at all on SQLite while `foreign_keys` is off. SQLite names match without regard to case;
/// PostgreSQL names match exactly.
pub async fn missing_cascades(conn: &dyn Executor, keys: &[LevelKey]) -> Result<Vec<String>> {
    let mut missing = vec![];
    let off = conn.dialect() == Dialect::Sqlite
        && conn.query_text("SELECT foreign_keys FROM pragma_foreign_keys".into()).await.map_err(bad)?.first().and_then(|r| r.first()).and_then(|v| v.as_deref()) == Some("0");
    for k in keys {
        let found = match conn.dialect() {
            Dialect::Postgres => format!(
                "SELECT 1 FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid JOIN pg_class p ON p.oid = c.confrelid \
                 JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1] \
                 WHERE c.contype = 'f' AND c.confdeltype = 'c' AND cardinality(c.conkey) = 1 AND t.relnamespace = current_schema()::regnamespace \
                 AND t.relname = {} AND p.relname = {} AND a.attname = {}",
                literal(&k.table), literal(&k.parent), literal(&k.column)),
            Dialect::Sqlite => format!(
                "SELECT 1 FROM pragma_foreign_key_list({}) WHERE lower(\"from\") = lower({}) AND lower(\"table\") = lower({}) AND upper(on_delete) = 'CASCADE'",
                literal(&k.table), literal(&k.column), literal(&k.parent)),
        };
        let rows = conn.query_text(found).await.map_err(bad)?;
        if off || rows.is_empty() {
            missing.push(format!("{}.{} (references {})", k.table, k.column, k.parent));
        }
    }
    Ok(missing)
}

// ---------------------------------------------------------------------------------------
// Postgres
// ---------------------------------------------------------------------------------------

/// Objects owned by an extension (`CREATE EXTENSION`) belong to it, not to the schema.
const NOT_EXTENSION: &str = "NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = {oid} AND d.deptype = 'e')";

fn not_extension(oid: &str) -> String {
    NOT_EXTENSION.replace("{oid}", oid)
}

#[derive(Deserialize)]
struct PgTable {
    oid: i64,
    name: String,
    kind: String,
    partition: bool,
    parent: Option<String>,
    bound: Option<String>,
    partition_by: Option<String>,
    comment: Option<String>,
    rls: bool,
    force_rls: bool,
    unlogged: bool,
    options: Option<Vec<String>>,
    /// The deparsed `SELECT` of a view.
    def: Option<String>,
    /// The views that a view reads.
    depends: Option<Vec<String>>,
    /// A materialized view only: whether it holds data (`WITH NO DATA` leaves it empty).
    populated: Option<bool>,
}

#[derive(Deserialize)]
struct PgColumn {
    table: i64,
    name: String,
    #[serde(rename = "type")]
    ty: String,
    notnull: bool,
    default: Option<String>,
    identity: String,
    owned_serial: bool,
    generated: String,
    comment: Option<String>,
    collation: Option<String>,
}

#[derive(Deserialize)]
struct PgConstraint {
    table: i64,
    name: String,
    #[serde(rename = "type")]
    kind: String,
    columns: Option<Vec<String>>,
    ref_table: Option<String>,
    ref_schema: Option<String>,
    #[serde(default)]
    ref_local: bool,
    ref_visible: bool,
    ref_columns: Option<Vec<String>>,
    on_delete: String,
    on_update: String,
    deferrable: bool,
    deferred: bool,
    def: String,
    index: i64,
    validated: bool,
    nulls_not_distinct: Option<bool>,
    ops: Option<Vec<String>>,
}

#[derive(Deserialize, Clone)]
struct PgIndexKey {
    column: Option<String>,
    def: String,
    desc: bool,
    nulls_first: bool,
    opclass: Option<String>,
    collation: Option<String>,
}

#[derive(Deserialize)]
struct PgIndex {
    table: i64,
    oid: i64,
    name: String,
    unique: bool,
    method: String,
    #[serde(rename = "where")]
    where_: Option<String>,
    nulls_not_distinct: bool,
    options: Option<Vec<String>>,
    constraint: bool,
    keys: Vec<PgIndexKey>,
    include: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct PgTrigger {
    table: i64,
    name: String,
    #[serde(rename = "type")]
    bits: i32,
    columns: Option<Vec<String>>,
    function: String,
    function_schema: String,
    args: String,
    def: String,
    constraint: bool,
    enabled: String,
    deferrable: bool,
    deferred: bool,
    old_table: Option<String>,
    new_table: Option<String>,
}

#[derive(Deserialize)]
struct PgFunction {
    name: String,
    args: String,
    returns: Option<String>,
    language: String,
    volatility: String,
    security_definer: bool,
    body: String,
    kind: String,
}

#[derive(Deserialize)]
struct PgEnum {
    name: String,
    values: Vec<String>,
    comment: Option<String>,
}

#[derive(Deserialize)]
struct PgNamed {
    name: String,
    table: Option<String>,
    def: Option<String>,
}

#[derive(Deserialize)]
struct PgExtension {
    name: String,
    schema: String,
}

const IN_SCHEMA: &str = "n.nspname = current_schema()";

fn tables_sql() -> String {
    format!(
        "SELECT coalesce(json_agg(json_build_object('oid', c.oid::int8, 'name', c.relname, 'kind', c.relkind, \
         'partition', c.relispartition, 'parent', (SELECT p.relname FROM pg_inherits h JOIN pg_class p ON p.oid = h.inhparent WHERE h.inhrelid = c.oid LIMIT 1), 'bound', pg_get_expr(c.relpartbound, c.oid), 'partition_by', pg_get_partkeydef(c.oid), 'comment', obj_description(c.oid, 'pg_class'), 'rls', c.relrowsecurity, \
         'force_rls', c.relforcerowsecurity, 'unlogged', c.relpersistence = 'u', 'options', c.reloptions, \
         'def', CASE WHEN c.relkind IN ('v', 'm') THEN pg_get_viewdef(c.oid, true) END, \
         'depends', CASE WHEN c.relkind IN ('v', 'm') THEN (SELECT json_agg(DISTINCT dc.relname) FROM pg_rewrite r \
             JOIN pg_depend d ON d.classid = 'pg_rewrite'::regclass AND d.objid = r.oid AND d.refclassid = 'pg_class'::regclass \
             JOIN pg_class dc ON dc.oid = d.refobjid WHERE r.ev_class = c.oid AND dc.oid <> c.oid AND dc.relkind IN ('v', 'm')) END, \
         'populated', CASE WHEN c.relkind = 'm' THEN c.relispopulated END) \
         ORDER BY c.relname), '[]') \
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE {IN_SCHEMA} AND c.relkind IN ('r', 'p', 'v', 'm', 'f') AND c.relname NOT IN ('{MIGRATIONS_TABLE}', '{STATE_TABLE}') AND {}",
        not_extension("c.oid")
    )
}

const COLUMNS_SQL: &str = "SELECT coalesce(json_agg(json_build_object('table', a.attrelid::int8, 'name', a.attname, \
     'type', CASE WHEN t.typtype = 'e' THEN chr(34) || replace(t.typname, chr(34), chr(34) || chr(34)) || chr(34) \
                  WHEN et.typtype = 'e' THEN chr(34) || replace(et.typname, chr(34), chr(34) || chr(34)) || chr(34) || '[]' \
                  ELSE format_type(a.atttypid, a.atttypmod) END, 'notnull', a.attnotnull, 'default', pg_get_expr(d.adbin, d.adrelid), \
     'identity', a.attidentity::text, \
     'owned_serial', d.oid IS NOT NULL AND EXISTS (SELECT 1 FROM pg_depend own JOIN pg_class sq ON sq.oid = own.objid AND sq.relkind = 'S' \
         JOIN pg_depend dep ON dep.refobjid = sq.oid AND dep.classid = 'pg_attrdef'::regclass AND dep.objid = d.oid \
         WHERE own.classid = 'pg_class'::regclass AND own.refobjid = a.attrelid AND own.refobjsubid = a.attnum AND own.deptype = 'a'), \
     'generated', a.attgenerated::text, 'comment', col_description(a.attrelid, a.attnum), \
     'collation', CASE WHEN a.attcollation <> t.typcollation THEN co.collname END) ORDER BY a.attrelid, a.attnum), '[]') \
     FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
     JOIN pg_type t ON t.oid = a.atttypid LEFT JOIN pg_type et ON et.oid = t.typelem AND t.typcategory = 'A' \
     LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
     LEFT JOIN pg_collation co ON co.oid = a.attcollation \
     WHERE n.nspname = current_schema() AND c.relkind IN ('r', 'p', 'v', 'm') AND a.attnum > 0 AND NOT a.attisdropped";

const CONSTRAINTS_SQL: &str = "SELECT coalesce(json_agg(json_build_object('table', con.conrelid::int8, 'name', con.conname, \
     'type', con.contype::text, \
     'columns', (SELECT json_agg(a.attname ORDER BY k.i) FROM unnest(con.conkey) WITH ORDINALITY k(n, i) \
                 JOIN pg_attribute a ON a.attrelid = con.conrelid AND a.attnum = k.n), \
     'ref_table', rc.relname, 'ref_schema', rn.nspname, 'ref_local', coalesce(rn.nspname = current_schema(), true), 'ref_visible', coalesce(pg_table_is_visible(rc.oid), false), \
     'ref_columns', (SELECT json_agg(a.attname ORDER BY k.i) FROM unnest(con.confkey) WITH ORDINALITY k(n, i) \
                     JOIN pg_attribute a ON a.attrelid = con.confrelid AND a.attnum = k.n), \
     'on_delete', con.confdeltype::text, 'on_update', con.confupdtype::text, \
     'deferrable', con.condeferrable, 'deferred', con.condeferred, 'def', pg_get_constraintdef(con.oid), \
     'index', con.conindid::int8, 'validated', con.convalidated, \
     'nulls_not_distinct', (SELECT (to_jsonb(i) ->> 'indnullsnotdistinct')::bool FROM pg_index i WHERE i.indexrelid = con.conindid), \
     'ops', (SELECT json_agg(o.oprname ORDER BY k.i) FROM unnest(con.conexclop) WITH ORDINALITY k(op, i) \
             JOIN pg_operator o ON o.oid = k.op) \
     ) ORDER BY con.conname), '[]') \
     FROM pg_constraint con JOIN pg_class c ON c.oid = con.conrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
     LEFT JOIN pg_class rc ON rc.oid = con.confrelid LEFT JOIN pg_namespace rn ON rn.oid = rc.relnamespace \
     WHERE n.nspname = current_schema() AND con.contype IN ('p', 'u', 'c', 'f', 'x') AND con.conislocal AND con.conparentid = 0";

const INDEXES_SQL: &str = "SELECT coalesce(json_agg(json_build_object('table', i.indrelid::int8, 'oid', i.indexrelid::int8, \
     'name', ic.relname, 'unique', i.indisunique, 'method', am.amname, 'where', pg_get_expr(i.indpred, i.indrelid), \
     'nulls_not_distinct', coalesce((to_jsonb(i) ->> 'indnullsnotdistinct')::bool, false), 'options', ic.reloptions, \
     'constraint', EXISTS (SELECT 1 FROM pg_constraint x WHERE x.conindid = i.indexrelid AND x.contype IN ('p', 'u', 'x')), \
     'keys', (SELECT json_agg(json_build_object( \
         'column', (SELECT attname FROM pg_attribute WHERE attrelid = i.indrelid AND attnum = i.indkey[k - 1] AND i.indkey[k - 1] <> 0), \
         'def', pg_get_indexdef(i.indexrelid, k, true), \
         'desc', (i.indoption[k - 1] & 1) = 1, 'nulls_first', (i.indoption[k - 1] & 2) = 2, \
         'opclass', (SELECT oc.opcname FROM pg_opclass oc WHERE oc.oid = i.indclass[k - 1] AND NOT oc.opcdefault), \
         'collation', (SELECT co.collname FROM pg_collation co WHERE co.oid = i.indcollation[k - 1] AND co.oid <> 100 \
             AND co.oid IS DISTINCT FROM (SELECT attcollation FROM pg_attribute WHERE attrelid = i.indrelid AND attnum = i.indkey[k - 1]))) \
         ORDER BY k) FROM generate_series(1, i.indnkeyatts) k), \
     'include', (SELECT json_agg(a.attname ORDER BY k) FROM generate_series(i.indnkeyatts + 1, i.indnatts) k \
                 JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = i.indkey[k - 1]) \
     ) ORDER BY ic.relname), '[]') \
     FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid JOIN pg_class c ON c.oid = i.indrelid \
     JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_am am ON am.oid = ic.relam \
     WHERE n.nspname = current_schema() AND c.relkind IN ('r', 'p', 'm') AND NOT EXISTS (SELECT 1 FROM pg_inherits h WHERE h.inhrelid = i.indexrelid)";

#[derive(Deserialize)]
struct PgPolicy {
    table: i64,
    name: String,
    cmd: String,
    permissive: bool,
    roles: Option<Vec<String>>,
    using: Option<String>,
    check: Option<String>,
}

const POLICIES_SQL: &str = "SELECT coalesce(json_agg(json_build_object('table', p.polrelid::int8, 'name', p.polname, 'cmd', p.polcmd::text, \
     'permissive', p.polpermissive, 'roles', (SELECT json_agg(r.rolname ORDER BY r.rolname) FROM pg_roles r WHERE r.oid = ANY(p.polroles)), \
     'using', pg_get_expr(p.polqual, p.polrelid), 'check', pg_get_expr(p.polwithcheck, p.polrelid)) ORDER BY p.polname), '[]') \
     FROM pg_policy p JOIN pg_class c ON c.oid = p.polrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = current_schema()";

const TRIGGERS_SQL: &str = "SELECT coalesce(json_agg(json_build_object('table', t.tgrelid::int8, 'name', t.tgname, \
     'type', t.tgtype::int, \
     'columns', (SELECT json_agg(a.attname ORDER BY k.i) FROM unnest(t.tgattr::int2[]) WITH ORDINALITY k(n, i) \
                 JOIN pg_attribute a ON a.attrelid = t.tgrelid AND a.attnum = k.n), \
     'function', p.proname, 'function_schema', pn.nspname, 'args', encode(t.tgargs, 'hex'), \
     'def', pg_get_triggerdef(t.oid, true), 'constraint', t.tgconstraint <> 0, 'enabled', t.tgenabled::text, \
     'deferrable', t.tgdeferrable, 'deferred', t.tginitdeferred, 'old_table', t.tgoldtable, 'new_table', t.tgnewtable) ORDER BY t.tgname), '[]') \
     FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
     JOIN pg_proc p ON p.oid = t.tgfoid JOIN pg_namespace pn ON pn.oid = p.pronamespace \
     WHERE n.nspname = current_schema() AND NOT t.tgisinternal AND t.tgparentid = 0";

fn functions_sql() -> String {
    format!(
        "SELECT coalesce(json_agg(json_build_object('name', p.proname, 'args', pg_get_function_arguments(p.oid), \
         'returns', pg_get_function_result(p.oid), 'language', l.lanname, 'volatility', p.provolatile::text, \
         'security_definer', p.prosecdef, 'body', p.prosrc, 'kind', p.prokind::text) ORDER BY p.proname, p.oid), '[]') \
         FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace JOIN pg_language l ON l.oid = p.prolang \
         WHERE {IN_SCHEMA} AND {}",
        not_extension("p.oid")
    )
}

fn enums_sql() -> String {
    format!(
        "SELECT coalesce(json_agg(json_build_object('name', t.typname, \
         'values', (SELECT json_agg(e.enumlabel ORDER BY e.enumsortorder) FROM pg_enum e WHERE e.enumtypid = t.oid), \
         'comment', obj_description(t.oid, 'pg_type')) ORDER BY t.typname), '[]') \
         FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace WHERE {IN_SCHEMA} AND t.typtype = 'e' AND {}",
        not_extension("t.oid")
    )
}

/// Objects that only become gaps: name, table and definition.
fn others_sql() -> String {
    format!(
        "SELECT coalesce(json_agg(x), '[]') FROM ( \
         SELECT 'rule' AS kind, rulename AS name, tablename AS \"table\", definition AS def, \
             (SELECT r.ev_enabled <> 'D' FROM pg_rewrite r WHERE r.rulename = pg_rules.rulename \
                 AND r.ev_class = format('%I.%I', pg_rules.schemaname, pg_rules.tablename)::regclass) AS enabled \
             FROM pg_rules WHERE schemaname = current_schema() \
         UNION ALL SELECT 'sequence', c.relname, NULL, NULL, NULL FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE {IN_SCHEMA} AND c.relkind = 'S' AND {} \
             AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = c.oid AND d.deptype IN ('a', 'i')) \
         UNION ALL SELECT CASE t.typtype WHEN 'd' THEN 'domain' ELSE 'type' END, t.typname, NULL, NULL, NULL \
             FROM pg_type t JOIN pg_namespace n ON n.oid = t.typnamespace \
             WHERE {IN_SCHEMA} AND (t.typtype IN ('d', 'r', 'm') OR (t.typtype = 'c' AND (SELECT relkind FROM pg_class WHERE oid = t.typrelid) = 'c')) \
             AND {} \
         ) x",
        not_extension("c.oid"),
        not_extension("t.oid")
    )
}

#[derive(Deserialize)]
struct PgOther {
    kind: String,
    /// A rule only: `pg_rewrite.ev_enabled` is not `D`.
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(flatten)]
    named: PgNamed,
}

const EXTENSIONS_SQL: &str = "SELECT coalesce(json_agg(json_build_object('name', e.extname, 'schema', n.nspname) \
     ORDER BY e.extname), '[]') FROM pg_extension e JOIN pg_namespace n ON n.oid = e.extnamespace WHERE e.extname <> 'plpgsql'";

fn on_action(code: &str) -> Option<OnDelete> {
    match code {
        "r" => Some(OnDelete::Restrict),
        "c" => Some(OnDelete::Cascade),
        "n" => Some(OnDelete::SetNull),
        "d" => Some(OnDelete::SetDefault),
        _ => None,
    }
}

fn deferrable(deferrable: bool, deferred: bool) -> Option<Deferrable> {
    deferrable.then_some(if deferred { Deferrable::Deferred } else { Deferrable::Immediate })
}

/// `inner` without one pair of parentheses around all of it.
pub fn strip_parens(text: &str) -> &str {
    let t = text.trim();
    if !(t.starts_with('(') && t.ends_with(')')) {
        return t;
    }
    let mut depth = 0i32;
    let mut quote = false;
    for (i, ch) in t.char_indices() {
        match ch {
            '\'' => quote = !quote,
            '(' if !quote => depth += 1,
            ')' if !quote => {
                depth -= 1;
                if depth == 0 && i != t.len() - 1 {
                    return t;
                }
            }
            _ => {}
        }
    }
    t[1..t.len() - 1].trim()
}

fn index_key(k: &PgIndexKey) -> IndexKey {
    let nulls = match (k.desc, k.nulls_first) {
        (false, true) => Some(Nulls::First),
        (true, false) => Some(Nulls::Last),
        _ => None,
    };
    IndexKey {
        column: k.column.clone(),
        expr: if k.column.is_some() { None } else { Some(strip_parens(&k.def).to_owned()) },
        collation: k.collation.clone(),
        opclass: k.opclass.clone(),
        desc: k.desc,
        nulls,
    }
}

/// The `WHEN (...)` condition of a `CREATE TRIGGER` statement.
fn trigger_when(def: &str) -> Option<String> {
    let start = def.find(" WHEN (")? + " WHEN ".len();
    let end = def.rfind(" EXECUTE FUNCTION ").or_else(|| def.rfind(" EXECUTE PROCEDURE "))?;
    (end > start).then(|| strip_parens(&def[start..end]).to_owned())
}

fn trigger_args(hex: &str) -> Vec<String> {
    let bytes: Vec<u8> = (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()).collect();
    let mut args: Vec<String> = bytes.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
    args.pop(); // each argument ends with a NUL
    args
}

async fn postgres(conn: &dyn Executor, ignored: &HashSet<&str>) -> Result<Introspection> {
    let tables: Vec<PgTable> = json(conn, &tables_sql()).await?;
    let columns: Vec<PgColumn> = json(conn, COLUMNS_SQL).await?;
    let constraints: Vec<PgConstraint> = json(conn, CONSTRAINTS_SQL).await?;
    let indexes: Vec<PgIndex> = json(conn, INDEXES_SQL).await?;
    let triggers: Vec<PgTrigger> = json(conn, TRIGGERS_SQL).await?;
    let policies: Vec<PgPolicy> = json(conn, POLICIES_SQL).await?;
    let functions: Vec<PgFunction> = json(conn, &functions_sql()).await?;
    let enums: Vec<PgEnum> = json(conn, &enums_sql()).await?;
    let others: Vec<PgOther> = json(conn, &others_sql()).await?;
    let extensions: Vec<PgExtension> = json(conn, EXTENSIONS_SQL).await?;
    let current = conn.query_text("SELECT current_schema()".into()).await?;
    let current = current.into_iter().next().and_then(|r| r.into_iter().next().flatten()).unwrap_or_default();

    let mut out = Introspection::default();
    let gaps = &mut out.gaps;
    let rules = &mut out.rules;
    let db = &mut out.schema;
    db.dialect = Dialect::Postgres;
    db.version = 1;
    db.extensions = extensions
        .into_iter()
        .map(|e| Extension { name: e.name, schema: (e.schema != current).then_some(e.schema), version: None })
        .collect();
    db.enums = enums.into_iter().map(|e| EnumType { name: e.name, values: e.values, comment: e.comment }).collect();

    let mut by_oid: BTreeMap<i64, Table> = BTreeMap::new();
    // A view reads its columns and indexes through the same queries as a table; it keeps no constraint.
    let mut view_tables: BTreeMap<i64, (Table, SqlView)> = BTreeMap::new();
    let mut names: BTreeMap<i64, String> = BTreeMap::new();
    for t in tables {
        names.insert(t.oid, t.name.clone());
        match t.kind.as_str() {
            "r" | "p" => {
                if t.unlogged {
                    table_gap(gaps, ignored, &t.name, format!("table {} is UNLOGGED; it is read as logged", t.name));
                }
                if let Some(options) = t.options.filter(|o| !o.is_empty()) {
                    table_gap(gaps, ignored, &t.name, format!("table {} has storage options ({}); they are not reproduced", t.name, options.join(", ")));
                }
                let partition_of = if t.partition {
                    match (t.parent, t.bound) {
                        (Some(parent), Some(bound)) => Some(monorm_core::migrate::model::PartitionOf { parent, bound }),
                        _ => { table_gap(gaps, ignored, &t.name, format!("{}: missing partition parent or bound", t.name)); None }
                    }
                } else { None };
                by_oid.insert(t.oid, Table { name: t.name, comment: t.comment, partition_by: t.partition_by, partition_of, rls: monorm_core::ir::RlsIr { enabled: t.rls, forced: t.force_rls }, ..Default::default() });
            }
            "v" | "m" => {
                if let Some(options) = t.options.filter(|o| !o.is_empty()) {
                    gaps.push(format!("view {} has options ({}); they are not reproduced", t.name, options.join(", ")));
                }
                if t.populated == Some(false) {
                    gaps.push(format!("materialized view {} was created WITH NO DATA; it is pulled as a filled view, so a migration that creates it again fills it", t.name));
                }
                let body = t.def.as_deref().map(view_body).unwrap_or_default();
                let view = SqlView { name: t.name.clone(), body, materialized: t.kind == "m", depends_on: t.depends.unwrap_or_default(), ..Default::default() };
                view_tables.insert(t.oid, (Table { name: t.name, ..Default::default() }, view));
            }
            _ => table_gap(gaps, ignored, &t.name, format!("foreign table {}: foreign tables are not supported", t.name)),
        }
    }
    for c in columns {
        let Some(t) = by_oid.get_mut(&c.table).or_else(|| view_tables.get_mut(&c.table).map(|(t, _)| t)) else { continue };
        if c.identity == "a" {
            table_gap(gaps, ignored, &t.name, format!("column {}.{} is GENERATED ALWAYS AS IDENTITY; the schema has BY DEFAULT only", t.name, c.name));
        }
        if let Some(coll) = &c.collation {
            table_gap(gaps, ignored, &t.name, format!("column {}.{} has collation {coll}; column collations are not supported", t.name, c.name));
        }
        let serial = c.owned_serial && c.default.as_deref().is_some_and(|d| d.starts_with("nextval("));
        if serial {
            table_gap(gaps, ignored, &t.name, format!(
                "column {}.{} uses a sequence ({}); it is read as an identity column, and the sequence stays as it is",
                t.name,
                c.name,
                c.default.as_deref().unwrap_or("")
            ));
        }
        // For a generated column `pg_attrdef` holds the expression, not a default.
        let generated = (!c.generated.is_empty()).then(|| GeneratedIr { sql: c.default.clone().unwrap_or_default(), stored: c.generated == "s" });
        let default = if serial || generated.is_some() { None } else { c.default };
        t.columns.push(Column {
            name: c.name,
            ty: c.ty,
            nullable: !c.notnull,
            default,
            identity: serial || !c.identity.is_empty(),
            comment: c.comment,
            generated,
            nested: Default::default(),
            tag: Default::default(),
        });
    }
    let index_keys: BTreeMap<i64, &PgIndex> = indexes.iter().map(|i| (i.oid, i)).collect();
    for c in constraints {
        let Some(t) = by_oid.get_mut(&c.table) else { continue };
        let columns = c.columns.clone().unwrap_or_default();
        if !c.validated {
            table_gap(gaps, ignored, &t.name, format!("constraint {}.{} is NOT VALID; it is read as valid", t.name, c.name));
        }
        match c.kind.as_str() {
            "p" => t.primary_key = Some(PrimaryKey { name: c.name, columns }),
            "u" if index_keys.get(&c.index).is_some_and(|ix| ix.include.as_ref().is_some_and(|i| !i.is_empty())) => {
                table_gap(gaps, ignored, &t.name, format!("unique constraint {}.{} has INCLUDE columns; it is read without them", t.name, c.name));
                t.uniques.push(Unique {
                    name: c.name,
                    columns,
                    nulls_not_distinct: c.nulls_not_distinct.unwrap_or(false),
                    deferrable: deferrable(c.deferrable, c.deferred),
                });
            }
            "u" => t.uniques.push(Unique {
                name: c.name,
                columns,
                nulls_not_distinct: c.nulls_not_distinct.unwrap_or(false),
                deferrable: deferrable(c.deferrable, c.deferred),
            }),
            "c" => {
                let def = c.def.trim_end_matches(" NOT VALID").trim();
                let expr = def.strip_prefix("CHECK ").unwrap_or(def);
                if expr.ends_with("NO INHERIT") {
                    table_gap(gaps, ignored, &t.name, format!("check {}.{} is NO INHERIT", t.name, c.name));
                }
                t.checks.push(Check { name: c.name, expr: strip_parens(expr.trim_end_matches(" NO INHERIT")).to_owned() });
            }
            "f" if !c.ref_local && !(c.ref_visible && c.ref_table.as_deref().is_some_and(|t| ignored.contains(t))) => {
                // matched by table name, it would point at a local table of the same name
                let ref_table = c.ref_table.unwrap_or_default();
                table_gap(gaps, ignored, &t.name, format!("foreign key {}.{} references {}.{ref_table}, outside the schema; it is left out", t.name, c.name, c.ref_schema.unwrap_or_default()));
            }
            "f" => {
                t.foreign_keys.push(ForeignKey {
                    name: c.name,
                    columns,
                    ref_table: c.ref_table.clone().unwrap_or_default(),
                    ref_columns: c.ref_columns.clone().unwrap_or_default(),
                    on_delete: on_action(&c.on_delete),
                    on_update: on_action(&c.on_update),
                    deferrable: deferrable(c.deferrable, c.deferred),
                });
            }
            _ => {
                let Some(ix) = index_keys.get(&c.index) else { continue };
                let ops = c.ops.unwrap_or_default();
                t.exclusions.push(Exclusion {
                    name: c.name,
                    method: ix.method.clone(),
                    elements: ix
                        .keys
                        .iter()
                        .zip(ops)
                        .map(|(k, operator)| ExclusionElement { key: index_key(k), operator })
                        .collect(),
                    where_: ix.where_.as_deref().map(|w| strip_parens(w).to_owned()),
                    deferrable: deferrable(c.deferrable, c.deferred),
                });
            }
        }
    }
    for ix in indexes.iter().filter(|i| !i.constraint) {
        let Some(t) = by_oid.get_mut(&ix.table).or_else(|| view_tables.get_mut(&ix.table).map(|(t, _)| t)) else { continue };
        t.indexes.push(Index {
            name: ix.name.clone(),
            unique: ix.unique,
            method: Some(ix.method.clone()).filter(|m| m != "btree"),
            keys: ix.keys.iter().map(index_key).collect(),
            include: ix.include.clone().unwrap_or_default(),
            where_: ix.where_.as_deref().map(|w| strip_parens(w).to_owned()),
            with: ix
                .options
                .iter()
                .flatten()
                .filter_map(|o| o.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
                .collect(),
            nulls_not_distinct: ix.nulls_not_distinct,
        });
    }
    for tr in triggers {
        if let Some((t, _)) = view_tables.get(&tr.table) {
            table_gap(gaps, ignored, &t.name, format!("trigger {}.{} is on a view; a view takes no trigger, so it is left out", t.name, tr.name));
            continue;
        }
        let Some(t) = by_oid.get_mut(&tr.table) else { continue };
        if tr.constraint && !tr.deferrable {
            table_gap(gaps, ignored, &t.name, format!("constraint trigger {}.{} is not deferrable; it is left out", t.name, tr.name));
            continue;
        }
        if tr.enabled == "D" {
            table_gap(gaps, ignored, &t.name, format!("trigger {}.{} is disabled; it is read as enabled", t.name, tr.name));
        }
        if tr.enabled == "D" || tr.enabled == "R" {
            out.disabled_triggers.push((t.name.clone(), tr.name.clone()));
        }
        let bits = tr.bits;
        let timing = if bits & 64 != 0 {
            TriggerTiming::InsteadOf
        } else if bits & 2 != 0 {
            TriggerTiming::Before
        } else {
            TriggerTiming::After
        };
        let mut events = vec![];
        for (bit, e) in [(4, TriggerEvent::Insert), (8, TriggerEvent::Delete), (16, TriggerEvent::Update), (32, TriggerEvent::Truncate)] {
            if bits & bit != 0 {
                events.push(e);
            }
        }
        events.sort();
        let current = functions.iter().any(|f| f.name == tr.function);
        if !current {
            table_gap(gaps, ignored, &t.name, format!("trigger {}.{} calls {}.{}, a function outside the schema", t.name, tr.name, tr.function_schema, tr.function));
        }
        t.triggers.push(Trigger {
            name: tr.name,
            timing,
            events,
            update_of: tr.columns.unwrap_or_default(),
            for_each: if bits & 1 != 0 { ForEach::Row } else { ForEach::Statement },
            when: trigger_when(&tr.def),
            function: tr.function,
            body: None,
            args: trigger_args(&tr.args),
            old_table: tr.old_table,
            new_table: tr.new_table,
            deferrable: deferrable(tr.constraint && tr.deferrable, tr.deferred),
        });
    }
    for p in policies {
        let Some(t) = by_oid.get_mut(&p.table) else { continue };
        use monorm_core::ir::PolicyCommand as C;
        let command = match p.cmd.as_str() { "r" => C::Select, "a" => C::Insert, "w" => C::Update, "d" => C::Delete, _ => C::All };
        t.policies.push(Policy {
            name: p.name,
            command,
            roles: p.roles.unwrap_or_default(),
            using: p.using.as_deref().map(monorm_core::migrate::model::normalize_ws),
            with_check: p.check.as_deref().map(monorm_core::migrate::model::normalize_ws),
            permissive: p.permissive,
            if_roles_exist: false,
        });
    }
    for f in functions {
        if f.kind != "f" {
            let what = match f.kind.as_str() { "p" => "procedure", "a" => "aggregate", _ => "window function" };
            gaps.push(format!("{what} {}({}): only functions are supported", f.name, f.args));
            continue;
        }
        if !matches!(f.language.as_str(), "plpgsql" | "sql") {
            gaps.push(format!("function {}({}) is in language {}; it is pulled as written", f.name, f.args, f.language));
        }
        db.functions.push(Function {
            name: f.name,
            args: f.args,
            returns: f.returns.unwrap_or_default(),
            language: f.language,
            body: f.body.trim().to_owned(),
            volatility: match f.volatility.as_str() {
                "i" => Some("immutable".into()),
                "s" => Some("stable".into()),
                _ => None,
            },
            security_definer: f.security_definer,
        });
    }
    for o in others {
        let n = o.named;
        if n.table.as_deref().is_some_and(|t| ignored.contains(t)) { continue; }
        gaps.push(match o.kind.as_str() {
            "rule" => {
                let rule = LiveRule { name: n.name, table: n.table.unwrap_or_default(), def: n.def.unwrap_or_default(), enabled: o.enabled.unwrap_or(true) };
                let gap = rule_gap(&rule);
                rules.push(rule);
                gap
            }
            "sequence" => format!("sequence {}: a sequence not owned by a column is not supported", n.name),
            kind => format!("{kind} {}: domains, composite and range types are not supported", n.name),
        });
    }
    for t in by_oid.values_mut() {
        if t.partition_of.is_some() { t.columns.clear(); }
    }
    db.tables = by_oid.into_values().collect();
    db.views = finish_views(view_tables.into_values());
    if !db.views.is_empty() {
        db.version = monorm_core::migrate::model::VIEW_SNAPSHOT_VERSION;
    }
    Ok(out)
}

/// The `SELECT` of a deparsed view, without the whitespace and the `;` that `pg_get_viewdef` puts around it.
fn view_body(def: &str) -> String {
    def.trim().trim_end_matches(';').trim_end().to_owned()
}

/// The views with the columns and indexes that the queries found, in name order.
fn finish_views(views: impl Iterator<Item = (Table, SqlView)>) -> Vec<SqlView> {
    let mut out: Vec<SqlView> = views.map(|(t, v)| SqlView { columns: t.columns, indexes: t.indexes, ..v }).collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// ---------------------------------------------------------------------------------------
// SQLite
// ---------------------------------------------------------------------------------------

#[derive(Deserialize)]
struct LiteTable {
    name: String,
    sql: Option<String>,
}

#[derive(Deserialize)]
struct LiteColumn {
    table: String,
    name: String,
    #[serde(rename = "type")]
    ty: String,
    notnull: i64,
    default: Option<String>,
    pk: i64,
    hidden: i64,
}

#[derive(Deserialize)]
struct LiteForeignKey {
    table: String,
    id: i64,
    ref_table: String,
    from: String,
    to: Option<String>,
    on_update: String,
    on_delete: String,
}

#[derive(Deserialize)]
struct LiteIndex {
    table: String,
    name: String,
    unique: i64,
    origin: String,
    sql: Option<String>,
    columns: Vec<LiteIndexColumn>,
}

#[derive(Deserialize)]
struct LiteIndexColumn {
    name: Option<String>,
    desc: i64,
}

const LITE_TABLES: &str = "SELECT coalesce(json_group_array(json_object('name', name, 'sql', sql)), '[]') FROM \
     (SELECT name, sql FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' AND name NOT IN ('monorm_migrations', 'monorm_migration_state') ORDER BY name)";
const LITE_VIEWS: &str = "SELECT coalesce(json_group_array(json_object('name', name, 'sql', sql)), '[]') FROM \
     (SELECT name, sql FROM sqlite_master WHERE type = 'view' ORDER BY name)";
const LITE_COLUMNS: &str = "SELECT coalesce(json_group_array(json_object('table', m.name, 'name', c.name, 'type', c.type, \
     'notnull', c.\"notnull\", 'default', c.dflt_value, 'pk', c.pk, 'hidden', c.hidden)), '[]') \
     FROM sqlite_master m, pragma_table_xinfo(m.name) c \
     WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite_%' AND m.name NOT IN ('monorm_migrations', 'monorm_migration_state')";
const LITE_FOREIGN_KEYS: &str = "SELECT coalesce(json_group_array(json_object('table', m.name, 'id', f.id, 'ref_table', f.\"table\", \
     'from', f.\"from\", 'to', f.\"to\", 'on_update', f.on_update, 'on_delete', f.on_delete)), '[]') \
     FROM sqlite_master m, pragma_foreign_key_list(m.name) f \
     WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' AND m.name NOT IN ('monorm_migrations', 'monorm_migration_state')";
const LITE_INDEXES: &str = "SELECT coalesce(json_group_array(json_object('table', m.name, 'name', i.name, 'unique', i.\"unique\", \
     'origin', i.origin, 'sql', (SELECT sql FROM sqlite_master x WHERE x.type = 'index' AND x.name = i.name), \
     'columns', json((SELECT json_group_array(json_object('name', c.name, 'desc', c.\"desc\"))  \
                 FROM pragma_index_xinfo(i.name) c WHERE c.key = 1)))), '[]') \
     FROM sqlite_master m, pragma_index_list(m.name) i \
     WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' AND m.name NOT IN ('monorm_migrations', 'monorm_migration_state')";
const LITE_OTHERS: &str = "SELECT coalesce(json_group_array(json_object('name', name, 'table', tbl_name, 'sql', sql)), '[]') \
     FROM sqlite_master WHERE type = 'trigger'";

/// `text` split at top-level commas (outside parentheses and quotes).
pub fn split_top(text: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth, mut quote) = (vec![], String::new(), 0i32, None::<char>);
    for ch in text.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`' | '[') => quote = Some(if ch == '[' { ']' } else { ch }),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(std::mem::take(&mut cur).trim().to_owned());
                continue;
            }
            _ => {}
        }
        cur.push(ch);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_owned());
    }
    out
}

/// The text between the first `(` and its matching `)`, and what follows it.
fn parens_body(text: &str) -> Option<(&str, &str)> {
    let start = text.find('(')?;
    let (mut depth, mut quote) = (0i32, None::<char>);
    for (i, ch) in text.char_indices().skip_while(|(i, _)| *i < start) {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(ch),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[start + 1..i], &text[i + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn unquote(name: &str) -> String {
    let n = name.trim();
    match n.chars().next() {
        Some('"') | Some('`') | Some('[') if n.len() >= 2 => n[1..n.len() - 1].replace("\"\"", "\""),
        _ => n.to_owned(),
    }
}

/// The first word of `text` (a quoted name or a bare word) and the rest.
fn first_word(text: &str) -> (String, &str) {
    let t = text.trim_start();
    let close = match t.chars().next() {
        Some('"') => t[1..].find('"').map(|i| i + 2),
        Some('`') => t[1..].find('`').map(|i| i + 2),
        Some('[') => t.find(']').map(|i| i + 1),
        _ => None,
    };
    let end = close.unwrap_or_else(|| t.find(|c: char| c.is_whitespace() || c == '(').unwrap_or(t.len()));
    (unquote(&t[..end]), &t[end..])
}

fn names_in(list: &str) -> Vec<String> {
    split_top(list).iter().map(|n| unquote(n)).collect()
}

/// Named table constraints of a `CREATE TABLE` statement: `(kind, name, body)`.
fn lite_constraints(sql: &str) -> Vec<(String, String, String)> {
    let Some((body, _)) = parens_body(sql) else { return vec![] };
    let mut out = vec![];
    for item in split_top(body) {
        let upper = item.to_ascii_uppercase();
        if !upper.starts_with("CONSTRAINT") {
            continue;
        }
        let (_, rest) = first_word(&item);
        let (name, rest) = first_word(rest);
        let rest = rest.trim();
        let kind = rest.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        out.push((kind, name, rest.to_owned()));
    }
    out
}

/// The byte offset of each top-level keyword `kw` (outside quotes and parentheses) in `text`.
fn top_keyword(text: &str, kw: &str) -> Vec<usize> {
    let upper = text.to_ascii_uppercase();
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let (mut out, mut depth, mut quote) = (vec![], 0i32, None::<char>);
    for (i, ch) in text.char_indices() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(ch),
            (None, '[') => quote = Some(']'),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            _ if depth == 0
                && upper[i..].starts_with(kw)
                && !word(text[..i].chars().next_back())
                && !word(text[i + kw.len()..].chars().next()) =>
            {
                out.push(i)
            }
            _ => {}
        }
    }
    out
}

/// A check written in a column definition or as an unnamed table constraint: its column
/// (none for a table check), its name if it has one, and its expression.
type LiteCheck = (Option<String>, Option<String>, String);

/// The clauses of a `CREATE TABLE` that are not named table constraints: unnamed table
/// checks, column checks, and inline `REFERENCES ... DEFERRABLE` of each column.
fn lite_inline(sql: &str) -> (Vec<LiteCheck>, BTreeMap<String, Deferrable>) {
    let Some((body, _)) = parens_body(sql) else { return (vec![], BTreeMap::new()) };
    let (mut checks, mut deferrable) = (vec![], BTreeMap::new());
    for item in split_top(body) {
        let upper = item.to_ascii_uppercase();
        let table_check = upper.starts_with("CHECK");
        if !table_check && ["CONSTRAINT", "PRIMARY", "UNIQUE", "FOREIGN"].iter().any(|k| upper.starts_with(k)) {
            continue;
        }
        let column = (!table_check).then(|| first_word(&item).0);
        for at in top_keyword(&item, "CHECK") {
            let Some((expr, _)) = parens_body(&item[at..]) else { continue };
            // `CONSTRAINT name CHECK (...)` on a column
            let before: Vec<&str> = item[..at].split_whitespace().collect();
            let name = match before.as_slice() {
                [.., c, n] if c.eq_ignore_ascii_case("CONSTRAINT") => Some(unquote(n)),
                _ => None,
            };
            checks.push((column.clone(), name, expr.trim().to_owned()));
        }
        if let (Some(c), Some(&at)) = (&column, top_keyword(&item, "REFERENCES").first()) {
            let tail = &upper[at..];
            if tail.contains("INITIALLY DEFERRED") {
                deferrable.insert(c.clone(), Deferrable::Deferred);
            } else if tail.contains("DEFERRABLE") && !tail.contains("NOT DEFERRABLE") {
                deferrable.insert(c.clone(), Deferrable::Immediate);
            }
        }
    }
    (checks, deferrable)
}

/// The columns of `CREATE TABLE` declared `PRIMARY KEY AUTOINCREMENT`.
fn lite_autoincrement(sql: &str) -> Vec<String> {
    let Some((body, _)) = parens_body(sql) else { return vec![] };
    split_top(body)
        .iter()
        .filter(|item| item.to_ascii_uppercase().contains("AUTOINCREMENT") && !item.to_ascii_uppercase().starts_with("CONSTRAINT"))
        .map(|item| first_word(item).0)
        .collect()
}

/// The expression of generated column `column`, from its `CREATE TABLE` text.
fn lite_generated(sql: &str, column: &str) -> Option<String> {
    let (body, _) = parens_body(sql)?;
    let item = split_top(body).into_iter().find(|i| !i.to_ascii_uppercase().starts_with("CONSTRAINT") && first_word(i).0 == column)?;
    let upper = item.to_ascii_uppercase();
    // `AS` is a word of its own; a comment or no space may sit around it: `INT/*c*/AS/*c*/(...)`.
    let at = upper.match_indices("AS").find_map(|(i, _)| {
        let before = upper[..i].chars().next_back().is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let mut after = upper[i + 2..].trim_start();
        while let Some(rest) = after.strip_prefix("/*") {
            after = rest.split_once("*/").map_or("", |(_, r)| r).trim_start();
        }
        (before && after.starts_with('(')).then(|| i + 2 + (upper[i + 2..].len() - after.len()))
    })?;
    let (expr, _) = parens_body(&item[at..])?;
    Some(expr.trim().to_owned())
}

/// The `SELECT` of a view, from its `CREATE VIEW` text: what follows the first `AS` outside quotes and parentheses.
fn lite_view_body(sql: &str) -> Option<String> {
    let at = *top_keyword(sql, "AS").first()?;
    Some(view_body(&sql[at + 2..])).filter(|b| !b.is_empty())
}

/// One identifier at the start of `s`: double-quoted (a doubled quote is one quote) or a bare word; and the rest.
fn lite_ident(s: &str) -> Option<(String, &str)> {
    let Some(body) = s.strip_prefix('"') else {
        let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len());
        return (end > 0).then(|| (s[..end].to_owned(), &s[end..]));
    };
    let (mut name, mut chars) = (String::new(), body.char_indices().peekable());
    while let Some((i, c)) = chars.next() {
        match (c, chars.peek()) {
            ('"', Some((_, '"'))) => { name.push('"'); chars.next(); }
            ('"', _) => return Some((name, &body[i + 1..])),
            _ => name.push(c),
        }
    }
    None
}

/// A trigger from its `sqlite_master` text, when the text is what MonOrm writes for it (`migrate::sqlite::trigger`):
/// the name has the form `<table>_<name>_trigger`, and the text is the same when it is written again from the parts.
fn lite_trigger(sql: &str, table: &str, stored: &str) -> Option<Trigger> {
    use monorm_core::migrate::model::object_name;
    let rest = sql.strip_prefix("CREATE TRIGGER ")?;
    let (_, rest) = lite_ident(rest)?;
    let rest = rest.strip_prefix(' ')?;
    let (timing, rest) = [("BEFORE ", TriggerTiming::Before), ("AFTER ", TriggerTiming::After), ("INSTEAD OF ", TriggerTiming::InsteadOf)]
        .into_iter().find_map(|(w, t)| rest.strip_prefix(w).map(|r| (t, r)))?;
    let (event, update_of, rest) = if let Some(mut r) = rest.strip_prefix("UPDATE OF ") {
        let mut columns = vec![];
        loop {
            let (c, after) = lite_ident(r)?;
            columns.push(c);
            match after.strip_prefix(", ") { Some(more) => r = more, None => break (TriggerEvent::Update, columns, after) }
        }
    } else {
        let (e, r) = [("INSERT", TriggerEvent::Insert), ("DELETE", TriggerEvent::Delete), ("UPDATE", TriggerEvent::Update)]
            .into_iter().find_map(|(w, e)| rest.strip_prefix(w).map(|r| (e, r)))?;
        (e, vec![], r)
    };
    let (on, rest) = lite_ident(rest.strip_prefix(" ON ")?)?;
    if on != table { return None; }
    let rest = rest.strip_prefix(" FOR EACH ROW")?;
    let (when, rest) = match rest.strip_prefix(" WHEN (") {
        Some(r) => { let end = r.find(") BEGIN\n")?; (Some(r[..end].to_owned()), &r[end + 1..]) }
        None => (None, rest),
    };
    let body = rest.strip_prefix(" BEGIN\n")?.strip_suffix(";\nEND")?.to_owned();
    let name = stored.strip_prefix(table).and_then(|name| name.strip_prefix('_')).and_then(|name| name.strip_suffix("_trigger")).map(str::to_owned)
        .or_else(|| monorm_core::migrate::pull::sqlite_rule_trigger_name(&body, event))?;
    if object_name(&[table, &name, "trigger"]) != stored { return None; }
    let function = object_name(&[table, &name]);
    let trigger = Trigger { name, timing, events: vec![event], update_of, for_each: ForEach::Row, when, function, body: Some(body), args: vec![], old_table: None, new_table: None, deferrable: None };
    (monorm_core::migrate::sqlite::trigger(table, &trigger, false) == sql).then_some(trigger)
}

fn lite_action(a: &str) -> Option<OnDelete> {
    match a.to_ascii_uppercase().as_str() {
        "CASCADE" => Some(OnDelete::Cascade),
        "SET NULL" => Some(OnDelete::SetNull),
        "SET DEFAULT" => Some(OnDelete::SetDefault),
        "RESTRICT" => Some(OnDelete::Restrict),
        _ => None,
    }
}

/// An index's keys and `WHERE` from its `CREATE INDEX` statement.
fn lite_index(sql: &str, columns: &[LiteIndexColumn]) -> (Vec<IndexKey>, Option<String>) {
    let on = sql.to_ascii_uppercase().find(" ON ").map(|i| i + 4).unwrap_or(0);
    let Some((list, rest)) = parens_body(&sql[on..]) else { return (vec![], None) };
    let keys = split_top(list)
        .into_iter()
        .zip(columns.iter().map(Some).chain(std::iter::repeat(None)))
        .map(|(item, col)| {
            let mut text = item.trim().to_owned();
            let upper = text.to_ascii_uppercase();
            if upper.ends_with(" DESC") || upper.ends_with(" ASC") {
                text.truncate(text.rfind(' ').unwrap());
            }
            let collation = text.to_ascii_uppercase().rfind(" COLLATE ").map(|i| {
                let c = unquote(&text[i + 9..]);
                text.truncate(i);
                c
            });
            let column = col.and_then(|c| c.name.clone());
            IndexKey {
                expr: if column.is_some() { None } else { Some(strip_parens(&text).to_owned()) },
                column,
                collation,
                opclass: None,
                desc: col.is_some_and(|c| c.desc == 1),
                nulls: None,
            }
        })
        .collect();
    let rest = rest.trim();
    let where_ = (rest.len() > 6 && rest[..6].eq_ignore_ascii_case("WHERE ")).then(|| rest[6..].trim().to_owned());
    (keys, where_)
}

async fn sqlite(conn: &dyn Executor, ignored: &HashSet<&str>) -> Result<Introspection> {
    let tables: Vec<LiteTable> = json(conn, LITE_TABLES).await?;
    let views: Vec<LiteTable> = json(conn, LITE_VIEWS).await?;
    let columns: Vec<LiteColumn> = json(conn, LITE_COLUMNS).await?;
    let all_columns = &columns;
    let fks: Vec<LiteForeignKey> = json(conn, LITE_FOREIGN_KEYS).await?;
    let indexes: Vec<LiteIndex> = json(conn, LITE_INDEXES).await?;
    #[derive(Deserialize)]
    struct Other {
        name: String,
        table: String,
        sql: Option<String>,
    }
    let others: Vec<Other> = json(conn, LITE_OTHERS).await?;

    let mut out = Introspection::default();
    out.schema.dialect = Dialect::Sqlite;
    out.schema.version = 2;
    let gaps = &mut out.gaps;
    for lt in tables {
        let sql = lt.sql.unwrap_or_default();
        let named = lite_constraints(&sql);
        let autoinc = lite_autoincrement(&sql);
        let mut t = Table { name: lt.name.clone(), ..Default::default() };
        let mut pk: Vec<(i64, String)> = vec![];
        for c in columns.iter().filter(|c| c.table == lt.name) {
            // `hidden` is 2 for a VIRTUAL and 3 for a STORED generated column; 1 is a virtual-table column.
            let generated = match c.hidden {
                0 => None,
                2 | 3 => match lite_generated(&sql, &c.name) {
                    Some(expr) => Some(GeneratedIr { sql: expr, stored: c.hidden == 3 }),
                    None => {
                        table_gap(gaps, ignored, &t.name, format!("column {}.{} is generated, but its expression was not found in the table text", t.name, c.name));
                        continue;
                    }
                },
                _ => {
                    table_gap(gaps, ignored, &t.name, format!("column {}.{} is a hidden column; it is left out", t.name, c.name));
                    continue;
                }
            };
            if c.pk > 0 {
                pk.push((c.pk, c.name.clone()));
            }
            t.columns.push(Column {
                name: c.name.clone(),
                ty: c.ty.clone(),
                nullable: c.notnull == 0 && c.pk == 0,
                default: c.default.as_deref().map(|d| strip_parens(d).to_owned()),
                identity: autoinc.contains(&c.name),
                comment: None,
                generated,
                nested: Default::default(),
                tag: Default::default(),
            });
        }
        pk.sort();
        if !pk.is_empty() {
            let name = named.iter().find(|(k, _, _)| k == "PRIMARY").map(|(_, n, _)| n.clone());
            t.primary_key = Some(PrimaryKey {
                name: name.unwrap_or_else(|| monorm_core::migrate::model::object_name(&[&t.name, "pkey"])),
                columns: pk.into_iter().map(|(_, c)| c).collect(),
            });
        }
        for (kind, name, body) in &named {
            if kind == "CHECK" {
                if let Some((expr, _)) = parens_body(body) {
                    t.checks.push(Check { name: name.clone(), expr: expr.trim().to_owned() });
                }
            }
        }
        let (inline_checks, inline_deferrable) = lite_inline(&sql);
        for (column, name, expr) in inline_checks {
            // Postgres' names for unnamed checks, with a number when one is taken
            let base = match &column {
                Some(c) => monorm_core::migrate::model::object_name(&[&t.name, c, "check"]),
                None => monorm_core::migrate::model::object_name(&[&t.name, "check"]),
            };
            let name = name.unwrap_or_else(|| {
                let mut n = base.clone();
                let mut i = 1;
                while t.checks.iter().any(|c| c.name == n) {
                    n = format!("{base}{i}");
                    i += 1;
                }
                n
            });
            t.checks.push(Check { name, expr });
        }
        let mut ids: Vec<i64> = fks.iter().filter(|f| f.table == lt.name).map(|f| f.id).collect();
        ids.dedup();
        for id in ids {
            let parts: Vec<&LiteForeignKey> = fks.iter().filter(|f| f.table == lt.name && f.id == id).collect();
            let columns: Vec<String> = parts.iter().map(|f| f.from.clone()).collect();
            let declared = named.iter().find(|(k, _, body)| {
                k == "FOREIGN" && parens_body(body).is_some_and(|(cols, _)| names_in(cols) == columns)
            });
            let body = declared.map(|(_, _, b)| b.to_ascii_uppercase()).unwrap_or_default();
            let inline = (declared.is_none() && columns.len() == 1).then(|| inline_deferrable.get(&columns[0]).copied()).flatten();
            // `REFERENCES parent` without columns means the parent's primary key
            let parent_pk = |i: usize| {
                let mut pk: Vec<(i64, &str)> =
                    all_columns.iter().filter(|c| c.table == parts[0].ref_table && c.pk > 0).map(|c| (c.pk, c.name.as_str())).collect();
                pk.sort();
                pk.get(i).map(|(_, n)| (*n).to_owned()).unwrap_or_default()
            };
            let mut parts_name = vec![t.name.as_str()];
            parts_name.extend(columns.iter().map(String::as_str));
            parts_name.push("fkey");
            t.foreign_keys.push(ForeignKey {
                name: declared.map(|(_, n, _)| n.clone()).unwrap_or_else(|| monorm_core::migrate::model::object_name(&parts_name)),
                ref_table: parts[0].ref_table.clone(),
                ref_columns: parts.iter().enumerate().map(|(i, f)| f.to.clone().unwrap_or_else(|| parent_pk(i))).collect(),
                columns,
                on_delete: lite_action(&parts[0].on_delete),
                on_update: lite_action(&parts[0].on_update),
                deferrable: if body.contains("INITIALLY DEFERRED") {
                    Some(Deferrable::Deferred)
                } else if body.contains("DEFERRABLE") {
                    Some(Deferrable::Immediate)
                } else {
                    inline
                },
            });
        }
        for ix in indexes.iter().filter(|i| i.table == lt.name) {
            match ix.origin.as_str() {
                "pk" => {}
                "u" => {
                    let columns: Vec<String> = ix.columns.iter().filter_map(|c| c.name.clone()).collect();
                    let declared = named.iter().find(|(k, _, body)| {
                        k == "UNIQUE" && parens_body(body).is_some_and(|(cols, _)| names_in(cols) == columns)
                    });
                    let mut parts = vec![t.name.as_str()];
                    parts.extend(columns.iter().map(String::as_str));
                    parts.push("key");
                    t.uniques.push(Unique {
                        name: declared.map(|(_, n, _)| n.clone()).unwrap_or_else(|| monorm_core::migrate::model::object_name(&parts)),
                        columns,
                        nulls_not_distinct: false,
                        deferrable: None,
                    });
                }
                _ => {
                    let (keys, where_) = lite_index(ix.sql.as_deref().unwrap_or(""), &ix.columns);
                    t.indexes.push(Index {
                        name: ix.name.clone(),
                        unique: ix.unique != 0,
                        method: None,
                        keys,
                        include: vec![],
                        where_,
                        with: vec![],
                        nulls_not_distinct: false,
                    });
                }
            }
        }
        out.schema.tables.push(t);
    }
    for o in others {
        match out.schema.tables.iter_mut().find(|t| t.name == o.table).zip(o.sql.as_deref().and_then(|sql| lite_trigger(sql, &o.table, &o.name))) {
            Some((t, trigger)) => t.triggers.push(trigger),
            None => table_gap(gaps, ignored, &o.table, format!("trigger {} on {}: it is not in the form MonOrm writes; it is left out", o.name, o.table)),
        }
    }
    for v in views {
        let Some(body) = v.sql.as_deref().and_then(lite_view_body) else {
            gaps.push(format!("view {}: its SELECT was not found in the view text; it is left out", v.name));
            continue;
        };
        let columns: Vec<Column> = columns.iter().filter(|c| c.table == v.name).map(|c| Column {
            name: c.name.clone(),
            ty: c.ty.clone(),
            nullable: true,
            default: None,
            identity: false,
            comment: None,
            generated: None,
            nested: Default::default(),
            tag: Default::default(),
        }).collect();
        out.schema.views.push(SqlView { name: v.name, body, columns, ..Default::default() });
    }
    if !out.schema.views.is_empty() {
        out.schema.version = monorm_core::migrate::model::VIEW_SNAPSHOT_VERSION;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// Drift
// ---------------------------------------------------------------------------------------

/// The shadow schema's name; the backend id makes it unique per session.
const SHADOW: &str = "monorm_shadow_";

/// `db` read back from a database: its DDL is run in a shadow (a Postgres schema
/// in a transaction that is rolled back, or a new in-memory SQLite database) and the
/// shadow is introspected. Extensions are left out: they are per database.
pub async fn materialize(conn: &dyn Executor, db: &DbSchema) -> Result<Introspection> {
    match conn.dialect() {
        Dialect::Postgres => {
            let path = conn.query_text("SHOW search_path".into()).await?;
            let path = path.into_iter().next().and_then(|r| r.into_iter().next().flatten()).unwrap_or_default();
            let tx = conn.begin().await?;
            let run = async {
                let pid = tx.query_text("SELECT pg_backend_pid()".into()).await?;
                let pid = pid.into_iter().next().and_then(|r| r.into_iter().next().flatten()).unwrap_or_default();
                // live text (comments, defaults) runs as DDL here: a backslash must not end a literal
                tx.batch(format!(
                    "SET LOCAL standard_conforming_strings = on; CREATE SCHEMA {SHADOW}{pid}; \
                     SET LOCAL search_path TO {SHADOW}{pid}, {path}; SET LOCAL check_function_bodies = off"
                ))
                .await?;
                for sql in monorm_core::migrate::create_statements(db) {
                    tx.batch(sql).await.map_err(|e| Error::Migration(format!("the snapshot's DDL fails in a shadow schema: {e}")))?;
                }
                introspect(&*tx).await
            }
            .await;
            let _ = crate::db::Transaction::rollback(&*tx).await;
            run
        }
        Dialect::Sqlite => {
            let shadow = crate::db::connect("sqlite://:memory:", 1).await?;
            let run = async {
                for sql in monorm_core::migrate::sqlite::create_all(db, false) {
                    shadow.batch(sql).await?;
                }
                introspect(&*shadow).await
            }
            .await;
            shadow.close().await;
            run
        }
    }
}

/// The steps that turn the live database `live` into `target`, ignoring extensions
/// that only one of them lists.
pub fn differences(live: &DbSchema, target: &DbSchema) -> Result<Vec<Step>> {
    differences_of(live, target, Kind::All)
}

/// Which differences a comparison reports: row-level security is the one kind that a schema file cannot hold back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    All,
    /// Everything but row-level security flags and policies.
    Schema,
    /// Only row-level security flags and policies.
    Security,
}

/// An `Err` is a change that a migration refuses too, such as an identity beside a foreign sequence.
pub fn differences_of(live: &DbSchema, target: &DbSchema, kind: Kind) -> Result<Vec<Step>> {
    let mut a = live.clone();
    let mut b = target.clone();
    a.extensions.clear();
    b.extensions.clear();
    let mut ops = diff::diff(&a, &b, &Default::default()).map_err(Error::Migration)?;
    ops.retain(|op| match kind { Kind::All => true, Kind::Schema => !op.is_security(), Kind::Security => op.is_security() });
    let mut steps: Vec<Step> = if live.dialect == Dialect::Sqlite && !ops.is_empty() {
        // SQLite rebuilds tables: one step with SQLite's SQL that names every change
        let sql = monorm_core::migrate::sqlite::steps(&a, &b, &Default::default()).unwrap_or_default();
        let warnings: Vec<String> = ops.iter().filter_map(|op| op.warning()).collect();
        vec![Step::new(
            ops.iter().map(monorm_core::migrate::pg::summary).collect::<Vec<_>>().join("; "),
            sql.into_iter().map(|s| s.sql).collect::<Vec<_>>().join("\n"),
            (!warnings.is_empty()).then(|| warnings.join("; ")),
            vec![],
        )]
    } else {
        ops.iter()
            .map(|op| Step::new(monorm_core::migrate::pg::summary(op), monorm_core::migrate::pg::render(op, false), op.warning(), vec![]))
            .collect()
    };
    for e in &target.extensions {
        if !live.extensions.iter().any(|x| x.name == e.name) {
            let op = Op::CreateExtension(e.clone());
            steps.insert(0, Step::new(monorm_core::migrate::pg::summary(&op), monorm_core::migrate::pg::render(&op, false), None, vec![]));
        }
    }
    Ok(steps)
}

/// `live` with each expression-bearing object (column type and default, check, index,
/// exclusion, trigger) replaced by `target`'s where `live_again` (live re-created and
/// read back) equals `target`.
fn adopt(live: &DbSchema, live_again: &DbSchema, target: &DbSchema) -> DbSchema {
    fn same<'a, T: PartialEq>(a: &'a [T], b: &'a [T], name: impl Fn(&T) -> &str, n: &str) -> Option<&'a T> {
        let x = a.iter().find(|x| name(x) == n)?;
        let y = b.iter().find(|y| name(y) == n)?;
        (x == y).then_some(y)
    }
    let mut out = live.clone();
    for t in &mut out.tables {
        let (Some(a), Some(b)) = (live_again.tables.iter().find(|x| x.name == t.name), target.tables.iter().find(|x| x.name == t.name)) else {
            continue;
        };
        for c in &mut t.columns {
            if let Some(y) = same(&a.columns, &b.columns, |c| c.name.as_str(), &c.name) {
                *c = y.clone();
            }
        }
        for c in &mut t.checks {
            if let Some(y) = same(&a.checks, &b.checks, |c| c.name.as_str(), &c.name) {
                *c = y.clone();
            }
        }
        for c in &mut t.indexes {
            if let Some(y) = same(&a.indexes, &b.indexes, |c| c.name.as_str(), &c.name) {
                *c = y.clone();
            }
        }
        for c in &mut t.exclusions {
            if let Some(y) = same(&a.exclusions, &b.exclusions, |c| c.name.as_str(), &c.name) {
                *c = y.clone();
            }
        }
        for c in &mut t.policies {
            if let Some(y) = same(&a.policies, &b.policies, |c| c.name.as_str(), &c.name) {
                *c = y.clone();
            }
        }
        for c in &mut t.triggers {
            if let Some(y) = same(&a.triggers, &b.triggers, |c| c.name.as_str(), &c.name) {
                *c = y.clone();
            }
        }
    }
    for v in &mut out.views {
        // the deparsed `SELECT` is the only text of a view that the diff compares
        let (Some(a), Some(b)) = (live_again.views.iter().find(|x| x.name == v.name), target.views.iter().find(|x| x.name == v.name)) else {
            continue;
        };
        if a.body == b.body {
            v.body = b.body.clone();
        }
    }
    out
}

/// What [`pull`] wrote and checked.
#[derive(Debug, Clone)]
pub struct Pull {
    /// The schema file.
    pub schema: String,
    /// What the schema leaves out.
    pub gaps: Vec<String>,
    /// The SQL body of each view, by the path the schema reads it from (`views/<db schema>/<Name>.sql`), relative to the schema file.
    pub views: std::collections::BTreeMap<std::path::PathBuf, String>,
    /// Steps a migration from the schema would still run on the database; empty when
    /// the schema reproduces it.
    pub steps: Vec<Step>,
    /// The `[database]` table that the schema needs: the schema file has no `datasource` block.
    pub database: monorm_core::settings::DatabaseConfig,
}

/// The live database as a schema file, checked by creating it again in a shadow.
/// A rule that an installed extension claims becomes an attribute of its model, not a gap; the check then compares the database
/// with the baseline form of the schema, which still holds the rule (see `monorm_core::migrate::baseline_snapshot`).
pub async fn pull(conn: &dyn Executor, installed: &monorm_core::dsl::Installed) -> Result<Pull> {
    pull_with(conn, installed, false).await
}

/// Pull table models with external ownership when requested by the CLI.
pub async fn pull_with(conn: &dyn Executor, installed: &monorm_core::dsl::Installed, unmanaged: bool) -> Result<Pull> {
    let mut live = introspect(conn).await?;
    // Migration-producing declarations cannot be recovered on externally owned tables.
    let installed = if unmanaged { &Default::default() } else { installed };
    for t in &mut live.schema.tables {
        t.managed = !unmanaged;
        if !t.rls.is_off() {
            let force = if t.rls.forced { " (forced)" } else { "" };
            live.gaps.push(format!("table {} has row-level security{force}; it is not reproduced", t.name));
            t.rls = Default::default();
        }
        for p in t.policies.drain(..) {
            live.gaps.push(format!("row-level security policy {} on {}: policies are not supported", p.name, t.name));
        }
    }
    use monorm_core::migrate::pull as pulling;
    let claims = pulling::installed_rule_claims(installed);
    let claimed = pulling::claim_rules(&live.schema, &live.rules, &claims);
    let objects = pulling::claim_objects(&live.schema, &pulling::installed_object_claims(installed));
    let rules: Vec<_> = claimed.iter().map(|(_, c)| c.clone()).collect();
    let mut rule_gaps = live.gaps.clone();
    for (i, _) in &claimed {
        let line = rule_gap(&live.rules[*i]);
        if let Some(at) = rule_gaps.iter().position(|g| *g == line) { rule_gaps.remove(at); }
    }
    // The pulled provider, roles and extensions replace those of the project's own table; its other keys stay.
    let compile = |pulled: &pulling::Pulled| {
        let mut with = installed.clone();
        let mut database = installed.database.clone().unwrap_or_default();
        database.dialect = pulled.database.dialect;
        database.bypass_roles = pulled.database.bypass_roles.clone();
        database.extensions = pulled.database.extensions.clone();
        with.database = Some(database);
        monorm_core::dsl::compile_installed_with_overrides(&pulled.schema, None, &with, &pulled.views).and_then(monorm_core::dsl::check)
    };
    // The attempts, from the most claims to none. A claim that makes the schema fail to compile is not a claim, and
    // an object claim that leaves a difference with the database is not one either: the objects stay as they were, and a gap line says why.
    let mut attempts = vec![];
    if !objects.is_empty() { attempts.push((true, true, true)); }
    if !rules.is_empty() { attempts.push((true, false, true)); }
    if !installed.extensions.is_empty() { attempts.push((false, false, true)); }
    attempts.push((false, false, false));
    let mut notes = vec![];
    for (n, &(use_rules, use_objects, use_declarations)) in attempts.iter().enumerate() {
        let last = n + 1 == attempts.len();
        let pulled = if use_declarations {
            let (gaps, rules) = if use_rules { (&rule_gaps, &rules[..]) } else { (&live.gaps, &[][..]) };
            pulling::pull_claims(&live.schema, gaps, rules, if use_objects { &objects } else { &[] }, installed)
        } else {
            pulling::pull(&live.schema, &live.gaps)
        };
        // what the next attempt drops, and what this attempt used
        let (dropped, with) = match (use_objects, rules.is_empty()) {
            (true, false) => ("object", "the rule and object claims"),
            (true, true) => ("object", "them"),
            (false, _) if use_rules => ("rule", "them"),
            (false, _) => ("write rule", "them"),
        };
        let compiled = match compile(&pulled) {
            Ok(c) => c,
            Err(e) if last => return Err(Error::Migration(format!("the pulled schema doesn't compile (a bug in pull): {e}"))),
            Err(e) => {
                notes.push(format!("{dropped} claims skipped, the schema with {with} does not compile: {e}"));
                continue;
            }
        };
        let snapshot = monorm_core::migrate::baseline_snapshot(&compiled.1).map_err(Error::Migration)?;
        // the check needs CREATE and enough locks; the schema file does not
        let checked = compare_with(conn, &snapshot, Kind::Schema).await;
        if let (true, Ok((steps, _))) = (use_objects && !last, &checked) {
            if !steps.is_empty() {
                notes.push(format!("object claims skipped, the schema with them differs from the database ({})", steps[0].summary));
                continue;
            }
        }
        let (mut gaps, schema, views, database) = (pulled.gaps, pulled.schema, pulled.views, pulled.database);
        gaps.append(&mut notes);
        let steps = match checked {
            Ok((steps, _)) => steps,
            Err(e) => {
                gaps.push(format!("the schema was not checked against the database: {e}"));
                vec![]
            }
        };
        return Ok(Pull { schema, gaps, views, steps, database });
    }
    unreachable!("the last attempt returns")
}

/// What [`drift`] found.
#[derive(Debug, Clone)]
pub struct Drift {
    /// The migration whose snapshot was compared, if any.
    pub migration: Option<String>,
    /// Steps that bring the database to the snapshot; empty when they match.
    pub steps: Vec<Step>,
    /// Live objects that drift can't compare.
    pub gaps: Vec<String>,
    /// Steps of a pending refresh: the stored applied state differs from the lowering of the applied migrations.
    pub refresh: Vec<Step>,
}

/// Compares the live database with the state that the migrations of `dir` replay to, lowered for the dialect of `conn`.
pub async fn drift(conn: &dyn Executor, lowering: &monorm_core::migrate::logical::Lowering, dir: &Path) -> Result<Drift> {
    let list = monorm_core::migrate::files::list(dir).map_err(Error::Migration)?;
    let state = monorm_core::migrate::files::latest_state(dir).map_err(Error::Migration)?;
    let schema = lowering.with_dialect(conn.dialect()).schema(&state).map_err(Error::Migration)?;
    let target = monorm_core::migrate::snapshot(&schema).map_err(Error::Migration)?;
    let refresh = crate::migrate::pending_refresh(conn, lowering, dir).await?.unwrap_or_default();
    compare(conn, &target).await.map(|(steps, gaps)| Drift { migration: list.last().map(|m| m.name.clone()), steps, gaps, refresh })
}

/// The live database against `target`: the steps between them and the live gaps.
pub async fn compare(conn: &dyn Executor, target: &DbSchema) -> Result<(Vec<Step>, Vec<String>)> {
    compare_with(conn, target, Kind::All).await
}

/// [`compare`], reporting only the differences of `kind`.
pub async fn compare_with(conn: &dyn Executor, target: &DbSchema, kind: Kind) -> Result<(Vec<Step>, Vec<String>)> {
    let c = comparable(conn, target).await?;
    Ok((differences_of(&c.live, &c.shadow, kind)?, c.gaps))
}

/// The live schema and the target, both read back from the database so that their expression text agrees.
struct Comparable {
    live: DbSchema,
    shadow: DbSchema,
    gaps: Vec<String>,
    disabled_triggers: Vec<(String, String)>,
}

async fn comparable(conn: &dyn Executor, target: &DbSchema) -> Result<Comparable> {
    let ignored: HashSet<_> = target.tables.iter().filter(|t| !t.managed).map(|t| t.name.as_str()).collect();
    let mut live = introspect_except(conn, &ignored).await?;
    for table in &mut live.schema.tables {
        table.managed = !ignored.contains(table.name.as_str());
    }
    live.schema.views.retain(|v| !ignored.contains(v.name.as_str()));
    let live_owned = live.schema.managed_schema();
    let mut target = target.managed_schema();
    target.dialect = conn.dialect();
    // A rule that a snapshot records is a live object that introspection leaves out.
    for t in &mut target.tables { t.rules.clear(); }
    let shadow = materialize_for_comparison(conn, &target, &ignored).await?;
    let shadow = DbSchema { extensions: target.extensions.clone(), ..shadow };
    // Postgres' deparsed text is not always stable when parsed again.
    let mut live_schema = match materialize_for_comparison(conn, &live_owned, &ignored).await {
        Ok(again) => adopt(&live_owned, &again, &shadow),
        Err(_) => live_owned,
    };
    monorm_core::migrate::reconcile_introspection(&shadow, &mut live_schema);
    Ok(Comparable { live: live_schema, shadow, gaps: live.gaps, disabled_triggers: live.disabled_triggers })
}

/// A shadow never needs the externally owned tables or their current shape. Compare the
/// managed constraints that point to them from the original catalog and snapshot records.
async fn materialize_for_comparison(conn: &dyn Executor, db: &DbSchema, ignored: &HashSet<&str>) -> Result<DbSchema> {
    if ignored.is_empty() { return Ok(materialize(conn, db).await?.schema); }
    let mut input = db.clone();
    let mut external = BTreeMap::new();
    for table in &mut input.tables {
        let (foreign, local): (Vec<_>, _) = std::mem::take(&mut table.foreign_keys).into_iter()
            .partition(|fk| ignored.contains(fk.ref_table.as_str()));
        table.foreign_keys = local;
        external.insert(table.name.clone(), foreign);
    }
    let mut shadow = materialize(conn, &input).await?.schema;
    for table in &mut shadow.tables {
        table.foreign_keys.extend(external.remove(&table.name).unwrap_or_default());
    }
    Ok(shadow)
}

/// What the database holds for one trigger of the schema, or a trigger that the schema does not name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerState {
    /// The definition equals the schema and the trigger fires.
    Installed,
    /// The definition equals the schema and the trigger is switched off.
    Disabled,
    /// A trigger of this name exists with another definition.
    Outdated,
    /// The schema names it and the database has none.
    Missing,
    /// The database has it and the schema does not name it.
    Unknown,
}

impl TriggerState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Disabled => "disabled",
            Self::Outdated => "outdated",
            Self::Missing => "missing",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerAudit {
    pub table: String,
    pub name: String,
    pub state: TriggerState,
}

/// The body of the trigger function is not part of `Trigger`: a changed body alone makes the trigger outdated.
fn function_differs(c: &Comparable, name: &str) -> bool {
    let find = |d: &DbSchema| d.functions.iter().find(|f| f.name == name).map(|f| (f.body.clone(), f.args.clone(), f.language.clone()));
    find(&c.live) != find(&c.shadow)
}

/// The state of each trigger of `target` and of each live trigger that `target` does not name, ordered by table and name.
/// PostgreSQL only: SQLite keeps no disabled state, so it returns no entry.
pub async fn audit_triggers(conn: &dyn Executor, target: &DbSchema) -> Result<Vec<TriggerAudit>> {
    if conn.dialect() != Dialect::Postgres { return Ok(vec![]); }
    let c = comparable(conn, target).await?;
    let mut out: Vec<TriggerAudit> = vec![];
    for t in &c.shadow.tables {
        let live = c.live.tables.iter().find(|x| x.name == t.name);
        for tr in &t.triggers {
            let state = match live.and_then(|l| l.triggers.iter().find(|x| x.name == tr.name)) {
                None => TriggerState::Missing,
                Some(found) if found != tr || function_differs(&c, &tr.function) => TriggerState::Outdated,
                Some(_) if c.disabled_triggers.iter().any(|(table, name)| *table == t.name && *name == tr.name) => TriggerState::Disabled,
                Some(_) => TriggerState::Installed,
            };
            out.push(TriggerAudit { table: t.name.clone(), name: tr.name.clone(), state });
        }
    }
    for l in &c.live.tables {
        let known = c.shadow.tables.iter().find(|x| x.name == l.name);
        for tr in &l.triggers {
            if !known.is_some_and(|k| k.triggers.iter().any(|x| x.name == tr.name)) {
                out.push(TriggerAudit { table: l.name.clone(), name: tr.name.clone(), state: TriggerState::Unknown });
            }
        }
    }
    out.sort_by(|a, b| (&a.table, &a.name).cmp(&(&b.table, &b.name)));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_difference_that_a_migration_refuses_is_an_error_not_a_panic() {
        let schema = |identity: bool, default: Option<&str>| DbSchema {
            tables: vec![Table {
                name: "t".into(),
                columns: vec![Column { name: "id".into(), ty: "bigint".into(), identity, default: default.map(String::from), nullable: false, generated: None, comment: None, nested: Default::default(), tag: Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let live = schema(false, Some("nextval('other_seq'::regclass)"));
        let target = schema(true, None);
        let Err(Error::Migration(e)) = differences(&live, &target) else { panic!("the refusal is an error") };
        assert!(e.contains("t.id: the column takes its values from a sequence it does not own"), "{e}");
        assert!(differences(&live, &live).unwrap().is_empty());
    }

    #[test]
    fn parentheses() {
        assert_eq!(strip_parens("((a >= 0))"), "(a >= 0)");
        assert_eq!(strip_parens("(a) AND (b)"), "(a) AND (b)");
        assert_eq!(strip_parens("('(')"), "'('");
        assert_eq!(split_top("a, f(b, c), 'x,y'"), vec!["a", "f(b, c)", "'x,y'"]);
    }

    #[test]
    fn trigger_parts() {
        let def = "CREATE TRIGGER t BEFORE UPDATE ON posts FOR EACH ROW WHEN ((old.title IS DISTINCT FROM new.title)) EXECUTE FUNCTION f('a', 'b')";
        assert_eq!(trigger_when(def).as_deref(), Some("(old.title IS DISTINCT FROM new.title)"));
        assert_eq!(trigger_args("610062636400"), vec!["a", "bcd"]);
        assert!(trigger_args("").is_empty());
    }

    #[test]
    fn sqlite_ddl() {
        let sql = "CREATE TABLE \"t\" (\n    \"id\" INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,\n    CONSTRAINT \"t_a_key\" UNIQUE (\"a\"),\n    CONSTRAINT \"t_c\" CHECK (a IN (1, 2))\n)";
        let named = lite_constraints(sql);
        assert_eq!(named[0].0, "UNIQUE");
        assert_eq!(named[1].1, "t_c");
        assert_eq!(lite_autoincrement(sql), vec!["id"]);
        let (keys, w) = lite_index("CREATE INDEX \"i\" ON \"t\" ((lower(a)) DESC, \"b\" COLLATE \"NOCASE\") WHERE b > 0", &[]);
        assert_eq!(keys[0].expr.as_deref(), Some("lower(a)"));
        assert_eq!(keys[1].collation.as_deref(), Some("NOCASE"));
        assert_eq!(w.as_deref(), Some("b > 0"));
    }

    #[test]
    fn sqlite_trigger_text() {
        use monorm_core::migrate::model::object_name;
        let make = |name: &str, update_of: &[&str], when: Option<&str>| Trigger {
            name: name.into(), timing: TriggerTiming::After, events: vec![TriggerEvent::Update], update_of: update_of.iter().map(|s| (*s).into()).collect(),
            for_each: ForEach::Row, when: when.map(Into::into), function: object_name(&["t", name]), body: Some("UPDATE \"t\" SET \"a\" = 1".into()), args: vec![], old_table: None, new_table: None, deferrable: None,
        };
        for tr in [make("touch", &[], None), make("touch", &["a", "we\"ird"], Some("old.a <> new.a"))] {
            let sql = monorm_core::migrate::sqlite::trigger("t", &tr, false);
            let stored = object_name(&["t", "touch", "trigger"]);
            assert_eq!(lite_trigger(&sql, "t", &stored), Some(tr));
        }
        let tr = make("touch", &[], None);
        let sql = monorm_core::migrate::sqlite::trigger("t", &tr, false);
        // a trigger that another tool wrote, a name that is not `<table>_<name>_trigger`, and a table that differs, are left out
        assert_eq!(lite_trigger("CREATE TRIGGER x AFTER INSERT ON t BEGIN SELECT 1; END", "t", "x"), None);
        assert_eq!(lite_trigger(&sql, "t", "audit"), None);
        assert_eq!(lite_trigger(&sql, "u", &object_name(&["u", "touch", "trigger"])), None);
        assert_eq!(lite_trigger(&sql.replace("FOR EACH ROW", "FOR EACH ROW  "), "t", &object_name(&["t", "touch", "trigger"])), None);
    }

    #[test]
    fn sqlite_generated_expression_with_odd_spacing() {
        for body in ["INT AS (a * 2) STORED", "INT AS(a * 2) STORED", "INT/*c*/AS(a * 2) STORED", "INT AS/*c*/ (a * 2) VIRTUAL", "INT\nAS\n(a * 2)"] {
            let sql = format!("CREATE TABLE t (a INT, b {body})");
            assert_eq!(lite_generated(&sql, "b").as_deref(), Some("a * 2"), "{body}");
        }
        // Words that only contain `as` are not the keyword.
        assert_eq!(lite_generated("CREATE TABLE t (a INT, alias INT DEFAULT (1))", "alias"), None);
        assert_eq!(lite_generated("CREATE TABLE t (a INT, b INT)", "b"), None);
    }
}

// ---------------------------------------------------------------------------------------
// Unmanaged check
// ---------------------------------------------------------------------------------------

/// One way in which an unmanaged table of the schema does not match the live table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmanagedDifference {
    pub table: String,
    /// `None` for a difference of the whole table.
    pub column: Option<String>,
    pub what: UnmanagedKind,
    /// What the schema says.
    pub schema: String,
    /// What the database has.
    pub database: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmanagedKind {
    MissingTable,
    MissingColumn,
    Type,
    Nullability,
    ForeignKey,
}

impl UnmanagedKind {
    pub fn label(self) -> &'static str {
        match self {
            UnmanagedKind::MissingTable => "table",
            UnmanagedKind::MissingColumn => "column",
            UnmanagedKind::Type => "type",
            UnmanagedKind::Nullability => "nullability",
            UnmanagedKind::ForeignKey => "foreign key",
        }
    }
}

/// Compares the unmanaged tables of `target` with the live tables: the columns, their types and nullability, and the foreign keys.
/// A live column that the schema does not name is not a difference. Names of constraints, `ON DELETE` actions, defaults, indexes, policies and triggers are not compared.
pub async fn unmanaged_differences(conn: &dyn Executor, target: &DbSchema) -> Result<Vec<UnmanagedDifference>> {
    let tables: Vec<&Table> = target.tables.iter().filter(|t| !t.managed).collect();
    if tables.is_empty() {
        return Ok(vec![]);
    }
    if target.dialect != conn.dialect() {
        return Err(Error::Migration(format!("the schema is for {:?} and the database is {:?}", target.dialect, conn.dialect())));
    }
    let live = introspect(conn).await?.schema;
    // The declared types, read back from the database, so that `varchar(20)` and `character varying(20)` agree.
    let shape = DbSchema {
        dialect: target.dialect,
        version: target.version,
        enums: target.enums.clone(),
        tables: tables
            .iter()
            .map(|t| Table {
                name: t.name.clone(),
                columns: t.columns.iter().map(|c| Column { name: c.name.clone(), ty: c.ty.clone(), nullable: c.nullable, default: None, identity: false, generated: None, comment: None, nested: Default::default(), tag: Default::default() }).collect(),
                ..Table::default()
            })
            .collect(),
        ..DbSchema::default()
    };
    let shadow = materialize(conn, &shape).await?.schema;
    let mut found = vec![];
    for table in tables {
        let name = &table.name;
        let Some(live_table) = live.tables.iter().find(|t| &t.name == name) else {
            found.push(UnmanagedDifference { table: name.clone(), column: None, what: UnmanagedKind::MissingTable, schema: name.clone(), database: "no such table".into() });
            continue;
        };
        let read_back = shadow.tables.iter().find(|t| &t.name == name);
        let in_key = |column: &str| live_table.primary_key.as_ref().is_some_and(|k| k.columns.iter().any(|c| c == column));
        for column in &table.columns {
            let Some(live_column) = live_table.columns.iter().find(|c| c.name == column.name) else {
                found.push(UnmanagedDifference { table: name.clone(), column: Some(column.name.clone()), what: UnmanagedKind::MissingColumn, schema: column.ty.clone(), database: "no such column".into() });
                continue;
            };
            let expected = read_back.and_then(|t| t.columns.iter().find(|c| c.name == column.name)).map_or(column.ty.as_str(), |c| c.ty.as_str());
            if !same_type(target.dialect, expected, &live_column.ty) {
                found.push(UnmanagedDifference { table: name.clone(), column: Some(column.name.clone()), what: UnmanagedKind::Type, schema: expected.into(), database: live_column.ty.clone() });
            }
            // SQLite reads an `INTEGER PRIMARY KEY` as nullable: the key makes it not null.
            let live_nullable = live_column.nullable && !in_key(&column.name);
            if live_nullable != column.nullable {
                let word = |nullable: bool| if nullable { "NULL" } else { "NOT NULL" };
                found.push(UnmanagedDifference { table: name.clone(), column: Some(column.name.clone()), what: UnmanagedKind::Nullability, schema: word(column.nullable).into(), database: word(live_nullable).into() });
            }
        }
        for fk in &table.foreign_keys {
            let present = live_table.foreign_keys.iter().any(|l| l.columns == fk.columns && l.ref_table == fk.ref_table && l.ref_columns == fk.ref_columns);
            if !present {
                found.push(UnmanagedDifference {
                    table: name.clone(),
                    column: fk.columns.first().cloned().filter(|_| fk.columns.len() == 1),
                    what: UnmanagedKind::ForeignKey,
                    schema: format!("({}) -> {}({})", fk.columns.join(", "), fk.ref_table, fk.ref_columns.join(", ")),
                    database: "no such foreign key".into(),
                });
            }
        }
    }
    Ok(found)
}

/// Equal type text, or on SQLite the same type affinity: SQLite keeps the declared text of a type but stores by affinity.
fn same_type(dialect: Dialect, a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    a == b || (dialect == Dialect::Sqlite && affinity(&a) == affinity(&b))
}

/// The rules of <https://www.sqlite.org/datatype3.html#determination_of_column_affinity>.
fn affinity(declared: &str) -> &'static str {
    if declared.contains("int") {
        "integer"
    } else if declared.contains("char") || declared.contains("clob") || declared.contains("text") {
        "text"
    } else if declared.is_empty() || declared.contains("blob") {
        "blob"
    } else if declared.contains("real") || declared.contains("floa") || declared.contains("doub") {
        "real"
    } else {
        "numeric"
    }
}
