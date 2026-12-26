//! `monorm pull`: a [`DbSchema`] read from a live database, written as a schema file.
//!
//! This is the reverse of [`super::model::build_with`]. Types, defaults and expressions are
//! the database's own text; the SQL-to-schema type map lives only here. What the schema
//! language cannot say is left out and reported as a gap, and listed at the end of the
//! file, so a reader sees what the pulled schema does not reproduce.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use super::model::{expression_tag, object_name, Column, DbSchema, ForeignKey, Function, Index, IndexKey, Table, Unique};
use super::pull_checks::{self, Value};
use crate::dialect::Dialect;
use crate::ir::{Deferrable, ForEach, Nulls, OnDelete, TriggerEvent, TriggerTiming};

use crate::write_rules::DeclarationMarker;
use monorm::writes::{WriteAction, WriteLayer};

/// A pulled schema file and what it leaves out.
#[derive(Debug, Clone, Default)]
pub struct Pulled {
    pub schema: String,
    pub gaps: Vec<String>,
    /// The SQL body of each view, by the path the compiler reads it from (`views/<db schema>/<Name>.sql`), relative to the schema file.
    pub views: BTreeMap<PathBuf, String>,
    /// What the old schema `datasource` block held: the `[database]` table that the pulled schema needs (`DatabaseConfig::to_toml`).
    pub database: crate::settings::DatabaseConfig,
}

/// A database rule as introspection reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRule {
    pub name: String,
    pub table: String,
    /// `pg_get_ruledef`.
    pub def: String,
    /// `false` for a rule that `ALTER TABLE … DISABLE RULE` turned off: it does nothing, so no claim takes it over.
    pub enabled: bool,
}

/// A rule that an installed extension claims (see [`crate::behavior::RuleClaim`]): `pull` writes an attribute on the model of
/// the table instead of a `// gap:` line, and the column of the rule is the field that the attribute adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedRule {
    pub attribute: String,
    pub rule_argument: String,
    pub table: String,
    pub column: String,
    pub rule: String,
}

/// An identifier of the rule text at the start of `text`, unquoted, and the rest of the text.
fn take_identifier(text: &str) -> Option<(String, &str)> {
    if let Some(rest) = text.strip_prefix('"') {
        let mut name = String::new();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            if c != '"' {
                name.push(c);
            } else if rest[i + 1..].starts_with('"') {
                name.push('"');
                chars.next();
            } else {
                return (!name.is_empty()).then(|| (name, &rest[i + 1..]));
            }
        }
        return None;
    }
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(text.len());
    (end > 0).then(|| (text[..end].to_owned(), &text[end..]))
}

/// The identifiers that fill the placeholders of `pattern` when it matches the whole `text`; both with single spaces.
fn match_pattern(pattern: &str, text: &str) -> Option<BTreeMap<String, String>> {
    let mut bound = BTreeMap::new();
    let (mut pattern, mut text) = (pattern, text);
    while !pattern.is_empty() {
        if let Some(rest) = pattern.strip_prefix('{') {
            let (name, after) = rest.split_once('}')?;
            let (value, remaining) = take_identifier(text)?;
            if bound.entry(name.to_owned()).or_insert_with(|| value.clone()) != &value {
                return None;
            }
            (pattern, text) = (after, remaining);
        } else {
            let c = pattern.chars().next()?;
            text = text.strip_prefix(c)?;
            pattern = &pattern[c.len_utf8()..];
        }
    }
    text.is_empty().then_some(bound)
}

/// The field name that an extension attribute gets for `column`: the column without leading underscores, if that is snake_case.
fn claimed_field_name(column: &str) -> Option<String> {
    let name = column.trim_start_matches('_');
    (name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
        .then(|| name.to_owned())
}

/// The rule claims of the manifests of `installed`; a manifest that does not read claims nothing.
pub fn installed_rule_claims(installed: &crate::dsl::Installed) -> Vec<crate::behavior::RuleClaim> {
    installed.extensions.iter()
        .filter_map(|(id, path)| crate::loader::read_manifest(id, path).ok())
        .flat_map(|d| d.manifest.rule_claims)
        .collect()
}

/// The rules of `rules` that a claim of `claims` matches, with their index in `rules`: one rule per table, and only a rule
/// whose `{rule}` and `{table}` are the rule and table themselves, `{key}` the single primary key column, and `{column}`
/// a nullable `timestamptz` column that has no default, comment or unique constraint. A rule that fails any test is not claimed.
pub fn claim_rules(db: &DbSchema, rules: &[LiveRule], claims: &[crate::behavior::RuleClaim]) -> Vec<(usize, ClaimedRule)> {
    let mut found: Vec<(usize, ClaimedRule)> = vec![];
    for (i, rule) in rules.iter().enumerate().filter(|(_, r)| r.enabled) {
        let text = super::model::normalize_ws(&rule.def);
        let Some(table) = db.tables.iter().find(|t| t.name == rule.table) else { continue };
        if found.iter().any(|(_, c)| c.table == rule.table) {
            continue;
        }
        for claim in claims {
            for pattern in &claim.patterns {
                let Some(bound) = match_pattern(&super::model::normalize_ws(pattern), &text) else { continue };
                let get = |name: &str| bound.get(name).map(String::as_str);
                let key_ok = match (get("key"), &table.primary_key) {
                    (Some(k), Some(pk)) => pk.columns == [k],
                    (None, _) => true,
                    _ => false,
                };
                let column = get("column").and_then(|c| table.column(c));
                let column_ok = column.is_some_and(|c| {
                    c.nullable && c.default.is_none() && !c.identity && c.generated.is_none() && c.comment.is_none()
                        && c.ty == "timestamp with time zone"
                        && table.uniques.iter().all(|u| !u.columns.contains(&c.name))
                        && table.primary_key.as_ref().is_none_or(|pk| !pk.columns.contains(&c.name))
                });
                if get("rule") == Some(&rule.name) && get("table") == Some(&rule.table) && key_ok && column_ok && column.and_then(|c| claimed_field_name(&c.name)).is_some() {
                    found.push((i, ClaimedRule {
                        attribute: claim.attribute.clone(),
                        rule_argument: claim.rule_argument.clone(),
                        table: rule.table.clone(),
                        column: get("column").unwrap_or_default().to_owned(),
                        rule: rule.name.clone(),
                    }));
                    break;
                }
            }
            if found.last().is_some_and(|(j, _)| *j == i) {
                break;
            }
        }
    }
    found
}

/// The database objects that one claim of an extension matched (see [`crate::behavior::ObjectClaim`]): `pull` writes the attribute
/// on the model of `table` and leaves the objects out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedObjects {
    pub attribute: String,
    pub arguments: Vec<String>,
    pub table: String,
    /// The text that each placeholder of the claim matched.
    pub bound: BTreeMap<String, String>,
    pub triggers: Vec<String>,
    pub indexes: Vec<String>,
    pub columns: Vec<String>,
    pub checks: Vec<String>,
    /// Other tables.
    pub tables: Vec<String>,
}

/// The object claims of the manifests of `installed`, in manifest order.
pub fn installed_object_claims(installed: &crate::dsl::Installed) -> Vec<crate::behavior::ObjectClaim> {
    installed.extensions.iter()
        .filter_map(|(id, path)| crate::loader::read_manifest(id, path).ok())
        .flat_map(|d| d.manifest.object_claims)
        .collect()
}

/// Whether `pattern` matches the whole `text`, binding each new placeholder to one or more identifier characters.
fn match_name(pattern: &str, text: &str, bound: &mut BTreeMap<String, String>) -> bool {
    fn go(pattern: &str, text: &str, bound: &mut BTreeMap<String, String>) -> bool {
        let Some(c) = pattern.chars().next() else { return text.is_empty() };
        if c != '{' {
            return text.strip_prefix(c).is_some_and(|rest| go(&pattern[c.len_utf8()..], rest, bound));
        }
        let Some((name, after)) = pattern[1..].split_once('}') else { return false };
        if let Some(value) = bound.get(name) {
            return text.strip_prefix(value.as_str()).is_some_and(|rest| go(after, rest, bound));
        }
        let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(text.len());
        for len in 1..=end {
            bound.insert(name.to_owned(), text[..len].to_owned());
            if go(after, &text[len..], bound) { return true; }
        }
        bound.remove(name);
        false
    }
    let mut local = bound.clone();
    let ok = go(pattern, text, &mut local);
    if ok { *bound = local; }
    ok
}

/// The first of `names` that `pattern` matches, not in `taken`.
fn take_name(pattern: &str, names: impl Iterator<Item = String>, taken: &[String], bound: &mut BTreeMap<String, String>) -> Option<String> {
    names.filter(|n| !taken.contains(n)).find(|n| match_name(pattern, n, bound))
}

/// The objects that the claims of `claims` match. A claim matches a table when its triggers, indexes and columns all exist on the
/// table and its tables exist; an object is in one match only. A claim can match a table more than once (two trackers of one table).
pub fn claim_objects(db: &DbSchema, claims: &[crate::behavior::ObjectClaim]) -> Vec<ClaimedObjects> {
    let mut found: Vec<ClaimedObjects> = vec![];
    for claim in claims.iter().filter(|c| !c.triggers.is_empty() || !c.indexes.is_empty() || !c.columns.is_empty()) {
        for table in db.tables.iter().filter(|t| t.partition_of.is_none() && t.partition_by.is_none()) {
            while let Some(hit) = claim_table(db, table, claim, &found) {
                found.push(hit);
            }
        }
    }
    found
}

fn claim_table(db: &DbSchema, table: &Table, claim: &crate::behavior::ObjectClaim, found: &[ClaimedObjects]) -> Option<ClaimedObjects> {
    let used = |pick: fn(&ClaimedObjects) -> &Vec<String>| -> Vec<String> { found.iter().filter(|o| o.table == table.name).flat_map(|o| pick(o).clone()).collect() };
    let mut bound = BTreeMap::from([("table".to_owned(), table.name.clone())]);
    let mut take = |patterns: &[String], names: Vec<String>, taken: Vec<String>, required: bool| -> Option<Vec<String>> {
        let mut out: Vec<String> = vec![];
        for pattern in patterns {
            let mut all = taken.clone();
            all.extend(out.clone());
            match take_name(pattern, names.iter().cloned(), &all, &mut bound) {
                Some(name) => out.push(name),
                None if required => return None,
                None => {}
            }
        }
        Some(out)
    };
    let triggers = take(&claim.triggers, table.triggers.iter().map(|t| t.name.clone()).collect(), used(|o| &o.triggers), true)?;
    let indexes = take(&claim.indexes, table.indexes.iter().map(|i| i.name.clone()).collect(), used(|o| &o.indexes), true)?;
    let columns = take(&claim.columns, table.columns.iter().map(|c| c.name.clone()).collect(), used(|o| &o.columns), true)?;
    let checks = take(&claim.checks, table.checks.iter().map(|c| c.name.clone()).collect(), used(|o| &o.checks), false)?;
    let taken_tables: Vec<String> = found.iter().flat_map(|o| o.tables.iter().cloned()).chain(found.iter().map(|o| o.table.clone())).collect();
    let others: Vec<String> = db.tables.iter().map(|t| t.name.clone()).filter(|n| *n != table.name).collect();
    let tables = take(&claim.tables, others, taken_tables, true)?;
    Some(ClaimedObjects { attribute: claim.attribute.clone(), arguments: claim.arguments.clone(), table: table.name.clone(), bound, triggers, indexes, columns, checks, tables })
}

/// `db` without the objects of `objects`: the tables, the triggers with the function that only they call, the indexes, the columns
/// with the foreign keys and unique constraints that use only claimed columns, and the checks.
fn strip_objects(db: &DbSchema, objects: &[ClaimedObjects]) -> DbSchema {
    let mut out = db.clone();
    let mut functions: Vec<String> = vec![];
    for o in objects {
        out.tables.retain(|t| {
            if !o.tables.contains(&t.name) { return true; }
            functions.extend(t.triggers.iter().map(|trigger| trigger.function.clone()));
            false
        });
        let Some(t) = out.tables.iter_mut().find(|t| t.name == o.table) else { continue };
        functions.extend(t.triggers.iter().filter(|x| o.triggers.contains(&x.name)).map(|x| x.function.clone()));
        t.triggers.retain(|x| !o.triggers.contains(&x.name));
        t.indexes.retain(|x| !o.indexes.contains(&x.name));
        t.checks.retain(|x| !o.checks.contains(&x.name));
        t.foreign_keys.retain(|f| f.columns.is_empty() || !f.columns.iter().all(|c| o.columns.contains(c)));
        t.uniques.retain(|u| u.columns.is_empty() || !u.columns.iter().all(|c| o.columns.contains(c)));
        t.columns.retain(|c| !o.columns.contains(&c.name));
    }
    let called: BTreeSet<&str> = out.tables.iter().flat_map(|t| t.triggers.iter().map(|x| x.function.as_str())).collect();
    out.functions.retain(|f| !functions.contains(&f.name) || called.contains(f.name.as_str()));
    out
}

/// The text of one argument template of a claim: `{x}` is the text that the placeholder matched, `{x:field}` the field of that column,
/// `{x:pascal}` a type name, `{x:claimed}` the field that the attribute adds for that column and `{x:map}` the `map:` argument of it.
fn expand_argument(template: &str, bound: &BTreeMap<String, String>, field: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let Some((inner, after)) = rest[start + 1..].split_once('}') else { out.push_str(&rest[start..]); return out };
        let (name, transform) = inner.split_once(':').unwrap_or((inner, ""));
        let value = bound.get(name).cloned().unwrap_or_default();
        let claimed = claimed_field_name(&value).unwrap_or_else(|| value.clone());
        out.push_str(&match transform {
            "field" => field(&value),
            "pascal" => pascal(&value),
            "claimed" => claimed,
            "map" if claimed == value => String::new(),
            "map" => format!("map: {}", quoted(&value)),
            _ => value,
        });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Type names the schema language reserves.
const RESERVED: [&str; 14] = [
    "BigInt", "Int", "Float", "Boolean", "String", "DateTime", "Json", "Decimal", "Unsupported", "Bytes",
    "Duration", "model", "enum", "function",
];

/// Extension types the built-in catalog knows (`Unsupported("...")`).
const EXTENSION_TYPES: [&str; 7] = ["vector", "halfvec", "sparsevec", "geometry", "geography", "hstore", "ltree"];

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(ch) if ch == '_' || ch.is_ascii_alphabetic()) && c.all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
}

/// `s` as a schema string literal.
fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Python keywords: a field or member with such a name would not compile in models.py.
const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or",
    "pass", "raise", "return", "try", "while", "with", "yield",
];

/// A name usable in the schema and the generated models: `s` when it is an identifier
/// and not a keyword, else `s` cleaned up.
fn identifier(s: &str) -> String {
    let mut out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    if !out.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic()) {
        out.insert(0, '_');
    }
    if KEYWORDS.contains(&out.as_str()) {
        out.push('_');
    }
    out
}

fn pascal(s: &str) -> String {
    let mut out = String::new();
    for part in s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()) {
        let mut c = part.chars();
        if let Some(first) = c.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(c.as_str());
        }
    }
    if !out.starts_with(|c: char| c.is_ascii_alphabetic()) {
        out.insert(0, 'T');
    }
    out
}

fn unique_name(base: String, used: &mut BTreeSet<String>) -> String {
    let mut name = base.clone();
    let mut i = 2;
    while used.contains(&name) || RESERVED.contains(&name.as_str()) {
        name = format!("{base}{i}");
        i += 1;
    }
    used.insert(name.clone());
    name
}

/// Whether an `interval` field list holds `year` or `month`, which have no fixed length in microseconds.
fn has_month_field(ty: &str) -> bool {
    ty.split(|c: char| !c.is_ascii_alphabetic()).any(|w| w.eq_ignore_ascii_case("year") || w.eq_ignore_ascii_case("month"))
}

/// The note for a PostgreSQL `interval` column whose precision or field list the `Duration` type drops.
fn interval_note(ty: &str, dialect: Dialect, owner: &str, column: &str) -> Option<String> {
    let base = ty.trim();
    if dialect != Dialect::Postgres || base.ends_with("[]") || !super::diff::is_interval(base) || base == "interval" {
        return None;
    }
    if has_month_field(base) {
        return Some(format!("column {owner}.{column} has type {base}; a month or year is not a fixed number of microseconds, so the Duration type does not map it"));
    }
    Some(format!("column {owner}.{column} has type {base}; the Duration type keeps whole microseconds and drops the precision and the field list"))
}

/// The schema type of a column: `(type, @db attribute, array)`, or `None` when the
/// schema language has no type for it.
fn field_type(ty: &str, dialect: Dialect, enums: &HashMap<String, String>) -> Option<(String, Option<String>, bool)> {
    let (base, array) = match ty.strip_suffix("[]") {
        Some(b) => (b.trim(), true),
        None => (ty.trim(), false),
    };
    if dialect == Dialect::Sqlite {
        // the storage class, with the declared names other tools use for booleans and dates
        let upper = base.to_ascii_uppercase();
        let t = if upper.contains("INT") {
            "BigInt"
        } else if upper.starts_with("BOOL") {
            "Boolean"
        } else if upper.starts_with("DATE") || upper.starts_with("TIME") {
            "DateTime"
        } else if upper.contains("BLOB") {
            "Bytes"
        } else if upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") || upper.starts_with("DEC") || upper.starts_with("NUMERIC") {
            "Float"
        } else {
            "String"
        };
        return Some((t.into(), None, false));
    }
    let unquoted = base.trim_matches('"');
    if let Some(e) = enums.get(unquoted) {
        return Some((e.clone(), None, array));
    }
    let (name, args) = match base.split_once('(') {
        Some((n, rest)) => {
            let (args, tail) = rest.split_once(')')?;
            (format!("{}{}", n.trim(), tail), Some(args.split(',').map(str::trim).collect::<Vec<_>>().join(", ")))
        }
        None => (base.to_owned(), None),
    };
    let db = |attr: &str| Some(match &args { Some(a) => format!("@db.{attr}({a})"), None => format!("@db.{attr}") });
    let (t, attr) = match (name.as_str(), &args) {
        ("bigint", None) => ("BigInt", None),
        ("integer", None) => ("Int", None),
        ("smallint", None) => ("Int", db("SmallInt")),
        ("oid", None) => ("Int", db("Oid")),
        ("double precision", None) => ("Float", None),
        ("real", None) => ("Float", db("Real")),
        ("boolean", None) => ("Boolean", None),
        ("text", None) => ("String", db("Text")),
        ("character varying", _) => ("String", args.as_ref().and(db("VarChar"))),
        ("character", _) => ("String", db("Char")),
        ("uuid", None) => ("Uuid", None),
        ("citext", None) => ("String", db("Citext")),
        ("inet", None) => ("String", db("Inet")),
        ("xml", None) => ("String", db("Xml")),
        ("bit", _) => ("String", db("Bit")),
        ("bit varying", _) => ("String", db("VarBit")),
        ("bytea", None) => ("Bytes", None),
        ("jsonb", None) => ("Json", None),
        ("json", None) => ("Json", db("Json")),
        ("numeric", None) => ("Decimal", None),
        ("numeric", Some(_)) => ("Decimal", db("Decimal")),
        ("money", None) => ("Decimal", db("Money")),
        ("timestamp with time zone", None) => ("DateTime", None),
        ("timestamp with time zone", Some(_)) => ("DateTime", db("Timestamptz")),
        ("timestamp without time zone", _) => ("DateTime", db("Timestamp")),
        ("date", None) => ("Date", None),
        ("time without time zone", _) => ("Time", args.as_ref().and(db("Time"))),
        ("time with time zone", _) => ("Time", db("Timetz")),
        // the precision and the field list are dropped; `interval_note` tells the user
        (n, _) if super::diff::is_interval(n) && !has_month_field(n) => ("Duration", None),
        _ => {
            let ext = base.split('(').next().unwrap_or("").trim();
            if !array && EXTENSION_TYPES.contains(&ext) {
                return Some((format!("Unsupported({})", quoted(base)), None, false));
            }
            return None;
        }
    };
    // the schema language has no list of Bytes or Durations
    if array && (t == "Bytes" || t == "Duration") {
        return None;
    }
    if array && matches!(attr.as_deref(), Some("@db.Citext")) {
        return None;
    }
    Some((t.into(), attr, array))
}

/// Tests that a value of a check list fits the column.
type Fits = Box<dyn Fn(&Value) -> bool>;

/// The enum that a check on an unmanaged table implies: the column that the check limits to a list of
/// values, the values, and the `@db.*` attribute that keeps the column type. `None` when the check is
/// another shape or the column cannot be an enum field.
fn check_enum<'a>(db: &DbSchema, t: &'a Table, expr: &str, enums: &HashMap<String, String>) -> Option<(&'a Column, Vec<Value>, Option<String>)> {
    let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
    let (name, values) = pull_checks::value_list(expr, &names)?;
    let c = t.column(name)?;
    let in_key = t.primary_key.as_ref().is_some_and(|p| p.columns.contains(&c.name));
    let in_link = t.foreign_keys.iter().any(|f| f.columns.contains(&c.name))
        || db.tables.iter().any(|o| o.foreign_keys.iter().any(|f| f.ref_table == t.name && f.ref_columns.contains(&c.name)));
    if in_key || in_link || c.generated.is_some() || c.identity {
        return None;
    }
    let (ty, attr, array) = field_type(&c.ty, db.dialect, enums)?;
    if array {
        return None;
    }
    let sqlite = db.dialect == Dialect::Sqlite;
    let attr = attr.as_deref();
    let (db_attr, fits): (Option<String>, Fits) = match (&values[0], ty.as_str()) {
        (Value::Text(_), "String") => {
            let (db_attr, limit) = match attr {
                _ if sqlite => (None, None),
                None => (Some("@db.VarChar".to_owned()), None),
                Some("@db.Text") => (Some("@db.Text".to_owned()), None),
                Some(a) if a.starts_with("@db.VarChar(") => (Some(a.to_owned()), a.trim_start_matches("@db.VarChar(").trim_end_matches(')').parse::<usize>().ok()),
                _ => return None,
            };
            (db_attr, Box::new(move |v| matches!(v, Value::Text(s) if !s.is_empty() && limit.is_none_or(|n| s.chars().count() <= n))))
        }
        (Value::Int(_), "Int" | "BigInt") => {
            let (db_attr, low, high): (Option<&str>, i64, i64) = match (attr, ty.as_str()) {
                _ if sqlite => (None, i32::MIN.into(), i32::MAX.into()),
                (_, "BigInt") => (Some("@db.BigInt"), -((1 << 53) - 1), (1 << 53) - 1),
                (None, _) => (Some("@db.Integer"), i32::MIN.into(), i32::MAX.into()),
                (Some("@db.SmallInt"), _) => (Some("@db.SmallInt"), i16::MIN.into(), i16::MAX.into()),
                _ => return None,
            };
            (db_attr.map(str::to_owned), Box::new(move |v| matches!(v, Value::Int(n) if (low..=high).contains(n))))
        }
        _ => return None,
    };
    values.iter().all(fits).then_some((c, values, db_attr))
}

/// Writes the enum block of a check list into `blocks`, and returns its members and their values.
fn enum_block(name: &str, values: &[Value], blocks: &mut Vec<String>) -> Vec<(String, String)> {
    let mut used = BTreeSet::new();
    let (mut lines, mut members) = (vec![], vec![]);
    for v in values {
        match v {
            Value::Text(s) => {
                let member = unique_name(identifier(s), &mut used);
                lines.push(if member == *s { format!("  {member}") } else { format!("  {member} @map({})", quoted(s)) });
                members.push((member, s.clone()));
            }
            Value::Int(n) => {
                let member = unique_name(format!("V{}{}", if *n < 0 { "Minus" } else { "" }, n.unsigned_abs()), &mut used);
                lines.push(format!("  {member} @value({n})"));
                members.push((member, n.to_string()));
            }
        }
    }
    lines.push(format!("  @@storage({})", if matches!(values[0], Value::Text(_)) { "text" } else { "int" }));
    blocks.push(format!("enum {name} {{\n{}\n}}", lines.join("\n")));
    members
}

/// A quoted SQL literal at the start of `s`: its value and the text after it.
fn sql_string(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('\'')?;
    let mut value = String::new();
    let mut chars = rest.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch == '\'' {
            if chars.peek().map(|(_, c)| *c) == Some('\'') {
                value.push('\'');
                chars.next();
            } else {
                return Some((value, &rest[i + 1..]));
            }
        } else {
            value.push(ch);
        }
    }
    None
}

/// A number the schema writes back with the same text (`0.00` would become `0.0`).
fn is_number(s: &str) -> bool {
    !s.contains(['e', 'E', 'i', 'n', 'N']) && s.parse::<f64>().is_ok_and(|v| v.to_string() == s.trim_start_matches('+'))
}

struct FieldKind<'a> {
    ty: &'a str,
    array: bool,
    enum_values: Option<&'a [(String, String)]>,
}

/// The `@default(...)` of a column, from its SQL default.
fn default_attr(default: &str, kind: &FieldKind<'_>) -> String {
    let d = default.trim();
    let raw = || format!("@default(dbgenerated({}))", quoted(d));
    if kind.array {
        return raw();
    }
    if d == "now()" && matches!(kind.ty, "DateTime" | "Date" | "Time") {
        return "@default(now())".into();
    }
    let numeric = matches!(kind.ty, "BigInt" | "Int" | "Float" | "Decimal");
    if let Some((value, rest)) = sql_string(d) {
        let cast_only = rest.is_empty() || (rest.starts_with("::") && !rest[2..].contains([' ', '(']) || rest.starts_with("::character varying") || rest.starts_with("::timestamp with") || rest.starts_with("::timestamp without"));
        if !cast_only {
            return raw();
        }
        if let Some(values) = kind.enum_values {
            return match values.iter().find(|(_, v)| *v == value) {
                Some((member, _)) => format!("@default({member})"),
                None => raw(),
            };
        }
        return match kind.ty {
            "String" | "DateTime" | "Date" | "Time" | "Uuid" | "Json" => format!("@default({})", quoted(&value)),
            _ if numeric && is_number(&value) => format!("@default({value})"),
            _ => raw(),
        };
    }
    if let Some(values) = kind.enum_values {
        return match values.iter().find(|(_, v)| v == d) {
            Some((member, _)) if is_number(d) => format!("@default({member})"),
            _ => raw(),
        };
    }
    if numeric && is_number(d) {
        return format!("@default({d})");
    }
    if kind.ty == "Boolean" && (d == "true" || d == "false") {
        return format!("@default({d})");
    }
    raw()
}

fn action(a: OnDelete) -> &'static str {
    match a {
        OnDelete::Cascade => "Cascade",
        OnDelete::SetNull => "SetNull",
        OnDelete::SetDefault => "SetDefault",
        OnDelete::Restrict => "Restrict",
        OnDelete::NoAction => "NoAction",
    }
}

fn deferrable(d: Option<Deferrable>) -> Option<&'static str> {
    d.map(|d| match d {
        Deferrable::Immediate => "deferrable: immediate",
        Deferrable::Deferred => "deferrable: deferred",
    })
}

/// One model being written: its table, name and column-to-field map.
struct ModelOut<'a> {
    table: &'a Table,
    name: String,
    fields: BTreeMap<String, String>,
    used: BTreeSet<String>,
    lines: Vec<String>,
    attrs: Vec<String>,
}

impl ModelOut<'_> {
    fn field(&self, column: &str) -> String {
        self.fields.get(column).cloned().unwrap_or_else(|| column.to_owned())
    }

    fn key(&self, k: &IndexKey, op: Option<&str>) -> String {
        let mut opts = vec![];
        if k.desc && k.expr.is_some() {
            opts.push("sort: Desc".to_owned());
        }
        match k.nulls {
            Some(Nulls::First) => opts.push("nulls: first".into()),
            Some(Nulls::Last) => opts.push("nulls: last".into()),
            None => {}
        }
        if let Some(o) = &k.opclass {
            opts.push(format!("ops: raw({})", quoted(o)));
        }
        if let Some(c) = &k.collation {
            opts.push(format!("collate: {}", quoted(c)));
        }
        if let Some(op) = op {
            opts.push(format!("op: {}", quoted(op)));
        }
        match (&k.column, &k.expr) {
            (Some(c), _) => {
                let name = format!("{}{}", if k.desc { "-" } else { "" }, self.field(c));
                if opts.is_empty() { name } else { format!("{name}({})", opts.join(", ")) }
            }
            (None, e) => {
                let mut args = vec![quoted(e.as_deref().unwrap_or(""))];
                args.extend(opts);
                format!("sql({})", args.join(", "))
            }
        }
    }

    fn fields_list(&self, columns: &[String]) -> String {
        format!("[{}]", columns.iter().map(|c| self.field(c)).collect::<Vec<_>>().join(", "))
    }
}

/// Writes `db` as a schema file. `gaps` are the introspection's own gaps; the result
/// adds what the writer leaves out.
pub fn pull(db: &DbSchema, gaps: &[String]) -> Pulled {
    pull_with(db, gaps, &[], &crate::dsl::Installed::new())
}

/// [`pull`] with rules that extensions claim (see [`claim_rules`]): each becomes an attribute on its model, and `installed` lets the
/// emitted schema compile.
pub fn pull_with(db: &DbSchema, gaps: &[String], claimed: &[ClaimedRule], installed: &crate::dsl::Installed) -> Pulled {
    pull_claims(db, gaps, claimed, &[], installed)
}

/// Recover the local name of a generated SQLite rule trigger when its global name was shortened.
pub fn sqlite_rule_trigger_name(body: &str, event: TriggerEvent) -> Option<String> {
    let marker = DeclarationMarker::read(body)?;
    if !marker.rule.operations.contains(&event) { return None; }
    crate::write_rules::sqlite_trigger_name(&marker.rule.name, event)
}

fn trigger_marker(db: &DbSchema, trigger: &super::model::Trigger) -> Option<DeclarationMarker> {
    let body = trigger.body.as_deref().or_else(|| {
        db.functions.iter().find(|f| f.name == trigger.function).map(|f| f.body.as_str())
    })?;
    DeclarationMarker::read(body)
}

/// Recover a generated rule only when its source package and attribute are installed.
fn rule_declaration(
    db: &DbSchema, trigger: &super::model::Trigger, installed: &BTreeMap<String, BTreeSet<String>>,
) -> Option<DeclarationMarker> {
    let marker = trigger_marker(db, trigger)?;
    let declaration = marker.rule.declaration.as_ref()?;
    if trigger.timing != TriggerTiming::Before
        || !installed.get(&marker.rule.source)?.contains(&declaration.attribute) {
        return None;
    }
    let names = if db.dialect.is_postgres() {
        trigger.name == object_name(&[&marker.rule.name])
    } else {
        trigger.events.first().and_then(|event| crate::write_rules::sqlite_trigger_name(&marker.rule.name, *event)).is_some_and(|name| trigger.name == name)
    };
    (names && trigger.events.iter().all(|event| marker.rule.operations.contains(event))).then_some(marker)
}

fn emit_rule(m: &mut ModelOut<'_>, marker: &DeclarationMarker) -> Option<()> {
    use crate::ir::ChangeKind;
    let rule = &marker.rule;
    let declaration = rule.declaration.as_ref()?;
    let fields = |names: &[String]| names.iter().map(|column| m.fields.get(column).cloned()).collect::<Option<Vec<_>>>();
    if let Some(column) = &declaration.field {
        let field = m.fields.get(column)?;
        let line = m.lines.iter_mut().find(|line| line.split_whitespace().next() == Some(field.as_str()))?;
        line.push_str(&format!(" @{}", declaration.attribute));
        return Some(());
    }
    let mut events = rule.operations.clone();
    events.sort();
    let mut operations = vec![];
    for event in events {
        operations.push(match event {
            TriggerEvent::Insert => "insert".into(),
            TriggerEvent::Update if !rule.fields.is_empty() => format!("update_of({})", fields(&rule.fields)?.join(", ")),
            TriggerEvent::Update => "update".into(),
            TriggerEvent::Delete => "delete".into(),
            TriggerEvent::Truncate => return None,
        });
    }
    let mut args = vec![format!("operation: [{}]", operations.join(", "))];
    match rule.layer {
        WriteLayer::App => args.push("layer: app".into()),
        WriteLayer::Db => args.push("layer: db".into()),
        WriteLayer::Both => (),
    }
    if rule.action == WriteAction::Drop { args.push("action: drop".into()); }
    if rule.skippable { args.push("skippable: true".into()); }
    if let Some(condition) = &rule.condition {
        let mut terms: Vec<String> = condition.sql.iter().map(|sql| quoted(sql)).collect();
        for helper in &condition.changes {
            let kind = match helper.kind {
                ChangeKind::AnyChange => "any_change", ChangeKind::AllChange => "all_change",
                ChangeKind::AnyDontChange => "any_dont_change", ChangeKind::AllDontChange => "all_dont_change",
            };
            let mut parts = fields(&helper.fields)?;
            if !helper.exclude.is_empty() { parts.push(format!("exclude: [{}]", fields(&helper.exclude)?.join(", "))); }
            if helper.exclude_auto { parts.push("exclude_auto: true".into()); }
            terms.push(format!("{kind}({})", parts.join(", ")));
        }
        if terms.len() > 1 { args.push(format!("condition: [{}]", terms.join(", "))); }
        else if let Some(term) = terms.pop() { args.push(format!("condition: {term}")); }
    }
    m.attrs.push(format!("@@{}({})", declaration.attribute, args.join(", ")));
    Some(())
}

/// [`pull_with`] with the objects that extensions claim (see [`claim_objects`]): each becomes an attribute of its model, and the
/// tables, triggers, columns, indexes and functions that the attribute makes are left out.
pub fn pull_claims(db: &DbSchema, gaps: &[String], claimed: &[ClaimedRule], objects: &[ClaimedObjects], installed: &crate::dsl::Installed) -> Pulled {
    // A claimed table is regenerated by its extension. Its skippable rules
    // still describe database roles even when they have no direct attribute.
    let mut bypass_roles = Vec::new();
    for table in db.tables.iter().filter(|t| objects.iter().any(|claim| claim.tables.contains(&t.name))) {
        for role in table.triggers.iter().filter_map(|trigger| trigger_marker(db, trigger)).flat_map(|marker| marker.roles) {
            if !bypass_roles.contains(&role) { bypass_roles.push(role); }
        }
    }
    let stripped = strip_objects(db, objects);
    let db = &stripped;
    let mut gaps = gaps.to_vec();
    let dialect = db.dialect;
    // A model or enum with one of these names would take the fields that pull writes with the type. A field or member can have the name.
    let mut type_names = BTreeSet::from(["Date", "Time", "Uuid"].map(str::to_owned));

    // -- enums ---------------------------------------------------------------------------
    let mut enums: HashMap<String, String> = HashMap::new();
    let mut enum_values: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut enum_blocks = vec![];
    for e in &db.enums {
        if dialect == Dialect::Postgres && super::pg_catalog::is_type(&e.name) {
            gaps.push(format!("enum {} has the name of a type of PostgreSQL, which the schema can't declare; it is left out", e.name));
            continue;
        }
        let name = unique_name(pascal(&e.name), &mut type_names);
        let mut used = BTreeSet::new();
        let mut members = vec![];
        let mut lines = vec![];
        for v in &e.values {
            let member = unique_name(identifier(v), &mut used);
            lines.push(if member == *v { format!("  {member}") } else { format!("  {member} @map({})", quoted(v)) });
            members.push((member, v.clone()));
        }
        if name.to_lowercase() != e.name {
            lines.push(format!("  @@map({})", quoted(&e.name)));
        }
        if let Some(c) = &e.comment {
            lines.push(format!("  @@comment({})", quoted(c)));
        }
        enum_blocks.push(format!("enum {name} {{\n{}\n}}", lines.join("\n")));
        enums.insert(e.name.clone(), name.clone());
        enum_values.insert(name, members);
    }

    // -- models and fields -----------------------------------------------------------------
    let mut models: Vec<ModelOut<'_>> = vec![];
    for t in &db.tables {
        if t.partition_of.is_some() {
            models.push(ModelOut { table: t, name: t.name.clone(), fields: BTreeMap::new(), used: BTreeSet::new(), lines: vec![], attrs: vec![] });
            continue;
        }
        let pk = match &t.primary_key {
            Some(pk) if !pk.columns.is_empty() => pk,
            _ => {
                gaps.push(format!("table {} has no primary key; it is left out", t.name));
                continue;
            }
        };
        if pk.columns.iter().any(|c| t.column(c).is_none_or(|c| field_type(&c.ty, dialect, &enums).is_none())) {
            gaps.push(format!("table {} has a primary key column the schema can't declare; it is left out", t.name));
            continue;
        }
        let expected_pk = object_name(&[&t.name, "pkey"]);
        if t.managed && pk.columns.len() == 1 && pk.name != expected_pk {
            gaps.push(format!("primary key {} of {} is named {expected_pk} by the schema", pk.name, t.name));
        }
        let name = unique_name(pascal(&t.name), &mut type_names);
        let mut m = ModelOut { table: t, name, fields: BTreeMap::new(), used: BTreeSet::new(), lines: vec![], attrs: vec![] };
        for c in &t.columns {
            let field = unique_name(identifier(&c.name), &mut m.used);
            m.fields.insert(c.name.clone(), field);
        }
        models.push(m);
    }
    let model_of: HashMap<String, usize> = models.iter().enumerate().map(|(i, m)| (m.table.name.clone(), i)).collect();

    // Partitions share their root's column-to-field mapping, even through multiple levels.
    for i in 0..models.len() {
        let mut root = i;
        let mut seen = BTreeSet::new();
        while let Some(p) = &models[root].table.partition_of {
            if !seen.insert(root) { break; }
            let Some(&parent) = model_of.get(&p.parent) else { break };
            root = parent;
        }
        if root != i { models[i].fields = models[root].fields.clone(); }
    }
    for m in &mut models {
        let t = m.table;
        if let Some(key) = &t.partition_by { m.attrs.push(partition_attr(m, key)); }
        let pk = t.primary_key.as_ref().filter(|p| p.columns.len() == 1).map(|p| p.columns[0].clone()).unwrap_or_default();
        let single_uniques: BTreeSet<&str> = t
            .uniques
            .iter()
            .filter(|u| shorthand_unique(t, u, !t.managed))
            .map(|u| u.columns[0].as_str())
            .collect();
        let claim = claimed.iter().find(|c| c.table == t.name);
        // An unmanaged model has no DDL: it keeps no constraint or index name, and a check
        // goes on its column, or becomes an enum when it limits the column to a list of values.
        let unmanaged = !t.managed;
        let mut derived: HashMap<&str, (String, Option<String>)> = HashMap::new();
        let mut field_checks: BTreeMap<&str, &str> = BTreeMap::new();
        let mut loose_checks: Vec<&str> = vec![];
        if unmanaged {
            let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
            let mut seen = BTreeSet::new();
            let mut singles: Vec<(&str, &str)> = vec![];
            for ck in &t.checks {
                if !seen.insert(super::model::normalize_ws(&ck.expr)) {
                    continue;
                }
                let columns = pull_checks::columns(&ck.expr, &names);
                match (columns.len(), columns.iter().next()) {
                    (1, Some(&column)) => singles.push((column, &ck.expr)),
                    _ => loose_checks.push(&ck.expr),
                }
            }
            // A list check wins its column whatever the order of the checks; another check on that column stays a field check.
            let mut rest = vec![];
            for (column, expr) in singles {
                if !derived.contains_key(column) {
                    if let Some((c, values, db_attr)) = check_enum(db, t, expr, &enums) {
                        let field = m.field(&c.name);
                        let name = unique_name(format!("{}{}", m.name, pascal(&field)), &mut type_names);
                        let members = enum_block(&name, &values, &mut enum_blocks);
                        enum_values.insert(name.clone(), members);
                        derived.insert(column, (name, db_attr));
                        continue;
                    }
                }
                rest.push((column, expr));
            }
            for (column, expr) in rest {
                match field_checks.contains_key(column) {
                    true => loose_checks.push(expr),
                    false => {
                        field_checks.insert(column, expr);
                    }
                }
            }
        }
        for c in &t.columns {
            if let Some(claim) = claim.filter(|claim| claim.column == c.name) {
                // the attribute adds this field
                let name = claimed_field_name(&c.name).unwrap_or_else(|| c.name.clone());
                m.fields.insert(c.name.clone(), name.clone());
                let map = if name == c.name { String::new() } else { format!(", map: {}", quoted(&c.name)) };
                m.attrs.push(format!("@@{}({}{map}, {}: {})", claim.attribute, quoted(&name), claim.rule_argument, quoted(&claim.rule)));
                continue;
            }
            let field = m.field(&c.name);
            gaps.extend(interval_note(&c.ty, dialect, &t.name, &c.name));
            let Some((mut ty, mut db_attr, array)) = field_type(&c.ty, dialect, &enums) else {
                gaps.push(format!("column {}.{} has type {}, which the schema can't declare; it is left out", t.name, c.name, c.ty));
                m.fields.remove(&c.name);
                continue;
            };
            if let Some((name, attr)) = derived.get(c.name.as_str()) {
                ty = name.clone();
                db_attr = attr.clone();
            }
            let mut line = format!("{field} {ty}{}{}", if array { "[]" } else { "" }, if c.nullable { "?" } else { "" });
            let mut attrs = vec![];
            if c.name == pk {
                attrs.push("@id".to_owned());
            }
            let shared = c.uses_foreign_sequence();
            if let Some(g) = &c.generated {
                let stored = if g.stored { "" } else { ", stored: false" };
                attrs.push(format!("@generated(raw({}){stored})", quoted(&g.sql)));
            } else if c.identity {
                attrs.push("@default(autoincrement())".into());
            } else if let Some(d) = &c.default {
                if shared {
                    gaps.push(format!("column {}.{} defaults to {d}, a sequence the column does not own; the schema keeps it as a raw default", t.name, c.name));
                }
                let kind = FieldKind { ty: &ty, array, enum_values: enum_values.get(&ty).map(Vec::as_slice) };
                attrs.push(default_attr(d, &kind));
            }
            if single_uniques.contains(c.name.as_str()) {
                attrs.push("@unique".into());
            }
            if field != c.name {
                attrs.push(format!("@map({})", quoted(&c.name)));
            }
            attrs.extend(db_attr);
            if let Some(expr) = field_checks.get(c.name.as_str()).filter(|_| m.fields.contains_key(&c.name)) {
                attrs.push(format!("@check(raw({}))", quoted(expr)));
            }
            if let Some(cm) = &c.comment {
                attrs.push(format!("@comment({})", quoted(cm)));
            }
            if !attrs.is_empty() {
                line.push(' ');
                line.push_str(&attrs.join(" "));
            }
            m.lines.push(line);
        }
        let keep = |cols: &[String], m: &ModelOut<'_>| cols.iter().all(|c| m.fields.contains_key(c));
        if let Some(pk) = t.primary_key.as_ref().filter(|p| p.columns.len() > 1) {
            let mut args = vec![m.fields_list(&pk.columns)];
            if !unmanaged && pk.name != object_name(&[&t.name, "pkey"]) {
                args.push(format!("map: {}", quoted(&pk.name)));
            }
            m.attrs.push(format!("@@id({})", args.join(", ")));
        }

        let mut taken = BTreeSet::new();
        for u in &t.uniques {
            if shorthand_unique(t, u, unmanaged) {
                continue;
            }
            if !keep(&u.columns, m) {
                gaps.push(format!("unique {}.{} uses a column that is left out", t.name, u.name));
                continue;
            }
            let mut args = vec![m.fields_list(&u.columns)];
            if unmanaged {
                let mut parts = vec![t.name.as_str()];
                parts.extend(u.columns.iter().map(String::as_str));
                parts.push("key");
                if !taken.insert(object_name(&parts)) {
                    args.push(format!("map: {}", quoted(&u.name)));
                }
            } else {
                args.push(format!("map: {}", quoted(&u.name)));
                if u.nulls_not_distinct {
                    args.push("nulls_not_distinct: true".into());
                }
                args.extend(deferrable(u.deferrable).map(str::to_owned));
            }
            m.attrs.push(format!("@@unique({})", args.join(", ")));
        }
        for ix in &t.indexes {
            if let Some(line) = index_attr(m, ix, &single_uniques, &mut taken) {
                m.attrs.push(line);
            } else {
                gaps.push(format!("index {} uses a column that is left out", ix.name));
            }
        }
        if unmanaged {
            let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
            let left_out = field_checks.iter().filter(|(c, _)| !m.fields.contains_key(**c)).map(|(_, e)| *e);
            for expr in loose_checks.iter().copied().chain(left_out) {
                if pull_checks::columns(expr, &names).iter().all(|c| m.fields.contains_key(*c)) {
                    m.attrs.push(format!("@@check(raw({}))", quoted(expr)));
                } else {
                    gaps.push(format!("check {} on {} uses a column that is left out", quoted(expr), t.name));
                }
            }
        }
        for c in t.checks.iter().filter(|_| !unmanaged) {
            m.attrs.push(format!("@@check(raw({}), name: {})", quoted(&c.expr), quoted(&c.name)));
        }
        for x in &t.exclusions {
            let keys: Vec<String> = x.elements.iter().map(|e| m.key(&e.key, Some(&e.operator))).collect();
            let mut args = vec![format!("[{}]", keys.join(", ")), format!("type: {}", x.method), format!("name: {}", quoted(&x.name))];
            if let Some(w) = &x.where_ {
                args.push(format!("where: raw({})", quoted(w)));
            }
            args.extend(deferrable(x.deferrable).map(str::to_owned));
            m.attrs.push(format!("@@exclude({})", args.join(", ")));
        }
    }

    // -- relations -------------------------------------------------------------------------
    let mut pairs: HashMap<(usize, usize), usize> = HashMap::new();
    let mut links: Vec<(usize, usize, &ForeignKey)> = vec![];
    for (ci, m) in models.iter().enumerate() {
        for fk in &m.table.foreign_keys {
            let Some(&pi) = model_of.get(&fk.ref_table) else {
                gaps.push(format!("foreign key {}.{} references {}, which is left out", m.table.name, fk.name, fk.ref_table));
                continue;
            };
            let parent = &models[pi];
            let target_unique = parent.table.primary_key.as_ref().is_some_and(|p| p.columns == fk.ref_columns)
                || parent.table.uniques.iter().any(|u| u.columns == fk.ref_columns);
            if !target_unique || !fk.columns.iter().all(|c| m.fields.contains_key(c)) || !fk.ref_columns.iter().all(|c| parent.fields.contains_key(c)) {
                gaps.push(format!("foreign key {}.{} references a column that is not a key; it is left out", m.table.name, fk.name));
                continue;
            }
            *pairs.entry((ci.min(pi), ci.max(pi))).or_default() += 1;
            links.push((ci, pi, fk));
        }
    }
    for (ci, pi, fk) in links {
        let named = ci == pi || pairs[&(ci.min(pi), ci.max(pi))] > 1;
        let (child_name, parent_name) = (models[ci].name.clone(), models[pi].name.clone());
        let child = &models[ci];
        let nullable = fk.columns.iter().any(|column| child.table.column(column).is_some_and(|c| c.nullable));
        let one_to_one = child.table.primary_key.as_ref().is_some_and(|p| p.columns == fk.columns)
            || child.table.uniques.iter().any(|u| u.columns == fk.columns);
        let key_fields = child.fields_list(&fk.columns);
        let ref_fields = models[pi].fields_list(&fk.ref_columns);
        let base = match fk.columns.as_slice() {
            [column] => column.strip_suffix("_id").filter(|b| !b.is_empty()).map(identifier).unwrap_or_else(|| format!("{}_rel", identifier(column))),
            _ => identifier(&fk.ref_table),
        };
        let rel_field = unique_name(base, &mut models[ci].used);
        let back_base = if named {
            format!("{}_{}_set", identifier(&models[ci].table.name), rel_field)
        } else {
            format!("{}_set", identifier(&models[ci].table.name))
        };
        let back_base = if one_to_one { back_base.trim_end_matches("_set").to_owned() } else { back_base };
        let back_field = unique_name(back_base, &mut models[pi].used);
        let rel_name = format!("{}_{}", child_name, rel_field);

        let mut args = vec![];
        if named {
            args.push(quoted(&rel_name));
        }
        args.push(format!("fields: {key_fields}"));
        args.push(format!("references: {ref_fields}"));
        if let Some(a) = fk.on_delete {
            args.push(format!("onDelete: {}", action(a)));
        }
        if let Some(a) = fk.on_update {
            args.push(format!("onUpdate: {}", action(a)));
        }
        let unmanaged = !models[ci].table.managed;
        if !unmanaged {
            args.extend(deferrable(fk.deferrable).map(str::to_owned));
        }
        let mut default_name = vec![models[ci].table.name.as_str()];
        default_name.extend(fk.columns.iter().map(String::as_str));
        default_name.push("fkey");
        if !unmanaged && fk.name != object_name(&default_name) {
            args.push(format!("map: {}", quoted(&fk.name)));
        }
        models[ci].lines.push(format!("{rel_field} {parent_name}{} @relation({})", if nullable { "?" } else { "" }, args.join(", ")));
        let back = if one_to_one { format!("{child_name}?") } else { format!("{child_name}[]") };
        let back_attr = if named { format!(" @relation({})", quoted(&rel_name)) } else { String::new() };
        models[pi].lines.push(format!("{back_field} {back}{back_attr}"));
    }

    // -- triggers --------------------------------------------------------------------------
    let functions: BTreeSet<&str> = db.functions.iter().filter(|f| writable(f)).map(|f| f.name.as_str()).collect();
    let installed_attributes: BTreeMap<String, BTreeSet<String>> = installed.extensions.iter()
        .filter_map(|(id, path)| crate::loader::read_manifest(id, path).ok().map(|d| (id.clone(), d.manifest.attributes.into_iter().map(|a| a.name).collect())))
        .collect();
    let mut rule_functions = BTreeSet::new();
    let mut ordinary_functions = BTreeSet::new();
    for m in &mut models {
        let mut emitted = BTreeSet::new();
        for tr in &m.table.triggers {
            let marker = rule_declaration(db, tr, &installed_attributes);
            if let Some(marker) = marker {
                if emitted.contains(&marker.rule.name) || emit_rule(m, &marker).is_some() {
                    emitted.insert(marker.rule.name);
                    for role in marker.roles {
                        if !bypass_roles.contains(&role) { bypass_roles.push(role); }
                    }
                    rule_functions.insert(tr.function.as_str());
                    continue;
                }
            }
            ordinary_functions.insert(tr.function.as_str());
            if dialect == Dialect::Postgres && !functions.contains(tr.function.as_str()) {
                gaps.push(format!("trigger {}.{} calls {}, which is not pulled; it is left out", m.table.name, tr.name, tr.function));
                continue;
            }
            let operations: Vec<String> = tr
                .events
                .iter()
                .map(|e| match e {
                    TriggerEvent::Insert => "insert".to_owned(),
                    TriggerEvent::Update if !tr.update_of.is_empty() => {
                        format!("update_of({})", tr.update_of.iter().map(|c| m.field(c)).collect::<Vec<_>>().join(", "))
                    }
                    TriggerEvent::Update => "update".to_owned(),
                    TriggerEvent::Delete => "delete".to_owned(),
                    TriggerEvent::Truncate => "truncate".to_owned(),
                })
                .collect();
            let timing = match tr.timing {
                TriggerTiming::Before => "before",
                TriggerTiming::After => "after",
                TriggerTiming::InsteadOf => "instead_of",
            };
            let ident = |n: &str| if is_ident(n) { n.to_owned() } else { quoted(n) };
            let mut args = vec![ident(&tr.name)];
            if tr.old_table.is_some() || tr.new_table.is_some() {
                let mut tables = Vec::new();
                if let Some(o) = &tr.old_table { tables.push(format!("old: {}", ident(o))); }
                if let Some(n) = &tr.new_table { tables.push(format!("new: {}", ident(n))); }
                // a call value is positional, so it comes before the named arguments
                args.push(format!("referencing({})", tables.join(", ")));
            }
            args.push(format!("when: {timing}"));
            args.push(format!("operation: [{}]", operations.join(", ")));
            if tr.for_each == ForEach::Statement {
                args.push("level: statement".into());
            }
            if let Some(w) = &tr.when {
                args.push(format!("condition: {}", quoted(w)));
            }
            args.extend(deferrable(tr.deferrable).map(str::to_owned));
            match (&tr.body, dialect) {
                (Some(body), Dialect::Sqlite) => args.push(format!("func: {}", quoted(body))),
                _ => args.push(format!("func: {}", tr.function)),
            }
            if !tr.args.is_empty() {
                args.push(format!("args: [{}]", tr.args.iter().map(|a| quoted(a)).collect::<Vec<_>>().join(", ")));
            }
            m.attrs.push(format!("@@trigger({})", args.join(", ")));
        }
    }
    for o in objects {
        let Some(m) = models.iter_mut().find(|m| m.table.name == o.table) else { continue };
        let args: Vec<String> = o.arguments.iter().map(|a| expand_argument(a, &o.bound, &|c| m.field(c))).filter(|a| !a.is_empty()).collect();
        m.attrs.push(format!("@@{}({})", o.attribute, args.join(", ")));
    }

    // -- views -----------------------------------------------------------------------------
    let view_names: HashMap<&str, String> = db.views.iter().map(|v| (v.name.as_str(), unique_name(pascal(&v.name), &mut type_names))).collect();
    let mut view_blocks: Vec<String> = vec![];
    let mut sidecars: BTreeMap<PathBuf, String> = BTreeMap::new();
    for v in &db.views {
        let name = &view_names[v.name.as_str()];
        let table = Table { name: v.name.clone(), columns: v.columns.clone(), indexes: v.indexes.clone(), ..Default::default() };
        let mut m = ModelOut { table: &table, name: name.clone(), fields: BTreeMap::new(), used: BTreeSet::new(), lines: vec![], attrs: vec![] };
        let mut typed = vec![];
        for c in &v.columns {
            gaps.extend(interval_note(&c.ty, dialect, &v.name, &c.name));
            let Some((ty, db_attr, array)) = field_type(&c.ty, dialect, &enums) else {
                gaps.push(format!("column {}.{} has type {}, which the schema can't declare; it is left out", v.name, c.name, c.ty));
                continue;
            };
            let field = unique_name(identifier(&c.name), &mut m.used);
            m.fields.insert(c.name.clone(), field);
            typed.push((c, ty, db_attr, array));
        }
        // A view model needs a key. The database knows none, so `id` is the key, else the first column.
        let Some(key) = typed.iter().find(|(c, ..)| c.name == "id").or(typed.first()).map(|(c, ..)| c.name.clone()) else {
            gaps.push(format!("view {} has no column the schema can declare; it is left out", v.name));
            continue;
        };
        if key != "id" {
            gaps.push(format!("view {}: a view has no key in the database, so column {key} is marked @id; check that it identifies a row", v.name));
        }
        for (c, ty, db_attr, array) in &typed {
            let field = m.field(&c.name);
            let mut line = format!("{field} {ty}{}{}", if *array { "[]" } else { "" }, if c.nullable && c.name != key { "?" } else { "" });
            let mut attrs = vec![];
            if c.name == key {
                attrs.push("@id".to_owned());
            }
            if field != c.name {
                attrs.push(format!("@map({})", quoted(&c.name)));
            }
            attrs.extend(db_attr.clone());
            if !attrs.is_empty() {
                line.push(' ');
                line.push_str(&attrs.join(" "));
            }
            m.lines.push(line);
        }
        if v.materialized {
            m.attrs.push("@@materialized".into());
        }
        let reads: Vec<&str> = v.depends_on.iter().filter_map(|d| view_names.get(d.as_str()).map(String::as_str)).collect();
        if !reads.is_empty() {
            m.attrs.push(format!("@@depends_on([{}])", reads.join(", ")));
        }
        for ix in &v.indexes {
            match index_attr(&m, ix, &BTreeSet::new(), &mut BTreeSet::new()) {
                Some(line) => m.attrs.push(line),
                None => gaps.push(format!("index {} uses a column that is left out", ix.name)),
            }
        }
        if m.name.to_lowercase() != v.name {
            m.attrs.insert(0, format!("@@map({})", quoted(&v.name)));
        }
        let mut block = format!("\nview {} {{\n", m.name);
        for l in &m.lines {
            block.push_str(&format!("  {l}\n"));
        }
        if !m.attrs.is_empty() {
            block.push('\n');
            for a in &m.attrs {
                block.push_str(&format!("  {a}\n"));
            }
        }
        block.push_str("}\n");
        view_blocks.push(block);
        sidecars.insert(crate::dsl::view_body_path(dialect == Dialect::Sqlite, &m.name), format!("{}\n", v.body));
    }

    // -- output ----------------------------------------------------------------------------
    let mut out = String::from("// Pulled from a live database by `monorm pull`. Review it before the first migration.\n\n");
    let database = crate::settings::DatabaseConfig {
        dialect,
        bypass_roles,
        extensions: db.extensions.iter().map(|e| {
            // an extension whose database name is not an identifier keeps it in `map`
            let name = if is_ident(&e.name) { e.name.clone() } else { identifier(&e.name) };
            crate::settings::ExtensionCall { map: (name != e.name).then(|| e.name.clone()), name, schema: e.schema.clone(), version: None }
        }).collect(),
        ..Default::default()
    };
    for f in &db.functions {
        if rule_functions.contains(f.name.as_str()) && !ordinary_functions.contains(f.name.as_str()) { continue; }
        if !writable(f) {
            gaps.push(format!("function {}({}) can't be written as a function block; it is left out", f.name, f.args));
            continue;
        }
        let returns = if is_ident(&f.returns) { f.returns.clone() } else { quoted(&f.returns) };
        out.push_str(&format!("\nfunction {} {{\nreturns = {returns}\nargs = {}\nlanguage = {}\n", f.name, quoted(&f.args), f.language));
        if let Some(v) = &f.volatility {
            out.push_str(&format!("volatility = {v}\n"));
        }
        if f.security_definer {
            out.push_str("security_definer = true\n");
        }
        out.push_str(&format!("body = \"\"\"\n{}\n\"\"\"\n}}\n", f.body));
    }
    for e in &enum_blocks {
        out.push('\n');
        out.push_str(e);
        out.push('\n');
    }
    for m in &models {
        if let Some(p) = &m.table.partition_of {
            let Some(&pi) = model_of.get(&p.parent) else { gaps.push(format!("partition {}: missing parent {}", m.name, p.parent)); continue };
            let parent = &models[pi];
            out.push_str(&format!("\npartition {} {{\nof = {}\n{}", m.name, parent.name, partition_props(&p.bound)));
            for a in &m.attrs { out.push_str(&format!("{a}\n")); }
            if let Some(c) = &m.table.comment { out.push_str(&format!("@@comment({})\n", quoted(c))); }
            out.push_str("}\n");
            continue;
        }
        out.push_str(&format!("\nmodel {} {{\n", m.name));
        for l in &m.lines {
            out.push_str(&format!("  {l}\n"));
        }
        let mut attrs = m.attrs.clone();
        if !m.table.managed { attrs.push("@@managed(false)".into()); }
        if m.name.to_lowercase() != m.table.name {
            attrs.insert(0, format!("@@map({})", quoted(&m.table.name)));
        }
        if let Some(c) = &m.table.comment {
            attrs.push(format!("@@comment({})", quoted(c)));
        }
        if !attrs.is_empty() {
            out.push('\n');
            for a in attrs {
                out.push_str(&format!("  {a}\n"));
            }
        }
        out.push_str("}\n");
    }
    for block in &view_blocks {
        out.push_str(block);
    }
    if !gaps.is_empty() {
        out.push_str("\n// Not reproduced by this schema:\n");
        for g in &gaps {
            out.push_str(&format!("// gap: {}\n", g.replace('\n', " ")));
        }
    }
    // Compile the complete emitted schema so translation uses the final mapped
    // and disambiguated identifiers, enum types and destination context checks.
    if let Ok(ir) = crate::dsl::compile_installed_with_overrides(&out, None, installed, &sidecars) {
        if let Ok((native, _)) = crate::dsl::native::convert_source(&out, &ir) { out = native; }
    }
    Pulled { schema: out, gaps, views: sidecars, database }
}

/// Whether a function can be written as a function block.
fn writable(f: &Function) -> bool {
    is_ident(&f.name) && !f.body.contains("\"\"\"")
}

/// Whether `u` is written as `@unique` on its field: the one the schema would make.
/// An unmanaged model keeps no name or flag of a constraint, so any single-column unique is one.
fn shorthand_unique(t: &Table, u: &Unique, unmanaged: bool) -> bool {
    t.partition_of.is_none()
        && u.columns.len() == 1
        && (unmanaged || u.name == object_name(&[&t.name, &u.columns[0], "key"]) && !u.nulls_not_distinct && u.deferrable.is_none())
}

/// `@@index(...)` for an index, or `None` when it uses a column that is left out.
/// `unique` are the `@unique` columns: the schema drops a plain index on one of them.
/// `taken` holds the default names of the indexes and uniques of the model that an unmanaged model wrote without a name.
fn index_attr(m: &ModelOut<'_>, ix: &Index, unique: &BTreeSet<&str>, taken: &mut BTreeSet<String>) -> Option<String> {
    if ix.keys.iter().any(|k| k.column.as_ref().is_some_and(|c| !m.fields.contains_key(c))) || ix.include.iter().any(|c| !m.fields.contains_key(c)) {
        return None;
    }
    let keys: Vec<String> = ix.keys.iter().map(|k| m.key(k, None)).collect();
    let unmanaged = !m.table.managed;
    let default_name = {
        let tags: Vec<String> = ix.keys.iter().map(|k| k.column.clone().unwrap_or_else(|| expression_tag(k.expr.as_deref().unwrap_or("")))).collect();
        object_name(&[&m.table.name, &tags.join("_"), "idx"])
    };
    let named = if unmanaged { !taken.insert(default_name.clone()) } else { true };
    let plain = ix.keys.len() == 1
        && !ix.unique
        && ix.method.is_none()
        && ix.include.is_empty()
        && ix.where_.is_none()
        && ix.with.is_empty()
        && ix.keys[0].column.as_ref().is_some_and(|c| unmanaged && !named || ix.name == default_name && !unique.contains(c.as_str()))
        && ix.keys[0] == IndexKey { column: ix.keys[0].column.clone(), expr: None, collation: None, opclass: None, desc: false, nulls: None };
    if plain {
        return Some(format!("@@index([{}])", keys.join(", ")));
    }
    let mut args = vec![format!("[{}]", keys.join(", "))];
    if named {
        args.push(format!("name: {}", quoted(&ix.name)));
    }
    if ix.unique {
        args.push("unique: true".into());
    }
    if let Some(mt) = &ix.method {
        args.push(format!("type: {}", if is_ident(mt) { mt.clone() } else { quoted(mt) }));
    }
    if !ix.include.is_empty() {
        args.push(format!("include: {}", m.fields_list(&ix.include)));
    }
    if ix.nulls_not_distinct && !unmanaged {
        args.push("nulls_not_distinct: true".into());
    }
    if !ix.with.is_empty() {
        let params: Vec<String> = ix
            .with
            .iter()
            .map(|(k, v)| format!("{k}: {}", if is_number(v) { v.clone() } else { quoted(v.trim_matches('\'')) }))
            .collect();
        args.push(format!("with: {{ {} }}", params.join(", ")));
    }
    if let Some(w) = &ix.where_ {
        args.push(format!("where: raw({})", quoted(w)));
    }
    Some(format!("@@index({})", args.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrate::model::{Column, PrimaryKey};

    fn col(name: &str, ty: &str) -> Column {
        Column { name: name.into(), ty: ty.into(), nullable: false, default: None, identity: false, comment: None, generated: None, nested: Default::default(), tag: Default::default() }
    }

    const SHAPE: &str = "CREATE RULE {rule} AS ON DELETE TO public.{table} DO INSTEAD UPDATE {table} SET {column} = now() WHERE ({table}.{key} = old.{key});";

    fn claim() -> crate::behavior::RuleClaim {
        crate::behavior::RuleClaim { attribute: "ext.mark".into(), rule_argument: "rule".into(), patterns: vec![SHAPE.into()] }
    }

    fn rule_db(deleted: Column) -> DbSchema {
        let mut t = Table { name: "things".into(), columns: vec![col("id", "bigint"), deleted], ..Default::default() };
        t.primary_key = Some(PrimaryKey { name: "things_pkey".into(), columns: vec!["id".into()] });
        DbSchema { dialect: Dialect::Postgres, tables: vec![t], ..Default::default() }
    }

    fn live(def: &str) -> LiveRule {
        LiveRule { name: "mark".into(), table: "things".into(), def: def.into(), enabled: true }
    }

    fn mark_column() -> Column {
        Column { nullable: true, ..col("_marked_at", "timestamp with time zone") }
    }

    const DEF: &str = "CREATE RULE mark AS\n    ON DELETE TO public.things DO INSTEAD  UPDATE things SET _marked_at = now()\n  WHERE (things.id = old.id);";

    #[test]
    fn claims_a_rule_of_the_claimed_shape() {
        let db = rule_db(mark_column());
        let found = claim_rules(&db, &[live(DEF)], &[claim()]);
        assert_eq!(found.len(), 1);
        let ClaimedRule { table, column, rule, .. } = &found[0].1;
        assert_eq!((table.as_str(), column.as_str(), rule.as_str()), ("things", "_marked_at", "mark"));

        let pulled = pull_with(&db, &[], &[found[0].1.clone()], &crate::dsl::Installed::new());
        assert!(pulled.schema.contains("@@ext.mark(\"marked_at\", map: \"_marked_at\", rule: \"mark\")"), "{}", pulled.schema);
        assert!(!pulled.schema.contains("_marked_at DateTime"), "the attribute adds the field:\n{}", pulled.schema);
        assert!(!pulled.schema.contains("// gap"), "{}", pulled.schema);
    }

    #[test]
    fn leaves_other_rules_alone() {
        let db = rule_db(mark_column());
        let other_shape = DEF.replace("things.id = old.id", "things.id = old.id AND things.id > 0");
        let other_column = DEF.replace("_marked_at", "id");
        let other_table = DEF.replace("things SET", "others SET");
        for def in [other_shape, other_column, other_table, DEF.replace("ON DELETE", "ON UPDATE")] {
            assert!(claim_rules(&db, &[live(&def)], &[claim()]).is_empty(), "{def}");
        }
        // a disabled rule does nothing: it is not claimed
        assert!(claim_rules(&db, &[LiveRule { enabled: false, ..live(DEF) }], &[claim()]).is_empty());
        // the rule name in the text must be the name of the rule
        assert!(claim_rules(&db, &[LiveRule { name: "other".into(), ..live(DEF) }], &[claim()]).is_empty());
        // the column must be a nullable timestamptz without a default
        for bad in [col("_marked_at", "timestamp with time zone"), Column { nullable: true, ..col("_marked_at", "bigint") }, Column { default: Some("now()".into()), ..mark_column() }] {
            assert!(claim_rules(&rule_db(bad), &[live(DEF)], &[claim()]).is_empty());
        }
    }

    fn trigger(name: &str, function: &str) -> crate::migrate::model::Trigger {
        crate::migrate::model::Trigger {
            name: name.into(), timing: TriggerTiming::After, events: vec![TriggerEvent::Update], update_of: vec![], for_each: ForEach::Row,
            when: None, function: function.into(), body: None, args: vec![], old_table: None, new_table: None, deferrable: None,
        }
    }

    fn index(name: &str, column: &str) -> crate::migrate::model::Index {
        let key = crate::migrate::model::IndexKey { column: Some(column.into()), expr: None, collation: None, opclass: None, desc: false, nulls: None };
        crate::migrate::model::Index { name: name.into(), unique: true, method: None, keys: vec![key], include: vec![], where_: None, with: vec![], nulls_not_distinct: false }
    }

    fn object_claim(attribute: &str, arguments: &[&str], triggers: &[&str], indexes: &[&str], columns: &[&str], tables: &[&str]) -> crate::behavior::ObjectClaim {
        let own = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        crate::behavior::ObjectClaim {
            attribute: attribute.into(), arguments: own(arguments), triggers: own(triggers), indexes: own(indexes), columns: own(columns), checks: vec![], tables: own(tables),
        }
    }

    fn bound(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn a_pattern_binds_each_placeholder_once() {
        let mut b = bound(&[("table", "posts")]);
        assert!(match_name("{table}_{of}_key", "posts_doc_id_key", &mut b));
        assert_eq!(b["of"], "doc_id");
        // a bound placeholder repeats the same text; a failed match binds nothing
        assert!(!match_name("{table}_{of}_key", "other_doc_id_key", &mut b));
        let mut b = bound(&[]);
        assert!(!match_name("a_{x}_b_{x}", "a_1_b_2", &mut b) && b.is_empty());
        assert!(match_name("a_{x}_b_{x}", "a_1_b_1", &mut b) && b["x"] == "1");
        // a placeholder takes at least one character, and no more than an identifier
        assert!(!match_name("a_{x}", "a_", &mut bound(&[])));
        assert!(!match_name("{x}_ins", "a-b_ins", &mut bound(&[])));
    }

    #[test]
    fn expands_the_arguments_of_a_claim() {
        let b = bound(&[("c", "_touched_at"), ("name", "audit_log")]);
        let field = |c: &str| c.trim_start_matches('_').to_owned();
        assert_eq!(expand_argument("{c:claimed}", &b, &field), "touched_at");
        assert_eq!(expand_argument("{c:map}", &b, &field), "map: \"_touched_at\"");
        assert_eq!(expand_argument("model: \"{name:pascal}\"", &b, &field), "model: \"AuditLog\"");
        assert_eq!(expand_argument("of: {c:field}", &b, &field), "of: touched_at");
        // a column whose field has the same name has no map argument
        assert_eq!(expand_argument("{x:map}", &bound(&[("x", "title")]), &field), "");
    }

    fn key(name: &str) -> crate::migrate::model::PrimaryKey {
        crate::migrate::model::PrimaryKey { name: name.into(), columns: vec!["id".into()] }
    }

    fn tracked_db() -> DbSchema {
        let mut posts = Table { name: "posts".into(), columns: vec![col("id", "bigint"), col("title", "text")], primary_key: Some(key("posts_pkey")), ..Default::default() };
        posts.triggers = vec![trigger("h_events_ins", "posts_h_events_ins"), trigger("h_events_upd", "posts_h_events_upd"), trigger("keep_me", "keep_fn")];
        let events = Table { name: "posts_events".into(), columns: vec![col("id", "bigint"), col("event", "jsonb")], primary_key: Some(key("posts_events_pkey")), ..Default::default() };
        let func = |n: &str| crate::migrate::model::Function {
            name: n.into(), args: String::new(), returns: "trigger".into(), language: "plpgsql".into(), body: "BEGIN RETURN NEW; END".into(), volatility: None, security_definer: false,
        };
        let mut db = DbSchema { dialect: Dialect::Postgres, tables: vec![posts, events], ..Default::default() };
        db.functions = vec![func("posts_h_events_ins"), func("posts_h_events_upd"), func("keep_fn")];
        db
    }

    #[test]
    fn claims_the_tables_and_triggers_of_an_attribute() {
        let db = tracked_db();
        let claim = object_claim("ext.track", &[], &["h_events_ins", "h_events_upd"], &[], &[], &["{table}_events"]);
        let found = claim_objects(&db, &[claim.clone()]);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].table.as_str(), found[0].tables.as_slice()), ("posts", &["posts_events".to_owned()][..]));
        let pulled = pull_claims(&db, &[], &[], &found, &crate::dsl::Installed::new());
        assert!(pulled.schema.contains("@@ext.track()"), "{}", pulled.schema);
        assert!(!pulled.schema.contains("posts_events") && !pulled.schema.contains("h_events_"), "{}", pulled.schema);
        // a trigger that the claim does not name stays, with its function; the functions of claimed triggers go
        assert!(pulled.schema.contains("@@trigger(keep_me"), "{}", pulled.schema);
        assert!(pulled.schema.contains("keep_fn") && !pulled.schema.contains("posts_h_events_ins"), "{}", pulled.schema);
        // a claim that lacks one of its objects claims nothing
        let mut missing = db.clone();
        missing.tables[0].triggers.remove(1);
        assert!(claim_objects(&missing, &[claim.clone()]).is_empty());
        let mut no_table = db.clone();
        no_table.tables.remove(1);
        assert!(claim_objects(&no_table, &[claim]).is_empty());
    }

    #[test]
    fn claims_columns_and_an_index_with_their_names() {
        let mut t = Table { name: "docs".into(), columns: vec![col("id", "bigint"), col("doc_id", "bigint"), col("version_number", "bigint"), col("note", "text")], primary_key: Some(key("docs_pkey")), ..Default::default() };
        t.indexes = vec![index("docs_doc_id_version_key", "doc_id"), index("docs_note_idx", "note")];
        let db = DbSchema { dialect: Dialect::Postgres, tables: vec![t], ..Default::default() };
        let claim = object_claim("ext.versions", &["of: {of:field}"], &[], &["{table}_{of}_version_key"], &["version_number"], &[]);
        let found = claim_objects(&db, &[claim]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bound["of"], "doc_id");
        let pulled = pull_claims(&db, &[], &[], &found, &crate::dsl::Installed::new());
        assert!(pulled.schema.contains("@@ext.versions(of: doc_id)"), "{}", pulled.schema);
        assert!(!pulled.schema.contains("version_number") && !pulled.schema.contains("docs_doc_id_version_key"), "{}", pulled.schema);
        assert!(pulled.schema.contains("docs_note_idx") || pulled.schema.contains("@@index"), "{}", pulled.schema);
    }

    #[test]
    fn a_claim_matches_one_table_once_for_each_set_of_objects() {
        let mut db = tracked_db();
        db.tables[0].triggers = ["events", "audit"].iter().flat_map(|n| [trigger(&format!("h_{n}_ins"), &format!("f_{n}_ins")), trigger(&format!("h_{n}_upd"), &format!("f_{n}_upd"))]).collect();
        let claim = object_claim("ext.track", &["model: \"{name:pascal}\""], &["h_{name}_ins", "h_{name}_upd"], &[], &[], &[]);
        let found = claim_objects(&db, &[claim]);
        // two trackers of one table: each match holds its own triggers
        let names: Vec<_> = found.iter().map(|o| (o.bound["name"].as_str(), o.triggers.clone())).collect();
        assert_eq!(names, [("events", vec!["h_events_ins".to_owned(), "h_events_upd".to_owned()]), ("audit", vec!["h_audit_ins".to_owned(), "h_audit_upd".to_owned()])]);
        let pulled = pull_claims(&db, &[], &[], &found, &crate::dsl::Installed::new());
        assert_eq!(pulled.schema.matches("@@ext.track(").count(), 2, "{}", pulled.schema);
        assert!(!pulled.schema.contains("@@trigger("), "{}", pulled.schema);
    }

    #[test]
    fn a_placeholder_takes_the_first_name_that_fits_and_the_claim_does_not_backtrack() {
        let table = |triggers: &[&str]| {
            let mut t = Table { name: "docs".into(), columns: vec![col("id", "bigint"), col("foo", "text")], primary_key: Some(key("docs_pkey")), ..Default::default() };
            t.triggers = triggers.iter().map(|n| trigger(n, "f")).collect();
            DbSchema { dialect: Dialect::Postgres, tables: vec![t], ..Default::default() }
        };
        let claim = object_claim("ext.touch", &[], &["upd_{c}"], &[], &["{c}"], &[]);
        // `upd_foo_root` comes first and binds `c` to `foo_root`, which is no column: the claim does not try `upd_foo`
        assert!(claim_objects(&table(&["upd_foo_root", "upd_foo"]), &[claim.clone()]).is_empty());
        let found = claim_objects(&table(&["upd_foo", "upd_foo_root"]), &[claim]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].bound["c"], "foo");
    }

    #[test]
    fn a_claim_with_no_trigger_index_or_column_claims_nothing() {
        let db = tracked_db();
        assert!(claim_objects(&db, &[object_claim("ext.none", &[], &[], &[], &[], &["{table}_events"])]).is_empty());
    }

    #[test]
    fn types_and_defaults() {
        let enums = HashMap::new();
        let t = |s| field_type(s, Dialect::Postgres, &enums).map(|(a, b, c)| (a, b, c));
        assert_eq!(t("character varying(200)"), Some(("String".into(), Some("@db.VarChar(200)".into()), false)));
        assert_eq!(t("numeric(10,2)"), Some(("Decimal".into(), Some("@db.Decimal(10, 2)".into()), false)));
        assert_eq!(t("text[]"), Some(("String".into(), Some("@db.Text".into()), true)));
        assert_eq!(t("timestamp(3) with time zone"), Some(("DateTime".into(), Some("@db.Timestamptz(3)".into()), false)));
        assert_eq!(t("uuid"), Some(("Uuid".into(), None, false)));
        assert_eq!(t("uuid[]"), Some(("Uuid".into(), None, true)));
        assert_eq!(t("date"), Some(("Date".into(), None, false)));
        assert_eq!(t("time without time zone"), Some(("Time".into(), None, false)));
        assert_eq!(t("time(3) without time zone"), Some(("Time".into(), Some("@db.Time(3)".into()), false)));
        assert_eq!(t("time with time zone"), Some(("Time".into(), Some("@db.Timetz".into()), false)));
        assert_eq!(t("time(3) with time zone[]"), Some(("Time".into(), Some("@db.Timetz(3)".into()), true)));
        assert_eq!(t("interval"), Some(("Duration".into(), None, false)));
        assert_eq!(t("interval(3)"), Some(("Duration".into(), None, false)));
        assert_eq!(t("interval day to second"), Some(("Duration".into(), None, false)));
        assert_eq!(t("interval(3) day to second"), Some(("Duration".into(), None, false)));
        assert_eq!(t("interval[]"), None);
        assert_eq!(t("interval year to month"), None);
        assert_eq!(t("interval(3) month"), None);
        assert!(interval_note("interval year to month", Dialect::Postgres, "t", "c").is_some_and(|n| n.contains("not a fixed number of microseconds")));
        assert!(interval_note("interval", Dialect::Postgres, "t", "c").is_none());
        assert!(interval_note("interval(3)", Dialect::Postgres, "t", "c").is_some_and(|n| n.contains("drops the precision")));
        assert!(interval_note("interval day to second", Dialect::Postgres, "t", "c").is_some());
        assert!(interval_note("INTEGER", Dialect::Sqlite, "t", "c").is_none());
        assert_eq!(field_type("INTEGER", Dialect::Sqlite, &enums), Some(("BigInt".into(), None, false)));
        assert_eq!(t("bytea"), Some(("Bytes".into(), None, false)));
        assert_eq!(t("bytea[]"), None);
        assert_eq!(field_type("BLOB", Dialect::Sqlite, &enums), Some(("Bytes".into(), None, false)));
        let k = |ty| FieldKind { ty, array: false, enum_values: None };
        assert_eq!(default_attr("'x''y'::character varying", &k("String")), "@default(\"x'y\")");
        assert_eq!(default_attr("'-1'::integer", &k("Int")), "@default(-1)");
        assert_eq!(default_attr("0", &k("Int")), "@default(0)");
        assert_eq!(default_attr("gen_random_uuid()", &k("String")), "@default(dbgenerated(\"gen_random_uuid()\"))");
        for ty in ["DateTime", "Date", "Time"] {
            assert_eq!(default_attr("now()", &k(ty)), "@default(now())");
        }
        assert_eq!(default_attr("'2026-01-02'::date", &k("Date")), "@default(\"2026-01-02\")");
        assert_eq!(default_attr("'00000000-0000-0000-0000-000000000000'::uuid", &k("Uuid")), "@default(\"00000000-0000-0000-0000-000000000000\")");
    }

    #[test]
    fn writes_models_and_relations() {
        let mut users = Table { name: "users".into(), columns: vec![col("id", "bigint")], ..Default::default() };
        users.columns[0].identity = true;
        users.primary_key = Some(PrimaryKey { name: "users_pkey".into(), columns: vec!["id".into()] });
        let mut posts = Table { name: "blog_post".into(), columns: vec![col("id", "bigint"), col("author_id", "bigint")], ..Default::default() };
        posts.primary_key = Some(PrimaryKey { name: "blog_post_pkey".into(), columns: vec!["id".into()] });
        posts.foreign_keys.push(ForeignKey {
            name: "blog_post_author_id_fk".into(),
            columns: vec!["author_id".into()],
            ref_table: "users".into(),
            ref_columns: vec!["id".into()],
            on_delete: Some(OnDelete::Cascade),
            on_update: None,
            deferrable: Some(Deferrable::Deferred),
        });
        let db = DbSchema { tables: vec![posts, users], version: 1, ..Default::default() };
        let out = pull(&db, &[]).schema;
        assert!(out.contains("model BlogPost {"), "{out}");
        assert!(out.contains("@@map(\"blog_post\")"), "{out}");
        assert!(out.contains("author Users @relation(fields: [author_id], references: [id], onDelete: Cascade, deferrable: deferred, map: \"blog_post_author_id_fk\")"), "{out}");
        assert!(out.contains("blog_post_set BlogPost[]"), "{out}");
        assert!(out.contains("id BigInt @id @default(autoincrement())"), "{out}");
    }

    #[test]
    fn a_pulled_name_does_not_hide_the_date_time_and_uuid_types() {
        let mut day = Table { name: "date".into(), columns: vec![col("id", "uuid"), col("born", "date"), col("Time", "time without time zone")], ..Default::default() };
        day.primary_key = Some(PrimaryKey { name: "date_pkey".into(), columns: vec!["id".into()] });
        let enums = vec![crate::migrate::model::EnumType { name: "Uuid".into(), values: vec!["Date".into()], comment: None }];
        let out = pull(&DbSchema { tables: vec![day], enums, version: 1, ..Default::default() }, &[]).schema;
        for line in ["model Date2 {", "id Uuid @id", "born Date\n", "Time Time\n", "enum Uuid2 {", "  Date\n"] {
            assert!(out.contains(line), "{line}: {out}");
        }
        crate::dsl::compile(&out, None).unwrap_or_else(|e| panic!("{e}\n{out}"));
    }

    #[test]
    fn an_enum_with_the_name_of_a_postgres_type_is_a_gap() {
        let columns = vec![col("id", "bigint"), col("born", "date"), col("kind", "\"date\""), col("kinds", "\"date\"[]"), col("mood", "\"Date\"")];
        let mut t = Table { name: "t".into(), columns, ..Default::default() };
        t.primary_key = Some(PrimaryKey { name: "t_pkey".into(), columns: vec!["id".into()] });
        let enums = ["date", "Date"].map(|name| crate::migrate::model::EnumType { name: name.into(), values: vec!["a".into()], comment: None }).into();
        let out = pull(&DbSchema { tables: vec![t], enums, version: 1, ..Default::default() }, &[]);
        assert!(out.schema.contains("born Date\n") && out.schema.contains("mood Date2\n") && out.schema.contains("@@map(\"Date\")"), "{}", out.schema);
        for gap in ["enum date has the name of a type of PostgreSQL", "column t.kind has type \"date\"", "column t.kinds has type \"date\"[]"] {
            assert!(out.gaps.iter().any(|g| g.contains(gap)), "{gap}: {:?}", out.gaps);
        }
        crate::dsl::compile(&out.schema, None).unwrap_or_else(|e| panic!("{e}\n{}", out.schema));
    }

    /// A Django-made pair of tables: non-default constraint and index names, a check per column.
    fn django_db(managed: bool, dialect: Dialect) -> DbSchema {
        let pg = dialect == Dialect::Postgres;
        let text = |len: bool| if !pg { "TEXT" } else if len { "character varying(20)" } else { "text" };
        let mut author = Table { name: "blog_author".into(), managed, columns: vec![col("id", if pg { "bigint" } else { "integer" })], ..Default::default() };
        author.primary_key = Some(PrimaryKey { name: "blog_author_pkey".into(), columns: vec!["id".into()] });
        let mut post = Table {
            name: "blog_post".into(),
            managed,
            columns: vec![col("id", if pg { "bigint" } else { "integer" }), col("author_id", if pg { "bigint" } else { "integer" }), col("status", text(true)), col("kind", text(false)), col("rank", if pg { "bigint" } else { "integer" }), col("score", "integer"), col("title", text(true))],
            ..Default::default()
        };
        post.primary_key = Some(PrimaryKey { name: "blog_post_pkey".into(), columns: vec!["id".into()] });
        post.foreign_keys.push(ForeignKey {
            name: "blog_post_author_id_9f3a_fk_blog_author_id".into(),
            columns: vec!["author_id".into()],
            ref_table: "blog_author".into(),
            ref_columns: vec!["id".into()],
            on_delete: None,
            on_update: None,
            deferrable: Some(Deferrable::Deferred),
        });
        post.uniques.push(Unique { name: "blog_post_title_kind_7c1d_uniq".into(), columns: vec!["title".into(), "kind".into()], nulls_not_distinct: true, deferrable: None });
        post.uniques.push(Unique { name: "blog_post_title_0a2b_uniq".into(), columns: vec!["title".into()], nulls_not_distinct: false, deferrable: Some(Deferrable::Deferred) });
        let key = |c: &str| IndexKey { column: Some(c.into()), expr: None, collation: None, opclass: None, desc: false, nulls: None };
        let index = |name: &str, c: &str| Index { name: name.into(), unique: false, method: None, keys: vec![key(c)], include: vec![], where_: None, with: vec![], nulls_not_distinct: false };
        post.indexes.push(index("blog_post_status_5e_like", "status"));
        post.indexes.push(index("blog_post_status_other", "status"));
        let (status, kind) = if pg {
            ("((status)::text = ANY ((ARRAY['draft'::character varying, 'in review'::character varying])::text[]))", "(kind <> ''::text)")
        } else {
            ("\"status\" IN ('draft', 'in review')", "kind <> ''")
        };
        for (name, expr) in [("blog_post_status_check", status), ("blog_post_kind_nonempty", kind), ("blog_post_kind_short", "(length(kind) < 9)"), ("blog_post_rank_in", if pg { "(rank = ANY (ARRAY[(1)::bigint, (10)::bigint, (-1)::bigint]))" } else { "rank IN (1, 10, -1)" }), ("blog_post_score_range", "((score >= 0) AND (score <= 5))"), ("blog_post_both", "(title <> kind)")] {
            post.checks.push(crate::migrate::model::Check { name: name.into(), expr: expr.into() });
        }
        DbSchema { tables: vec![post, author], dialect, version: 1, ..Default::default() }
    }

    #[test]
    fn an_unmanaged_model_keeps_no_ddl_only_argument_and_turns_checks_into_enums() {
        let out = pull(&django_db(false, Dialect::Postgres), &[]).schema;
        assert!(out.contains("author BlogAuthor @relation(fields: [author_id], references: [id])"), "{out}");
        assert!(out.contains("enum BlogPostStatus {\n  draft\n  in_review @map(\"in review\")\n  @@storage(text)\n}"), "{out}");
        assert!(out.contains("enum BlogPostRank {\n  V1 @value(1)\n  V10 @value(10)\n  VMinus1 @value(-1)\n  @@storage(int)\n}"), "{out}");
        assert!(out.contains("status BlogPostStatus @db.VarChar(20)"), "{out}");
        assert!(out.contains("rank BlogPostRank @db.BigInt"), "{out}");
        assert!(out.contains("kind String @db.Text @check(raw(\"(kind <> ''::text)\"))"), "{out}");
        assert!(out.contains("score Int @check(((((score >= 0)) & ((score <= 5)))))"), "{out}");
        assert!(out.contains("title String @unique @db.VarChar(20)"), "{out}");
        assert!(out.contains("@@unique([title, kind])\n"), "{out}");
        assert!(out.contains("@@index([status])\n"), "{out}");
        assert!(out.contains("@@index([status], name: \"blog_post_status_other\")"), "{out}");
        assert!(out.contains("@@check(raw(\"(length(kind) < 9)\"))"), "{out}");
        assert!(out.contains("@@check(((title != kind)))"), "{out}");
        for gone in ["map:", "deferrable", "blog_post_status_check", "_uniq", "name: \"blog_post_kind", "blog_post_pkey", "@label", "@@label", "nulls_not_distinct"] {
            assert!(!out.contains(gone), "{gone}\n{out}");
        }
        assert!(crate::dsl::compile_installed_with_overrides(&out, None, &Default::default(), &Default::default()).is_ok(), "{out}");
    }

    #[test]
    fn an_unmanaged_sqlite_model_reads_its_checks_the_same_way() {
        let out = pull(&django_db(false, Dialect::Sqlite), &[]).schema;
        assert!(out.contains("status BlogPostStatus\n") || out.contains("status BlogPostStatus "), "{out}");
        assert!(out.contains("enum BlogPostRank {"), "{out}");
        assert!(out.contains("@@storage(int)"), "{out}");
        assert!(!out.contains("@db."), "{out}");
    }

    fn checked_table(checks: &[&str], extra: &[Column]) -> DbSchema {
        let mut columns = vec![col("id", "bigint"), col("status", "text")];
        columns.extend_from_slice(extra);
        let mut t = Table { name: "item".into(), managed: false, columns, ..Default::default() };
        t.primary_key = Some(PrimaryKey { name: "item_pkey".into(), columns: vec!["id".into()] });
        for (i, expr) in checks.iter().enumerate() {
            t.checks.push(crate::migrate::model::Check { name: format!("c{i}"), expr: (*expr).into() });
        }
        DbSchema { tables: vec![t], dialect: Dialect::Postgres, version: 1, ..Default::default() }
    }

    #[test]
    fn a_list_check_makes_an_enum_whatever_the_order_of_the_checks() {
        for checks in [["status <> ''", "status IN ('a', 'b')"], ["status IN ('a', 'b')", "status <> ''"]] {
            let out = pull(&checked_table(&checks, &[]), &[]).schema;
            assert!(out.contains("enum ItemStatus {"), "{checks:?}\n{out}");
            assert!(out.contains("status ItemStatus @db.Text @check((status != \"\"))"), "{checks:?}\n{out}");
            assert!(!out.contains("@@check"), "{checks:?}\n{out}");
        }
    }

    #[test]
    fn a_check_that_names_a_left_out_column_is_a_gap_and_not_an_attribute() {
        let db = checked_table(&["tag IS NOT NULL", "(tag IS NULL) OR (status <> '')"], &[col("tag", "tsvector")]);
        let pulled = pull(&db, &[]);
        let code: String = pulled.schema.lines().filter(|l| !l.starts_with("//")).collect();
        assert!(!code.contains("@@check") && !code.contains("tag"), "{}", pulled.schema);
        assert_eq!(pulled.gaps.iter().filter(|g| g.contains("uses a column that is left out")).count(), 2, "{:?}", pulled.gaps);
        assert!(crate::dsl::compile_installed_with_overrides(&pulled.schema, None, &Default::default(), &Default::default()).is_ok(), "{}", pulled.schema);
    }

    #[test]
    fn a_managed_model_keeps_its_names_and_checks() {
        let out = pull(&django_db(true, Dialect::Postgres), &[]).schema;
        assert!(out.contains("map: \"blog_post_author_id_9f3a_fk_blog_author_id\")"), "{out}");
        assert!(out.contains("deferrable: deferred"), "{out}");
        assert!(out.contains("nulls_not_distinct: true"), "{out}");
        assert!(out.contains("@@check(raw(\"(kind <> ''::text)\"), name: \"blog_post_kind_nonempty\")"), "{out}");
        assert!(out.contains("@@index([status], name: \"blog_post_status_5e_like\")"), "{out}");
        assert!(!out.contains("enum BlogPostStatus"), "{out}");
    }

    #[test]
    fn writes_composite_keys() {
        let mut items = Table { name: "item".into(), columns: vec![col("shop", "bigint"), col("id", "bigint")], ..Default::default() };
        items.primary_key = Some(PrimaryKey { name: "item_key".into(), columns: vec!["shop".into(), "id".into()] });
        let mut lines = Table { name: "line".into(), columns: vec![col("id", "bigint"), col("shop", "bigint"), col("item_id", "bigint")], ..Default::default() };
        lines.primary_key = Some(PrimaryKey { name: "line_pkey".into(), columns: vec!["id".into()] });
        lines.foreign_keys.push(ForeignKey {
            name: "line_shop_item_id_fkey".into(),
            columns: vec!["shop".into(), "item_id".into()],
            ref_table: "item".into(),
            ref_columns: vec!["shop".into(), "id".into()],
            on_delete: None,
            on_update: None,
            deferrable: None,
        });
        let db = DbSchema { tables: vec![items, lines], version: 1, ..Default::default() };
        let pulled = pull(&db, &[]);
        let out = &pulled.schema;
        assert!(pulled.gaps.is_empty(), "{:?}", pulled.gaps);
        assert!(out.contains("@@id([shop, id], map: \"item_key\")"), "{out}");
        assert!(out.contains("item Item @relation(fields: [shop, item_id], references: [shop, id])"), "{out}");
        let ir = crate::dsl::compile(out, None).unwrap();
        assert_eq!(ir.models[0].primary_key, ["shop", "id"]);
        assert_eq!(ir.models[0].pk_name.as_deref(), Some("item_key"));
    }
}

fn partition_attr(m: &ModelOut<'_>, key: &str) -> String {
    let (strategy, keys) = key.split_once(" (").unwrap_or((key, ""));
    let keys = keys.strip_suffix(')').unwrap_or(keys);
    let keys = crate::partition::split_sql(keys).into_iter().map(|k| {
        let column = k.strip_prefix('"').and_then(|k| k.strip_suffix('"')).map(|k| k.replace("\"\"", "\"")).unwrap_or_else(|| k.to_owned());
        if m.fields.contains_key(&column) { m.field(&column) } else { format!("sql({})", quoted(k)) }
    }).collect::<Vec<_>>().join(", ");
    format!("@@partition({}: [{keys}])", strategy.to_lowercase())
}

fn partition_props(bound: &str) -> String {
    let values = |s: &str| crate::partition::split_sql(s).into_iter().map(|v| {
        if let Some((s, _)) = sql_string(v) { quoted(&s) }
        else if v == "MINVALUE" || v == "MAXVALUE" || is_number(v) { v.to_owned() }
        else { format!("sql({})", quoted(v)) }
    }).collect::<Vec<_>>().join(", ");
    if bound == "DEFAULT" { return "default = true\n".into(); }
    if let Some(v) = bound.strip_prefix("FOR VALUES IN (").and_then(|v| v.strip_suffix(')')) { return format!("values = [{}]\n", values(v)); }
    if let Some(v) = bound.strip_prefix("FOR VALUES FROM (").and_then(|v| v.strip_suffix(')')) {
        if let Some((from, to)) = v.split_once(") TO (") { return format!("from = [{}]\nto = [{}]\n", values(from), values(to)); }
    }
    if let Some(v) = bound.strip_prefix("FOR VALUES WITH (").and_then(|v| v.strip_suffix(')')) {
        if let Some((m, r)) = v.split_once(", remainder ") { return format!("modulus = {}\nremainder = {r}\n", m.trim_start_matches("modulus ")); }
    }
    format!("// Unsupported bound: {bound}\n")
}
