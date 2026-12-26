//! Syntax tree -> schema IR.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::expr::{Context, Diagnostic, Span};
use crate::model_ref::Identity as _;
use super::syntax::{err, Args, Attr, EnumDecl, Item, Member, ModelDecl, Path, Pos, Props, Result, TypeRef, Value};
use crate::behavior::ArgumentKind;
use crate::ext::{ExtensionDef, TypeDef};
use crate::ir::{
    ClientCall, ClientDefaultIr, ColType, ConstraintIr, Deferrable, EnumIr, EnumStorage, EnumValueIr, ExcludeElementIr, ExtensionIr, FieldIr,
    ChangeIr, ChangeKind, ForEach, FunctionIr, GeneratedIr, IndexColumnIr, IndexIr, ModelIr, Nulls, OnDelete, RelKind, RelationIr, SchemaIr,
    ThroughIr, TriggerEvent, TriggerIr, TriggerTiming, PartitionIr, PartitionKeyIr, SqlViewIr,
};
use crate::migrate::pg::ident;

mod nested;
mod unions;
pub(super) use unions::refuse_foreign_forms;
use nested::Paths;
#[cfg(test)]
mod tests;

/// Reads the named arguments of one attribute, rejecting unknown or repeated ones.
struct Named<'a> {
    what: String,
    pos: Pos,
    args: &'a Args,
    used: HashSet<&'a str>,
}

impl<'a> Named<'a> {
    fn new(what: impl Into<String>, args: &'a Args) -> Self {
        Named { what: what.into(), pos: args.pos, args, used: HashSet::new() }
    }

    fn get(&mut self, key: &'a str) -> Option<(Pos, &'a Value)> {
        self.args.named.iter().find(|(k, _, _)| k == key).map(|(k, p, v)| {
            self.used.insert(k.as_str());
            (*p, v)
        })
    }

    /// The source extent (start and length) of the value of `key`; the position of the key when
    /// `named_values` has no entry for it.
    fn extent(&self, key: &str) -> Option<Pos> {
        let i = self.args.named.iter().position(|(k, _, _)| k == key)?;
        Some(self.args.named_values.get(i).copied().unwrap_or(self.args.named[i].1))
    }

    fn str(&mut self, key: &'a str) -> Result<Option<String>> {
        match self.get(key) {
            None => Ok(None),
            Some((_, Value::Str(s))) => Ok(Some(s.clone())),
            Some((p, _)) => err(p, format!("{}: {key} must be a string", self.what)),
        }
    }

    /// A bare name or a string.
    fn name(&mut self, key: &'a str) -> Result<Option<String>> {
        match self.get(key) {
            None => Ok(None),
            Some((p, v)) => Ok(Some(name_of(p, v, &format!("{}: {key}", self.what))?)),
        }
    }

    /// The database name of an index or constraint: `name:` or Prisma's `map:`.
    fn db_name(&mut self) -> Result<Option<String>> {
        match (self.str("name")?, self.str("map")?) {
            (Some(_), Some(_)) => err(self.pos, format!("{}: give name: or map:, not both", self.what)),
            (a, b) => Ok(a.or(b)),
        }
    }

    fn bool(&mut self, key: &'a str) -> Result<bool> {
        match self.get(key) {
            None => Ok(false),
            Some((_, Value::Bool(b))) => Ok(*b),
            Some((p, _)) => err(p, format!("{}: {key} must be true or false", self.what)),
        }
    }

    fn names(&mut self, key: &'a str) -> Result<Vec<String>> {
        match self.get(key) {
            None => Ok(vec![]),
            Some((_, Value::List(items))) => items.iter().map(|(p, v)| name_of(*p, v, &self.what)).collect(),
            Some((p, v)) => Ok(vec![name_of(p, v, &self.what)?]),
        }
    }

    fn finish(self) -> Result<()> {
        if let Some((k, p, _)) = self.args.named.iter().find(|(k, _, _)| !self.used.contains(k.as_str())) {
            return err(*p, format!("{}: unknown argument `{k}`", self.what));
        }
        Ok(())
    }

    fn no_positional(&self) -> Result<()> {
        match self.args.positional.first() {
            Some((p, _)) => err(*p, format!("{} takes no positional arguments", self.what)),
            None => Ok(()),
        }
    }
}

fn name_of(pos: Pos, v: &Value, what: &str) -> Result<String> {
    match v {
        Value::Path(p, None) if p.len() == 1 => Ok(p[0].clone()),
        Value::Str(s) => Ok(s.clone()),
        _ => err(pos, format!("{what}: expected a name")),
    }
}

/// `"..."` or `raw("...")`.
fn raw_sql(pos: Pos, v: &Value, what: &str) -> Result<String> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        Value::Path(p, Some(args)) if p.len() == 1 && p[0] == "raw" => match args.positional.as_slice() {
            [(_, Value::Str(s))] if args.named.is_empty() => Ok(s.clone()),
            _ => err(pos, format!("{what}: raw(\"...\") takes one string")),
        },
        _ => err(pos, format!("{what}: expected SQL as \"...\" or raw(\"...\")")),
    }
}

/// A call `name(...)` with one string argument, e.g. `dbgenerated("now()")`.
fn call_str<'v>(v: &'v Value, name: &str) -> Option<std::result::Result<&'v str, ()>> {
    match v {
        Value::Path(p, args) if p.len() == 1 && p[0] == name => Some(match args.as_ref().map(|a| (a.positional.as_slice(), a.named.len())) {
            Some(([(_, Value::Str(s))], 0)) => Ok(s.as_str()),
            _ => Err(()),
        }),
        _ => None,
    }
}

/// A type or storage-parameter argument as SQL text.
fn sql_text(pos: Pos, v: &Value) -> Result<String> {
    match v {
        Value::Num(n) => Ok(n.clone()),
        Value::Str(s) => Ok(s.clone()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Path(p, None) => Ok(p.join(".")),
        _ => err(pos, "expected a number, name or string"),
    }
}

const ONE_CLIENT_DEFAULT: &str = "a field takes one client default: @client_default(...) or @default(uuid())";

/// A client default literal in its stored form: enum values for member names, JSON
/// text parsed for a Json field.
fn literal(pos: Pos, v: &Value, f: &FieldIr, enum_ir: Option<&EnumIr>, what: &str) -> Result<serde_json::Value> {
    let member = |pos: Pos, v: &Value| -> Result<serde_json::Value> {
        let e = enum_ir.expect("enum field");
        let n = name_of(pos, v, what)?;
        match e.values.iter().find(|x| x.name == n) {
            Some(x) => Ok(x.value.clone()),
            None => err(pos, format!("{what}: {} has no value {n}", e.name)),
        }
    };
    match v {
        Value::Path(p, None) if p.len() == 1 && enum_ir.is_some() => member(pos, v),
        Value::List(items) if f.array && enum_ir.is_some() => {
            Ok(serde_json::Value::Array(items.iter().map(|(p, v)| member(*p, v)).collect::<Result<_>>()?))
        }
        Value::Str(_) if enum_ir.is_some() => err(pos, format!("{what}: @client_default on an enum field names a member, such as {}, not a string", enum_ir.and_then(|e| e.values.first()).map_or("ACTIVE", |m| m.name.as_str()))),
        Value::Str(s) if f.ty == ColType::Json && !f.array => serde_json::from_str(s)
            .map_err(|e| super::syntax::Error { pos, msg: format!("{what}: @client_default on a Json field is JSON text: {e}") }),
        Value::Path(p, _) => err(pos, format!("{what}: @client_default takes a literal, uuid(), uuid7() or now(), not {}", p.join("."))),
        // A JSON number is an f64; a Decimal keeps every digit as text.
        Value::Num(n) if f.ty == ColType::Decimal => Ok(serde_json::Value::String(n.clone())),
        Value::List(items) if f.ty == ColType::Decimal => {
            Ok(serde_json::Value::Array(items.iter().map(|(p, v)| literal(*p, v, f, enum_ir, what)).collect::<Result<_>>()?))
        }
        v => json_of(pos, v),
    }
}

/// The digits of a Decimal literal, or of each element of a list, as the DSL wrote them.
fn decimal_text(v: &Value) -> Option<serde_json::Value> {
    match v {
        Value::Num(n) => Some(serde_json::Value::String(n.clone())),
        Value::List(items) => items.iter().map(|(_, v)| decimal_text(v)).collect::<Option<Vec<_>>>().map(serde_json::Value::Array),
        _ => None,
    }
}

fn json_of(pos: Pos, v: &Value) -> Result<serde_json::Value> {
    Ok(match v {
        Value::Str(s) => serde_json::Value::String(s.clone()),
        Value::Bool(b) => serde_json::Value::Bool(*b),
        Value::Num(n) => serde_json::from_str(n).map_err(|e| super::syntax::Error { pos, msg: e.to_string() })?,
        Value::List(items) => serde_json::Value::Array(items.iter().map(|(p, v)| json_of(*p, v)).collect::<Result<_>>()?),
        Value::Object(_) | Value::Path(..) | Value::Binary(..) | Value::Not(..) | Value::Neg(..) | Value::Method(..) => {
            return err(pos, "expected a literal")
        }
        Value::Desc(inner) => {
            let name = match &inner.1 { Value::Path(p, _) => p.join("."), _ => "field".into() };
            return err(pos, format!("`-{name}` (descending) only goes in an index key list; elsewhere quote it: \"-{name}\""));
        }
    })
}

fn deferrable(n: &mut Named<'_>) -> Result<Option<Deferrable>> {
    let pos = n.pos;
    Ok(match n.name("deferrable")?.as_deref() {
        None => None,
        Some("immediate") => Some(Deferrable::Immediate),
        Some("deferred") => Some(Deferrable::Deferred),
        Some(other) => return err(pos, format!("deferrable must be immediate or deferred, not {other}")),
    })
}

fn action(pos: Pos, s: &str) -> Result<OnDelete> {
    Ok(match s {
        "Cascade" => OnDelete::Cascade,
        "SetNull" => OnDelete::SetNull,
        "SetDefault" => OnDelete::SetDefault,
        "Restrict" => OnDelete::Restrict,
        "NoAction" => OnDelete::NoAction,
        _ => return err(pos, format!("unknown referential action {s}; use Cascade, SetNull, SetDefault, Restrict or NoAction")),
    })
}

/// Prisma's scalar types, and `Date`, `Time` and `Uuid`.
fn builtin_type(name: &str) -> Option<ColType> {
    Some(match name {
        "BigInt" => ColType::BigInt,
        "Int" => ColType::Int,
        "Float" => ColType::Float,
        "Boolean" => ColType::Bool,
        "String" => ColType::String,
        "DateTime" => ColType::DateTime,
        "Json" => ColType::Json,
        "Decimal" => ColType::Decimal,
        "Bytes" => ColType::Bytes,
        "Duration" => ColType::Duration,
        "Date" => ColType::Date,
        "Time" => ColType::Time,
        "Uuid" => ColType::Uuid,
        _ => return None,
    })
}

/// Prisma's Postgres native types: `X` of `@db.X`, the field type that takes it, its SQL type, and whether the field type
/// already maps to that SQL type. `Citext` has no SQL type here: only a `String` field takes it, with the extension `citext`.
const NATIVE_TYPES: &[(&str, &str, Option<&str>, bool)] = &[
    ("Text", "String", Some("text"), false),
    ("VarChar", "String", Some("varchar"), false),
    ("Char", "String", Some("char"), false),
    ("Bit", "String", Some("bit"), false),
    ("VarBit", "String", Some("varbit"), false),
    ("Xml", "String", Some("xml"), false),
    ("Inet", "String", Some("inet"), false),
    ("Citext", "String", None, false),
    ("Uuid", "Uuid", Some("uuid"), false),
    ("Boolean", "Boolean", Some("boolean"), true),
    ("Integer", "Int", Some("integer"), true),
    ("SmallInt", "Int", Some("smallint"), false),
    ("Oid", "Int", Some("oid"), false),
    ("BigInt", "BigInt", Some("bigint"), true),
    ("DoublePrecision", "Float", Some("double precision"), true),
    ("Real", "Float", Some("real"), false),
    ("Decimal", "Decimal", Some("numeric"), true),
    ("Money", "Decimal", Some("money"), false),
    ("Timestamp", "DateTime", Some("timestamp"), false),
    ("Timestamptz", "DateTime", Some("timestamptz"), true),
    ("Date", "Date", Some("date"), false),
    ("Time", "Time", Some("time"), false),
    ("Timetz", "Time", Some("timetz"), false),
    ("Json", "Json", Some("json"), false),
    ("JsonB", "Json", Some("jsonb"), true),
    ("ByteA", "Bytes", Some("bytea"), true),
];

/// The field type that takes `@db.{db}`, for an error message.
fn field_type_of(db: &str) -> Option<&'static str> {
    NATIVE_TYPES.iter().find(|(name, ..)| *name == db).map(|(_, field, ..)| *field)
}

/// `@db.{name}` as SQL, and whether it is the SQL type that the field type `ty` already maps to.
fn native_type(name: &str, ty: ColType) -> Option<(&'static str, bool)> {
    let (_, field, sql, same) = NATIVE_TYPES.iter().find(|(db, ..)| *db == name)?;
    Some(((*sql)?, *same && builtin_type(field) == Some(ty)))
}

/// A native expression of a check, filter or key. It waits until every model is lowered, so it can name any field.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct PendingExpr {
    model: String,
    context: Context,
    pos: Pos,
    value: Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    members: super::expr::Members,
}

/// The native expressions of one schema, and the warnings found while lowering.
#[derive(Default)]
struct Pendings {
    list: RefCell<Vec<PendingExpr>>,
    warnings: RefCell<Vec<Diagnostic>>,
}

/// The first character of the text that stands in an IR slot for a pending expression.
const MARK: char = '\u{1}';

/// The first character of a slot text that carries its own expression, so a stored schema holds the expression and not an index of a list.
const PORTABLE: char = '\u{2}';

/// Whether the text of a slot in a logical schema is an expression that the compiler renders for each dialect.
pub(crate) fn is_native_slot(text: &str) -> bool {
    text.starts_with(PORTABLE)
}

/// The expression in the text of a native slot.
fn native_slot(text: &str) -> Option<serde_json::Value> {
    text.strip_prefix(PORTABLE).and_then(|json| serde_json::from_str(json).ok())
}

/// Whether a source expression names `member` as a bare name.
fn names_bare(source: &serde_json::Value, member: &str) -> bool {
    use serde_json::Value as Json;
    match source {
        Json::Object(o) => names_bare_in(o, member),
        Json::Array(list) => list.iter().any(|v| names_bare(v, member)),
        _ => false,
    }
}

fn names_bare_in(source: &serde_json::Map<String, serde_json::Value>, member: &str) -> bool {
    use serde_json::Value as Json;
    match (source.get("names").and_then(Json::as_array), source.get("text").and_then(Json::as_str)) {
        (Some(path), _) => matches!(path.as_slice(), [one] if one == member),
        (_, Some(text)) => text.split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == member),
        _ => source.values().any(|v| names_bare(v, member)),
    }
}

/// An expression in the JSON of a state or an operation.
pub(crate) enum Expression<'a> {
    /// The text of a native slot, and the expression that it holds.
    Slot(&'a mut serde_json::Value, serde_json::Value),
    /// The object at [`super::EXPRESSION_KEY`], in an argument of an attribute.
    Argument(&'a mut serde_json::Map<String, serde_json::Value>),
}

/// Calls `visit` on each expression in `value`. It does not go into an expression.
pub(crate) fn walk_expressions(value: &mut serde_json::Value, visit: &mut dyn FnMut(Expression<'_>)) {
    use serde_json::Value as Json;
    match value {
        Json::String(text) => if let Some(expression) = native_slot(text) { visit(Expression::Slot(value, expression)); },
        Json::Array(list) => list.iter_mut().for_each(|v| walk_expressions(v, visit)),
        Json::Object(o) => match o.get_mut(super::EXPRESSION_KEY).and_then(Json::as_object_mut) {
            Some(expression) => visit(Expression::Argument(expression)),
            None => o.values_mut().for_each(|v| walk_expressions(v, visit)),
        },
        _ => {}
    }
}

/// Whether an expression in a state value or an operation payload names one of `members` of an enum, or carries the stored values of that enum.
/// It does not change `value`.
pub(crate) fn names_enum(value: &mut serde_json::Value, enum_name: &str, members: &std::collections::BTreeSet<String>) -> bool {
    use serde_json::Value as Json;
    let mut found = false;
    walk_expressions(value, &mut |expression| {
        let (carried, bare) = match &expression {
            Expression::Slot(_, source) => (source.get("members"), members.iter().any(|m| names_bare(source, m))),
            Expression::Argument(source) => (source.get("members"), members.iter().any(|m| names_bare_in(source, m))),
        };
        found |= bare || carried.and_then(Json::as_object).is_some_and(|m| m.contains_key(enum_name));
    });
    found
}

/// Records in each expression of `state` the stored values of the members of `enum_name` that it names; an empty `stored` removes them.
/// It matches bare names, so a field with the name of a member also gets an entry, which no lowering reads.
pub(crate) fn carry_members(state: &mut serde_json::Value, enum_name: &str, stored: &BTreeMap<String, serde_json::Value>) {
    let update = |members: &mut super::expr::Members, names: &dyn Fn(&str) -> bool| {
        let named: BTreeMap<_, _> = stored.iter().filter(|(member, _)| names(member)).map(|(m, v)| (m.clone(), v.clone())).collect();
        if named.is_empty() { members.remove(enum_name); } else { members.insert(enum_name.to_owned(), named); }
    };
    walk_expressions(state, &mut |expression| match expression {
        Expression::Slot(slot, source) => {
            let Ok(mut e) = serde_json::from_value::<PendingExpr>(source.clone()) else { return };
            update(&mut e.members, &|member| names_bare(&source["value"], member));
            *slot = format!("{PORTABLE}{}", serde_json::to_string(&e).expect("an expression serializes")).into();
        }
        Expression::Argument(marker) => {
            let mut members = marker.get("members").and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or_default();
            update(&mut members, &|member| names_bare_in(marker, member));
            if members.is_empty() { marker.remove("members"); } else { marker.insert("members".into(), serde_json::json!(members)); }
        }
    });
}

impl Pendings {
    /// The text that stands in the IR for the expression until `resolve_pending` replaces it.
    fn defer(&self, model: &str, context: Context, pos: Pos, value: &Value) -> String {
        let mut list = self.list.borrow_mut();
        list.push(PendingExpr { model: model.to_owned(), context, pos, value: value.clone(), members: Default::default() });
        format!("{MARK}{}", list.len() - 1)
    }

    fn warn(&self, pos: Pos, message: String) {
        let span = Span { line: pos.line, column: pos.col, len: pos.len.max(1) };
        self.warnings.borrow_mut().push(Diagnostic { span, message });
    }
}

/// The SQL of a check or an index filter. A plain string warns and stays as written, `raw("...")`
/// stays as written, and any other value is a native expression. `pos` is the extent of `v`.
fn expression(pending: Option<&Pendings>, model: &str, context: Context, what: &str, pos: Pos, v: &Value) -> Result<String> {
    match v {
        Value::Str(s) => {
            if let Some(pending) = pending {
                pending.warn(pos, format!("{what}: this SQL text is not checked; write raw(\"...\") to keep it as SQL, or write a native expression"));
            }
            Ok(s.clone())
        }
        Value::Path(path, Some(_)) if path.as_slice() == ["raw"] => raw_sql(pos, v, what),
        _ => match pending {
            Some(pending) => Ok(pending.defer(model, context, pos, v)),
            None => err(pos, format!("{what}: a native expression is not available here; write raw(\"...\")")),
        },
    }
}

const FIELD_ATTRS: &str = "@id, @unique, @default, @client_default, @map, @db.*, @check, @generated, @comment, @label, @renamed_from, @deprecated";

pub struct Lowering<'l> {
    /// Reads an imported file (path as written in the schema).
    pub load: &'l dyn Fn(&str) -> std::result::Result<String, String>,
    /// Model declarations selected for compiler contributions may derive identity.
    /// Final identity validation runs after the selected passes.
    pub deferred_identity: &'l HashSet<String>,
    /// View models (a `view_source` attribute): only their redeclared fields take an enum subset.
    pub views: &'l HashSet<String>,
    /// The DSL type names that a manifest attribute owns, with the attribute that owns each (see `owned_types`).
    pub owned_types: &'l BTreeMap<String, String>,
    /// The `[database]` table of the settings file. With it, the schema files hold no `datasource` block.
    pub database: Option<&'l crate::settings::DatabaseConfig>,
    /// Overrides the datasource provider (the logical differ compiles one schema for each dialect).
    pub dialect: Option<crate::dialect::Dialect>,
}

struct Ctx<'l> {
    types: HashMap<String, (String, TypeDef)>,
    enums: HashMap<String, EnumIr>,
    nested: HashMap<String, crate::ir::TypeIr>,
    /// Position and `@map` of each type member, by type and subfield name; `TypeFieldIr` holds neither.
    members: HashMap<(String, String), nested::TypeMember>,
    views: &'l HashSet<String>,
    owned_types: &'l BTreeMap<String, String>,
    pending: Pendings,
}

impl Lowering<'_> {
    /// Lowers the schema. A native expression that names a field no model declares yet stays in the IR as a marker:
    /// the extension passes may add the field. Call [`Deferred::resolve`] with `last` after `prepare`, then [`Deferred::finish`].
    pub fn lower_deferred(&self, items: Vec<Item>) -> Result<(SchemaIr, Vec<Diagnostic>, Deferred)> {
        let mut ir = SchemaIr::default();
        let mut ctx = Ctx { types: HashMap::new(), enums: HashMap::new(), nested: HashMap::new(), members: HashMap::new(), views: self.views, owned_types: self.owned_types, pending: Pendings::default() };
        for def in ExtensionDef::builtin() {
            for (name, t) in &def.types {
                ctx.types.insert(name.clone(), (def.name.clone(), t.clone()));
            }
        }
        // imports first: their types are usable anywhere in the file
        for item in &items {
            if let Item::Import { pos, path, .. } = item {
                let src = (self.load)(path).map_err(|e| super::syntax::Error { pos: *pos, msg: format!("import {path:?}: {e}") })?;
                let def = ExtensionDef::parse(&src)
                    .map_err(|e| super::syntax::Error { pos: *pos, msg: format!("extension file {path:?}: {e}") })?;
                for (name, t) in &def.types {
                    ctx.types.insert(name.clone(), (def.name.clone(), t.clone()));
                }
                ir.catalog.push(ExtensionIr { name: def.name.clone(), schema: None, version: None, provides: def.provides() });
            }
        }
        let models: Vec<&ModelDecl> = items.iter().filter_map(|i| if let Item::Model(m) = i { Some(m) } else { None }).collect();
        let identities: Vec<String> = models.iter().map(|m| m.identity()).collect();
        let model_names: HashMap<&str, &ModelDecl> = identities.iter().zip(&models).map(|(id, m)| (id.as_str(), *m)).collect();
        if model_names.len() != models.len() {
            let mut seen = HashSet::new();
            let dup = models.iter().find(|m| !seen.insert(m.identity())).unwrap();
            return err(dup.pos, format!("model {} is declared twice", dup.name));
        }

        for item in &items {
            if let Item::Enum(e) = item {
                if model_names.contains_key(e.identity().as_str()) || ctx.enums.contains_key(&e.identity()) {
                    return err(e.pos, format!("{} is declared twice", e.name));
                }
                let lowered = enum_block(e)?;
                ctx.enums.insert(e.identity(), lowered.clone());
                ir.enums.push(lowered);
            }
        }
        ir.types = nested::declare(&items, &model_names, &mut ctx)?;
        let mut db_names = HashSet::new();
        for e in ir.enums.iter().filter(|e| e.storage == EnumStorage::Native) {
            if !db_names.insert(e.db_name.as_str()) {
                return err(Pos::default(), format!("two enums use the database type {:?}; give one of them @@map(\"...\")", e.db_name));
            }
        }

        if let Some(database) = self.database {
            apply_database(&mut ir, database);
        }
        for item in &items {
            match item {
                Item::Datasource { pos } => {
                    let file = self.database.map(|d| d.file.as_str()).filter(|f| !f.is_empty()).unwrap_or("monorm.toml");
                    return err(*pos, format!("datasource is not a schema block; put provider and the other keys under [database] in {file}"));
                }
                Item::Function { pos, name, props } => ir.functions.push(function(*pos, name, props)?),
                Item::Model(_) | Item::Type(_) | Item::Union(_) | Item::Operator(_) | Item::Enum(_) | Item::Import { .. } | Item::Partition { .. } | Item::Generator { .. } | Item::AppSettings { .. } => {}
            }
        }
        if let Some(dialect) = self.dialect { ir.dialect = dialect; }
        if ir.dialect == crate::dialect::Dialect::Postgres {
            for item in &items {
                let Item::Enum(e) = item else { continue };
                // PostgreSQL finds its own type first, so a column of the enum would get that type
                if let Some(e_ir) = ctx.enums.get(&e.identity()).filter(|e| e.storage == EnumStorage::Native && crate::migrate::pg_catalog::is_type(&e.db_name)) {
                    return err(e.pos, crate::migrate::pg_catalog::enum_refusal(&e.name, &e_ir.db_name));
                }
            }
        }

        // fields first (relations need every model's primary key)
        let mut lowered: Vec<ModelIr> = vec![];
        let mut all_paths: Vec<Paths> = vec![];
        let mut all_hidden: Vec<(String, Deprecated)> = vec![];
        for m in &models {
            let (ir, paths, hidden) = model_fields(m, &model_names, &ctx, &items)?;
            if !hidden.fields.is_empty() { all_hidden.push((m.identity(), hidden)); }
            lowered.push(ir);
            all_paths.push(paths);
        }
        let pks: HashMap<String, Option<String>> = lowered
            .iter()
            .map(|m| (m.identity(), m.fields.iter().find(|f| f.primary_key).map(|f| f.name.clone())))
            .collect();
        let field_types: HashMap<(String, String), ColType> = lowered
            .iter()
            .flat_map(|m| m.fields.iter().map(move |f| ((m.identity(), f.name.clone()), f.ty)))
            .collect();
        for ((m, decl), paths) in lowered.iter_mut().zip(&models).zip(&all_paths) {
            if pks[&m.identity()].is_none() && !self.deferred_identity.contains(&m.identity()) {
                return err(decl.pos, format!("model {} has no @id field", decl.name));
            }
            for member in decl.members.iter().filter(|mm| model_names.contains_key(mm.ty.name.as_str())) {
                let r = relation(decl, member, &m.fields, &model_names, &field_types, self.deferred_identity)?;
                m.relations.push(r);
            }
            for block in &decl.blocks {
                model_block(m, &nested::resolve_paths(block, paths, &decl.name, ir.dialect)?, Some(&ctx.pending))?;
            }
        }
        ir.models = lowered;
        lower_partitions(&items, &mut ir)?;
        let mut deferred = Deferred::new(ctx.pending);
        let warnings = deferred.check(&mut ir, false)?;
        hide_deprecated(&mut ir, &all_hidden)?;
        Ok((ir, warnings, deferred))
    }

    #[cfg(test)]
    /// [`Lowering::lower_deferred`] for a schema that no extension pass will change: a field that no model declares is an error here.
    pub fn lower(&self, items: Vec<Item>) -> Result<(SchemaIr, Vec<Diagnostic>)> {
        let (mut ir, mut warnings, mut deferred) = self.lower_deferred(items)?;
        warnings.extend(deferred.resolve(&mut ir, true)?);
        deferred.finish(&mut ir)?;
        Ok((ir, warnings))
    }
}

/// Takes the `@deprecated` fields out of the logical models. The physical copy keeps them, so the
/// table, the snapshot and the migrations stay as they are. The copy comes first because the
/// extension passes capture storage only once, and they must see the fields as they are stored.
fn hide_deprecated(ir: &mut SchemaIr, hidden: &[(String, Deprecated)]) -> Result<()> {
    if hidden.is_empty() { return Ok(()); }
    crate::behavior::capture_storage(ir).map_err(|msg| super::syntax::Error { pos: hidden[0].1.pos, msg })?;
    // The artifact check reads this number from any schema that carries storage.
    if ir.behavior.schema_contract == 0 { ir.behavior.schema_contract = crate::behavior::SCHEMA_CONTRACT; }
    let storage = ir.behavior.storage.take().expect("captured storage");
    let mut result = Ok(());
    for (name, Deprecated { fields, pos }) in hidden {
        let (Some(source), Some(physical)) = (ir.models.iter().find(|m| &m.identity() == name), storage.models.iter().find(|m| &m.identity() == name)) else { continue };
        let checked = monorm::hide::check(&ir.models, name, source, physical, fields, monorm::hide::Hide::Deprecated)
            .and_then(|()| match &source.partition {
                Some(key) if key.keys.iter().filter_map(|k| k.field.as_ref()).any(|f| fields.contains(f)) => {
                    Err(format!("{name}: a partition key field cannot be deprecated"))
                }
                _ => Ok(()),
            });
        if let Err(msg) = checked {
            result = err(*pos, msg);
            break;
        }
    }
    ir.behavior.storage = Some(storage);
    result?;
    for (name, Deprecated { fields, .. }) in hidden {
        let model = ir.models.iter_mut().find(|m| &m.identity() == name).expect("lowered model");
        let hiding = Hiding::of(model, fields);
        model.fields.retain(|f| !fields.contains(&f.name));
        model.indexes.retain(|i| !hiding.index(i));
        model.constraints.retain(|c| !hiding.constraint(c));
        model.triggers.retain(|t| !hiding.trigger(t));
    }
    Ok(())
}

/// What `@deprecated` takes out of a logical model besides the fields: the objects that use a hidden field.
/// These objects stay on the table. The logical model has no field to point them at, and a
/// unique over a hidden column is no conflict target for an upsert.
pub(crate) struct Hiding<'a> {
    fields: &'a BTreeSet<String>,
    /// The names and columns of the hidden fields: the where clause is raw SQL, so a word match is the only test that core can make.
    words: Vec<String>,
}

impl<'a> Hiding<'a> {
    /// `model` must still hold the hidden fields.
    pub(crate) fn of(model: &ModelIr, fields: &'a BTreeSet<String>) -> Self {
        let words = model.fields.iter().filter(|f| fields.contains(&f.name)).flat_map(|f| [f.name.clone(), f.column.clone()]).collect();
        Hiding { fields, words }
    }
    fn in_sql(&self, sql: &Option<String>) -> bool {
        sql.as_deref().is_some_and(|sql| self.words.iter().any(|w| names_word(sql, w)))
    }
    fn uses(&self, c: &IndexColumnIr) -> bool { c.field.as_ref().is_some_and(|f| self.fields.contains(f)) }
    fn refers(&self, names: &[String]) -> bool { names.iter().any(|f| self.fields.contains(f)) }
    pub(crate) fn index(&self, i: &IndexIr) -> bool {
        i.columns.iter().any(|c| self.uses(c)) || self.refers(&i.include) || self.in_sql(&i.where_)
    }
    pub(crate) fn constraint(&self, c: &ConstraintIr) -> bool {
        match c {
            ConstraintIr::Unique { fields: names, .. } => self.refers(names),
            ConstraintIr::Exclude { elements, where_, .. } => elements.iter().any(|e| self.uses(&e.column)) || self.in_sql(where_),
            ConstraintIr::Check { .. } => false,
        }
    }
    pub(crate) fn trigger(&self, t: &TriggerIr) -> bool {
        self.refers(&t.update_of) || t.changes.iter().any(|c| self.refers(&c.fields) || self.refers(&c.exclude))
    }
}

/// Whether `sql` holds `word` as a whole identifier, bare or quoted.
fn names_word(sql: &str, word: &str) -> bool {
    let is_id = |c: char| c.is_alphanumeric() || c == '_';
    sql.match_indices(word).any(|(i, _)| {
        !sql[..i].chars().next_back().is_some_and(is_id) && !sql[i + word.len()..].chars().next().is_some_and(is_id)
    })
}

/// Sets the text of a `@label`, `@@label` or member `@comment` of `what`: given once, and not blank.
fn set_label(slot: &mut Option<String>, text: String, pos: super::syntax::Pos, what: &str, attr: &str) -> Result<()> {
    if slot.is_some() {
        return err(pos, format!("{what}: {attr} is given twice"));
    }
    if text.trim().is_empty() {
        return err(pos, format!("{what}: {attr}(\"...\") needs a text that is not blank"));
    }
    *slot = Some(text);
    Ok(())
}

/// `@@storage(text)` or `@@storage(text, check: false)` of an enum.
fn enum_storage(a: &Attr, what: &str, out: &mut EnumIr) -> Result<()> {
    let [(_, v)] = a.args.positional.as_slice() else {
        return err(a.pos, format!("{what}: @@storage takes one storage: native, text or int"));
    };
    out.storage = match name_of(a.pos, v, what)?.as_str() {
        "native" => EnumStorage::Native,
        "text" => EnumStorage::Text,
        "int" => EnumStorage::Int,
        o => return err(a.pos, format!("{what}: @@storage is native, text or int, not {o}")),
    };
    let mut named = Named::new(format!("{what}: @@storage"), &a.args);
    out.check = named.get("check").is_none() || named.bool("check")?;
    named.finish()?;
    if !out.check && out.storage == EnumStorage::Native {
        return err(a.pos, format!("{what}: check: false needs a column with a check; write @@storage(text, check: false) or @@storage(int, check: false)"));
    }
    Ok(())
}

/// `enum Name { a b @map("B") ... @@map("db_name") @@storage(text) }`
fn enum_block(e: &EnumDecl) -> Result<EnumIr> {
    let what = format!("enum {}", e.name);
    let mut out = EnumIr {
        name: e.name.clone(),
        app: e.app.clone(),
        db_name: e.name.to_lowercase(),
        storage: EnumStorage::Native,
        check: true,
        values: vec![],
        comment: None,
        label: None,
    };
    for a in &e.blocks {
        if a.name == "storage" {
            enum_storage(a, &what, &mut out)?;
            continue;
        }
        let one = || -> Result<&Value> {
            match a.args.positional.as_slice() {
                [(_, v)] if a.args.named.is_empty() => Ok(v),
                _ => err(a.pos, format!("{what}: @@{} takes one argument", a.name)),
            }
        };
        match (a.name.as_str(), one()?) {
            ("map", Value::Str(s)) => out.db_name = s.clone(),
            ("comment", Value::Str(s)) => out.comment = Some(s.clone()),
            ("label", Value::Str(s)) => set_label(&mut out.label, s.clone(), a.pos, &what, "@@label")?,
            ("map" | "comment" | "label", _) => return err(a.pos, format!("{what}: @@{}(\"...\") takes a string", a.name)),
            (o, _) => return err(a.pos, format!("{what}: unknown attribute @@{o}; use @@map, @@storage, @@comment or @@label")),
        }
    }
    if e.values.is_empty() {
        return err(e.pos, format!("{what} has no values"));
    }
    let mut seen_names = HashSet::new();
    let mut seen_values = HashSet::new();
    for (pos, name, attrs) in &e.values {
        if !seen_names.insert(name.as_str()) {
            return err(*pos, format!("{what}: {name} is declared twice"));
        }
        let mut stored: Option<String> = None;
        let mut member_label: Option<String> = None;
        let mut member_comment: Option<String> = None;
        let mut number: Option<i64> = None;
        for a in attrs {
            let v = match a.args.positional.as_slice() {
                [(_, v)] if a.args.named.is_empty() => v,
                _ => return err(a.pos, format!("{what}.{name}: @{} takes one argument", a.name)),
            };
            match (a.name.as_str(), v) {
                ("map", Value::Str(s)) => stored = Some(s.clone()),
                ("label", Value::Str(s)) => set_label(&mut member_label, s.clone(), a.pos, &format!("{what}.{name}"), "@label")?,
                ("comment", Value::Str(s)) => set_label(&mut member_comment, s.clone(), a.pos, &format!("{what}.{name}"), "@comment")?,
                ("value", Value::Num(n)) => {
                    number = Some(n.parse().map_err(|_| super::syntax::Error {
                        pos: a.pos,
                        msg: format!("{what}.{name}: @value takes an integer"),
                    })?)
                }
                ("map", _) => return err(a.pos, format!("{what}.{name}: @map takes a string")),
                ("label", _) => return err(a.pos, format!("{what}.{name}: @label takes a string")),
                ("comment", _) => return err(a.pos, format!("{what}.{name}: @comment takes a string")),
                ("value", _) => return err(a.pos, format!("{what}.{name}: @value takes an integer")),
                (o, _) => return err(a.pos, format!("{what}.{name}: unknown attribute @{o}; use @map, @label, @comment or @value")),
            }
        }
        let value = match out.storage {
            EnumStorage::Int => {
                if stored.is_some() {
                    return err(*pos, format!("{what}.{name}: an int enum stores @value(n), not @map"));
                }
                match number {
                    Some(n) => serde_json::Value::from(n),
                    None => return err(*pos, format!("{what}.{name}: values of an int enum need @value(n)")),
                }
            }
            _ => {
                if number.is_some() {
                    return err(*pos, format!("{what}.{name}: @value(n) is for @@storage(int); use @map(\"...\")"));
                }
                serde_json::Value::String(stored.unwrap_or_else(|| name.clone()))
            }
        };
        if !seen_values.insert(value.to_string()) {
            return err(*pos, format!("{what}: two values are stored as {value}"));
        }
        out.values.push(EnumValueIr { name: name.clone(), value, label: member_label, comment: member_comment });
    }
    Ok(out)
}

/// Fills the IR from the `[database]` table. The keys are already checked, so this cannot fail.
/// It runs after the extension catalog is filled, so an extension finds the types that it provides.
fn apply_database(ir: &mut SchemaIr, db: &crate::settings::DatabaseConfig) {
    ir.dialect = db.dialect;
    ir.bypass_roles = db.bypass_roles.clone();
    ir.exempt_roles = db.exempt_roles.clone();
    if let Some(prefix) = &db.scope_prefix {
        ir.scope_settings.prefix = prefix.clone();
    }
    if let Some((setting, value)) = &db.scope_bypass {
        (ir.scope_settings.bypass, ir.scope_settings.bypass_value) = (setting.clone(), value.clone());
    }
    ir.scope_settings.role_check = db.scope_role_check;
    if let Some(setting) = &db.hard_delete_setting {
        ir.hard_delete_setting = setting.clone();
    }
    for call in &db.extensions {
        let name = call.db_name().to_owned();
        let provides = ir.catalog.iter().find(|x| x.name == name).map(|x| x.provides.clone()).unwrap_or_default();
        ir.extensions.push(ExtensionIr { name, schema: call.schema.clone(), version: call.version.clone(), provides });
    }
}

fn function(pos: Pos, name: &str, props: &Props) -> Result<FunctionIr> {
    let args = Args { pos, positional: vec![], named: props.to_vec(), named_values: vec![] };
    let mut n = Named::new(format!("function {name}"), &args);
    let body = n.str("body")?;
    let f = FunctionIr {
        name: name.to_owned(),
        args: n.str("args")?.unwrap_or_default(),
        returns: n.name("returns")?.unwrap_or_else(|| "trigger".into()),
        language: n.name("language")?,
        body: match body {
            Some(b) => b,
            None => return err(pos, format!("function {name} needs a body")),
        },
        volatility: n.name("volatility")?,
        security_definer: n.bool("security_definer")?,
    };
    n.finish()?;
    Ok(f)
}

/// The fields of a model that `@deprecated` takes out of the logical model, with the position of the first.
struct Deprecated {
    fields: BTreeSet<String>,
    pos: Pos,
}

/// `@deprecated`: no arguments, no `@client_default` or `@renamed_from` beside it, and a table model.
fn deprecated(m: &ModelDecl, member: &Member) -> Result<bool> {
    let Some(a) = member.attrs.iter().find(|a| a.name == "deprecated") else { return Ok(false) };
    let what = format!("{}.{}", m.name, member.name);
    if !a.args.positional.is_empty() || !a.args.named.is_empty() {
        return err(a.pos, format!("{what}: @deprecated takes no arguments"));
    }
    if let Some(o) = member.attrs.iter().find(|o| o.name == "client_default" || o.name == "renamed_from") {
        return err(o.pos, format!("{what}: @deprecated cannot go with @{}: a deprecated field is never written, and its column cannot be renamed", o.name));
    }
    if m.is_view {
        return err(a.pos, format!("{what}: @deprecated goes on a field of a table model, not of a view"));
    }
    Ok(true)
}

fn model_fields(m: &ModelDecl, models: &HashMap<&str, &ModelDecl>, ctx: &Ctx<'_>, items: &[Item]) -> Result<(ModelIr, Paths, Deprecated)> {
    let mut ir = ModelIr {
        partition: None,
        name: m.name.clone(),
        app: m.app.clone(),
        table_app: String::new(),
        table: m.name.to_lowercase(),
        mapped: m.mapped,
        managed: true,
        fields: vec![],
        primary_key: vec![],
        pk_name: None,
        relations: vec![],
        indexes: vec![],
        constraints: vec![],
        triggers: vec![],
        rls: Default::default(),
        policies: vec![],
        renamed_from: None,
        comment: None,
        label: None,
        query_set: None,
        model_methods: None,
        classes_from: None,
        sql_view: None,
    };
    // model-level attributes that aren't schema objects; the rest come after relations
    let mut view = SqlViewIr { body: String::new(), materialized: false, depends_on: vec![] };
    let mut managed_given = false;
    for a in &m.blocks {
        let text = |a: &Attr| -> Result<String> {
            match a.args.positional.as_slice() {
                [(_, Value::Str(s))] if a.args.named.is_empty() => Ok(s.clone()),
                _ => err(a.pos, format!("{}: @@{}(\"...\") takes one string", m.name, a.name)),
            }
        };
        match a.name.as_str() {
            "map" => ir.table = text(a)?,
            "comment" => ir.comment = Some(text(a)?),
            "label" => set_label(&mut ir.label, text(a)?, a.pos, &m.name, "@@label")?,
            "renamed_from" => ir.renamed_from = Some(text(a)?),
            "protected_write" => return err(a.pos, format!("{}: @@protected_write was removed; use @@write_rules.protect(layer: app)", m.name)),
            "managed" => {
                if m.is_view {
                    return err(a.pos, format!("{}: @@managed does not apply to a view; a view is always managed", m.name));
                }
                if managed_given {
                    return err(a.pos, format!("{}: @@managed is given twice", m.name));
                }
                managed_given = true;
                match a.args.positional.as_slice() {
                    [(_, Value::Bool(value))] if a.args.named.is_empty() => ir.managed = *value,
                    _ => return err(a.pos, format!("{}: @@managed takes true or false; a model is managed by default", m.name)),
                }
            }
            "query_set" => ir.query_set = Some(text(a)?),
            "model_methods" => ir.model_methods = Some(text(a)?),
            "materialized" | "depends_on" if !m.is_view => return err(a.pos, format!("{}: @@{} belongs on a `view` block", m.name, a.name)),
            "materialized" if a.args.positional.is_empty() && a.args.named.is_empty() => view.materialized = true,
            "materialized" => return err(a.pos, format!("{}: @@materialized takes no arguments", m.name)),
            "depends_on" => {
                let n = Named::new(format!("{}: @@depends_on", m.name), &a.args);
                match a.args.positional.as_slice() {
                    [(_, Value::List(items))] => for (p, v) in items { view.depends_on.push(name_of(*p, v, &n.what)?); },
                    [(p, v)] => view.depends_on.push(name_of(*p, v, &n.what)?),
                    _ => return err(a.pos, format!("{}: @@depends_on([View, ...]) takes a list of view names", m.name)),
                }
                n.finish()?;
            }
            _ => {}
        }
    }
    ir.managed = m.managed_override.unwrap_or(ir.managed);
    if m.is_view {
        view.body = m.sql_body.clone().unwrap_or_default();
        ir.sql_view = Some(view);
    }
    let mut seen = HashSet::new();
    let mut paths = Paths::new();
    let mut origins: Vec<&Member> = vec![];
    let mut hidden = Deprecated { fields: BTreeSet::new(), pos: Pos::default() };
    for member in &m.members {
        if !seen.insert(member.name.as_str()) {
            return err(member.pos, format!("{}.{} is declared twice", m.name, member.name));
        }
        if models.contains_key(member.ty.name.as_str()) {
            continue;
        }
        if nested::is_nested(ctx, member) {
            let expansion = nested::expand(m, member, items, ctx)?;
            origins.extend(expansion.fields.iter().map(|_| member));
            if deprecated(m, member)? {
                if hidden.fields.is_empty() { hidden.pos = member.pos; }
                hidden.fields.extend(expansion.fields.iter().map(|f| f.name.clone()));
            }
            ir.fields.extend(expansion.fields);
            ir.constraints.extend(expansion.checks);
            paths.extend(expansion.paths);
            continue;
        }
        ir.fields.push(field(m, member, ctx, Some(&ctx.pending))?);
        origins.push(member);
        if deprecated(m, member)? {
            if hidden.fields.is_empty() { hidden.pos = member.pos; }
            hidden.fields.insert(member.name.clone());
        }
    }
    check_collisions(&ir, &origins)?;
    for a in m.blocks.iter().filter(|a| a.name == "id") {
        composite_id(&mut ir, a)?;
    }
    Ok((ir, paths, hidden))
}

/// No two fields of a model share a name or a column. `origins` holds the member that made each field.
fn check_collisions(ir: &ModelIr, origins: &[&Member]) -> Result<()> {
    let (mut names, mut columns): (HashMap<&str, usize>, HashMap<&str, usize>) = (HashMap::new(), HashMap::new());
    for (i, f) in ir.fields.iter().enumerate() {
        let what = format!("{}.{}", ir.name, origins[i].name);
        if let Some(&j) = names.get(f.name.as_str()) {
            let other = &ir.fields[j];
            return err(origins[i].pos, format!("{what}: field {} collides with the field {} of {}; rename a field", f.name, other.name, origins[j].name));
        }
        if let Some(&j) = columns.get(f.column.as_str()) {
            let other = &ir.fields[j];
            return err(
                origins[i].pos,
                format!("{what}: column {} of the field {} collides with the field {} of {}; set @storage(columns, prefix: \"...\") or @map", f.column, f.name, other.name, origins[j].name),
            );
        }
        names.insert(&f.name, i);
        columns.insert(&f.column, i);
    }
    Ok(())
}

/// `@@id([a, b], map: "name")`: marks the fields as the key, in this order.
fn composite_id(ir: &mut ModelIr, a: &Attr) -> Result<()> {
    let what = format!("{}: @@id", ir.name);
    if !ir.primary_key.is_empty() {
        return err(a.pos, format!("{what} is declared twice"));
    }
    if let Some(f) = ir.fields.iter().find(|f| f.primary_key) {
        return err(a.pos, format!("{what}: {}.{} has @id; a model has @id or @@id, not both", ir.name, f.name));
    }
    let Some((lp, Value::List(items))) = a.args.positional.first() else {
        return err(a.pos, format!("{what} takes a list of fields, e.g. @@id([id, type])"));
    };
    if a.args.positional.len() > 1 {
        return err(a.args.positional[1].0, format!("{what} takes one list of fields"));
    }
    if items.len() < 2 {
        return err(*lp, format!("{what} takes two fields or more; use @id on one field"));
    }
    let mut n = Named::new(what.clone(), &a.args);
    let name = n.str("name")?;
    let map = n.str("map")?;
    n.finish()?;
    for (p, v) in items {
        let field = name_of(*p, v, &what)?;
        let Some(f) = ir.fields.iter_mut().find(|f| f.name == field) else {
            return err(*p, format!("{what}: no field {field} in this model"));
        };
        if ir.primary_key.contains(&field) {
            return err(*p, format!("{what}: {field} is listed twice"));
        }
        if f.nullable {
            return err(*p, format!("{what}: {}.{field} is optional; a primary key can't be", ir.name));
        }
        if f.array {
            return err(*p, format!("{what}: {}.{field} is an array; an array can't be a primary key", ir.name));
        }
        f.primary_key = true;
        ir.primary_key.push(field);
    }
    ir.pk_name = map.or(name);
    Ok(())
}

/// Whether the text is `10:20`, `10:20:30` or `10:20:30.5`, with or without an offset such as `Z`, `+02` or `+02:00`.
fn is_time(text: &str) -> bool {
    let (clock, offset) = text.find(['Z', 'z', '+', '-']).map_or((text, ""), |i| (text[..i].trim_end(), &text[i..]));
    let offset_ok = matches!(offset, "" | "Z" | "z")
        || ["%H:%M", "%H%M"].iter().any(|f| chrono::NaiveTime::parse_from_str(&offset[1..], f).is_ok())
        || (offset.len() == 3 && offset[1..].parse::<u8>().is_ok_and(|h| h < 24));
    offset_ok && clock.as_bytes().get(2) == Some(&b':') && ["%H:%M:%S%.f", "%H:%M"].iter().any(|f| chrono::NaiveTime::parse_from_str(clock, f).is_ok())
}

fn field(m: &ModelDecl, member: &Member, ctx: &Ctx<'_>, pending: Option<&Pendings>) -> Result<FieldIr> {
    let TypeRef { pos, name, args, list, optional, .. } = &member.ty;
    let what = format!("{}.{}", m.name, member.name);
    let mut f = FieldIr {
        name: member.name.clone(),
        column: member.name.clone(),
        ty: ColType::Text,
        nullable: *optional,
        array: *list,
        enum_name: None,
        enum_idx: None,
        primary_key: false,
        auto_increment: false,
        unique: false,
        index: false,
        max_length: None,
        default: None,
        default_decimal: None,
        default_now: false,
        default_sql: None,
        client_default: None,
        enum_subset: None,
        db_type: None,
        read_sql: None,
        write_sql: None,
        check: None,
        generated: None,
        renamed_from: None,
        comment: None,
        label: None,
        requires: vec![],
        hints: BTreeMap::new(),
        nested: None,
    };
    let resolve = |f: &mut FieldIr, ty: &str, values: &[String]| -> Result<()> {
        let Some((ext, def)) = ctx.types.get(ty) else {
            return err(*pos, format!("{what}: unknown type {ty}; extension types come from the built-in extensions or an imported file"));
        };
        let r = def.resolve(ext, ty, values).map_err(|e| super::syntax::Error { pos: *pos, msg: format!("{what}: {e}") })?;
        f.ty = r.value;
        f.db_type = Some(r.db_type);
        f.read_sql = r.read_sql;
        f.write_sql = r.write_sql;
        f.hints = r.hints;
        f.requires = vec![r.extension];
        Ok(())
    };
    let decimal = name == "Decimal";
    let enum_ir = ctx.enums.get(name.as_str());
    if let Some(e) = enum_ir {
        if !args.named.is_empty() {
            return err(args.pos, format!("{what}: {name} takes no named arguments"));
        }
        // `Status(ACTIVE, OLD)`: the members a view model expects.
        if !args.positional.is_empty() {
            if !ctx.views.contains(&m.identity()) {
                return err(args.pos, format!("{what}: an enum subset {name}(...) is only allowed on a field of a view model"));
            }
            let mut members: Vec<String> = vec![];
            for (p, v) in &args.positional {
                let n = match v {
                    Value::Path(path, None) if path.len() == 1 => path[0].clone(),
                    _ => return err(*p, format!("{what}: an enum subset lists member names")),
                };
                if !e.values.iter().any(|x| x.name == n) {
                    return err(*p, format!("{what}: {} has no value {n}", e.name));
                }
                if members.contains(&n) {
                    return err(*p, format!("{what}: {n} is listed twice"));
                }
                members.push(n);
            }
            f.enum_subset = Some(members);
        }
        f.enum_name = Some(e.identity());
        match e.storage {
            EnumStorage::Native => {
                f.ty = ColType::String;
                let t = ident(&e.db_name);
                f.write_sql = Some(format!("CAST({{}} AS {t}{})", if *list { "[]" } else { "" }));
                f.db_type = Some(t);
            }
            EnumStorage::Text => f.ty = ColType::Text,
            EnumStorage::Int => f.ty = ColType::Int,
        }
    } else if name == "Unsupported" {
        if *list {
            return err(*pos, format!("{what}: arrays of extension types aren't supported"));
        }
        // Unsupported("vector(384)"): a type from the extension catalog
        let sql = match args.positional.as_slice() {
            [(_, Value::Str(s))] if args.named.is_empty() => s.trim(),
            _ => return err(args.pos, format!("{what}: Unsupported takes the SQL type as a string, e.g. Unsupported(\"vector(384)\")")),
        };
        let (ty, values) = match sql.split_once('(') {
            Some((ty, rest)) => {
                let Some(inner) = rest.trim_end().strip_suffix(')') else {
                    return err(*pos, format!("{what}: unbalanced parentheses in {sql:?}"));
                };
                (ty.trim(), inner.split(',').map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()).collect())
            }
            None => (sql, vec![]),
        };
        resolve(&mut f, ty, &values)?;
    } else if let Some(ty) = builtin_type(name) {
        f.ty = ty;
        if !args.positional.is_empty() || !args.named.is_empty() {
            return err(args.pos, format!("{what}: {name} takes no arguments"));
        }
        if decimal {
            f.db_type = Some("numeric".into());
        }
        if ty == ColType::Time {
            f.db_type = Some("time".into());
        }
        if ty == ColType::Bytes && *list {
            return err(*pos, format!("{what}: Bytes[] is not supported; use a Json array of base64 text or a related model"));
        }
        if ty == ColType::Duration && *list {
            return err(*pos, format!("{what}: Duration[] is not supported; use a related model"));
        }
    } else if let Some(attribute) = ctx.owned_types.get(name) {
        return err(*pos, format!("{what}: unknown type {name}; a {name} field needs @{attribute}(...) (namespace {}.*)", crate::behavior::attribute_namespace(attribute)));
    } else {
        return err(
            *pos,
            format!(
                "{what}: unknown type {name}; expected a model or BigInt, Int, Float, Boolean, String, DateTime, \
                 Date, Time, Duration, Uuid, Json, Decimal, Bytes, an enum or Unsupported(\"<extension type>\"); is its app in [apps]?"
            ),
        );
    }

    let mut native = false;
    for a in &member.attrs {
        fn one<'a>(a: &'a Attr, what: &str) -> Result<&'a Value> {
            match a.args.positional.as_slice() {
                [(_, v)] if a.args.named.is_empty() => Ok(v),
                _ => err(a.pos, format!("{what}: @{} takes one argument", a.name)),
            }
        }
        let text = |a: &Attr| -> Result<String> {
            match one(a, &what)? {
                Value::Str(s) => Ok(s.clone()),
                _ => err(a.pos, format!("{what}: @{}(...) takes a string", a.name)),
            }
        };
        let flag = |a: &Attr| -> Result<bool> {
            if a.args.positional.is_empty() && a.args.named.is_empty() {
                Ok(true)
            } else {
                err(a.pos, format!("{what}: @{} takes no arguments", a.name))
            }
        };
        if let Some(db) = a.name.strip_prefix("db.") {
            if std::mem::replace(&mut native, true) {
                return err(a.pos, format!("{what}: only one @db.* attribute"));
            }
            if name == "Unsupported" {
                return err(a.pos, format!("{what}: Unsupported(...) already names the SQL type"));
            }
            if let Some(e) = enum_ir {
                // A text enum sits in a text-family column and an int enum in an int-family one, so
                // an existing `choices` column keeps its type.
                let (word, family, ty, types) = match e.storage {
                    EnumStorage::Text => ("text", "VarChar, Char or Text", ColType::String, &["VarChar", "Char", "Text"][..]),
                    EnumStorage::Int => ("int", "SmallInt, Integer or BigInt", ColType::Int, &["SmallInt", "Integer", "BigInt"][..]),
                    EnumStorage::Native => return err(a.pos, format!("{what}: a native enum field's type comes from the enum; use @@storage(text) or @@storage(int) for a column type")),
                };
                if !types.contains(&db) {
                    return err(a.pos, format!("{what}: @db.{db} does not fit the @@storage({word}) enum {name}; use {family}"));
                }
                // the engine reads and writes an int8 column as `BigInt`, not `Int`
                f.ty = if db == "BigInt" { ColType::BigInt } else { ty };
            }
            if !a.args.named.is_empty() {
                return err(a.pos, format!("{what}: @db.{db} takes positional arguments"));
            }
            let values = a.args.positional.iter().map(|(p, v)| sql_text(*p, v)).collect::<Result<Vec<_>>>()?;
            let limit = match (db, values.as_slice()) {
                ("VarChar" | "Char", [n]) => n.parse::<usize>().ok(),
                ("Char", []) => Some(1),
                _ => None,
            };
            if let Some(e) = enum_ir {
                for v in &e.values {
                    match (&v.value, db) {
                        (serde_json::Value::String(s), _) => {
                            if let Some(n) = limit.filter(|n| s.chars().count() > *n) {
                                return err(a.pos, format!("{what}: the value {s:?} of {name} is longer than {n} characters (@db.{db}({n}))"));
                            }
                            // a char(n) column pads a shorter value, so it would not read back as the member
                            if let Some(n) = limit.filter(|n| db == "Char" && s.chars().count() < *n) {
                                return err(a.pos, format!("{what}: the value {s:?} of {name} is shorter than {n} characters, and a char({n}) column pads it; use @db.VarChar({n}) or give every value {n} characters"));
                            }
                        }
                        (n, "SmallInt") if !n.as_i64().is_some_and(|n| i16::try_from(n).is_ok()) => {
                            return err(a.pos, format!("{what}: the value {n} of {name} does not fit @db.SmallInt (-32768 to 32767)"));
                        }
                        (n, "Integer") if !n.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => {
                            return err(a.pos, format!("{what}: the value {n} of {name} does not fit @db.Integer"));
                        }
                        // TypeScript reads the member as a number, so it must be exact there
                        (n, "BigInt") if !n.as_i64().is_some_and(|n| n.unsigned_abs() < 1u64 << 53) => {
                            return err(a.pos, format!("{what}: the value {n} of {name} is outside the safe integer range (±2^53 - 1) that a TypeScript number holds exactly"));
                        }
                        _ => {}
                    }
                }
            }
            if enum_ir.is_none() && matches!(name.as_str(), "Date" | "Time" | "Uuid") {
                match (name.as_str(), db, values.as_slice()) {
                    ("Date", "Date", []) | ("Uuid", "Uuid", []) => {}
                    ("Time", "Time" | "Timetz", [] | [_]) => {
                        let sql = db.to_ascii_lowercase();
                        f.db_type = Some(if values.is_empty() { sql } else { format!("{sql}({})", values.join(", ")) });
                    }
                    _ => {
                        return err(a.pos, match field_type_of(db) {
                            Some(fits) if fits == name => format!("{what}: @db.{db} takes {} on a {name} field", if name == "Time" { "one precision" } else { "no arguments" }),
                            Some(fits) => {
                                let arguments = if values.is_empty() { String::new() } else { format!("({})", values.join(", ")) };
                                format!("{what}: @db.{db} does not fit the type {name}; use `{fits} @db.{db}{arguments}`")
                            }
                            None => format!("{what}: unknown native type @db.{db}"),
                        });
                    }
                }
                continue;
            }
            match (f.ty, db, values.as_slice()) {
                (ColType::String, "VarChar", [_]) if !decimal => {
                    f.max_length = Some(limit.and_then(|n| u32::try_from(n).ok()).ok_or_else(|| super::syntax::Error { pos: a.pos, msg: format!("{what}: @db.VarChar(n) needs a positive integer") })?)
                }
                (ColType::String, "VarChar", []) if !decimal => {}
                (ColType::String, "Text", []) if !decimal => f.ty = ColType::Text,
                (ColType::String, "Uuid", []) if !decimal => f.ty = ColType::Uuid,
                (ColType::String, "Citext", []) if !decimal && !*list => resolve(&mut f, "citext", &[])?,
                (ColType::DateTime, "Date", []) => f.ty = ColType::Date,
                (ColType::DateTime, "Time" | "Timetz", _) => {
                    f.ty = ColType::Time;
                    let sql = if db == "Timetz" { "timetz" } else { "time" };
                    f.db_type = Some(if values.is_empty() { sql.into() } else { format!("{sql}({})", values.join(", ")) });
                }
                (ty, _, _) => {
                    let Some((sql, same)) = native_type(db, ty) else {
                        return err(a.pos, format!("{what}: unknown native type @db.{db}"));
                    };
                    if ty == ColType::String && db == "ByteA" {
                        if let Some(pending) = pending {
                            pending.warn(a.pos, format!("{what}: `String @db.ByteA` is deprecated; declare the field as `Bytes`"));
                        }
                    }
                    if !(same && values.is_empty()) {
                        f.db_type = Some(if values.is_empty() { sql.to_owned() } else { format!("{sql}({})", values.join(", ")) });
                    }
                }
            }
            continue;
        }
        match a.name.as_str() {
            "id" => f.primary_key = flag(a)?,
            "unique" => f.unique = flag(a)?,
            "check" => {
                if a.args.positional.len() != 1 || !a.args.named.is_empty() {
                    return err(a.pos, format!("{what}: @check takes one argument"));
                }
                let (pos, v) = &a.args.positional[0];
                f.check = Some(expression(pending, &m.name, Context::Check, &format!("{what}: @check"), *pos, v)?);
            }
            "generated" => {
                if f.generated.is_some() { return err(a.pos, format!("{what}: @generated is given twice")); }
                let [(pos, v)] = a.args.positional.as_slice() else {
                    return err(a.pos, format!("{what}: @generated takes one expression and an optional stored: true|false"));
                };
                let mut stored = true;
                for (name, p, v) in &a.args.named {
                    match (name.as_str(), v) {
                        ("stored", Value::Bool(b)) => stored = *b,
                        ("stored", _) => return err(*p, format!("{what}: stored: takes true or false")),
                        (other, _) => return err(*p, format!("{what}: @generated has no argument {other}:")),
                    }
                }
                let sql = expression(pending, &m.name, Context::Generated, &format!("{what}: @generated"), *pos, v)?;
                f.generated = Some(GeneratedIr { sql, stored });
            }
            "comment" => f.comment = Some(text(a)?),
            "label" => set_label(&mut f.label, text(a)?, a.pos, &what, "@label")?,
            "map" => f.column = text(a)?,
            "renamed_from" => f.renamed_from = Some(text(a)?),
            "default" => {
                let v = one(a, &what)?;
                let bad_call = |c: &str| err(a.pos, format!("{what}: {c}(\"...\") takes one string"));
                match v {
                    Value::Path(p, Some(args)) if p.len() == 1 && p[0] == "autoincrement" && args.positional.is_empty() && args.named.is_empty() => {
                        f.auto_increment = true
                    }
                    Value::Path(p, Some(args)) if p.len() == 1 && p[0] == "now" && args.positional.is_empty() && args.named.is_empty() => {
                        f.default_now = true
                    }
                    // Prisma makes `uuid()` in its client, so an imported schema keeps it there.
                    Value::Path(p, Some(args)) if p.len() == 1 && p[0] == "uuid" && args.named.is_empty() => {
                        let call = match args.positional.as_slice() {
                            [] => ClientCall::Uuid,
                            [(_, Value::Num(n))] if n == "4" => ClientCall::Uuid,
                            [(_, Value::Num(n))] if n == "7" => ClientCall::Uuid7,
                            _ => return err(a.pos, format!("{what}: uuid() takes no argument, 4 or 7")),
                        };
                        if f.client_default.is_some() { return err(a.pos, format!("{what}: {ONE_CLIENT_DEFAULT}")); }
                        f.client_default = Some(ClientDefaultIr::Call(call));
                    }
                    Value::Path(p, Some(_)) if p.len() == 1 && (p[0] == "cuid" || p[0] == "nanoid" || p[0] == "ulid") => {
                        return err(a.pos, format!("{what}: {}() is not supported; use @client_default(uuid()) or @client_default(uuid7())", p[0]))
                    }
                    // an enum value: `@default(draft)`
                    Value::Path(p, None) if p.len() == 1 && enum_ir.is_some() => {
                        let e = enum_ir.unwrap();
                        match e.values.iter().find(|x| x.name == p[0]) {
                            Some(x) => f.default = Some(x.value.clone()),
                            None => return err(a.pos, format!("{what}: {} has no value {}", e.name, p[0])),
                        }
                    }
                    Value::List(items) if *list && enum_ir.is_some() => {
                        let e = enum_ir.unwrap();
                        let mut out = vec![];
                        for (p, v) in items {
                            let n = name_of(*p, v, &what)?;
                            match e.values.iter().find(|x| x.name == n) {
                                Some(x) => out.push(x.value.clone()),
                                None => return err(*p, format!("{what}: {} has no value {n}", e.name)),
                            }
                        }
                        f.default = Some(serde_json::Value::Array(out));
                    }
                    _ => match call_str(v, "dbgenerated") {
                        Some(Ok(s)) => f.default_sql = Some(s.to_owned()),
                        Some(Err(())) => return bad_call("dbgenerated"),
                        None => match v {
                            Value::Path(p, _) => {
                                return err(
                                    a.pos,
                                    format!(
                                        "{what}: @default takes a literal, autoincrement(), now() or dbgenerated(\"...\"), not {}",
                                        p.join(".")
                                    ),
                                )
                            }
                            // a Json default is its JSON text
                            Value::Str(s) if f.ty == ColType::Json => {
                                f.default = Some(serde_json::from_str(s).map_err(|e| super::syntax::Error {
                                    pos: a.pos,
                                    msg: format!("{what}: @default on a Json field is JSON text: {e}"),
                                })?)
                            }
                            v => {
                                f.default = Some(json_of(a.pos, v)?);
                                if f.ty == ColType::Decimal {
                                    f.default_decimal = decimal_text(v);
                                }
                            }
                        },
                    },
                }
            }
            "client_default" => {
                if f.client_default.is_some() { return err(a.pos, format!("{what}: {ONE_CLIENT_DEFAULT}")); }
                let v = one(a, &what)?;
                f.client_default = Some(match v {
                    Value::Path(p, Some(args)) if p.len() == 1 => {
                        let call = match p[0].as_str() {
                            "uuid" => ClientCall::Uuid,
                            "uuid7" => ClientCall::Uuid7,
                            "now" => ClientCall::Now,
                            "autoincrement" | "dbgenerated" => {
                                return err(a.pos, format!("{what}: only the database can make {}(); use @default", p[0]))
                            }
                            other => return err(a.pos, format!("{what}: @client_default takes a literal, uuid(), uuid7() or now(), not {other}()")),
                        };
                        if !args.positional.is_empty() || !args.named.is_empty() {
                            return err(a.pos, format!("{what}: {}() takes no arguments", p[0]));
                        }
                        ClientDefaultIr::Call(call)
                    }
                    v => {
                        let value = literal(a.pos, v, &f, enum_ir, &what)?;
                        f.check_client_default(&value).map_err(|reason| super::syntax::Error { pos: a.pos, msg: format!("{what}: @client_default {reason}") })?;
                        ClientDefaultIr::Value(value)
                    }
                });
            }
            "relation" => return err(a.pos, format!("{what}: @relation goes on a field whose type is a model")),
            "deprecated" => {} // `model_fields` checks it and removes the field after lowering
            other => return err(a.pos, format!("{what}: unknown attribute @{other}; use {FIELD_ATTRS}")),
        }
    }
    if f.ty == ColType::Bytes && (f.default.is_some() || f.client_default.is_some()) {
        return err(*pos, format!("{what}: a Bytes field takes no literal default; use @default(dbgenerated(\"...\"))"));
    }
    if f.ty == ColType::Time {
        // PostgreSQL refuses such a text only when `migrate` runs, and SQLite stores it
        let wrong = |v: &serde_json::Value| v.as_str().is_some_and(|s| !is_time(s));
        if f.default.as_ref().is_some_and(|v| wrong(v) || v.as_array().is_some_and(|list| list.iter().any(wrong))) {
            return err(*pos, format!("{what}: a Time default takes a time without a date, for example \"10:20:30\""));
        }
    }
    if f.ty == ColType::Duration && f.default.is_some() {
        return err(*pos, format!("{what}: a Duration field takes no literal default; use @default(dbgenerated(\"...\")) or a client default"));
    }
    // parameters of other array types are cast to the column's (`varchar(20)[]`, ...)
    if f.array && f.write_sql.is_none() && (f.db_type.is_some() || f.max_length.is_some()) {
        f.write_sql = Some(format!("CAST({{}} AS {})", crate::migrate::model::sql_type(&f)));
    }
    if f.array && (f.primary_key || f.auto_increment) {
        return err(member.pos, format!("{what}: an array can't be a primary key"));
    }
    if f.primary_key && f.nullable {
        return err(member.pos, format!("{what}: a primary key can't be optional"));
    }
    if f.generated.is_some() {
        let clash = [
            (f.primary_key, "@id"),
            (f.auto_increment, "@default(autoincrement())"),
            (f.default.is_some() || f.default_now || f.default_sql.is_some(), "@default"),
            (f.client_default.is_some(), "@client_default"),
            (f.check.is_some(), "@check"),
        ];
        if let Some((_, attribute)) = clash.iter().find(|(on, _)| *on) {
            return err(member.pos, format!("{what}: a generated column can't have {attribute}; the database computes the value"));
        }
    }
    Ok(f)
}

/// The parts of `@relation(...)` both sides of a relation need.
struct RelArgs {
    name: Option<String>,
    fields: Vec<String>,
    references: Vec<String>,
}

fn rel_args(a: &Attr) -> RelArgs {
    let names = |key: &str| match a.args.named.iter().find(|(k, _, _)| k == key) {
        Some((_, _, Value::List(items))) => items.iter().filter_map(|(p, v)| name_of(*p, v, "").ok()).collect(),
        _ => vec![],
    };
    let name = match (a.args.positional.first(), a.args.named.iter().find(|(k, _, _)| k == "name")) {
        (Some((_, Value::Str(s))), _) | (None, Some((_, _, Value::Str(s)))) => Some(s.clone()),
        _ => None,
    };
    RelArgs { name, fields: names("fields"), references: names("references") }
}

/// Reads the optional display label on a member handled outside scalar lowering.
fn member_label(member: &Member, what: &str) -> Result<Option<String>> {
    let mut label = None;
    for a in member.attrs.iter().filter(|a| a.name == "label") {
        match a.args.positional.as_slice() {
            [(_, Value::Str(text))] if a.args.named.is_empty() => set_label(&mut label, text.clone(), a.pos, what, "@label")?,
            _ => return err(a.pos, format!("{what}: @label takes one string")),
        }
    }
    Ok(label)
}

fn relation(
    m: &ModelDecl,
    member: &Member,
    fields: &[FieldIr],
    models: &HashMap<&str, &ModelDecl>,
    field_types: &HashMap<(String, String), ColType>,
    deferred_identity: &HashSet<String>,
) -> Result<RelationIr> {
    let target = &member.ty.name;
    let what = format!("relation {}.{}", m.name, member.name);
    let is_json = |model: &str, field: &str| field_types.get(&(model.to_string(), field.to_string())) == Some(&ColType::Json);
    let json_key_error = |model: &str, field: &str| format!("{what}: {model}.{field} is Json, and a Json field can't be a reference key");
    if let Some(a) = member.attrs.iter().find(|a| a.name == "deprecated") {
        return err(a.pos, format!("{what}: @deprecated goes on a scalar, enum or nested field, not on a relation"));
    }
    if let Some(a) = member.attrs.iter().find(|a| !matches!(a.name.as_str(), "relation" | "label")) {
        return err(a.pos, format!("{what}: relations take only @relation(...) and @label"));
    }
    let title = member_label(member, &what)?;
    let empty = Attr { pos: member.pos, name: "relation".into(), args: Args { pos: member.pos, ..Default::default() } };
    let rel = member.attrs.iter().find(|a| a.name == "relation").unwrap_or(&empty);
    let mut n = Named::new(what.clone(), &rel.args);
    let name = match rel.args.positional.as_slice() {
        [] => n.str("name")?,
        [(_, Value::Str(s))] => Some(s.clone()),
        [(p, _), ..] => return err(*p, format!("{what}: the only positional argument is the relation name, a string")),
    };
    let target_decl = models[target.as_str()];
    let target_fields: Vec<&str> = target_decl
        .members
        .iter()
        .filter(|m| !models.contains_key(m.ty.name.as_str()))
        .map(|m| m.name.as_str())
        .collect();
    let field_list = |n: &mut Named<'_>, key: &'static str| -> Result<Option<(Pos, Vec<String>)>> {
        match n.get(key) {
            None => Ok(None),
            Some((p, Value::List(items))) if items.is_empty() => err(p, format!("{what}: {key}: takes one field or more")),
            Some((p, Value::List(items))) => Ok(Some((p, items.iter().map(|(fp, v)| name_of(*fp, v, &what)).collect::<Result<_>>()?))),
            Some((p, _)) => err(p, format!("{what}: {key}: takes a list, e.g. [author_id]")),
        }
    };
    if let Some((pp, v)) = n.get("path") {
        for key in ["fields", "references", "through", "through_fields", "onDelete", "onUpdate", "deferrable", "map", "owns", "constraint"] {
            if let Some((p, _)) = n.get(key) {
                return err(p, format!("{what}: path: makes a linked relation, which has no keys of its own; {key}: does not go with it"));
            }
        }
        if name.is_some() {
            return err(rel.pos, format!("{what}: path: does not go with a relation name"));
        }
        let hops = match v {
            Value::List(items) if !items.is_empty() => items.iter().map(|(p, v)| name_of(*p, v, &what)).collect::<Result<Vec<_>>>()?,
            _ => return err(pp, format!("{what}: path: takes a list of relation names, e.g. [posts, author]")),
        };
        n.finish()?;
        let kind = if member.ty.list {
            if member.ty.optional {
                return err(member.ty.pos, format!("{what}: a to-many relation can't be optional"));
            }
            RelKind::Many
        } else {
            if !member.ty.optional {
                return err(member.ty.pos, format!("{what}: a linked relation over to-one hops is optional: {target}?"));
            }
            RelKind::One
        };
        return Ok(RelationIr {
            name: member.name.clone(),
            kind,
            target: target.clone(),
            from: vec![],
            to: vec![],
            foreign_key: false,
            on_delete: None,
            on_update: None,
            deferrable: None,
            fk_name: None,
            through: None,
            label: None,
            join_label: None,
            title,
            owns: false,
            path: hops,
            constraint: true,
            conditions: vec![],
            members: vec![],
        });
    }
    if let Some((tp, v)) = n.get("through") {
        let join = name_of(tp, v, &what)?;
        let through_fields = n.names("through_fields")?;
        if let Some((op, _)) = n.get("owns") {
            return err(op, format!("{what}: owns: goes on a to-one side that has fields:, not on a many-to-many relation"));
        }
        n.finish()?;
        if join.contains("{model}") {
            // A model with deferred identity gets its join model from a pass, which fills the relation from `join_label`.
            if !deferred_identity.contains(&m.identity()) {
                return err(
                    member.pos,
                    format!("{what}: {{model}} in a through: name is only expanded in a relation that an extension pass derives; name the join model without it"),
                );
            }
            if !member.ty.list || member.ty.optional {
                return err(member.ty.pos, format!("{what}: a many-to-many relation is a list: {target}[]"));
            }
            if !through_fields.is_empty() {
                return err(tp, format!("{what}: through_fields: does not go with a through: name that has {{model}}"));
            }
            return Ok(RelationIr {
                name: member.name.clone(),
                kind: RelKind::Many,
                target: target.clone(),
                from: vec![],
                to: vec![],
                foreign_key: false,
                on_delete: None,
                on_update: None,
                deferrable: None,
                fk_name: None,
                through: None,
                label: Some(name.unwrap_or_default()),
                join_label: Some(join),
                title,
                owns: false,
                path: vec![],
                constraint: true,
                conditions: vec![],
                members: vec![],
            });
        }
        let mut relation = many_to_many(m, member, &what, tp, &join, &through_fields, models)?;
        relation.title = title;
        return Ok(relation);
    }
    let from = field_list(&mut n, "fields")?;
    let to = field_list(&mut n, "references")?;

    let Some((fpos, from)) = from else {
        // The back side: the other model's relation to this one holds the key.
        if to.is_some() {
            return err(rel.pos, format!("{what}: references: needs fields:"));
        }
        let placeholder_on_delete = match n.get("onDelete") {
            Some((p, v)) if deferred_identity.contains(&m.identity()) => Some((p, action(p, &name_of(p, v, &what)?)?)),
            _ => None,
        };
        if let Some((op, _)) = n.get("owns") {
            return err(op, format!("{what}: owns: goes on a to-one side that has fields: and references:, not on {target}{}", if member.ty.list { "[]" } else { "" }));
        }
        n.finish()?;
        let back: Vec<RelArgs> = target_decl
            .members
            .iter()
            .filter(|o| o.ty.name == m.identity() && !std::ptr::eq(*o, member))
            .filter_map(|o| o.attrs.iter().find(|a| a.name == "relation").map(rel_args))
            .filter(|r| !r.fields.is_empty() && r.name == name)
            .collect();
        let back = match back.as_slice() {
            [_] if placeholder_on_delete.is_some() => {
                return err(placeholder_on_delete.map_or(member.pos, |(p, _)| p), format!("{what}: onDelete: belongs on the relation that has fields:"));
            }
            [b] => b,
            // A model with declarations gets its owning relation from a pass: the pass fills `from`, `to` and `kind`'s key from `label`.
            [] if deferred_identity.contains(&m.identity()) => {
                if member.ty.list && member.ty.optional {
                    return err(member.ty.pos, format!("{what}: a to-many relation can't be optional"));
                }
                return Ok(RelationIr {
                    name: member.name.clone(),
                    kind: if member.ty.list { RelKind::Many } else { RelKind::One },
                    target: target.clone(),
                    from: vec![],
                    to: vec![],
                    foreign_key: false,
                    on_delete: placeholder_on_delete.map(|(_, a)| a),
                    on_update: None,
                    deferrable: None,
                    fk_name: None,
                    through: None,
                    label: Some(name.unwrap_or_default()),
                    join_label: None,
                    title,
                    owns: false,
                    path: vec![],
                    constraint: true,
                    conditions: vec![],
                    members: vec![],
                });
            }
            [] if name.as_deref().is_some_and(|n| n.contains("{model}")) => {
                return err(
                    member.pos,
                    format!("{what}: {{model}} in a relation name is only expanded in a relation that an extension pass derives; name this relation without it"),
                )
            }
            [] => {
                return err(
                    member.pos,
                    format!(
                        "{what}: {target} has no relation to {} with fields: / references:{}",
                        m.name,
                        name.as_ref().map(|n| format!(" named {n:?}")).unwrap_or_default()
                    ),
                )
            }
            _ => return err(member.pos, format!("{what}: {target} has several relations to {}; name them: @relation(\"name\", ...) on both sides", m.name)),
        };
        let (from, to) = (&back.references, &back.fields);
        if from.len() != to.len() {
            return err(member.pos, format!("{what}: the relation on {target} needs references: with one field for each of fields:"));
        }
        for (owner, keys) in [(m.name.as_str(), from), (target.as_str(), to)] {
            if let Some(field) = keys.iter().find(|k| is_json(owner, k)) {
                return err(member.pos, json_key_error(owner, field));
            }
        }
        let kind = if member.ty.list {
            if member.ty.optional {
                return err(member.ty.pos, format!("{what}: a to-many relation can't be optional"));
            }
            RelKind::Many
        } else {
            // has-one: the key on the other side must be unique
            if !member.ty.optional {
                return err(member.ty.pos, format!("{what}: a one-to-one back relation is optional: {target}?"));
            }
            if !is_unique(target_decl, to) {
                return err(
                    member.pos,
                    format!(
                        "{what}: {target}.{} must be unique for a one-to-one relation (@unique, or {target}[] for to-many)",
                        key_text(to)
                    ),
                );
            }
            RelKind::One
        };
        return Ok(RelationIr {
            name: member.name.clone(),
            kind,
            target: target.clone(),
            from: from.clone(),
            to: to.clone(),
            foreign_key: false,
            on_delete: None,
            on_update: None,
            deferrable: None,
            fk_name: None,
            through: None,
            label: None,
            join_label: None,
            title,
            owns: false,
            path: vec![],
            constraint: true,
            conditions: vec![],
            members: vec![],
        });
    };
    if member.ty.list {
        return err(rel.pos, format!("{what}: fields: goes on the to-one side, not on {target}[]"));
    }
    for name in &from {
        let Some(local) = fields.iter().find(|f| &f.name == name) else {
            return err(fpos, format!("{what}: no field {name} in this model"));
        };
        if local.ty == ColType::Json {
            return err(fpos, json_key_error(m.name.as_str(), name));
        }
        if local.nullable != member.ty.optional {
            let hint = if local.nullable { format!("{target}?") } else { target.clone() };
            return err(member.ty.pos, format!("{what}: {name} is {}nullable, so the relation type is `{hint}`", if local.nullable { "" } else { "not " }));
        }
    }
    let Some((tpos, to)) = to else { return err(rel.pos, format!("{what}: fields: needs references: [<field of {target}>]")) };
    if to.len() != from.len() {
        return err(tpos, format!("{what}: references: needs one field for each of fields: ({} for {})", to.len(), from.len()));
    }
    if let Some(field) = to.iter().find(|t| is_json(target, t)) {
        return err(tpos, json_key_error(target, field));
    }
    if !deferred_identity.contains(target) {
        if let Some(missing) = to.iter().find(|t| !target_fields.contains(&t.as_str())) {
            return err(tpos, format!("{what}: {target} has no field {missing}"));
        }
        if to.len() > 1 && !is_unique(target_decl, &to) {
            return err(
                tpos,
                format!("{what}: references: {} must be the primary key or a unique constraint of {target}, in that order", key_text(&to)),
            );
        }
    }
    let on_delete = match n.get("onDelete") {
        Some((p, v)) => Some(action(p, &name_of(p, v, &what)?)?),
        None => None,
    };
    let on_update = match n.get("onUpdate") {
        Some((p, v)) => Some(action(p, &name_of(p, v, &what)?)?),
        None => None,
    };
    let constraint = match n.get("constraint") {
        None => true,
        Some((_, Value::Bool(b))) => *b,
        Some((p, _)) => return err(p, format!("{what}: constraint must be true or false")),
    };
    if !constraint {
        for key in ["onDelete", "onUpdate", "deferrable", "map"] {
            if let Some((p, _)) = n.get(key) {
                return err(p, format!("{what}: {key}: does not go with constraint: false, because no foreign key constraint exists to act"));
            }
        }
    }
    let deferrable = deferrable(&mut n)?;
    let fk_name = n.str("map")?;
    let owns = n.bool("owns")?;
    if owns && !constraint {
        return err(rel.pos, format!("{what}: owns: does not go with constraint: false; an owned row needs the foreign key constraint"));
    }
    n.finish()?;
    Ok(RelationIr {
        name: member.name.clone(),
        kind: RelKind::One,
        target: target.clone(),
        from,
        to,
        foreign_key: true,
        on_delete,
        on_update,
        deferrable,
        fk_name,
        through: None,
        label: None,
        join_label: None,
        title,
        owns,
        path: vec![],
        constraint,
        conditions: vec![],
        members: vec![],
    })
}

/// `[a, b]` for several key fields, `a` for one.
fn key_text(fields: &[String]) -> String {
    match fields {
        [one] => one.clone(),
        many => format!("[{}]", many.join(", ")),
    }
}

/// Whether `fields` of `model` hold unique values together: `@id` / `@unique` on the one
/// field, or `@@id` / `@@unique` with exactly these fields in this order.
fn is_unique(model: &ModelDecl, fields: &[String]) -> bool {
    let own = match fields {
        [field] => model.members.iter().any(|mm| &mm.name == field && mm.attrs.iter().any(|a| a.name == "unique" || a.name == "id")),
        _ => false,
    };
    own || model.blocks.iter().any(|b| {
        (b.name == "unique" || b.name == "id")
            && matches!(b.args.positional.first(), Some((_, Value::List(items)))
                if items.len() == fields.len()
                    && items.iter().zip(fields).all(|((_, v), f)| matches!(v, Value::Path(p, None) if p.len() == 1 && &p[0] == f)))
    })
}

/// `tags Tag[] @relation(through: PostTag)`: a many-to-many relation through the
/// to-one relations of a join model, one to each side (`through_fields: [post, tag]`
/// names them when the join model has several).
fn many_to_many(
    m: &ModelDecl,
    member: &Member,
    what: &str,
    pos: Pos,
    join: &str,
    through_fields: &[String],
    models: &HashMap<&str, &ModelDecl>,
) -> Result<RelationIr> {
    let target = &member.ty.name;
    if !member.ty.list || member.ty.optional {
        return err(member.ty.pos, format!("{what}: a many-to-many relation is a list: {target}[]"));
    }
    let Some(join_decl) = models.get(join) else {
        return err(pos, format!("{what}: through: {join} is not a model"));
    };
    // the join model's to-one relations: (relation name, target, fields, references)
    let links: Vec<(&str, &str, RelArgs)> = join_decl
        .members
        .iter()
        .filter(|o| models.contains_key(o.ty.name.as_str()) && !o.ty.list)
        .filter_map(|o| o.attrs.iter().find(|a| a.name == "relation").map(|a| (o.name.as_str(), o.ty.name.as_str(), rel_args(a))))
        .filter(|(_, _, r)| !r.fields.is_empty())
        .collect();
    let pick = |rel: Option<&String>, to: &str, side: &str| -> Result<&RelArgs> {
        let found: Vec<&(&str, &str, RelArgs)> = match rel {
            Some(r) => links.iter().filter(|(n, _, _)| n == r).collect(),
            None => links.iter().filter(|(_, t, _)| *t == to).collect(),
        };
        match found.as_slice() {
            [(_, t, r)] if *t == to => Ok(r),
            [(n, t, _)] => err(pos, format!("{what}: {join}.{n} points at {t}, not {to}")),
            [] => err(pos, format!("{what}: {join} has no relation with fields: {} for the {side} side", match rel {
                Some(r) => format!("named {r}"),
                None => format!("to {to}"),
            })),
            _ => err(pos, format!("{what}: {join} has several relations to {to}; say which with through_fields: [<{side} side>, ...]")),
        }
    };
    let (source, target_link) = match through_fields {
        [] if m.identity() == *target => {
            return err(pos, format!("{what}: a many-to-many relation of {target} to itself needs through_fields: [<from>, <to>]"))
        }
        [] => (pick(None, &m.identity(), "source")?, pick(None, target, "target")?),
        [a, b] => (pick(Some(a), &m.identity(), "source")?, pick(Some(b), target, "target")?),
        _ => return err(pos, format!("{what}: through_fields takes two relations of {join}, e.g. [post, tag]")),
    };
    let ([from], [src]) = (source.references.as_slice(), source.fields.as_slice()) else {
        return err(pos, format!("{what}: the relation of {join} to {} needs fields: and references: with one field each", m.name));
    };
    let ([to], [dst]) = (target_link.references.as_slice(), target_link.fields.as_slice()) else {
        return err(pos, format!("{what}: the relation of {join} to {target} needs fields: and references: with one field each"));
    };
    Ok(RelationIr {
        name: member.name.clone(),
        kind: RelKind::Many,
        target: target.clone(),
        from: vec![from.clone()],
        to: vec![to.clone()],
        foreign_key: false,
        on_delete: None,
        on_update: None,
        deferrable: None,
        fk_name: None,
        through: Some(ThroughIr { model: join.to_owned(), source: src.clone(), target: dst.clone() }),
        label: None,
        join_label: None,
        title: None,
        owns: false,
        path: vec![],
        constraint: true,
        conditions: vec![],
        members: vec![],
    })
}

/// What follows the field or expression of an index or exclusion key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyOptions {
    pub desc: bool,
    pub nulls: Option<Nulls>,
    pub opclass: Option<String>,
    pub collation: Option<String>,
    /// The exclusion operator; only an exclusion key has it.
    pub op: Option<String>,
}

/// The options of one key: a leading `-` (`minus`) or `sort:`, then `nulls:`, `ops:`, `collate:`
/// and, with `with_op`, `op:`. The first `lead` positional arguments are not options.
pub(super) fn key_options(p: Pos, args: &Args, what: &str, minus: bool, lead: usize, with_op: bool) -> Result<KeyOptions> {
    if args.positional.len() > lead {
        return err(p, format!("{what}: key options are named (sort:, nulls:, ops:, collate:{})", if with_op { ", op:" } else { "" }));
    }
    let label = if with_op { format!("{what}: exclusion key") } else { format!("{what} key") };
    let mut n = Named::new(label.clone(), args);
    let desc = match n.name("sort")?.as_deref() {
        None => minus,
        Some(_) if minus => return err(p, format!("{what}: give `-` or sort:, not both")),
        Some("Asc") => false,
        Some("Desc") => true,
        Some(o) => return err(p, format!("sort must be Asc or Desc, not {o}")),
    };
    let nulls = match n.name("nulls")?.as_deref() {
        None => None,
        Some("first") => Some(Nulls::First),
        Some("last") => Some(Nulls::Last),
        Some(o) => return err(p, format!("nulls must be first or last, not {o}")),
    };
    let opclass = match n.get("ops") {
        None => None,
        Some((op, v @ Value::Path(path, Some(_)))) if path.len() == 1 && path[0] == "raw" => Some(raw_sql(op, v, what)?),
        Some((op, v)) => Some(name_of(op, v, &format!("{what}: ops"))?),
    };
    let collation = n.str("collate")?;
    let op = if with_op {
        n.str("op")?
    } else if let Some((op, _)) = n.get("op") {
        return err(op, format!("{label}: op: is for exclusion keys; use @@exclude"));
    } else {
        None
    };
    n.finish()?;
    Ok(KeyOptions { desc, nulls, opclass, collation, op })
}

/// `[field, -field, field(sort: Desc, ops: raw("x")), sql("expr", ...)]` -> index keys
/// (and the exclusion operator of each, when `with_op`).
fn keys(m: &ModelIr, pending: Option<&Pendings>, pos: Pos, v: Option<&Value>, what: &str, with_op: bool) -> Result<Vec<(IndexColumnIr, Option<String>)>> {
    let Some(Value::List(items)) = v else {
        return err(pos, format!("{what}: the first argument is a list of keys, e.g. [author_id, created_at(sort: Desc)]"));
    };
    if items.is_empty() {
        return err(pos, format!("{what}: no keys"));
    }
    let mut out = vec![];
    for (p, item) in items {
        let (minus, operand_pos, item) = match item {
            Value::Desc(inner) => (true, inner.0, &inner.1),
            item => (false, *p, item),
        };
        // A leading `-` on a function call is negation; on a field it is `sort: Desc`.
        let mut negated = None;
        let (field, expr, args) = match item {
            Value::Path(path, _) if minus && path.len() == 1 && path[0] == "sql" => {
                return err(*p, format!("{what}: an expression key takes sort: Desc, not `-`"));
            }
            Value::Path(path, args) if path.len() == 1 && path[0] == "sql" => {
                let Some(args) = args else { return err(*p, "sql(\"...\") needs an expression") };
                let Some((_, Value::Str(e))) = args.positional.first() else {
                    return err(*p, "sql(\"...\") takes the expression as a string");
                };
                (None, Some(e.clone()), args.clone())
            }
            Value::Path(path, Some(_)) if path.len() == 1 && !m.fields.iter().any(|f| f.name == path[0]) && super::expr::function(&path[0]).is_some() => {
                if minus {
                    negated = Some(Value::Neg(*p, Box::new((operand_pos, item.clone()))));
                }
                (None, None, Args::default())
            }
            Value::Path(path, args) if path.len() == 1 => {
                (Some(path[0].clone()), None, args.clone().unwrap_or(Args { pos: *p, ..Default::default() }))
            }
            Value::Binary(..) | Value::Method(..) | Value::Neg(..) | Value::Not(..) => (None, None, Args::default()),
            _ => return err(*p, format!("{what}: a key is a field name, an expression or sql(\"...\")")),
        };
        if field.is_none() && expr.is_none() {
            if (minus && negated.is_none()) || with_op || !args.named.is_empty() {
                let why = if with_op { "an exclusion key needs op:, so write it as sql(\"...\", op: \"...\")" } else { "an expression key takes no options, so write it as sql(\"...\", sort: Desc, ...)" };
                return err(*p, format!("{what}: {why}"));
            }
            let Some(pending) = pending else { return err(*p, format!("{what}: a native expression key is not available here; write sql(\"...\")")) };
            out.push((IndexColumnIr { field: None, expr: Some(pending.defer(&m.name, Context::IndexKey, *p, negated.as_ref().unwrap_or(item))), opclass: None, collation: None, desc: false, nulls: None }, None));
            continue;
        }
        let KeyOptions { desc, nulls, opclass, collation, op } = key_options(*p, &args, what, minus, usize::from(expr.is_some()), with_op)?;
        if with_op && op.is_none() {
            return err(*p, format!("{what}: each exclusion key needs op: \"=\" / \"&&\" / ..."));
        }
        out.push((IndexColumnIr { field, expr, opclass, collation, desc, nulls }, op));
    }
    Ok(out)
}

/// The `where:` of an index or an exclusion.
fn filter(n: &mut Named<'_>, pending: Option<&Pendings>, model: &str, what: &str) -> Result<Option<String>> {
    let Some(extent) = n.extent("where") else { return Ok(None) };
    let Some((_, value)) = n.get("where") else { return Ok(None) };
    Ok(Some(expression(pending, model, Context::IndexFilter, &format!("{what}: where"), extent, value)?))
}

// SQL escape nodes carry no type proof, including when nested in a native tree.
fn fully_checked(node: &super::expr::Node) -> bool {
    use super::expr::NodeKind;
    match &node.kind {
        NodeKind::Sql(_) => false,
        NodeKind::Call { args, .. } => args.iter().all(fully_checked),
        NodeKind::Method { receiver, args, .. } => fully_checked(receiver) && args.iter().all(fully_checked),
        NodeKind::Binary(_, a, b) => fully_checked(a) && fully_checked(b),
        NodeKind::Not(a) | NodeKind::Neg(a) | NodeKind::IsNull { operand: a, .. } | NodeKind::Key { inner: a, .. } => fully_checked(a),
        _ => true,
    }
}

/// The native expressions that wait for the extension passes, and the proof that a text was checked.
pub struct Deferred {
    list: Vec<PendingExpr>,
    warnings: Vec<Diagnostic>,
    /// The indexes in `list` of the expressions that still stand as markers.
    open: Vec<usize>,
    /// The indexes in `list` of the expressions whose warnings the caller already has.
    seen: BTreeSet<usize>,
    /// (model, slot kind, SQL text) of every checked expression that lowering put in a model.
    checked: BTreeSet<(String, &'static str, String)>,
}

/// The expression slots of a model: kind, path and text. `path` is a position in this model, so it is valid only for this list of indexes and constraints.
fn for_each_slot(models: &mut [ModelIr], mut f: impl FnMut(&str, &'static str, String, &mut String)) {
    for m in models {
        for fld in &mut m.fields {
            if let Some(expr) = &mut fld.check { f(&m.name, "field", format!("field:{}", fld.name), expr); }
            if let Some(g) = &mut fld.generated { f(&m.name, "generated", format!("generated:{}", fld.name), &mut g.sql); }
        }
        for (i, ix) in m.indexes.iter_mut().enumerate() {
            for (k, key) in ix.columns.iter_mut().enumerate() {
                if let Some(expr) = &mut key.expr { f(&m.name, "index-key", format!("index:{i}:key:{k}"), expr); }
            }
            if let Some(expr) = &mut ix.where_ { f(&m.name, "index-where", format!("index:{i}:where"), expr); }
        }
        for (i, c) in m.constraints.iter_mut().enumerate() {
            match c {
                ConstraintIr::Check { expr, .. } => f(&m.name, "check", format!("check:{i}"), expr),
                ConstraintIr::Exclude { elements, where_, .. } => {
                    for (k, e) in elements.iter_mut().enumerate() {
                        if let Some(expr) = &mut e.column.expr { f(&m.name, "exclude-key", format!("exclude:{i}:key:{k}"), expr); }
                    }
                    if let Some(expr) = where_ { f(&m.name, "exclude-where", format!("exclude:{i}:where"), expr); }
                }
                _ => {}
            }
        }
    }
}

impl Deferred {
    /// Rewrites each marker of `ir` (a schema that no `resolve` has seen) to a text that holds its expression,
    /// so [`Deferred::from_portable`] can rebuild the list in another process and for another database.
    pub(crate) fn portable(&self, ir: &mut SchemaIr) {
        let rewrite = |models: &mut [ModelIr]| for_each_slot(models, |_, _, _, slot| {
            let Some(i) = slot.strip_prefix(MARK).and_then(|n| n.parse::<usize>().ok()) else { return };
            if let Ok(json) = serde_json::to_string(&self.list[i]) { *slot = format!("{PORTABLE}{json}"); }
        });
        rewrite(&mut ir.models);
        if let Some(storage) = &mut ir.behavior.storage { rewrite(&mut storage.models); }
    }

    /// The inverse of [`Deferred::portable`]: the expressions that the slots of `ir` carry, with a marker in each slot.
    pub(crate) fn from_portable(ir: &mut SchemaIr) -> Result<Self> {
        let mut list: Vec<PendingExpr> = vec![];
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut failure = None;
        let mut take = |models: &mut [ModelIr]| for_each_slot(models, |_, _, _, slot| {
            let Some(json) = slot.strip_prefix(PORTABLE) else { return };
            let i = match seen.get(json) {
                Some(i) => *i,
                None => match serde_json::from_str::<PendingExpr>(json) {
                    Ok(e) => { list.push(e); seen.insert(json.to_owned(), list.len() - 1); list.len() - 1 }
                    Err(e) => { failure = Some(e.to_string()); return }
                },
            };
            *slot = format!("{MARK}{i}");
        });
        take(&mut ir.models);
        if let Some(storage) = &mut ir.behavior.storage { take(&mut storage.models); }
        if let Some(msg) = failure { return Err(super::syntax::Error { pos: Pos::default(), msg: format!("a stored native expression does not parse: {msg}") }); }
        Ok(Deferred { open: (0..list.len()).collect(), seen: BTreeSet::new(), warnings: vec![], list, checked: BTreeSet::new() })
    }

    fn new(pending: Pendings) -> Self {
        let list = pending.list.take();
        Deferred { open: (0..list.len()).collect(), seen: BTreeSet::new(), warnings: pending.warnings.take(), list, checked: BTreeSet::new() }
    }

    /// Checks each open expression against the whole schema, lowers it to SQL text and puts the text in every slot that holds its marker:
    /// the logical models, the physical copies and the copies that a pass made of a marker.
    /// Text that an earlier round already resolved stays plain text in a pass copy; only the model that wrote it gets a slot.
    /// An expression that names an unknown field stays open unless `last`; then the error names the model that wrote the expression.
    /// Returns the warnings, in source order.
    pub fn resolve(&mut self, ir: &mut SchemaIr, last: bool) -> Result<Vec<Diagnostic>> {
        self.resolve_with(ir, last, true)
    }

    /// [`Deferred::resolve`] that leaves every marker in the IR: it only checks.
    /// A schema that keeps its markers through the passes can store each expression and render it for any database.
    pub fn check(&mut self, ir: &mut SchemaIr, last: bool) -> Result<Vec<Diagnostic>> {
        self.resolve_with(ir, last, false)
    }

    fn resolve_with(&mut self, ir: &mut SchemaIr, last: bool, substitute: bool) -> Result<Vec<Diagnostic>> {
        let as_error = |d: Diagnostic| super::syntax::Error { pos: Pos { line: d.span.line, col: d.span.column, len: 0 }, msg: d.message };
        let mut warnings = std::mem::take(&mut self.warnings);
        let mut texts: Vec<Option<(String, bool)>> = vec![None; self.list.len()];
        let mut still_open = vec![];
        for &i in &self.open {
            let e = &self.list[i];
            let done = super::expr::check_known(ir, &e.model, e.context, e.pos, &e.value, &e.members).and_then(|checked| {
                let sql = super::render::render(ir, ir.dialect, &checked.root)?;
                Ok((sql, fully_checked(&checked.root), super::expr::unchecked_members(ir, &checked.root), checked.warnings))
            });
            match done {
                Ok((sql, proven, members, found)) => {
                    self.list[i].members = members;
                    if self.seen.insert(i) { warnings.extend(found); }
                    if substitute { texts[i] = Some((sql, proven)); } else { still_open.push(i); }
                }
                Err(d) if !last && super::expr::is_unknown_field(&d) => still_open.push(i),
                Err(d) => return Err(as_error(d)),
            }
        }
        self.open = still_open;
        if !substitute { warnings.sort_by_key(|w| (w.span.line, w.span.column)); return Ok(warnings); }
        let checked = &mut self.checked;
        let mut fill = |models: &mut [ModelIr]| for_each_slot(models, |model, kind, _, slot| {
            let Some(i) = slot.strip_prefix(MARK).and_then(|n| n.parse::<usize>().ok()) else { return };
            let Some((sql, proven)) = &texts[i] else { return };
            *slot = sql.clone();
            if *proven { checked.insert((model.to_owned(), kind, sql.clone())); }
        });
        fill(&mut ir.models);
        if let Some(storage) = &mut ir.behavior.storage { fill(&mut storage.models); }
        warnings.sort_by_key(|w| (w.span.line, w.span.column));
        Ok(warnings)
    }

    /// Records which slots of the final models hold a checked text, so the migration may adopt equivalent SQL there.
    /// A pass can add or reorder indexes and constraints of the physical models, so the slots come from the final positions and from the text.
    /// Appends to the slots that the IR already holds. Fails if a marker is left in the IR.
    pub fn finish(self, ir: &mut SchemaIr) -> Result<()> {
        let mut left = false;
        for_each_slot(&mut ir.models, |_, _, _, slot| left |= slot.contains(MARK));
        if let Some(storage) = &mut ir.behavior.storage { for_each_slot(&mut storage.models, |_, _, _, slot| left |= slot.contains(MARK)); }
        if left {
            return Err(super::syntax::Error { pos: Pos::default(), msg: "a native expression was not resolved: an extension pass moved it where the compiler does not look".into() });
        }
        let mut slots = vec![];
        let models = match &mut ir.behavior.storage { Some(storage) => &mut storage.models, None => &mut ir.models };
        for_each_slot(models, |model, kind, path, slot| {
            if self.checked.contains(&(model.to_owned(), kind, slot.clone())) { slots.push((model.to_owned(), path)); }
        });
        for slot in slots {
            if !ir.native_expression_slots.contains(&slot) { ir.native_expression_slots.push(slot); }
        }
        Ok(())
    }
}

/// `type: Gin` (Prisma's names) or `type: hnsw` -> the access method.
fn method(n: &mut Named<'_>) -> Result<Option<String>> {
    Ok(n.name("type")?.map(|t| t.to_lowercase()))
}

/// Every old `@@trigger` argument and the new argument that replaces it.
const OLD_TRIGGER_ARGS: [(&str, &str); 7] = [
    ("before", "when: before, operation: [...]"),
    ("after", "when: after, operation: [...]"),
    ("instead_of", "when: instead_of, operation: [...]"),
    ("for_each", "level: row | statement"),
    ("update_of", "operation: [update_of(a, b)]"),
    ("body", "func: \"...\""),
    ("function", "func: <function block name>"),
];

fn trigger_event(pos: Pos, name: &str) -> Result<TriggerEvent> {
    Ok(match name {
        "insert" => TriggerEvent::Insert,
        "update" => TriggerEvent::Update,
        "delete" => TriggerEvent::Delete,
        "truncate" => TriggerEvent::Truncate,
        o => return err(pos, format!("unknown trigger event {o}; use insert, update, update_of(a, b), delete or truncate")),
    })
}

/// The SQL with the text of each single-quoted literal blanked: a word in a literal is no mention of a row.
fn blank_literals(sql: &str) -> String {
    let mut in_literal = false;
    sql.chars().map(|c| if c == '\'' { in_literal = !in_literal; c } else if in_literal { ' ' } else { c }).collect()
}

/// A whole-word, case-insensitive mention of `OLD.` or `NEW.` in raw SQL, outside a string literal.
pub(crate) fn reads_row(sql: &str, which: &str) -> bool {
    let lower = blank_literals(sql).to_lowercase();
    let is_id = |c: char| c.is_alphanumeric() || c == '_' || c == '"';
    lower.match_indices(which).any(|(i, _)| {
        !lower[..i].chars().next_back().is_some_and(is_id) && lower[i + which.len()..].trim_start().starts_with('.')
    })
}

/// One change helper of a `condition:`: `any_change(a, b, exclude: [c], exclude_auto: true)`.
fn change_helper(pos: Pos, v: &Value, what: &str) -> Result<Option<ChangeIr>> {
    let Value::Path(p, Some(args)) = v else { return Ok(None) };
    let kind = match p.as_slice() {
        [n] if n == "any_change" => ChangeKind::AnyChange,
        [n] if n == "all_change" => ChangeKind::AllChange,
        [n] if n == "any_dont_change" => ChangeKind::AnyDontChange,
        [n] if n == "all_dont_change" => ChangeKind::AllDontChange,
        _ => return Ok(None),
    };
    let helper = p[0].clone();
    let mut n = Named::new(format!("{what}: {helper}"), args);
    let fields = args.positional.iter().map(|(fp, fv)| name_of(*fp, fv, &n.what)).collect::<Result<Vec<_>>>()?;
    let exclude = n.names("exclude")?;
    let exclude_auto = n.bool("exclude_auto")?;
    n.finish()?;
    if !fields.is_empty() && (!exclude.is_empty() || exclude_auto) {
        return err(pos, format!("{what}: {helper}: exclude: and exclude_auto: leave fields out of the whole model; name no fields with them"));
    }
    Ok(Some(ChangeIr { kind, fields, exclude, exclude_auto }))
}

/// A list value as its items, or a single value as a one-item list.
fn list_items(pos: Pos, v: &Value) -> Vec<(Pos, &Value)> {
    match v {
        Value::List(items) => items.iter().map(|(p, v)| (*p, v)).collect(),
        v => vec![(pos, v)],
    }
}

/// The `operation:` events of a trigger, and the fields of its `update_of(...)`.
fn trigger_events(n: &mut Named<'_>, what: &str, pos: Pos) -> Result<(Vec<TriggerEvent>, Vec<String>)> {
    let Some((op_pos, op)) = n.get("operation") else {
        return err(pos, format!("{what}: give the events: operation: [insert, update, update_of(a, b), delete, truncate]"));
    };
    parse_trigger_events(op_pos, op, what)
}

fn parse_trigger_events(op_pos: Pos, op: &Value, what: &str) -> Result<(Vec<TriggerEvent>, Vec<String>)> {
    let mut events = vec![];
    let mut update_of = vec![];
    let mut seen_update_of = false;
    for (p, v) in list_items(op_pos, op) {
        match v {
            Value::Path(path, None) if path.len() == 1 => {
                let e = trigger_event(p, &path[0])?;
                if events.contains(&e) { return err(p, format!("{what}: operation names {} twice", path[0])); }
                events.push(e);
            }
            Value::Path(path, Some(args)) if path.len() == 1 && path[0] == "update_of" => {
                if seen_update_of || events.contains(&TriggerEvent::Update) {
                    return err(p, format!("{what}: operation takes update or one update_of(...), not both"));
                }
                seen_update_of = true;
                if args.positional.is_empty() || !args.named.is_empty() {
                    return err(p, format!("{what}: update_of(a, b) takes the field names"));
                }
                update_of = args.positional.iter().map(|(fp, fv)| name_of(*fp, fv, what)).collect::<Result<_>>()?;
                events.push(TriggerEvent::Update);
            }
            _ => return err(p, format!("{what}: operation takes insert, update, update_of(a, b), delete or truncate")),
        }
        if events.iter().filter(|e| **e == TriggerEvent::Update).count() > 1 {
            return err(p, format!("{what}: operation takes update or one update_of(...), not both"));
        }
    }
    if events.is_empty() {
        return err(op_pos, format!("{what}: operation names no event"));
    }
    Ok((events, update_of))
}

/// The `referencing(old: o, new: n)` clause: both table names and its position.
fn trigger_referencing(b: &Attr, what: &str) -> Result<(Option<String>, Option<String>, Option<Pos>)> {
    let (mut old_table, mut new_table) = (None, None);
    let mut referencing_pos = None;
    for (p, v) in b.args.positional.iter().skip(1).map(|(p, v)| (*p, v)) {
        let Value::Path(path, Some(args)) = v else { return err(p, format!("{what}: unexpected argument; use referencing(old: o, new: n)")) };
        if path.len() != 1 || path[0] != "referencing" || !args.positional.is_empty() {
            return err(p, format!("{what}: unexpected argument; use referencing(old: o, new: n)"));
        }
        if referencing_pos.is_some() { return err(p, format!("{what}: referencing(...) twice")); }
        referencing_pos = Some(p);
        let mut r = Named::new(format!("{what}: referencing"), args);
        old_table = r.name("old")?;
        new_table = r.name("new")?;
        r.finish()?;
        if old_table.is_none() && new_table.is_none() {
            return err(p, format!("{what}: referencing(old: o, new: n) names at least one table"));
        }
        if old_table.is_some() && old_table == new_table {
            return err(p, format!("{what}: referencing: old and new need two different names"));
        }
    }
    Ok((old_table, new_table, referencing_pos))
}

/// `@@trigger(name, when: ..., operation: [...], level: ..., condition: ..., referencing(...), deferrable: ..., func: ...)`.
fn trigger_attr(b: &Attr, what: &str) -> Result<TriggerIr> {
    let name = match b.args.positional.first() {
        Some((p, v)) => name_of(*p, v, what)?,
        None => return err(b.pos, format!("{what}: the first argument is the trigger name")),
    };
    let what = format!("{what}({name})");
    let mut n = Named::new(what.clone(), &b.args);
    for (old, new) in OLD_TRIGGER_ARGS {
        if let Some((p, _)) = n.get(old) {
            return err(p, format!("{what}: `{old}:` is removed; use `{new}`"));
        }
    }
    let timing = match n.get("when") {
        None => return err(b.pos, format!("{what}: say when it fires: when: before | after | instead_of")),
        Some((_, Value::Path(p, None))) if p.len() == 1 && p[0] == "before" => TriggerTiming::Before,
        Some((_, Value::Path(p, None))) if p.len() == 1 && p[0] == "after" => TriggerTiming::After,
        Some((_, Value::Path(p, None))) if p.len() == 1 && p[0] == "instead_of" => TriggerTiming::InsteadOf,
        Some((p, _)) => return err(p, format!("{what}: `when:` takes before, after or instead_of; a SQL test is `condition: \"...\"`")),
    };
    let (events, update_of) = trigger_events(&mut n, &what, b.pos)?;
    let level = match n.name("level")?.as_deref() {
        None | Some("row") => ForEach::Row,
        Some("statement") => ForEach::Statement,
        Some(o) => return err(b.pos, format!("{what}: level must be row or statement, not {o}")),
    };
    let mut raw: Vec<String> = vec![];
    let mut changes: Vec<ChangeIr> = vec![];
    let mut cond_pos = b.pos;
    if let Some((cp, v)) = n.get("condition") {
        cond_pos = cp;
        for (p, v) in list_items(cp, v) {
            match change_helper(p, v, &what)? {
                Some(c) => changes.push(c),
                None => raw.push(raw_sql(p, v, &format!("{what}: condition"))?),
            }
        }
    }
    let (old_table, new_table, referencing_pos) = trigger_referencing(b, &what)?;
    let deferrable = deferrable(&mut n)?;
    let (mut body, mut function) = (None, None);
    match n.get("func") {
        None => return err(b.pos, format!("{what}: give func: \"...\" (a body) or func: name (a `function` block)")),
        Some((_, Value::Path(p, None))) if p.len() == 1 => function = Some(p[0].clone()),
        Some((p, v)) => body = Some(raw_sql(p, v, &format!("{what}: func"))?),
    }
    let declare = n.str("declare")?;
    let args = match n.get("args") {
        None => vec![],
        Some((_, Value::List(items))) => items.iter().map(|(p, v)| sql_text(*p, v)).collect::<Result<_>>()?,
        Some((p, _)) => return err(p, "args: takes a list"),
    };
    let language = n.name("language")?;
    let skippable = n.bool("skippable")?;
    n.finish()?;
    if declare.is_some() && function.is_some() {
        return err(b.pos, format!("{what}: declare: belongs to a func: body; a `function` block has its own declare section"));
    }
    let has = |e| events.contains(&e);
    if let Some(p) = referencing_pos {
        if timing != TriggerTiming::After { return err(p, format!("{what}: referencing needs when: after")); }
        if events.len() != 1 { return err(p, format!("{what}: referencing needs exactly one event in operation")); }
        if !update_of.is_empty() { return err(p, format!("{what}: referencing allows no update_of(...)")); }
        if deferrable.is_some() { return err(p, format!("{what}: referencing allows no deferrable:")); }
        if old_table.is_some() && !(has(TriggerEvent::Update) || has(TriggerEvent::Delete)) {
            return err(p, format!("{what}: referencing old: needs an update or delete event"));
        }
        if new_table.is_some() && !(has(TriggerEvent::Update) || has(TriggerEvent::Insert)) {
            return err(p, format!("{what}: referencing new: needs an update or insert event"));
        }
    }
    if deferrable.is_some() && (timing != TriggerTiming::After || level != ForEach::Row) {
        return err(b.pos, format!("{what}: deferrable: needs when: after and level: row"));
    }
    if timing == TriggerTiming::InsteadOf {
        if level != ForEach::Row { return err(b.pos, format!("{what}: instead_of needs level: row")); }
        if !raw.is_empty() || !changes.is_empty() { return err(cond_pos, format!("{what}: instead_of allows no condition:")); }
        if !update_of.is_empty() { return err(b.pos, format!("{what}: instead_of allows no update_of(...)")); }
        if skippable { return err(b.pos, format!("{what}: instead_of allows no skippable: true (the skip guard is a WHEN term)")); }
    }
    if has(TriggerEvent::Truncate) && level != ForEach::Statement {
        return err(b.pos, format!("{what}: truncate needs level: statement"));
    }
    if !changes.is_empty() {
        if level != ForEach::Row { return err(cond_pos, format!("{what}: a change helper needs level: row")); }
        if events.iter().any(|e| *e != TriggerEvent::Update) {
            return err(cond_pos, format!("{what}: a change helper reads OLD and NEW; it needs update as the only event"));
        }
    }
    for sql in &raw {
        if level == ForEach::Statement && (reads_row(sql, "old") || reads_row(sql, "new")) {
            return err(cond_pos, format!("{what}: a statement-level condition cannot read OLD or NEW"));
        }
        if has(TriggerEvent::Insert) && reads_row(sql, "old") {
            return err(cond_pos, format!("{what}: a condition of an insert trigger cannot read OLD"));
        }
        if has(TriggerEvent::Delete) && reads_row(sql, "new") {
            return err(cond_pos, format!("{what}: a condition of a delete trigger cannot read NEW"));
        }
    }
    let when = (!raw.is_empty()).then(|| raw.iter().map(|c| if raw.len() > 1 { format!("({c})") } else { c.clone() }).collect::<Vec<_>>().join(" AND "));
    Ok(TriggerIr {
        skippable: skippable.then(|| name.clone()),
        guard: skippable,
        name,
        timing,
        events,
        update_of,
        for_each: level,
        when,
        function,
        args,
        body,
        language,
        old_table,
        new_table,
        deferrable,
        declare,
        changes,
        replaces_rule: None,
    })
}

fn model_block(m: &mut ModelIr, b: &Attr, pending: Option<&Pendings>) -> Result<()> {
    let what = format!("{}: @@{}", m.name, b.name);
    let first = b.args.positional.first().map(|(_, v)| v);
    let extra_positional = |max: usize| -> Result<()> {
        match b.args.positional.get(max) {
            Some((p, _)) => err(*p, format!("{what}: too many positional arguments")),
            None => Ok(()),
        }
    };
    match b.name.as_str() {
        "partition" => {
            if m.partition.is_some() { return err(b.pos, format!("{what}: declared twice")); }
            let mut n = Named::new(what.clone(), &b.args);
            n.no_positional()?;
            let mut partition = None;
            for strategy in ["list", "range", "hash"] {
                if let Some((p, v)) = n.get(strategy) {
                    if partition.is_some() { return err(p, format!("{what}: give one strategy")); }
                    let keys = keys(m, None, p, Some(v), &what, false)?.into_iter().map(|(k, _)| k).collect();
                    partition = Some(PartitionKeyIr { strategy: strategy.into(), keys });
                }
            }
            n.finish()?;
            m.partition = Some(partition.ok_or_else(|| super::syntax::Error { pos: b.pos, msg: format!("{what}: give list:, range: or hash:") })?);
        }
        "map" | "comment" | "label" | "renamed_from" | "managed" | "query_set" | "model_methods" | "materialized" | "depends_on" => {}
        "index" => {
            extra_positional(1)?;
            let columns: Vec<IndexColumnIr> = keys(m, pending, b.pos, first, &what, false)?.into_iter().map(|(k, _)| k).collect();
            // `@@index([col])` is the column's own index
            if let ([c], []) = (columns.as_slice(), b.args.named.as_slice()) {
                if c.expr.is_none() && c.opclass.is_none() && c.collation.is_none() && !c.desc && c.nulls.is_none() {
                    if let Some(f) = m.fields.iter_mut().find(|f| Some(&f.name) == c.field.as_ref()) {
                        f.index = true;
                        return Ok(());
                    }
                }
            }
            let mut n = Named::new(what.clone(), &b.args);
            let method = method(&mut n)?;
            let with = match n.get("with") {
                None => vec![],
                Some((_, Value::Object(entries))) => {
                    entries.iter().map(|(k, p, v)| Ok((k.clone(), param(*p, v)?))).collect::<Result<_>>()?
                }
                Some((p, _)) => return err(p, format!("{what}: with: takes {{ name: value, ... }}")),
            };
            let ix = IndexIr {
                name: n.db_name()?,
                columns,
                unique: n.bool("unique")?,
                method,
                where_: filter(&mut n, pending, &m.name, &what)?,
                include: n.names("include")?,
                with,
                nulls_not_distinct: n.bool("nulls_not_distinct")?,
                requires: vec![],
            };
            n.finish()?;
            m.indexes.push(ix);
        }
        "unique" => {
            extra_positional(1)?;
            let fields = match first {
                Some(Value::List(items)) => items
                    .iter()
                    .map(|(p, v)| match v {
                        // a UNIQUE constraint has no key order; a unique index has
                        Value::Desc(_) => err(*p, format!("{what}: a unique constraint has no order; use @@index([...], unique: true) for a descending key")),
                        v => name_of(*p, v, &what),
                    })
                    .collect::<Result<Vec<_>>>()?,
                _ => return err(b.pos, format!("{what}: takes a list of fields, e.g. @@unique([author_id, slug])")),
            };
            let mut n = Named::new(what.clone(), &b.args);
            let c = ConstraintIr::Unique {
                name: n.db_name()?,
                fields,
                nulls_not_distinct: n.bool("nulls_not_distinct")?,
                deferrable: deferrable(&mut n)?,
            };
            n.finish()?;
            m.constraints.push(c);
        }
        "check" => {
            extra_positional(1)?;
            let Some((pos, value)) = b.args.positional.first() else {
                return err(b.pos, format!("{what}: takes an expression, e.g. @@check(price > 0)"));
            };
            let mut n = Named::new(what.clone(), &b.args);
            let c = ConstraintIr::Check { name: n.str("name")?, expr: expression(pending, &m.name, Context::Check, &what, *pos, value)? };
            n.finish()?;
            m.constraints.push(c);
        }
        "exclude" => {
            extra_positional(1)?;
            let ks = keys(m, pending, b.pos, first, &what, true)?;
            let mut n = Named::new(what.clone(), &b.args);
            let method = method(&mut n)?.unwrap_or_else(|| "gist".into());
            // `=` on a plain column inside GiST needs btree_gist.
            let requires = if method == "gist" && ks.iter().any(|(k, op)| k.field.is_some() && op.as_deref() == Some("=")) {
                vec!["btree_gist".to_owned()]
            } else {
                vec![]
            };
            let c = ConstraintIr::Exclude {
                name: n.str("name")?,
                method: Some(method),
                elements: ks
                    .into_iter()
                    .map(|(column, op)| ExcludeElementIr { column, operator: op.unwrap_or_default() })
                    .collect(),
                where_: filter(&mut n, pending, &m.name, &what)?,
                deferrable: deferrable(&mut n)?,
                requires,
            };
            n.finish()?;
            m.constraints.push(c);
        }
        "trigger" => {
            let t = trigger_attr(b, &what)?;
            m.triggers.push(t);
        }
        "id" => {}
        other => {
            return err(
                b.pos,
                format!(
                    "{}: unknown attribute @@{other}; use @@map, @@index, @@unique, @@check, @@exclude, @@trigger, \
                     @@comment, @@label or @@renamed_from",
                    m.name
                ),
            )
        }
    }
    Ok(())
}

/// A storage parameter value as SQL.
fn param(pos: Pos, v: &Value) -> Result<String> {
    Ok(match v {
        Value::Str(s) => format!("'{}'", s.replace('\'', "''")),
        other => sql_text(pos, other)?,
    })
}

/// A behavioral declaration argument as literal JSON: a bare identifier is a string.
/// An argument of kind `expression` keeps its syntax (`expr_arg`); the core checks it once the model shape is final.
/// Bare names, `null` and objects are literals only for arguments of kind `value`
/// (or of an attribute no compiled manifest declares, which validation rejects later).
fn declaration_value(pos: Pos, value: &Value, kind: Option<ArgumentKind>) -> Result<serde_json::Value> {
    if kind == Some(ArgumentKind::TriggerEvents) {
        let (operations, fields) = parse_trigger_events(pos, value, "operation")?;
        return Ok(serde_json::json!({ "operations": operations, "fields": fields }));
    }
    if kind == Some(ArgumentKind::TriggerCondition) {
        let mut raw = vec![];
        let mut changes = vec![];
        for (p, v) in list_items(pos, value) {
            match change_helper(p, v, "condition")? {
                Some(helper) => changes.push(helper),
                None => raw.push(raw_sql(p, v, "condition")?),
            }
        }
        let sql = match raw.len() {
            0 | 1 => raw.pop(),
            _ => Some(raw.into_iter().map(|s| format!("({s})")).collect::<Vec<_>>().join(" AND ")),
        };
        return Ok(serde_json::json!({ "sql": sql, "changes": changes }));
    }
    if kind == Some(ArgumentKind::Expression) {
        return Ok(super::expr_arg::marker(pos, value));
    }
    if kind.is_some_and(|k| k != ArgumentKind::Value) {
        return json_of(pos, value);
    }
    Ok(match value {
        Value::Path(path, None) if path.as_slice() == ["null"] => serde_json::Value::Null,
        Value::Path(path, None) => serde_json::Value::String(path.join(".")),
        Value::Path(_, Some(_)) => return err(pos, "behavioral arguments require literal values, not function calls"),
        Value::List(items) => serde_json::Value::Array(items.iter().map(|(p, v)| declaration_value(*p, v, None)).collect::<Result<_>>()?),
        Value::Object(entries) => {
            let mut object = serde_json::Map::new();
            for (key, pos, value) in entries {
                if object.insert(key.clone(), declaration_value(*pos, value, None)?).is_some() {
                    return err(*pos, format!("duplicate behavioral object key {key}"));
                }
            }
            serde_json::Value::Object(object)
        }
        value => json_of(pos, value)?,
    })
}

/// The namespaces (`outside` of `@@outside.tag`) of the behavioral attributes that the items use.
pub(super) fn used_namespaces(items: &[Item]) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let mut add = |attrs: &[Attr]| for a in attrs {
        if let Some((namespace, _)) = a.name.split_once('.').filter(|(namespace, _)| *namespace != "db") { out.insert(namespace.to_owned()); }
    };
    for item in items {
        if let Item::Model(m) = item {
            add(&m.blocks);
            for member in &m.members { add(&member.attrs); }
        }
    }
    out
}

pub(super) fn has_spreads(items: &[Item]) -> bool {
    items.iter().any(|i| matches!(i, Item::Model(m) if !m.spreads.is_empty()))
}

/// Only a model takes a spread. The parser rejects one in an enum.
pub(super) fn check_spread_places(items: &[Item]) -> Result<()> {
    for item in items {
        let (kind, m) = match item {
            Item::Type(t) => ("type", t),
            Item::Model(m) if m.is_view => ("view", m),
            _ => continue,
        };
        if let Some((pos, name)) = m.spreads.first() {
            return err(*pos, format!("{kind} {}: `...{name}`: a spread in a {kind} is not supported yet", m.name));
        }
    }
    Ok(())
}

/// One base is a plain name and several are a list: the two shapes of a `model_list`.
fn spread_attribute(m: &mut ModelDecl, manifests: &[crate::behavior::Manifest], scopes: &Scopes) -> Result<Option<Attr>> {
    let spreads = std::mem::take(&mut m.spreads);
    let Some((first, name)) = spreads.first() else { return Ok(None) };
    let first = *first;
    let Some(owner) = crate::loader::spread_owner(manifests) else {
        return err(first, format!("model {}: `...{name}`: no installed extension owns a spread in a model; install the package of an extension that does", m.name));
    };
    for (pos, name) in &spreads {
        let own = crate::model_ref::identity(&m.app, name);
        let model = scopes.models.find(&m.app, name);
        // An ambiguous plain name is still a model name; a qualified name that fails names no model.
        let no_model = match &model { Ok(found) => found.is_none(), Err(_) => name.contains('.') };
        for (scope, kind) in [(&scopes.named, "a type or an enum"), (&scopes.unions, "a union")] {
            let taken = match scope.find(&m.app, name) {
                // A name of the own app wins over a model of another app.
                Ok(Some(id)) => id == own || no_model,
                Ok(None) => false,
                Err(_) => matches!(model, Ok(None)),
            };
            if taken {
                return err(*pos, format!("model {}: `...{name}`: {name} is {kind}; a spread of one in a model is not supported yet, spread a model", m.name));
            }
        }
    }
    let mut names: Vec<(Pos, Value)> = spreads.into_iter().map(|(pos, name)| (pos, Value::Str(name))).collect();
    let bases = if names.len() == 1 { names.remove(0) } else { (first, Value::List(names)) };
    Ok(Some(Attr { pos: first, name: owner.name.clone(), args: Args { pos: first, positional: vec![bases], ..Default::default() } }))
}

/// The error for a written attribute that the schema writes as spreads: it shows the lines to write.
fn reject_attribute_form(m: &str, view: bool, attrs: &[Attr], sigil: &str, manifests: &[crate::behavior::Manifest]) -> Result<()> {
    let Some(owner) = crate::loader::spread_owner(manifests) else { return Ok(()) };
    let Some(a) = attrs.iter().find(|a| a.name == owner.name) else { return Ok(()) };
    if view { return err(a.pos, format!("view {m}: {sigil}{}: a spread in a view is not supported yet", a.name)); }
    let values = a.args.positional.iter().flat_map(|(pos, v)| list_items(*pos, v));
    let mut lines: Vec<String> = values.filter_map(|(_, v)| match v {
        Value::Str(s) => Some(format!("`...{s}`")),
        Value::Path(path, None) => Some(format!("`...{}`", path.join("."))),
        _ => None,
    }).collect();
    if lines.is_empty() { lines.push("`...Base`".into()); }
    let (what, each) = if lines.len() == 1 { ("the line", "") } else { ("the lines", ", each on its own line") };
    err(a.pos, format!("model {m}: {sigil}{} is not written as an attribute; write {what} {}{each}, in the model", a.name, lines.join(" and ")))
}

/// The `extensions = ["id", ...]` of every `generator` block.
pub(super) fn generator_extensions(items: &[Item]) -> Result<Vec<String>> {
    let mut out = vec![];
    for item in items {
        let Item::Generator { props, .. } = item else { continue };
        for (key, pos, value) in props.iter().filter(|(key, _, _)| key == "extensions") {
            let Value::List(list) = value else { return err(*pos, format!("generator {key} is a list of extension ids, for example [\"acme.audit\"]")) };
            for (pos, id) in list {
                let Value::Str(id) = id else { return err(*pos, "generator extensions are strings: write each id in quotes") };
                if !out.contains(id) { out.push(id.clone()); }
            }
        }
    }
    Ok(out)
}

/// What each app declares: its models, its enums and types, and its unions.
pub(super) struct Scopes {
    pub models: crate::model_ref::Scope,
    /// Enums and types.
    pub named: crate::model_ref::Scope,
    pub unions: crate::model_ref::Scope,
    /// Each resolved union, by its identity.
    union_decls: HashMap<String, unions::Union>,
}

impl Scopes {
    pub(super) fn of(items: &[Item]) -> Result<Self> {
        unions::refuse_foreign_forms(items)?;
        let models = items.iter().filter_map(|i| match i { Item::Model(m) => Some((m.app.as_str(), m.name.as_str())), _ => None });
        let named = items.iter().filter_map(|i| match i { Item::Enum(e) => Some((e.app.as_str(), e.name.as_str())), Item::Type(t) => Some((t.app.as_str(), t.name.as_str())), _ => None });
        let unions = items.iter().filter_map(|i| match i { Item::Union(u) => Some((u.app.as_str(), u.name.as_str())), _ => None });
        let mut scopes = Self {
            models: crate::model_ref::Scope::new(models),
            named: crate::model_ref::Scope::of_kind("enum or type", named),
            unions: crate::model_ref::Scope::of_kind("union", unions),
            union_decls: HashMap::new(),
        };
        scopes.union_decls = unions::resolve(items, &scopes)?;
        Ok(scopes)
    }
}

/// The helper for the argument kinds that name a model.
fn is_model_kind(kind: Option<ArgumentKind>) -> bool {
    matches!(kind, Some(ArgumentKind::Model | ArgumentKind::ModelList | ArgumentKind::Union))
}

/// Resolve every model name that a field type or a `through:` writes into the model identity, in the scope of the app that writes it.
/// An enum, a type or a union becomes its identity the same way.
/// The lowering after this reads identities only.
pub(super) fn resolve_references(items: &mut [Item], scopes: &Scopes) -> Result<()> {
    for item in items {
        let (m, models_too) = match item {
            Item::Model(m) => (m, true),
            Item::Type(t) => (t, false),
            _ => continue,
        };
        for member in &mut m.members {
            let written = member.ty.name.clone();
            let model = if models_too { scopes.models.find(&m.app, &written) } else { Ok(None) };
            let named = scopes.named.find(&m.app, &written);
            // A union of the own app wins over a model, an enum or a type of another app.
            let union = scopes.unions.find(&m.app, &written);
            let identity = union.as_ref().ok().cloned().flatten()
                .filter(|id| *id == crate::model_ref::identity(&m.app, &written) || !matches!(model, Ok(Some(_))) && !matches!(named, Ok(Some(_))));
            if let Some(identity) = identity {
                if !models_too {
                    return err(member.ty.pos, format!("{}.{}: {written} is a union of models; only a field of a model takes one", m.name, member.name));
                }
                member.ty.name = identity;
                continue;
            }
            match (model, named) {
                (Ok(Some(identity)), _) => member.ty.name = identity,
                (_, Ok(Some(identity))) => member.ty.name = identity,
                (Err(msg), _) => return err(member.ty.pos, format!("{}.{}: {msg}", m.name, member.name)),
                (_, Err(msg)) => return err(member.ty.pos, format!("{}.{}: {msg}", m.name, member.name)),
                _ => if let Err(msg) = union { return err(member.ty.pos, format!("{}.{}: {msg}", m.name, member.name)) }
            }
            for attr in member.attrs.iter_mut().filter(|a| a.name == "relation") {
                for (key, pos, value) in &mut attr.args.named {
                    if key != "through" { continue }
                    let text = match value { Value::Str(s) => s.clone(), Value::Path(p, None) => p.join("."), _ => continue };
                    if text.contains("{model}") { continue }
                    let identity = scopes.models.resolve(&m.app, &text).map_err(|msg| super::syntax::Error { pos: *pos, msg: format!("{}.{}: through: {msg}", m.name, member.name) })?;
                    *value = Value::Str(identity);
                }
            }
        }
    }
    Ok(())
}

/// A `model` or `model_list` argument: each model name becomes its identity, and an unknown name is an error at the name.
fn model_argument(scope: &crate::model_ref::Scope, writer_app: &str, pos: Pos, value: &Value, kind: ArgumentKind) -> Result<serde_json::Value> {
    let one = |pos: Pos, v: &Value| -> Result<serde_json::Value> {
        let written = match v {
            Value::Str(s) => s.clone(),
            Value::Path(path, None) => path.join("."),
            _ => return err(pos, "expects a model name"),
        };
        scope.resolve(writer_app, &written).map(serde_json::Value::String).or_else(|msg| err(pos, msg))
    };
    match (kind, value) {
        (ArgumentKind::ModelList, Value::List(items)) => Ok(serde_json::Value::Array(items.iter().map(|(p, v)| one(*p, v)).collect::<Result<_>>()?)),
        _ => one(pos, value),
    }
}

/// `true` for `@namespace.name`, the spelling of an extension attribute.
fn is_namespaced(name: &str) -> bool { name.contains('.') && !name.starts_with("db.") }

/// Preserve namespaced behavioral declarations before ordinary schema lowering.
/// Database type attributes keep their existing interpretation.
pub(super) fn behavior_declarations(items: &mut [Item], file: &str, manifests: &[crate::behavior::Manifest], scopes: &Scopes) -> Result<Vec<crate::behavior::Declaration>> {
    let mut out = vec![];
    let names: HashSet<String> = items.iter().filter_map(|i| match i { Item::Model(m) => Some(m.name.clone()), Item::Enum(e) => Some(e.name.clone()), _ => None }).collect();
    let mut collect = |attrs: &mut Vec<Attr>, app: &str, model: &str, field: Option<(&str, String, Option<&unions::Union>)>| -> Result<()> {
        let argument = |pos: Pos, value: &Value, kind: Option<ArgumentKind>| match kind {
            Some(k @ (ArgumentKind::Model | ArgumentKind::ModelList)) => model_argument(&scopes.models, app, pos, value, k),
            _ => declaration_value(pos, value, kind),
        };
        let mut ordinary = vec![];
        for a in attrs.drain(..) {
            if !is_namespaced(&a.name) {
                ordinary.push(a);
                continue;
            }
            let declared = declared(manifests, &a.name, field.is_some());
            let mut arguments = BTreeMap::new();
            for (i, (name, name_pos, value)) in a.args.named.iter().enumerate() {
                let kind = declared.and_then(|d| d.arguments.get(name)).map(|arg| arg.kind);
                let pos = a.args.named_values.get(i).copied().filter(|_| is_model_kind(kind)).unwrap_or(*name_pos);
                let value = if kind != Some(ArgumentKind::Union) {
                    argument(pos, value, kind)?
                } else if let Some((field, ..)) = &field {
                    return err(*name_pos, format!("{model}.{field}: @{}: remove `{name}:`; the type of the field names the union", a.name));
                } else {
                    let relation = match a.args.positional.first() { Some((_, Value::Str(s))) => Some(s.as_str()), _ => None };
                    unions::argument(scopes, app, model, relation, name, pos, value).map_err(|e| super::syntax::Error { msg: format!("{model}: @@{}: {}", a.name, e.msg), ..e })?
                };
                if arguments.insert(name.clone(), value).is_some() {
                    return err(*name_pos, format!("@{}: duplicate argument {name}", a.name));
                }
            }
            if let (Some((_, _, Some(union))), Some(key)) = (&field, declared.and_then(|d| d.union_argument())) {
                arguments.insert(key.to_owned(), union.argument());
            }
            out.push(crate::behavior::Declaration {
                lowered: false,
                attribute: a.name, model: crate::model_ref::identity(app, model),
                field: field.as_ref().map(|(name, ..)| (*name).to_owned()), field_type: field.as_ref().map(|(_, ty, _)| ty.clone()),
                arguments,
                positional: a.args.positional.iter().enumerate()
                    .map(|(i, (pos, v))| argument(*pos, v, declared.and_then(|d| d.positional_at(i)).map(|arg| arg.kind)))
                    .collect::<Result<_>>()?,
                location: crate::behavior::SourceLocation { file: file.to_owned(), line: a.pos.line, column: a.pos.col },
            });
        }
        *attrs = ordinary;
        Ok(())
    };
    for item in items {
        if let Item::Model(m) = item {
            reject_attribute_form(&m.name, m.is_view, &m.blocks, "@@", manifests)?;
            // First in the model, so the place of the spreads does not change the schema.
            if let Some(spread) = spread_attribute(m, manifests, scopes)? { m.blocks.insert(0, spread); }
            collect(&mut m.blocks, &m.app, &m.name, None)?;
            let mut members = vec![];
            for mut member in m.members.drain(..) {
                reject_attribute_form(&m.name, m.is_view, &member.attrs, "@", manifests)?;
                let ty = format!("{}{}{}", member.ty.name, if member.ty.list { "[]" } else { "" }, if member.ty.optional { "?" } else { "" });
                // A manifest attribute can own the field's type (an extension pass builds the columns at
                // this position) or take the field out of the model (the pass reads its declaration).
                let owner = member.attrs.iter().find_map(|a| field_attribute(manifests, &a.name).filter(|d| d.field_type.as_deref() == Some(member.ty.name.as_str())));
                let non_member = member.attrs.iter().find_map(|a| field_attribute(manifests, &a.name).filter(|d| !d.member));
                let owner_name = owner.map(|d| d.name.clone());
                if owner.is_some() && non_member.is_none() && names.contains(&member.ty.name) {
                    return err(member.pos, format!("{}.{}: the type {} is owned by @{}, and a model or enum has that name; rename it", m.name, member.name, member.ty.name, owner_name.unwrap_or_default()));
                }
                // An attribute with a union argument owns a field of a union type the same way.
                let union = scopes.union_decls.get(&member.ty.name);
                let takes_union = member.attrs.iter().find_map(|a| Some((a, field_attribute(manifests, &a.name).filter(|d| d.union_argument().is_some())?)));
                match (union, takes_union) {
                    (None, Some((a, d))) => return Err(unions::field_needs_union(scopes, &m.app, &m.name, &member, a, d.union_argument().unwrap_or_default())),
                    // An attribute of a missing extension gets its own error later.
                    (Some(u), None) if !member.attrs.iter().any(|a| is_namespaced(&a.name) && declared(manifests, &a.name, true).is_none()) => {
                        return err(member.ty.pos, format!("{}.{}: a field of the union type {} needs an attribute that takes a union, for example a relation attribute of an installed extension", m.name, member.name, u.name));
                    }
                    _ => {}
                }
                let owner = owner.or(takes_union.map(|(_, d)| d));
                let type_name = union.map_or(member.ty.name.as_str(), |u| u.name.as_str());
                let special = non_member.or(owner).map(|d| (d.name.clone(), if non_member.is_some() { format!("@{} ", d.name) } else { format!("{type_name} ") }));
                collect(&mut member.attrs, &m.app, &m.name, Some((&member.name, ty, union)))?;
                if let (Some(a), Some((name, kind))) = (member.attrs.first(), &special) {
                    return err(a.pos, format!("{}.{}: @{} is not allowed on a {}field; remove it (see the {}.* docs)", m.name, member.name, a.name, kind, crate::behavior::attribute_namespace(name)));
                }
                if non_member.is_some() { continue; }
                if owner.is_some() { member.ty.name = "Int".into(); }
                members.push(member);
            }
            m.members = members;
        }
    }
    Ok(out)
}

/// The DSL type names that manifest attributes own, each with the attribute that owns it.
pub(super) fn owned_types(manifests: &[crate::behavior::Manifest]) -> BTreeMap<String, String> {
    manifests.iter().flat_map(|m| &m.attributes).filter_map(|a| Some((a.field_type.clone()?, a.name.clone()))).collect()
}

/// The models that declare a `view_source` attribute.
pub(super) fn view_models(manifests: &[crate::behavior::Manifest], declarations: &[crate::behavior::Declaration]) -> HashSet<String> {
    declarations.iter().filter(|d| declared(manifests, &d.attribute, d.field.is_some()).is_some_and(|a| a.view_source)).map(|d| d.model.clone()).collect()
}

/// The models that declare a `no_table` attribute.
pub(super) fn tableless_models(manifests: &[crate::behavior::Manifest], declarations: &[crate::behavior::Declaration]) -> HashSet<String> {
    declarations.iter().filter(|d| declared(manifests, &d.attribute, d.field.is_some()).is_some_and(|a| a.no_table)).map(|d| d.model.clone()).collect()
}

/// The field entry of attribute `name` in the manifests.
fn field_attribute<'m>(manifests: &'m [crate::behavior::Manifest], name: &str) -> Option<&'m crate::behavior::Attribute> {
    manifests.iter().flat_map(|m| &m.attributes).find(|d| d.name == name && d.target == crate::behavior::AttributeTarget::Field)
}

/// The manifest entry of attribute `name` on a field (`@name`) or a model (`@@name`).
pub(super) fn declared<'m>(manifests: &'m [crate::behavior::Manifest], name: &str, field: bool) -> Option<&'m crate::behavior::Attribute> {
    let named = || manifests.iter().flat_map(|m| &m.attributes).filter(|d| d.name == name);
    named().find(|d| (d.target == crate::behavior::AttributeTarget::Field) == field).or_else(|| named().next())
}

fn lower_partitions(items: &[Item], ir: &mut SchemaIr) -> Result<()> {
    let mut pending: Vec<_> = items.iter().filter_map(|i| match i {
        Item::Partition { pos, name, props, blocks } => Some((*pos, name, props, blocks)), _ => None,
    }).collect();
    while !pending.is_empty() {
        let before = pending.len();
        let mut rest = vec![];
        for (pos, name, props, blocks) in pending {
            let of = props.iter().find(|(k, _, _)| k == "of")
                .ok_or_else(|| super::syntax::Error { pos, msg: format!("partition {name}: missing of") })?;
            let of = name_of(of.1, &of.2, "partition of")?;
            // A partition item carries no app: `of` is an identity, or a plain name that one model of the schema has.
            let mut named = ir.models.iter().filter(|m| m.name == of);
            let by_name = named.next().filter(|_| named.next().is_none());
            if by_name.is_none() && ir.models.iter().filter(|m| m.name == of).count() > 1 {
                return err(pos, format!("partition {name}: {of} names models of several apps; write the identity"));
            }
            let parent = ir.find_model(&of).or(by_name)
                .or_else(|| ir.partitions.iter().find(|p| p.objects.name == of).map(|p| &p.objects));
            let Some(parent) = parent else { rest.push((pos, name, props, blocks)); continue };
            let of = parent.identity();
            let Some(key) = &parent.partition else { return err(pos, format!("partition {name}: {of} has no @@partition")); };
            let get = |key: &str| props.iter().find(|(k, _, _)| k == key).map(|(_, _, v)| v);
            let value = |v: &Value, field: Option<&FieldIr>| -> Result<String> {
                Ok(match v {
                    Value::Str(s) => crate::migrate::model::quote_literal(s),
                    Value::Num(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    Value::Path(p, None) if p.len() == 1 && (p[0] == "MINVALUE" || p[0] == "MAXVALUE") => p[0].clone(),
                    Value::Path(p, None) if p.len() == 1 => {
                        let s = &p[0];
                        let member = field.and_then(|f| f.enum_name.as_ref()).and_then(|n| ir.enums.iter().find(|e| &e.identity() == n))
                            .and_then(|e| e.values.iter().find(|v| &v.name == s));
                        match member {
                            Some(m) => match &m.value { serde_json::Value::String(s) => crate::migrate::model::quote_literal(s), v => v.to_string() },
                            None => return err(pos, format!("partition {name}: {s} is not a member of the partition key enum")),
                        }
                    }
                    Value::Path(_, Some(_)) => match call_str(v, "sql").or_else(|| call_str(v, "raw")) {
                        Some(Ok(s)) => s.to_owned(),
                        _ => return err(pos, format!("partition {name}: expected sql(\"...\")")),
                    },
                    _ => return err(pos, format!("partition {name}: expected a bound literal")),
                })
            };
            let tuple = |v: Option<&Value>, list: bool| -> Result<String> {
                let Some(Value::List(vs)) = v else { return err(pos, format!("partition {name}: expected a bound list")); };
                if vs.is_empty() || (!list && vs.len() != key.keys.len()) { return err(pos, format!("partition {name}: bound arity does not match {} keys", key.keys.len())); }
                vs.iter().enumerate().map(|(i, (_, v))| {
                    let field = key.keys.get(if list { 0 } else { i }).and_then(|k| k.field.as_ref()).and_then(|n| parent.fields.iter().find(|f| &f.name == n));
                    value(v, field)
                }).collect::<Result<Vec<_>>>().map(|v| v.join(", "))
            };
            if matches!(get("default"), Some(Value::Bool(false))) {
                return err(pos, format!("partition {name}: use `default = true` or remove it"));
            }
            let allowed: &[&str] = if matches!(get("default"), Some(Value::Bool(true))) { &["of", "default"] }
                else { match key.strategy.as_str() { "list" => &["of", "values"], "range" => &["of", "from", "to"], _ => &["of", "modulus", "remainder"] } };
            for (k, _, _) in props { if !allowed.contains(&k.as_str()) { return err(pos, format!("partition {name}: {k} does not match {} strategy", key.strategy)); } }
            let bound = if allowed.contains(&"default") {
                if key.strategy == "hash" { return err(pos, "hash partition cannot be default"); }
                "DEFAULT".into()
            } else { match key.strategy.as_str() {
                "list" => format!("FOR VALUES IN ({})", tuple(get("values"), true)?),
                "range" => format!("FOR VALUES FROM ({}) TO ({})", tuple(get("from"), false)?, tuple(get("to"), false)?),
                _ => {
                    let integer = |k: &str| -> Result<u32> { match get(k) {
                        Some(Value::Num(s)) => s.parse().map_err(|_| super::syntax::Error { pos, msg: format!("partition {name}: {k} must be a nonnegative integer") }),
                        _ => err(pos, format!("partition {name}: missing integer {k}")),
                    }};
                    let (m, r) = (integer("modulus")?, integer("remainder")?);
                    if m == 0 || r >= m { return err(pos, format!("partition {name}: require modulus > remainder >= 0")); }
                    format!("FOR VALUES WITH (modulus {m}, remainder {r})")
                }
            }};
            let mut fields = parent.fields.clone();
            for f in &mut fields { f.primary_key = false; f.unique = false; f.index = false; f.check = None; }
            let mut objects: ModelIr = serde_json::from_value(serde_json::json!({"name": name, "table": name, "fields": fields})).unwrap();
            for block in blocks {
                if !["partition", "check", "index", "unique", "exclude", "trigger", "comment", "renamed_from"].contains(&block.name.as_str()) {
                    return err(block.pos, format!("partition {name}: unsupported @@{}", block.name));
                }
                if block.name == "comment" || block.name == "renamed_from" {
                    let [(_, Value::Str(s))] = block.args.positional.as_slice() else { return err(block.pos, "expected one string"); };
                    if !block.args.named.is_empty() { return err(block.pos, "expected one string"); }
                    if block.name == "comment" { objects.comment = Some(s.clone()); } else { objects.renamed_from = Some(s.clone()); }
                } else { model_block(&mut objects, block, None)?; }
            }
            ir.partitions.push(PartitionIr { of, bound, objects });
        }
        if rest.len() == before { return err(rest[0].0, format!("partition {}: unknown or cyclic parent", rest[0].1)); }
        pending = rest;
    }
    Ok(())
}
