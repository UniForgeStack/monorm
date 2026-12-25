//! The logical form of a migration (file version 2).
//!
//! A migration file holds logical operations: `create_model`, `add_field`, `add_attribute` and so on.
//! The state of the project is the state after the `logical` phase of the passes, taken out of the IR
//! and kept in a canonical form ([`State`]). Replay ([`apply`]) and the differ ([`diff`]) work on that state.
//! [`Lowering`] runs the passes of the `storage` phase and later on a state for one dialect, so the SQL of a run
//! comes from the physical differ.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::dialect::Dialect;
use crate::ir::SchemaIr;

/// The label and the plain name of a model identity; the label is empty for a model with no app.
fn split_identity(identity: &str) -> (&str, &str) {
    identity.split_once('.').unwrap_or(("", identity))
}

/// The table of a model with no explicit table name, before the prefix of its app.
fn default_table(identity: &str) -> String {
    split_identity(identity).1.to_lowercase()
}

/// The table that the database holds for the model `m` of a state: the table of the state, after the prefix of its app.
/// A model with `unprefixed` keeps a table that does not start with the prefix of its app, so the prefix does not apply.
fn physical_table(m: &Value, prefixes: &BTreeMap<String, String>) -> String {
    let name = name_of(m);
    let table = m.get("table").and_then(Value::as_str).map_or_else(|| default_table(name), str::to_owned);
    if m.get("unprefixed") == Some(&Value::Bool(true)) { return table; }
    format!("{}{table}", prefixes.get(split_identity(name).0).map_or("", String::as_str))
}

/// The table of a state model without the prefix of its app, as the names of one app compare.
pub(super) fn state_table(m: &Value) -> String { physical_table(m, &BTreeMap::new()) }

/// The behavior keys that the passes of the `storage` phase and later own, or that hold a runtime copy of the logical state.
const BEHAVIOR_DERIVED: [&str; 6] = ["packages", "lowered_models", "schema_contract", "schema_contract_minor", "storage", "declarations"];
/// The model keys that the logical state leaves out: runtime binding data, the rename hint and the label, which changes no SQL.
const MODEL_DROPPED: [&str; 5] = ["query_set", "model_methods", "classes_from", "renamed_from", "label"];
/// The collections of a model. They have their own operations.
const COLLECTIONS: [&str; 6] = ["fields", "relations", "indexes", "constraints", "triggers", "policies"];

/// The logical state: everything the passes of the first three phases leave in the IR, in a canonical order.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub models: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enums: Vec<Value>,
    /// The database extensions of the project.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Value>,
    /// The extension attributes, as the declarations the passes read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identities: Option<Value>,
    /// What the passes of the first three phases left that no operation names.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub residue: BTreeMap<String, Value>,
}

/// The residue key of the partitions of one model: they belong to the history of the model that the partition chain starts from.
const PARTITIONS: &str = "partitions";

pub fn partitions_key(root: &str) -> String { format!("{PARTITIONS}:{root}") }

/// The model that a residue key of partitions names; `None` for any other key.
pub fn partitions_root(key: &str) -> Option<&str> { key.strip_prefix("partitions:") }

/// The partitions of the IR, split by the model at the top of each chain (a partition can be the parent of another one).
fn split_partitions(list: &[Value]) -> BTreeMap<String, Value> {
    let mut out: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for p in list {
        let mut of = p.get("of").and_then(Value::as_str).unwrap_or("");
        for _ in 0..list.len() {
            match list.iter().find(|q| q.get("objects").and_then(|o| o.get("name")).and_then(Value::as_str) == Some(of)) {
                Some(q) => of = q.get("of").and_then(Value::as_str).unwrap_or(""),
                None => break,
            }
        }
        out.entry(partitions_key(of)).or_default().push(p.clone());
    }
    out.into_iter().map(|(k, v)| (k, Value::Array(v))).collect()
}

fn empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    }
}

pub(super) fn name_of(value: &Value) -> &str {
    value.get("name").and_then(Value::as_str).unwrap_or("")
}

fn sort_by_name(items: &mut [Value]) {
    items.sort_by(|a, b| name_of(a).cmp(name_of(b)));
}

fn take_list(top: &mut Map<String, Value>, key: &str) -> Vec<Value> {
    match top.remove(key) {
        Some(Value::Array(a)) => a,
        _ => vec![],
    }
}

/// The physical copy of the models that a pass wrote, when it is not the plain copy of the logical models that the passes of the `storage` phase start from.
/// A pass that shares a table or composes storage writes it, so it cannot be rebuilt from the models.
fn storage_residue(ir: &SchemaIr) -> Result<Option<Value>, String> {
    let Some(storage) = &ir.behavior.storage else { return Ok(None) };
    let mut plain = ir.models.clone();
    for model in &mut plain {
        let id = model.identity();
        model.fields.retain(|f| !ir.behavior.result_fields.iter().any(|r| r.model == id && r.field == f.name));
    }
    let sorted = |models: &[crate::ir::ModelIr]| -> Result<Vec<Value>, String> {
        let mut list = models.iter().map(|m| serde_json::to_value(m).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
        for model in list.iter_mut().filter_map(Value::as_object_mut) { drop_model_display(model); }
        sort_by_name(&mut list);
        Ok(list)
    };
    if sorted(&plain)? == sorted(&storage.models)? { return Ok(None); }
    let mut value = serde_json::to_value(storage).map_err(|e| e.to_string())?;
    for model in value.get_mut("models").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(m) = model.as_object_mut() {
            drop_model_display(m);
            for key in MODEL_DROPPED { m.remove(key); }
        }
    }
    Ok(Some(value))
}

/// `items` with the objects of `storage` that `hidden` selects, each at its place in the storage order.
/// `logical_only` marks the items that the storage copy never holds.
fn with_hidden<T: Clone>(items: &[T], storage: &[T], hidden: impl Fn(&T) -> bool, logical_only: impl Fn(&T) -> bool) -> Vec<T> {
    let mut out = vec![];
    let mut next = 0;
    for s in storage {
        if hidden(s) { out.push(s.clone()); continue; }
        while next < items.len() && logical_only(&items[next]) { out.push(items[next].clone()); next += 1; }
        if next < items.len() { out.push(items[next].clone()); next += 1; }
    }
    out.extend(items[next..].iter().cloned());
    out
}

/// The IR with the `@deprecated` fields back in the logical models, with the indexes, constraints and triggers that use them.
/// The physical copy keeps them (`hide_deprecated`); the logical state keeps them too, so hiding a field changes no migration.
/// A field that only the physical copy holds is a deprecated field unless a pass declared it (`result_fields`, `field_storage`).
fn restore_hidden(ir: &SchemaIr) -> Option<SchemaIr> {
    let storage = ir.behavior.storage.as_ref()?;
    let mut out = None;
    for (i, model) in ir.models.iter().enumerate() {
        let id = model.identity();
        let Some(physical) = storage.models.iter().find(|m| m.identity() == id) else { continue };
        let declared = |f: &str| ir.behavior.result_fields.iter().any(|r| r.model == id && r.field == f)
            || ir.behavior.field_storage.iter().any(|s| s.model == id && s.field == f);
        let hidden: std::collections::BTreeSet<String> = physical.fields.iter()
            .filter(|f| !declared(&f.name) && !model.fields.iter().any(|l| l.name == f.name))
            .map(|f| f.name.clone())
            .collect();
        if hidden.is_empty() { continue; }
        let hiding = crate::dsl::Hiding::of(physical, &hidden);
        let mut restored = model.clone();
        restored.fields = with_hidden(&model.fields, &physical.fields, |f| hidden.contains(&f.name), |f| declared(&f.name));
        restored.indexes = with_hidden(&model.indexes, &physical.indexes, |x| hiding.index(x), |_| false);
        restored.constraints = with_hidden(&model.constraints, &physical.constraints, |x| hiding.constraint(x), |_| false);
        restored.triggers = with_hidden(&model.triggers, &physical.triggers, |x| hiding.trigger(x), |_| false);
        out.get_or_insert_with(|| ir.clone()).models[i] = restored;
    }
    out
}

/// Display labels are absent from migration state, including copies of model fields in storage and types.
fn drop_field_display(field: &mut Map<String, Value>) {
    field.remove("label");
    if let Some(nested) = field.get_mut("nested").and_then(Value::as_object_mut) { nested.remove("label"); }
}

fn drop_relation_display(relation: &mut Map<String, Value>) {
    relation.remove("title");
    for member in relation.get_mut("members").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        drop_relation_display(member);
    }
}

fn drop_model_display(model: &mut Map<String, Value>) {
    model.remove("label");
    for field in model.get_mut("fields").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        drop_field_display(field);
    }
    for relation in model.get_mut("relations").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        drop_relation_display(relation);
    }
}

fn drop_type_display(types: &mut Value) {
    for ty in types.as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        ty.remove("label");
        for field in ty.get_mut("fields").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
            field.remove("label");
            if let Some(leaf) = field.get_mut("leaf").and_then(Value::as_object_mut) { drop_field_display(leaf); }
        }
    }
}

/// The state of a logical IR.
pub fn normalize(ir: &SchemaIr) -> Result<State, String> {
    let restored = restore_hidden(ir);
    let ir = restored.as_ref().unwrap_or(ir);
    let storage = storage_residue(ir)?;
    let Value::Object(mut top) = serde_json::to_value(ir).map_err(|e| e.to_string())? else { return Err("the IR is not an object".into()) };
    let mut models = take_list(&mut top, "models");
    for model in &mut models {
        let Some(m) = model.as_object_mut() else { continue };
        drop_model_display(m);
        for key in MODEL_DROPPED { m.remove(key); }
        // The state names a model by its identity, and the app is part of it. The table has no prefix: the lowering adds it.
        let app = m.remove("app").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        let name = crate::model_ref::identity(&app, m.get("name").and_then(Value::as_str).unwrap_or(""));
        m.insert("name".into(), Value::String(name.clone()));
        if let (Some(prefix), Some(Value::String(table))) = (ir.app_prefixes.get(&app).filter(|p| !p.is_empty()), m.get_mut("table")) {
            match table.strip_prefix(prefix.as_str()) {
                Some(rest) => *table = rest.to_owned(),
                None => { m.insert("unprefixed".into(), Value::Bool(true)); }
            }
        }
        // A model keeps its table when the schema writes `@@map`, even when it equals the default name.
        if m.get("table").and_then(Value::as_str) == Some(default_table(&name).as_str()) && m.get("mapped") != Some(&Value::Bool(true)) { m.remove("table"); }
        for key in ["fields", "relations"] {
            for item in m.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(o) = item.as_object_mut() {
                    o.remove("renamed_from");
                    if key == "relations" { o.remove("label"); }
                }
            }
        }
    }
    let dialect = ir.dialect.name();
    for model in &mut models { if let Some(m) = model.as_object_mut() { tag_model(m, dialect); } }
    sort_by_name(&mut models);
    let mut enums = take_list(&mut top, "enums");
    // A label changes no SQL, on the enum or on a member; neither does the comment of a member.
    for e in &mut enums {
        let no_check = unchecked(e);
        let Some(e) = e.as_object_mut() else { continue };
        e.remove("label");
        // With no check, the members are in no SQL. An expression or a default that names one holds its stored value.
        if no_check { e.insert("values".into(), Value::Array(vec![])); }
        for v in e.get_mut("values").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) { v.remove("label"); v.remove("comment"); }
    }
    sort_by_name(&mut enums);
    let mut extensions = take_list(&mut top, "extensions");
    sort_by_name(&mut extensions);
    let mut functions = take_list(&mut top, "functions");
    for f in functions.iter_mut().filter_map(Value::as_object_mut) { if written(f.get("body")) { tag(f, dialect); } }
    sort_by_name(&mut functions);
    let identities = top.remove("identities").filter(|v| !v.is_null());
    let mut residue = BTreeMap::new();
    for key in ["types", "catalog"] {
        if let Some(mut v) = top.remove(key).filter(|v| !empty(v)) {
            if key == "types" { drop_type_display(&mut v); }
            residue.insert(key.to_owned(), v);
        }
    }
    if let Some(Value::Array(mut list)) = top.remove(PARTITIONS) {
        for partition in &mut list {
            if let Some(model) = partition.get_mut("objects").and_then(Value::as_object_mut) { drop_model_display(model); }
        }
        residue.extend(split_partitions(&list));
    }
    let mut attributes = vec![];
    if let Some(Value::Object(mut behavior)) = top.remove("behavior") {
        if let Some(Value::Array(list)) = behavior.remove("declarations") {
            for mut d in list {
                if let Some(o) = d.as_object_mut() {
                    o.remove("location");
                    if o.get("lowered") == Some(&Value::Bool(false)) { o.remove("lowered"); }
                }
                attributes.push(d);
            }
        }
        for key in BEHAVIOR_DERIVED { behavior.remove(key); }
        for (key, v) in behavior { if !empty(&v) { residue.insert(format!("behavior.{key}"), v); } }
    }
    if let Some(storage) = storage { residue.insert("behavior.storage".into(), storage); }
    attributes.sort_by_key(attribute_key);
    Ok(State { models, enums, extensions, functions, attributes, identities, residue })
}

fn attribute_key(a: &Value) -> (String, String, String) {
    let text = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    (text("model"), text("field"), text("attribute"))
}

/// The IR JSON of a state, for the passes after the `logical` phase. `prefixes` is the table prefix of each app.
pub fn denormalize(state: &State, prefixes: &BTreeMap<String, String>) -> Value {
    let mut top = Map::new();
    let mut models = state.models.clone();
    for model in &mut models {
        let table = physical_table(model, prefixes);
        let (app, plain) = { let (a, p) = split_identity(name_of(model)); (a.to_owned(), p.to_owned()) };
        let Some(m) = model.as_object_mut() else { continue };
        m.remove("unprefixed");
        m.insert("table".into(), Value::String(table));
        if !app.is_empty() { m.insert("app".into(), Value::String(app)); }
        m.insert("name".into(), Value::String(plain));
    }
    top.insert("models".into(), Value::Array(models));
    top.insert("enums".into(), Value::Array(state.enums.clone()));
    top.insert("extensions".into(), Value::Array(state.extensions.clone()));
    top.insert("functions".into(), Value::Array(state.functions.clone()));
    if let Some(i) = &state.identities { top.insert("identities".into(), i.clone()); }
    let mut behavior = Map::new();
    let mut partitions = vec![];
    for (key, v) in &state.residue {
        if key == PARTITIONS || partitions_root(key).is_some() { partitions.extend(v.as_array().into_iter().flatten().cloned()); continue; }
        match key.strip_prefix("behavior.") {
            Some(k) => { behavior.insert(k.to_owned(), v.clone()); }
            None => { top.insert(key.clone(), v.clone()); }
        }
    }
    if !partitions.is_empty() { top.insert(PARTITIONS.into(), Value::Array(partitions)); }
    if !state.attributes.is_empty() {
        let declarations = state.attributes.iter().map(|a| {
            let mut a = a.clone();
            if let Some(o) = a.as_object_mut() {
                o.entry("location").or_insert_with(|| serde_json::json!({ "file": "", "line": 0, "column": 0 }));
                o.entry("field").or_insert(Value::Null);
            }
            a
        }).collect();
        behavior.insert("declarations".into(), Value::Array(declarations));
    }
    // A registry state has behavior residue and no declarations; the engine still checks the contract of any behavior.
    if !behavior.is_empty() { behavior.insert("schema_contract".into(), Value::from(crate::behavior::SCHEMA_CONTRACT)); }
    top.insert("behavior".into(), Value::Object(behavior));
    Value::Object(top)
}

/// The key of an item that holds author-written raw SQL: the name of the dialect that the schema compiled for.
/// The lowering for another dialect refuses the item. A comparison of two states leaves the key out.
const TAG: &str = "dialect";

fn tag(o: &mut Map<String, Value>, dialect: &str) {
    o.insert(TAG.into(), Value::String(dialect.to_owned()));
}

/// Whether the value is SQL text that the schema author wrote: not absent, and not an expression that the compiler renders for each dialect.
fn written(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !crate::dsl::is_native_slot(s))
}

/// Marks each item of a model that holds author-written raw SQL with the `dialect` of the compile.
/// A compiler-made `CAST({} AS ...)` write expression and the type of a native enum are not author-written.
fn tag_model(m: &mut Map<String, Value>, dialect: &str) {
    let mut hit: BTreeSet<(&'static str, usize)> = BTreeSet::new();
    // a walk of the model never fails here: the visit does not return an error
    let _ = crate::raw_sql::walk(m, |slot, text| {
        let made = slot.what == "write_sql" && text.starts_with("CAST({} AS ");
        if !made && !crate::dsl::is_native_slot(text) { hit.insert((slot.collection, slot.item)); }
        Ok(())
    });
    for (i, f) in m.get("fields").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if f.get("db_type").is_some() && f.get("enum").is_none() { hit.insert(("fields", i)); }
    }
    for (collection, i) in hit {
        let item = if collection == "sql_view" { m.get_mut(collection) } else { m.get_mut(collection).and_then(|c| c.get_mut(i)) };
        if let Some(o) = item.and_then(Value::as_object_mut) { tag(o, dialect); }
    }
}

/// The value without its `dialect` key (one level).
fn untag(v: &Value) -> Value {
    let mut v = v.clone();
    if let Some(o) = v.as_object_mut() { o.remove(TAG); }
    v
}

/// What the differ compares: the value without its `dialect` key and without the source positions of its native expressions,
/// so an expression that only moved in the schema file is no change.
fn content(v: &Value) -> Value {
    fn unplaced(v: &mut Value) {
        match v {
            Value::Object(o) if o.len() == 3 && ["line", "col", "len"].iter().all(|k| o.contains_key(*k)) => *v = Value::Null,
            Value::Object(o) => o.values_mut().for_each(unplaced),
            Value::Array(list) => list.iter_mut().for_each(unplaced),
            _ => {}
        }
    }
    fn walk(v: &mut Value) {
        match v {
            Value::String(text) => if let Some(mut expression) = crate::dsl::native_slot(text) { unplaced(&mut expression); *v = expression; },
            Value::Array(list) => list.iter_mut().for_each(walk),
            Value::Object(o) => match o.get_mut(crate::dsl::EXPRESSION_KEY).and_then(Value::as_object_mut) {
                Some(expression) => {
                    for key in ["file", "base", "pos"] { expression.remove(key); }
                    expression.values_mut().for_each(unplaced);
                }
                None => o.values_mut().for_each(walk),
            },
            _ => {}
        }
    }
    let mut v = untag(v);
    walk(&mut v);
    v
}

/// The state with no `dialect` key on any item, for a comparison between two dialects.
pub fn untagged(state: &State) -> State {
    let mut s = state.clone();
    for model in &mut s.models {
        let Some(m) = model.as_object_mut() else { continue };
        for key in COLLECTIONS { for item in m.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() { *item = untag(item); } }
        if let Some(view) = m.get_mut("sql_view") { *view = untag(view); }
    }
    for f in &mut s.functions { *f = untag(f); }
    s
}

/// The first item whose raw SQL was written for a dialect other than `dialect`, in words: the model, the item, the attribute and the dialect.
fn foreign_fragment(state: &State, dialect: &str) -> Option<String> {
    let other = |v: &Value| v.get(TAG).and_then(Value::as_str).filter(|d| *d != dialect).map(str::to_owned);
    let fail = |at: String, tag: String| format!("{at} holds SQL written for {tag}, so it cannot lower for {dialect}; write the schema for {dialect}, or move the SQL into a `run_sql` with an entry for each dialect");
    for m in &state.models {
        let model = name_of(m);
        // the first written attribute of each item, by the one list of raw-SQL slots
        let mut attrs: BTreeMap<(&'static str, usize), &'static str> = BTreeMap::new();
        if let Some(mut copy) = m.as_object().cloned() {
            let _ = crate::raw_sql::walk(&mut copy, |slot, text| {
                if !crate::dsl::is_native_slot(text) { attrs.entry((slot.collection, slot.item)).or_insert(slot.what); }
                Ok(())
            });
        }
        for (key, label) in [("fields", "field"), ("indexes", "index"), ("constraints", "constraint"), ("triggers", "trigger"), ("policies", "policy")] {
            for (i, item) in list_of(m, key).into_iter().enumerate() {
                if let Some(t) = other(&item) {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("(unnamed)");
                    let attr = attrs.get(&(key, i)).copied().unwrap_or(if key == "fields" { "type" } else { "SQL" });
                    return Some(fail(format!("model {model}, {label} {name}, {attr}"), t));
                }
            }
        }
        if let Some(t) = m.get("sql_view").and_then(other) { return Some(fail(format!("model {model}, view body"), t)); }
    }
    for f in &state.functions {
        if let Some(t) = other(f) { return Some(fail(format!("function {}, body", name_of(f)), t)); }
    }
    None
}

/// The key of the check flag of an enum.
const CHECK: &str = "check";

pub(crate) fn enum_identity(e: &Value) -> String {
    monorm::ir::model_identity(e.get("app").and_then(Value::as_str).unwrap_or(""), name_of(e))
}

/// Whether the payload of an `alter_enum` can turn the check on or off, which rewrites the expressions in the state.
pub(super) fn sets_check(e: &Value) -> bool {
    e.get(CHECK).is_some()
}

fn stored_members(e: &Value) -> BTreeMap<String, Value> {
    list_of(e, "values").iter().map(|v| (name_of(v).to_owned(), v["value"].clone())).collect()
}

fn unchecked(e: &Value) -> bool {
    e.get(CHECK) == Some(&Value::Bool(false))
}

/// The renames that the schema asks for with `@renamed_from` and `@@renamed_from`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hints {
    /// New model name to old model name.
    pub models: BTreeMap<String, String>,
    /// (model, new member name) to the old member name; a field or a relation.
    pub fields: BTreeMap<(String, String), String>,
    /// The table prefix of each app; a move keeps the table of the database, which includes the prefix.
    pub prefixes: BTreeMap<String, String>,
}

impl Hints {
    pub fn of(ir: &SchemaIr) -> Hints {
        let mut hints = Hints { prefixes: ir.app_prefixes.clone(), ..Hints::default() };
        for m in &ir.models {
            if let Some(old) = &m.renamed_from { hints.models.insert(m.identity(), crate::model_ref::identity(&m.app, old)); }
            for f in &m.fields { if let Some(old) = &f.renamed_from { hints.fields.insert((m.identity(), f.name.clone()), old.clone()); } }
        }
        hints
    }
}

/// One logical operation. The keys of a payload follow the fields of the IR.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum LOp {
    CreateModel { model: Value },
    DeleteModel { name: String },
    RenameModel { from: String, to: String },
    /// A state-only move of a model to another app: no SQL.
    MoveModel { from: String, to: String },
    AlterModel { name: String, set: Map<String, Value> },
    AddField { model: String, #[serde(default, skip_serializing_if = "Option::is_none")] field: Option<Value>, #[serde(default, skip_serializing_if = "Option::is_none")] relation: Option<Value> },
    RemoveField { model: String, name: String },
    RenameField { model: String, from: String, to: String },
    AlterField { model: String, name: String, set: Map<String, Value> },
    CreateEnum { r#enum: Value },
    AlterEnum { r#enum: Value },
    DeleteEnum { name: String },
    AddIndex { model: String, index: Value },
    RemoveIndex { model: String, index: Value },
    RenameIndex { model: String, from: String, to: String },
    AddConstraint { model: String, constraint: Value },
    RemoveConstraint { model: String, constraint: Value },
    RenameConstraint { model: String, from: String, to: String },
    AddTrigger { model: String, trigger: Value },
    AlterTrigger { model: String, trigger: Value },
    RemoveTrigger { model: String, name: String },
    AddPolicy { model: String, policy: Value },
    AlterPolicy { model: String, policy: Value },
    RemovePolicy { model: String, name: String },
    CreateFunction { function: Value },
    AlterFunction { function: Value },
    DeleteFunction { name: String },
    AddAttribute(Value),
    AlterAttribute(Value),
    RemoveAttribute(Value),
    CreateExtension { extension: Value },
    DropExtension { name: String },
    SetIdentities { identities: Option<Value> },
    /// What the first three phases left that has no operation of its own, by residue key.
    SetExtensionState { key: String, value: Option<Value> },
}

impl LOp {
    /// One line that says what the operation does.
    pub fn summary(&self) -> String {
        match self {
            LOp::CreateModel { model } => format!("create model {}", name_of(model)),
            LOp::DeleteModel { name } => format!("delete model {name}"),
            LOp::RenameModel { from, to } => format!("rename model {from} to {to}"),
            LOp::MoveModel { from, to } => format!("move model {from} to {to}"),
            LOp::AlterModel { name, set } => format!("alter model {name} ({})", set.keys().cloned().collect::<Vec<_>>().join(", ")),
            LOp::AddField { model, field, relation } => format!("add field {model}.{}", name_of(field.as_ref().or(relation.as_ref()).unwrap_or(&Value::Null))),
            LOp::RemoveField { model, name } => format!("remove field {model}.{name}"),
            LOp::RenameField { model, from, to } => format!("rename field {model}.{from} to {to}"),
            LOp::AlterField { model, name, set } => format!("alter field {model}.{name} ({})", set.keys().filter(|k| *k != TAG).cloned().collect::<Vec<_>>().join(", ")),
            LOp::CreateEnum { r#enum } => format!("create enum {}", name_of(r#enum)),
            LOp::AlterEnum { r#enum } => format!("alter enum {}", name_of(r#enum)),
            LOp::DeleteEnum { name } => format!("delete enum {name}"),
            LOp::AddIndex { model, .. } => format!("add index on {model}"),
            LOp::RemoveIndex { model, .. } => format!("remove index on {model}"),
            LOp::RenameIndex { model, from, to } => format!("rename index {from} to {to} on {model}"),
            LOp::AddConstraint { model, .. } => format!("add constraint on {model}"),
            LOp::RemoveConstraint { model, .. } => format!("remove constraint on {model}"),
            LOp::RenameConstraint { model, from, to } => format!("rename constraint {from} to {to} on {model}"),
            LOp::AddTrigger { model, trigger } => format!("add trigger {} on {model}", name_of(trigger)),
            LOp::AlterTrigger { model, trigger } => format!("alter trigger {} on {model}", name_of(trigger)),
            LOp::RemoveTrigger { model, name } => format!("remove trigger {name} on {model}"),
            LOp::AddPolicy { model, policy } => format!("add policy {} on {model}", name_of(policy)),
            LOp::AlterPolicy { model, policy } => format!("alter policy {} on {model}", name_of(policy)),
            LOp::RemovePolicy { model, name } => format!("remove policy {name} on {model}"),
            LOp::CreateFunction { function } => format!("create function {}", name_of(function)),
            LOp::AlterFunction { function } => format!("alter function {}", name_of(function)),
            LOp::DeleteFunction { name } => format!("delete function {name}"),
            LOp::AddAttribute(a) => format!("add attribute {}", describe_attribute(a)),
            LOp::AlterAttribute(a) => format!("alter attribute {}", describe_attribute(a)),
            LOp::RemoveAttribute(a) => format!("remove attribute {}", describe_attribute(a)),
            LOp::CreateExtension { extension } => format!("create extension {}", name_of(extension)),
            LOp::DropExtension { name } => format!("drop extension {name}"),
            LOp::SetIdentities { .. } => "set identities".into(),
            LOp::SetExtensionState { key, .. } => format!("set state {key}"),
        }
    }

    /// The model that the operation changes, when it has one.
    pub fn model(&self) -> Option<&str> {
        match self {
            LOp::CreateModel { model } => Some(name_of(model)),
            LOp::DeleteModel { name } | LOp::AlterModel { name, .. } => Some(name),
            LOp::RenameModel { to, .. } | LOp::MoveModel { to, .. } => Some(to),
            LOp::AddField { model, .. } | LOp::RemoveField { model, .. } | LOp::RenameField { model, .. } | LOp::AlterField { model, .. }
            | LOp::AddIndex { model, .. } | LOp::RemoveIndex { model, .. } | LOp::RenameIndex { model, .. }
            | LOp::AddConstraint { model, .. } | LOp::RemoveConstraint { model, .. } | LOp::RenameConstraint { model, .. }
            | LOp::AddTrigger { model, .. } | LOp::AlterTrigger { model, .. } | LOp::RemoveTrigger { model, .. }
            | LOp::AddPolicy { model, .. } | LOp::AlterPolicy { model, .. } | LOp::RemovePolicy { model, .. } => Some(model),
            LOp::AddAttribute(a) | LOp::AlterAttribute(a) | LOp::RemoveAttribute(a) => a.get("model").and_then(Value::as_str),
            _ => None,
        }
    }

    /// Whether the operation can lose rows.
    pub fn destructive(&self) -> bool {
        matches!(self, LOp::DeleteModel { .. } | LOp::RemoveField { .. }) || self.changes_type().is_some()
    }

    /// The model and field of an `alter_field` that sets a new type.
    fn changes_type(&self) -> Option<(&str, &str)> {
        match self {
            LOp::AlterField { model, name, set } if set.contains_key("type") => Some((model, name)),
            _ => None,
        }
    }

    /// A line of warning for an operation that needs care.
    pub fn warning(&self) -> Option<String> {
        match self {
            LOp::DeleteModel { name } => Some(format!("delete model {name} drops its table and rows")),
            LOp::RemoveField { model, name } => Some(format!("remove field {model}.{name} drops its column and values")),
            LOp::AlterEnum { r#enum } if r#enum.get(CHECK) == Some(&Value::Bool(true)) =>
                Some(format!("alter enum {} limits its columns to the members; fails if existing rows hold a value that is not a member", name_of(r#enum))),
            _ => self.changes_type().map(|(model, name)| format!("alter field {model}.{name} changes its type; values can change or fail to convert")),
        }
    }
}

fn describe_attribute(a: &Value) -> String {
    let text = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    match a.get("field").and_then(Value::as_str) {
        Some(f) => format!("{} on {}.{f}", text("attribute"), text("model")),
        None => format!("{} on {}", text("attribute"), text("model")),
    }
}

fn find_model<'a>(state: &'a State, name: &str) -> Option<&'a Value> {
    state.models.iter().find(|m| name_of(m) == name)
}

fn model_mut<'a>(state: &'a mut State, name: &str) -> Option<&'a mut Map<String, Value>> {
    state.models.iter_mut().find(|m| name_of(m) == name).and_then(Value::as_object_mut)
}

fn list_mut<'a>(model: &'a mut Map<String, Value>, key: &str) -> &'a mut Vec<Value> {
    let entry = model.entry(key.to_owned()).or_insert_with(|| Value::Array(vec![]));
    if !entry.is_array() { *entry = Value::Array(vec![]); }
    entry.as_array_mut().expect("array")
}

fn upsert(list: &mut Vec<Value>, item: &Value) {
    match list.iter_mut().find(|x| name_of(x) == name_of(item)) {
        Some(x) => *x = item.clone(),
        None => list.push(item.clone()),
    }
}

/// The field of an index that is one plain column. The schema keeps such an index as the `index` flag of the field.
fn plain_field_index(index: &Value) -> Option<&str> {
    let o = index.as_object()?;
    let inert = |v: &Value| v.is_null() || v == &Value::Bool(false) || v.as_array().is_some_and(Vec::is_empty);
    if o.iter().any(|(k, v)| k != "columns" && !inert(v)) { return None; }
    let [column] = o.get("columns")?.as_array()?.as_slice() else { return None };
    let c = column.as_object()?;
    if c.iter().any(|(k, v)| k != "field" && !inert(v)) { return None; }
    c.get("field")?.as_str()
}

/// Sets or clears the `index` flag for an index that `plain_field_index` reads; false when `index` is not such an index.
fn set_field_index(model: &mut Map<String, Value>, index: &Value, on: bool) -> bool {
    let Some(field) = plain_field_index(index) else { return false };
    let Some(f) = list_mut(model, "fields").iter_mut().find(|f| name_of(f) == field).and_then(Value::as_object_mut) else { return false };
    if on { f.insert("index".into(), Value::Bool(true)); } else { f.remove("index"); }
    true
}

/// Whether `item` is the entry that a remove or a rename names: same name, or equal content when it has none.
fn same_item(entry: &Value, item: &Value) -> bool {
    match (entry.get("name").and_then(Value::as_str), item.get("name").and_then(Value::as_str)) {
        (Some(a), Some(b)) => a == b,
        _ => entry == item,
    }
}

fn apply_set(target: &mut Map<String, Value>, set: &Map<String, Value>) {
    for (k, v) in set {
        if v.is_null() { target.remove(k); } else { target.insert(k.clone(), v.clone()); }
    }
}

fn rename_in_collection(list: &mut [Value], from: &str, to: &str) {
    if let Some(item) = list.iter_mut().find(|x| name_of(x) == from).and_then(Value::as_object_mut) {
        item.insert("name".into(), Value::String(to.to_owned()));
    }
}

fn attribute_matches(entry: &Value, a: &Value) -> bool {
    attribute_key(entry) == attribute_key(a)
}

/// Replays one operation. A missing target is not an error: a squash can drop the operation that made it.
pub fn apply(state: &mut State, op: &LOp) {
    match op {
        LOp::CreateModel { model } => {
            let mut model = model.clone();
            if let Some(o) = model.as_object_mut() { for key in COLLECTIONS { o.entry(key).or_insert_with(|| Value::Array(vec![])); } }
            state.models.retain(|m| name_of(m) != name_of(&model));
            state.models.push(model);
            sort_by_name(&mut state.models);
        }
        LOp::DeleteModel { name } => state.models.retain(|m| name_of(m) != name),
        LOp::RenameModel { from, to } | LOp::MoveModel { from, to } => {
            // A move keeps the table of the state, so it keeps the table of the database when both apps have the same prefix.
            if let Some(m) = model_mut(state, from) { m.insert("name".into(), Value::String(to.clone())); }
            for model in &mut state.models {
                for r in model.get_mut("relations").and_then(Value::as_array_mut).into_iter().flatten() {
                    if r.get("target").and_then(Value::as_str) == Some(from) { r["target"] = Value::String(to.clone()); }
                }
            }
            for a in &mut state.attributes {
                if a.get("model").and_then(Value::as_str) == Some(from) { a["model"] = Value::String(to.clone()); }
            }
            sort_by_name(&mut state.models);
            state.attributes.sort_by_key(attribute_key);
        }
        LOp::AlterModel { name, set } => if let Some(m) = model_mut(state, name) { apply_set(m, set) },
        LOp::AddField { model, field, relation } => if let Some(m) = model_mut(state, model) {
            if let Some(f) = field { upsert(list_mut(m, "fields"), f); }
            if let Some(r) = relation { upsert(list_mut(m, "relations"), r); }
        },
        LOp::RemoveField { model, name } => if let Some(m) = model_mut(state, model) {
            list_mut(m, "fields").retain(|f| name_of(f) != name);
            list_mut(m, "relations").retain(|f| name_of(f) != name);
        },
        LOp::RenameField { model, from, to } => if let Some(m) = model_mut(state, model) {
            rename_in_collection(list_mut(m, "fields"), from, to);
            rename_in_collection(list_mut(m, "relations"), from, to);
            for v in m.get_mut("primary_key").and_then(Value::as_array_mut).into_iter().flatten() { if v.as_str() == Some(from) { *v = Value::String(to.clone()); } }
            for a in &mut state.attributes {
                if a.get("model").and_then(Value::as_str) == Some(model) && a.get("field").and_then(Value::as_str) == Some(from) { a["field"] = Value::String(to.clone()); }
            }
        },
        LOp::AlterField { model, name, set } => if let Some(m) = model_mut(state, model) {
            for key in ["fields", "relations"] {
                if let Some(f) = list_mut(m, key).iter_mut().find(|f| name_of(f) == name).and_then(Value::as_object_mut) { apply_set(f, set); }
            }
        },
        LOp::CreateEnum { r#enum } | LOp::AlterEnum { r#enum } => {
            let mut e = r#enum.clone();
            // An expression can be in another app, whose migration comes later, so it must stay complete when the members leave the state.
            if let Some(old) = state.enums.iter().find(|x| enum_identity(x) == enum_identity(&e)).filter(|x| unchecked(x) != unchecked(&e)) {
                let identity = enum_identity(&e);
                let stored = if unchecked(&e) { stored_members(old) } else { BTreeMap::new() };
                for v in state.models.iter_mut().chain(&mut state.attributes).chain(state.residue.values_mut()) { crate::dsl::carry_members(v, &identity, &stored); }
            }
            if e.get(CHECK) == Some(&Value::Bool(true)) { e.as_object_mut().expect("an enum").remove(CHECK); }
            upsert(&mut state.enums, &e);
            sort_by_name(&mut state.enums);
        }
        LOp::DeleteEnum { name } => state.enums.retain(|e| name_of(e) != name),
        LOp::AddIndex { model, index } => if let Some(m) = model_mut(state, model) {
            if !set_field_index(m, index, true) { let l = list_mut(m, "indexes"); if !l.iter().any(|x| same_item(x, index)) { l.push(index.clone()); } }
        },
        LOp::RemoveIndex { model, index } => if let Some(m) = model_mut(state, model) {
            if !set_field_index(m, index, false) { list_mut(m, "indexes").retain(|x| !same_item(x, index)); }
        },
        LOp::RenameIndex { model, from, to } => if let Some(m) = model_mut(state, model) { rename_in_collection(list_mut(m, "indexes"), from, to); },
        LOp::AddConstraint { model, constraint } => if let Some(m) = model_mut(state, model) { let l = list_mut(m, "constraints"); if !l.iter().any(|x| same_item(x, constraint)) { l.push(constraint.clone()); } },
        LOp::RemoveConstraint { model, constraint } => if let Some(m) = model_mut(state, model) { list_mut(m, "constraints").retain(|x| !same_item(x, constraint)); },
        LOp::RenameConstraint { model, from, to } => if let Some(m) = model_mut(state, model) { rename_in_collection(list_mut(m, "constraints"), from, to); },
        LOp::AddTrigger { model, trigger } | LOp::AlterTrigger { model, trigger } => if let Some(m) = model_mut(state, model) { upsert(list_mut(m, "triggers"), trigger); },
        LOp::RemoveTrigger { model, name } => if let Some(m) = model_mut(state, model) { list_mut(m, "triggers").retain(|x| name_of(x) != name); },
        LOp::AddPolicy { model, policy } | LOp::AlterPolicy { model, policy } => if let Some(m) = model_mut(state, model) { upsert(list_mut(m, "policies"), policy); },
        LOp::RemovePolicy { model, name } => if let Some(m) = model_mut(state, model) { list_mut(m, "policies").retain(|x| name_of(x) != name); },
        LOp::CreateFunction { function } | LOp::AlterFunction { function } => { upsert(&mut state.functions, function); sort_by_name(&mut state.functions); }
        LOp::DeleteFunction { name } => state.functions.retain(|f| name_of(f) != name),
        LOp::AddAttribute(a) => { state.attributes.push(a.clone()); state.attributes.sort_by_key(attribute_key); }
        LOp::AlterAttribute(a) => match state.attributes.iter_mut().find(|x| attribute_matches(x, a)) {
            Some(x) => *x = a.clone(),
            None => state.attributes.push(a.clone()),
        },
        LOp::RemoveAttribute(a) => {
            let at = state.attributes.iter().position(|x| x == a).or_else(|| state.attributes.iter().position(|x| attribute_matches(x, a)));
            if let Some(at) = at { state.attributes.remove(at); }
        }
        LOp::CreateExtension { extension } => { upsert(&mut state.extensions, extension); sort_by_name(&mut state.extensions); }
        LOp::DropExtension { name } => state.extensions.retain(|e| name_of(e) != name),
        LOp::SetIdentities { identities } => state.identities = identities.clone(),
        // A file of the older shape holds all partitions under one key; it replays to the same state as the split keys.
        LOp::SetExtensionState { key, value } if key == PARTITIONS => {
            state.residue.retain(|k, _| partitions_root(k).is_none());
            if let Some(Value::Array(list)) = value { state.residue.extend(split_partitions(list)); }
        }
        LOp::SetExtensionState { key, value } => match value {
            Some(v) => {
                let mut v = v.clone();
                // Older migrations may have retained a display label on a nested leaf.
                if key == "types" { drop_type_display(&mut v); }
                state.residue.insert(key.clone(), v);
            }
            None => { state.residue.remove(key); }
        },
    }
}

/// The table of the database for the model `name`, after the prefix of its app.
pub fn table_of(state: &State, name: &str, prefixes: &BTreeMap<String, String>) -> Option<String> {
    Some(physical_table(find_model(state, name)?, prefixes))
}

/// The column of the field `field` of the model `model`.
fn column_of(state: &State, model: &str, field: &str) -> Option<String> {
    let m = find_model(state, model)?;
    let list = m.get("fields")?.as_array()?;
    let f = list.iter().find(|f| name_of(f) == field)?;
    Some(f.get("column").and_then(Value::as_str).unwrap_or(field).to_owned())
}

/// The renames of a run as the physical differ reads them: new table to the table before the run, and (new table, new column) to the old column.
/// A model or a field that the run renames twice has its first name as origin.
/// The tables and columns are read from the state after the run, so an operation that changes a column after its rename still counts.
pub fn run_renames(before: &State, ops: &[LOp], prefixes: &BTreeMap<String, String>) -> super::model::Renames {
    let mut r = super::model::Renames::default();
    let mut cur = before.clone();
    // Model name now -> table before the run; (model name now, field name now) -> column before the run.
    let (mut models, mut fields): (HashMap<String, String>, HashMap<(String, String), String>) = (HashMap::new(), HashMap::new());
    for op in ops {
        match op {
            LOp::RenameModel { from, to } => {
                let origin = models.remove(from).or_else(|| table_of(&cur, from, prefixes));
                if let Some(o) = origin { models.insert(to.clone(), o); }
                let moved: Vec<_> = fields.keys().filter(|(m, _)| m == from).cloned().collect();
                for key in moved { if let Some(v) = fields.remove(&key) { fields.insert((to.clone(), key.1), v); } }
            }
            LOp::RenameField { model, from, to } => {
                let origin = fields.remove(&(model.clone(), from.clone())).or_else(|| column_of(&cur, model, from));
                if let Some(o) = origin { fields.insert((model.clone(), to.clone()), o); }
            }
            _ => {}
        }
        apply(&mut cur, op);
    }
    for (model, old) in models {
        if let Some(new) = table_of(&cur, &model, prefixes) { if new != old { r.tables.insert(new, old); } }
    }
    for ((model, field), old) in fields {
        if let (Some(table), Some(new)) = (table_of(&cur, &model, prefixes), column_of(&cur, &model, &field)) { if new != old { r.columns.insert((table, new), old); } }
    }
    r
}

/// Applies a file operation to `state`: its `state` list for a `separate` operation, no change for SQL and code.
pub fn apply_operation(state: &mut State, op: &super::ops::Operation) {
    match &op.kind {
        super::ops::OpKind::Logical(l) => apply(state, l),
        super::ops::OpKind::Separate { state: changes, .. } => for c in changes { apply_operation(state, c) },
        super::ops::OpKind::RunSql(_) | super::ops::OpKind::RunCode(_) | super::ops::OpKind::Commit => {}
    }
}

/// The state after the file operations `ops`.
pub fn replay_operations(mut state: State, ops: &[super::ops::Operation]) -> State {
    for op in ops { apply_operation(&mut state, op); }
    state
}

/// Replays operations from `state`.
pub fn replay(mut state: State, ops: &[LOp]) -> State {
    for op in ops { apply(&mut state, op); }
    state
}

/// A state with every collection in key order, so two states that differ only in order compare equal.
pub fn canonical(state: &State) -> State {
    let mut s = state.clone();
    for model in &mut s.models {
        let Some(m) = model.as_object_mut() else { continue };
        for key in COLLECTIONS {
            let list = list_mut(m, key);
            if key == "indexes" || key == "constraints" {
                list.sort_by_key(item_key);
            } else {
                sort_by_name(list);
            }
        }
        let empties: Vec<String> = m.iter().filter(|(k, v)| COLLECTIONS.contains(&k.as_str()) && empty(v)).map(|(k, _)| k.clone()).collect();
        for k in empties { m.remove(&k); }
    }
    s
}

fn item_key(v: &Value) -> String {
    v.get("name").and_then(Value::as_str).map_or_else(|| content(v).to_string(), str::to_owned)
}

enum Change {
    Add(Value),
    Alter(Value, Value),
    Remove(Value),
}

/// Pairs the entries of two lists by key. Equal entries drop out; entries with one key and different content are an `Alter`.
fn pair(old: &[Value], new: &[Value], key: impl Fn(&Value) -> String) -> Vec<Change> {
    let mut keys: Vec<String> = vec![];
    for v in old.iter().chain(new) { let k = key(v); if !keys.contains(&k) { keys.push(k); } }
    keys.sort();
    let mut out = vec![];
    for k in keys {
        let mut o: Vec<&Value> = old.iter().filter(|v| key(v) == k).collect();
        let mut n: Vec<&Value> = new.iter().filter(|v| key(v) == k).collect();
        o.retain(|x| match n.iter().position(|y| content(y) == content(x)) { Some(at) => { n.remove(at); false } None => true });
        let mut o = o.into_iter();
        let mut n = n.into_iter();
        loop {
            match (o.next(), n.next()) {
                (Some(a), Some(b)) => out.push(Change::Alter(a.clone(), b.clone())),
                (Some(a), None) => out.push(Change::Remove(a.clone())),
                (None, Some(b)) => out.push(Change::Add(b.clone())),
                (None, None) => break,
            }
        }
    }
    out
}

fn without_name(v: &Value) -> Value {
    let mut v = content(v);
    if let Some(o) = v.as_object_mut() { o.remove("name"); }
    v
}

fn set_of(old: &Map<String, Value>, new: &Map<String, Value>, skip: &[&str]) -> Map<String, Value> {
    let mut set = Map::new();
    for (k, v) in new { if !skip.contains(&k.as_str()) && k != TAG && old.get(k).map(content) != Some(content(v)) { set.insert(k.clone(), v.clone()); } }
    for k in old.keys() { if !skip.contains(&k.as_str()) && k != TAG && !new.contains_key(k) { set.insert(k.clone(), Value::Null); } }
    // The tag follows a change, and a tag alone is no change.
    if !set.is_empty() && new.get(TAG) != old.get(TAG) { set.insert(TAG.into(), new.get(TAG).cloned().unwrap_or(Value::Null)); }
    set
}

fn list_of(model: &Value, key: &str) -> Vec<Value> {
    model.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

/// The operations that turn `old` into `new`.
/// Renames come first, from `hints`, then creates and alters, then removals.
pub fn diff(old: &State, new: &State, hints: &Hints) -> Vec<LOp> {
    let mut cur = old.clone();
    let mut ops: Vec<LOp> = vec![];
    let mut push = |cur: &mut State, op: LOp| { apply(cur, &op); ops.push(op); };
    // Model renames.
    for m in &new.models {
        let to = name_of(m);
        if let Some(from) = hints.models.get(to) {
            let from_exists = find_model(&cur, from).is_some();
            let to_new = find_model(&cur, to).is_none();
            let from_kept = find_model(new, from).is_some();
            if from_exists && to_new && !from_kept { push(&mut cur, LOp::RenameModel { from: from.clone(), to: to.to_owned() }); }
        }
    }
    // Model moves: the same model name under another app, with the table of the database that the old model had.
    for m in &new.models {
        let to = name_of(m);
        if find_model(&cur, to).is_some() { continue; }
        let table = physical_table(m, &hints.prefixes);
        let moved: Vec<String> = cur.models.iter()
            .filter(|o| split_identity(name_of(o)).1 == split_identity(to).1 && find_model(new, name_of(o)).is_none() && physical_table(o, &hints.prefixes) == table)
            .map(|o| name_of(o).to_owned())
            .collect();
        if let [from] = moved.as_slice() { push(&mut cur, LOp::MoveModel { from: from.clone(), to: to.to_owned() }); }
    }
    // Field renames.
    for m in &new.models {
        let model = name_of(m);
        let Some(current) = find_model(&cur, model).cloned() else { continue };
        for key in ["fields", "relations"] {
            for f in list_of(m, key) {
                let to = name_of(&f);
                let Some(from) = hints.fields.get(&(model.to_owned(), to.to_owned())) else { continue };
                let had = |v: &Value| list_of(v, "fields").iter().chain(&list_of(v, "relations")).any(|x| name_of(x) == from.as_str());
                let has = |v: &Value, n: &str| list_of(v, "fields").iter().chain(&list_of(v, "relations")).any(|x| name_of(x) == n);
                if had(&current) && !has(&current, to) && !has(m, from) {
                    push(&mut cur, LOp::RenameField { model: model.to_owned(), from: from.clone(), to: to.to_owned() });
                }
            }
        }
    }
    let mut removals: Vec<LOp> = vec![];
    // Enums, functions, database extensions.
    for change in pair(&cur.enums.clone(), &new.enums, |v| name_of(v).to_owned()) {
        match change {
            Change::Add(e) => push(&mut cur, LOp::CreateEnum { r#enum: e }),
            Change::Alter(old, mut e) => {
                // The operation names the check that comes back, so it can warn about the rows; the state holds no `true`.
                if unchecked(&old) && !unchecked(&e) { e[CHECK] = Value::Bool(true); }
                push(&mut cur, LOp::AlterEnum { r#enum: e });
            }
            Change::Remove(e) => removals.push(LOp::DeleteEnum { name: name_of(&e).to_owned() }),
        }
    }
    for change in pair(&cur.extensions.clone(), &new.extensions, |v| name_of(v).to_owned()) {
        match change {
            Change::Add(e) | Change::Alter(_, e) => push(&mut cur, LOp::CreateExtension { extension: e }),
            Change::Remove(e) => removals.push(LOp::DropExtension { name: name_of(&e).to_owned() }),
        }
    }
    for change in pair(&cur.functions.clone(), &new.functions, |v| name_of(v).to_owned()) {
        match change {
            Change::Add(f) => push(&mut cur, LOp::CreateFunction { function: f }),
            Change::Alter(_, f) => push(&mut cur, LOp::AlterFunction { function: f }),
            Change::Remove(f) => removals.push(LOp::DeleteFunction { name: name_of(&f).to_owned() }),
        }
    }
    // Models.
    for m in &new.models {
        let name = name_of(m);
        let Some(current) = find_model(&cur, name).cloned() else {
            push(&mut cur, LOp::CreateModel { model: m.clone() });
            continue;
        };
        let (Some(o), Some(n)) = (current.as_object(), m.as_object()) else { continue };
        let set = set_of(o, n, &COLLECTIONS);
        let set: Map<String, Value> = set.into_iter().filter(|(k, _)| k != "name").collect();
        if !set.is_empty() { push(&mut cur, LOp::AlterModel { name: name.to_owned(), set }); }
        for (key, is_relation) in [("fields", false), ("relations", true)] {
            for change in pair(&list_of(&current, key), &list_of(m, key), |v| name_of(v).to_owned()) {
                match change {
                    Change::Add(f) => push(&mut cur, if is_relation { LOp::AddField { model: name.to_owned(), field: None, relation: Some(f) } } else { LOp::AddField { model: name.to_owned(), field: Some(f), relation: None } }),
                    Change::Alter(a, b) => if let (Some(a), Some(b)) = (a.as_object(), b.as_object()) {
                        let mut set = set_of(a, b, &["name"]);
                        let field = name_of(&Value::Object(b.clone())).to_owned();
                        // The `index` flag is an index operation.
                        let flag = set.remove("index").map(|v| v == Value::Bool(true));
                        if !set.is_empty() { push(&mut cur, LOp::AlterField { model: name.to_owned(), name: field.clone(), set }); }
                        let index = serde_json::json!({ "columns": [{ "field": field }] });
                        match flag {
                            Some(true) => push(&mut cur, LOp::AddIndex { model: name.to_owned(), index }),
                            Some(false) => removals.push(LOp::RemoveIndex { model: name.to_owned(), index }),
                            None => {}
                        }
                    },
                    Change::Remove(f) => removals.push(LOp::RemoveField { model: name.to_owned(), name: name_of(&f).to_owned() }),
                }
            }
        }
        for (key, constraint) in [("indexes", false), ("constraints", true)] {
            let changes = pair(&list_of(&current, key), &list_of(m, key), item_key);
            let mut added: Vec<Value> = vec![];
            let mut removed: Vec<Value> = vec![];
            for change in changes {
                match change {
                    Change::Add(v) => added.push(v),
                    Change::Remove(v) => removed.push(v),
                    Change::Alter(a, b) => { removed.push(a); added.push(b); }
                }
            }
            // The same content under a new name is a rename.
            let mut at = 0;
            while at < removed.len() {
                let from = removed[at].get("name").and_then(Value::as_str).map(str::to_owned);
                let twin = from.as_ref().and_then(|_| added.iter().position(|b| b.get("name").is_some() && without_name(b) == without_name(&removed[at])));
                match (from, twin) {
                    (Some(from), Some(t)) => {
                        let to = name_of(&added.remove(t)).to_owned();
                        removed.remove(at);
                        push(&mut cur, if constraint { LOp::RenameConstraint { model: name.to_owned(), from, to } } else { LOp::RenameIndex { model: name.to_owned(), from, to } });
                    }
                    _ => at += 1,
                }
            }
            for v in added {
                // The state holds one item of a name, so the old item leaves before the new one comes.
                if let Some(at) = v.get("name").and_then(|n| removed.iter().position(|r| r.get("name") == Some(n))) {
                    let old = removed.remove(at);
                    push(&mut cur, if constraint { LOp::RemoveConstraint { model: name.to_owned(), constraint: old } } else { LOp::RemoveIndex { model: name.to_owned(), index: old } });
                }
                push(&mut cur, if constraint { LOp::AddConstraint { model: name.to_owned(), constraint: v } } else { LOp::AddIndex { model: name.to_owned(), index: v } });
            }
            for v in removed { removals.push(if constraint { LOp::RemoveConstraint { model: name.to_owned(), constraint: v } } else { LOp::RemoveIndex { model: name.to_owned(), index: v } }); }
        }
        for (key, trigger) in [("triggers", true), ("policies", false)] {
            for change in pair(&list_of(&current, key), &list_of(m, key), |v| name_of(v).to_owned()) {
                let model = name.to_owned();
                match (change, trigger) {
                    (Change::Add(v), true) => push(&mut cur, LOp::AddTrigger { model, trigger: v }),
                    (Change::Add(v), false) => push(&mut cur, LOp::AddPolicy { model, policy: v }),
                    (Change::Alter(_, v), true) => push(&mut cur, LOp::AlterTrigger { model, trigger: v }),
                    (Change::Alter(_, v), false) => push(&mut cur, LOp::AlterPolicy { model, policy: v }),
                    (Change::Remove(v), true) => removals.push(LOp::RemoveTrigger { model, name: name_of(&v).to_owned() }),
                    (Change::Remove(v), false) => removals.push(LOp::RemovePolicy { model, name: name_of(&v).to_owned() }),
                }
            }
        }
    }
    // Attributes.
    let key = |v: &Value| { let (m, f, a) = attribute_key(v); format!("{m}\u{0}{f}\u{0}{a}") };
    for change in pair(&cur.attributes.clone(), &new.attributes, key) {
        match change {
            Change::Add(a) => push(&mut cur, LOp::AddAttribute(a)),
            Change::Alter(a, b) => {
                // An alter finds its target by model, field and attribute; a repeated attribute needs the exact one.
                if cur.attributes.iter().filter(|x| attribute_key(x) == attribute_key(&a)).count() > 1 {
                    push(&mut cur, LOp::RemoveAttribute(a));
                    push(&mut cur, LOp::AddAttribute(b));
                } else {
                    push(&mut cur, LOp::AlterAttribute(b));
                }
            }
            Change::Remove(a) => removals.push(LOp::RemoveAttribute(a)),
        }
    }
    // Identities and the residue.
    if cur.identities != new.identities { push(&mut cur, LOp::SetIdentities { identities: new.identities.clone() }); }
    let keys: BTreeSet<&String> = cur.residue.keys().chain(new.residue.keys()).collect();
    for k in keys.into_iter().cloned().collect::<Vec<_>>() {
        if cur.residue.get(&k).map(content) != new.residue.get(&k).map(content) { push(&mut cur, LOp::SetExtensionState { key: k.clone(), value: new.residue.get(&k).cloned() }); }
    }
    // Removals last, with the models that leave in the end.
    for op in removals { push(&mut cur, op); }
    for m in &old.models {
        let name = name_of(m);
        if find_model(new, name).is_none() && find_model(&cur, name).is_some() { push(&mut cur, LOp::DeleteModel { name: name.to_owned() }); }
    }
    ops
}

/// A compiled project in logical form: its state, its rename hints and the lowering of it.
#[derive(Clone, Debug)]
pub struct Project {
    pub state: State,
    pub hints: Hints,
    pub lowering: Lowering,
}

impl Project {
    /// `logical` is the IR after the `logical` phase, `ir` the final IR (it carries the settings and the dialect).
    pub fn of(logical: &SchemaIr, ir: &SchemaIr, extensions: &[(String, PathBuf)]) -> Result<Project, String> {
        Ok(Project { state: normalize(logical)?, hints: Hints::of(logical), lowering: Lowering::of(ir, extensions)? })
    }

    /// The project of a schema that the passes have already lowered, such as the schema of a registry.
    /// Its lowered declarations and its models stay as they are: no extension runs again, so the state keeps no declaration that needs one.
    pub fn of_lowered(ir: &SchemaIr) -> Result<Project, String> {
        let mut project = Project::of(ir, ir, &[])?;
        project.state.attributes.retain(|a| a.get("lowered") != Some(&Value::Bool(true)));
        // The final models hold the checked native texts, which a state has no mark for.
        if !ir.native_expression_slots.is_empty() {
            project.lowering.settings.insert("native_expression_slots".into(), serde_json::to_value(&ir.native_expression_slots).map_err(|e| e.to_string())?);
        }
        Ok(project)
    }
}

/// What a state needs to become a schema for one database: the dialect, the extensions that can supply passes, and the project settings.
#[derive(Clone, Debug)]
pub struct Lowering {
    pub dialect: Dialect,
    /// The extension libraries that the project installs, by id and manifest path.
    pub extensions: Vec<(String, PathBuf)>,
    /// The project settings the IR carries: `exempt_roles`, `bypass_roles`, `scope_settings` and `hard_delete_setting`.
    pub settings: Map<String, Value>,
    /// The table prefix of each app (label to prefix). The state holds no prefix: the lowering adds it to the table of each model.
    pub prefixes: BTreeMap<String, String>,
    pub language: Option<String>,
}

impl Lowering {
    /// The lowering of a compiled project, for its own dialect or another one.
    pub fn of(ir: &SchemaIr, extensions: &[(String, PathBuf)]) -> Result<Lowering, String> {
        let Value::Object(top) = serde_json::to_value(ir).map_err(|e| e.to_string())? else { return Err("the IR is not an object".into()) };
        let settings = ["exempt_roles", "bypass_roles", "scope_settings", "hard_delete_setting"].iter().filter_map(|k| top.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect();
        Ok(Lowering { dialect: ir.dialect, extensions: extensions.to_vec(), settings, prefixes: ir.app_prefixes.clone(), language: None })
    }

    pub fn with_dialect(&self, dialect: Dialect) -> Lowering {
        Lowering { dialect, ..self.clone() }
    }

    /// This lowering, or the one for the dialect that `name` gives.
    pub fn for_dialect_name(&self, name: Option<&str>) -> Result<Lowering, String> {
        let Some(name) = name else { return Ok(self.clone()) };
        let dialect = super::dialects::DIALECTS.into_iter().find(|d| d.name() == name).ok_or_else(|| format!("the dialect is postgres or sqlite, not {name}"))?;
        Ok(self.with_dialect(dialect))
    }

    /// The IR of a state after every pass, for this lowering's dialect.
    pub fn ir(&self, state: &State) -> Result<SchemaIr, String> {
        if let Some(e) = foreign_fragment(state, self.dialect.name()) { return Err(e); }
        let Value::Object(mut top) = denormalize(&untagged(state), &self.prefixes) else { unreachable!("an object") };
        if !self.prefixes.is_empty() { top.insert("app_prefixes".into(), serde_json::to_value(&self.prefixes).map_err(|e| e.to_string())?); }
        top.insert("dialect".into(), serde_json::to_value(self.dialect).map_err(|e| e.to_string())?);
        for (k, v) in &self.settings { top.insert(k.clone(), v.clone()); }
        let mut ir: SchemaIr = serde_json::from_value(Value::Object(top)).map_err(|e| format!("the logical state is not a schema: {e}"))?;
        let used: BTreeSet<String> = ir.behavior.declarations.iter().filter_map(|d| d.attribute.split_once('.').map(|(n, _)| n.to_owned())).collect();
        let plan = crate::loader::plan(&self.extensions, &used, false, &[], crate::behavior::manifests())?;
        crate::dsl::resume_logical(&mut ir, plan.as_ref(), self.language.as_deref())?;
        Ok(ir)
    }

    /// The runtime schema of a state.
    pub fn schema(&self, state: &State) -> Result<crate::schema::Schema, String> {
        crate::schema::Schema::from_ir_unbound(self.ir(state)?)
    }

    /// Like [`Lowering::schema`], for the state after any migration file, also one before the last: its identities can name models that a later file makes or that an earlier file removed.
    pub(crate) fn schema_between(&self, state: &State) -> Result<crate::schema::Schema, String> {
        crate::schema::Schema::from_ir_between(self.ir(state)?)
    }
}

#[cfg(test)]
mod partition_tests {
    use super::*;
    use serde_json::json;

    fn part(of: &str, name: &str) -> Value {
        json!({"of": of, "bound": {"from": 1}, "objects": {"name": name}})
    }

    #[test]
    fn partitions_split_by_the_model_at_the_top_of_each_chain() {
        // `shop.Log_old` is a partition of `shop.Log` and the parent of `shop.Log_old_a`; `shop.Hit_1` belongs to another model.
        let list = vec![part("shop.Log", "shop.Log_old"), part("shop.Log_old", "shop.Log_old_a"), part("shop.Hit", "shop.Hit_1")];
        let split = split_partitions(&list);
        assert_eq!(split.keys().map(String::as_str).collect::<Vec<_>>(), ["partitions:shop.Hit", "partitions:shop.Log"]);
        assert_eq!(split["partitions:shop.Log"].as_array().unwrap().len(), 2);
        assert_eq!(partitions_root("partitions:shop.Log"), Some("shop.Log"));
        assert_eq!(partitions_root("types"), None);
    }

    #[test]
    fn the_older_single_key_replays_to_the_state_of_the_split_keys() {
        let list = vec![part("shop.Log", "shop.Log_old"), part("shop.Hit", "shop.Hit_1")];
        let old = LOp::SetExtensionState { key: "partitions".into(), value: Some(Value::Array(list.clone())) };
        let from_old = replay(State::default(), &[old]);
        let split: Vec<LOp> = split_partitions(&list).into_iter().map(|(key, v)| LOp::SetExtensionState { key, value: Some(v) }).collect();
        assert_eq!(from_old, replay(State::default(), &split));
        // a later older-shape file replaces every split key
        let none = LOp::SetExtensionState { key: "partitions".into(), value: Some(json!([])) };
        assert!(replay(from_old, &[none]).residue.is_empty());
    }

    #[test]
    fn denormalize_merges_the_split_keys_into_one_list() {
        let list = vec![part("shop.Log", "shop.Log_old"), part("shop.Hit", "shop.Hit_1")];
        let state = State { residue: split_partitions(&list), ..State::default() };
        let top = denormalize(&state, &BTreeMap::new());
        assert_eq!(top["partitions"].as_array().unwrap().len(), 2);
    }
}
