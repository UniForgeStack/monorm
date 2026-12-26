//! Python module generation: `models.py` (runtime) and `models.pyi` (static types).
//!
//! The runtime module embeds the compiled schema IR and builds the model classes from
//! it with `monorm.define()`, so every schema detail (indexes, triggers, extension types)
//! reaches the engine without Python code describing it. The stub gives editors and
//! type checkers the per-model classes, relation paths, insert / update shapes and
//! query sets.

use std::collections::BTreeSet;
use std::fmt::Write;

use crate::ir::{ColType, EnumStorage, FieldIr, RelKind, RelationIr, SchemaIr, TypeFieldIr, TypeIr};
use super::{groups, has_server_value_in, sub_has_default, type_requires};
use crate::schema::{Model, Schema};

pub struct Generated {
    pub module: String,
    pub stub: String,
}

const WIDTH: usize = 89;

fn section(name: &str) -> String {
    let head = format!("# -- {name} ");
    format!("{head}{}", "-".repeat(WIDTH.saturating_sub(head.len())))
}

fn field_class(f: &FieldIr) -> &'static str {
    if f.array {
        return "Array";
    }
    if f.enum_name.is_some() {
        return "Enum";
    }
    if f.db_type.is_some() && !f.hints.is_empty() {
        return "Field";
    }
    match f.ty {
        ColType::BigInt => "BigInt",
        ColType::Int => "Integer",
        ColType::Float => "Float",
        ColType::Bool => "Boolean",
        ColType::String => "String",
        ColType::Text => "Text",
        ColType::DateTime => "DateTime",
        ColType::Time => "Time",
        ColType::Date => "Date",
        ColType::Uuid => "Uuid",
        ColType::Json => "Json",
        ColType::Decimal => "Decimal",
        ColType::Bytes => "Bytes",
        ColType::Duration => "Duration",
    }
}

fn base_type(f: &FieldIr) -> String {
    let t = element_type(f);
    if f.array {
        format!("list[{t}]")
    } else {
        t
    }
}

fn element_type(f: &FieldIr) -> String {
    if let Some(h) = f.hints.get("python") {
        return h.clone();
    }
    if let Some(e) = &f.enum_name {
        return e.clone();
    }
    match f.ty {
        ColType::BigInt | ColType::Int => "int",
        ColType::Float => "float",
        ColType::Bool => "bool",
        ColType::String | ColType::Text => "str",
        ColType::DateTime => "datetime",
        ColType::Time => "time",
        ColType::Date => "date",
        ColType::Uuid => "UUID",
        ColType::Json => "Any",
        ColType::Decimal => "Decimal",
        ColType::Bytes => "bytes",
        ColType::Duration => "timedelta",
    }
    .to_owned()
}

fn value_type(f: &FieldIr) -> String {
    let t = base_type(f);
    if f.nullable {
        format!("{t} | None")
    } else {
        t
    }
}

/// A Python literal of a JSON value (adapter options).
fn py_literal(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Number(n) => n.to_string(),
        Value::String(t) => serde_json::to_string(t).unwrap_or_default(),
        Value::Array(a) => format!("[{}]", a.iter().map(py_literal).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!("{{{}}}", o.iter().map(|(k, v)| format!("{}: {}", serde_json::to_string(k).unwrap_or_default(), py_literal(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// The stub bases of a model: the type models that extend directly into it, descendants first, else `Model`.
fn type_model_bases(type_models: &[crate::ir::TypeModel], name: &str) -> String {
    let bases: Vec<String> = type_models.iter().rev().filter(|t| t.extended_by.iter().any(|c| c == name)).map(|t| format!("{}Fields", t.name)).collect();
    if bases.is_empty() { "Model".into() } else { bases.join(", ") }
}

/// The `(name, stub line)` of the fields of a type model (`own`) or of all its type-model ancestors.
fn type_model_lines(type_models: &[crate::ir::TypeModel], name: &str, own: bool) -> Vec<(String, String)> {
    let line = |f: &FieldIr| (f.name.clone(), format!("{}: f.{}[{}]", f.name, field_class(f), value_type(f)));
    if own {
        return type_models.iter().find(|t| t.name == name).map(|t| t.fields.iter().filter(|f| f.nested.is_none()).map(line).collect()).unwrap_or_default();
    }
    let mut out = Vec::new();
    for t in type_models.iter().filter(|t| t.extended_by.iter().any(|c| c == name)) {
        out.extend(type_model_lines(type_models, &t.name, false));
        out.extend(type_model_lines(type_models, &t.name, true));
    }
    out
}

fn sub_element(sf: &TypeFieldIr) -> String {
    match (&sf.type_name, &sf.leaf) {
        (Some(n), _) => n.clone(),
        (_, Some(l)) => element_type(l),
        _ => "Any".into(),
    }
}

fn or_none(t: String, nullable: bool) -> String {
    if nullable { format!("{t} | None") } else { t }
}

/// The type of a subfield on a value class.
fn sub_value(sf: &TypeFieldIr) -> String {
    let t = sub_element(sf);
    or_none(if sf.list { format!("tuple[{t}, ...]") } else { t }, sf.nullable)
}

/// What a caller may give for a subfield; `patch` leaves a list out (it cannot be assigned part by part).
fn sub_input(sf: &TypeFieldIr, patch: bool) -> Option<String> {
    let t = sub_element(sf);
    let one = match &sf.type_name {
        Some(n) => format!("{n} | {n}{}", if patch { "Patch" } else { "Input" }),
        None => t,
    };
    if sf.list {
        return if patch { None } else { Some(or_none(format!("Sequence[{one}]"), sf.nullable)) };
    }
    Some(or_none(one, sf.nullable))
}

/// The value class, input shapes and reference class of one `type` block.
fn write_type(body: &mut String, ir: &SchemaIr, t: &TypeIr) {
    let name = &t.name;
    writeln!(body, "{}\n", section(name)).unwrap();
    writeln!(body, "class {name}(NestedValue):").unwrap();
    if let Some(doc) = py_doc(t.label.as_deref(), t.comment.as_deref(), "    ") {
        writeln!(body, "{doc}").unwrap();
    }
    for sf in &t.fields {
        let doc = py_doc(sf.display_label(), None, "        ");
        writeln!(body, "    @property\n    def {}(self) -> {}:{}", sf.name, sub_value(sf), if doc.is_some() { "" } else { " ..." }).unwrap();
        if let Some(doc) = doc {
            writeln!(body, "{doc}\n        ...").unwrap();
        }
    }
    let mut params: Vec<String> = vec![];
    for sf in &t.fields {
        let optional = sf.nullable || sub_has_default(sf) || sf.type_name.as_deref().is_some_and(|n| !type_requires(ir, n));
        let one = sub_input(sf, false).unwrap_or_default();
        params.push(if optional { format!("{}: {one} = ...", sf.name) } else { format!("{}: {one}", sf.name) });
    }
    writeln!(body, "    def __init__(self, *, {}) -> None: ...\n", params.join(", ")).unwrap();
    writeln!(body, "class {name}Input(TypedDict):").unwrap();
    for sf in &t.fields {
        let optional = sf.nullable || sub_has_default(sf) || sf.type_name.as_deref().is_some_and(|n| !type_requires(ir, n));
        let one = sub_input(sf, false).unwrap_or_default();
        writeln!(body, "    {}: {}", sf.name, if optional { format!("NotRequired[{one}]") } else { one }).unwrap();
    }
    writeln!(body, "\nclass {name}Patch(TypedDict, total=False):").unwrap();
    let mut any = false;
    for sf in &t.fields {
        if let Some(one) = sub_input(sf, true) {
            writeln!(body, "    {}: {one}", sf.name).unwrap();
            any = true;
        }
    }
    if !any { writeln!(body, "    pass").unwrap(); }
    writeln!(body, "\nclass _{name}Ref(NestedRef):").unwrap();
    for sf in &t.fields {
        match &sf.type_name {
            Some(n) => writeln!(body, "    {}: _{n}Ref", sf.name).unwrap(),
            None => writeln!(body, "    {}: ColumnRef[{}]", sf.name, sub_value(sf)).unwrap(),
        }
    }
    body.push('\n');
}

/// The docstring of a class or a field in `models.pyi`: the `@label` and the `@comment`, as one string literal on its own line(s).
/// A backslash and a double quote are escaped, so no text ends the literal early.
fn py_doc(label: Option<&str>, comment: Option<&str>, indent: &str) -> Option<String> {
    let parts: Vec<&str> = [label, comment].into_iter().flatten().filter(|t| !t.trim().is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    let text = parts.join("\n\n").replace('\\', "\\\\").replace('"', "\\\"").replace("\r\n", "\n");
    let body: Vec<String> = text.split('\n').enumerate().map(|(i, l)| if i == 0 || l.is_empty() { l.to_owned() } else { format!("{indent}{l}") }).collect();
    Some(format!("{indent}\"\"\"{}\"\"\"", body.join("\n")))
}

/// Generates `models.py` / `models.pyi` for `ir` (already validated as `schema`).
/// `source` names the schema file in the header comment.
pub fn generate(ir: &SchemaIr, schema: &Schema, source: &str) -> Result<Generated, String> {
    generate_with(ir, schema, source, &super::Options::default())
}

/// [`generate`] with generator options (the user's query-set classes).
pub fn generate_with(ir: &SchemaIr, schema: &Schema, source: &str, options: &super::Options) -> Result<Generated, String> {
    super::one_name_per_module(ir)?;
    if let Some((plain, plain_schema)) = super::plain_view(ir)? {
        let names = super::plain_names(ir);
        let keys = names.iter().map(|(identity, display)| (display.clone(), identity.clone())).collect();
        return generate_plain(&plain, &plain_schema, source, &options.in_view(ir, &names)?, Some(super::embedded_schema_json(ir)?), None, &keys);
    }
    generate_plain(ir, schema, source, options, None, None, &Default::default())
}

/// What one app module declares, and the names of other apps that its stub imports.
pub(super) struct AppView {
    pub models: BTreeSet<String>,
    pub type_models: BTreeSet<String>,
    pub enums: BTreeSet<String>,
    pub types: BTreeSet<String>,
    /// Per module of another app: the classes it exports, as `(name there, alias here)`. The stub imports those that its classes use.
    pub foreign: Vec<(String, Vec<(String, String)>)>,
    /// The `_APP` literal of the module: its label, the hash of the project and the module of every model.
    pub project: String,
}

/// `ir_json` is the embedded schema when it differs from `ir` (the plain view of a schema with apps).
/// `app` limits the module to the declarations of one app; `ir` then holds every model of the project.
/// `keys` maps the name of a class in the module to its identity (empty when no model has an app).
pub(super) fn generate_plain(ir: &SchemaIr, schema: &Schema, source: &str, options: &super::Options, ir_json: Option<String>, app: Option<&AppView>, keys: &std::collections::HashMap<String, String>) -> Result<Generated, String> {
    // The key of a class in the registry of the module: its identity.
    let key = |name: &str| keys.get(name).map_or(name.to_owned(), Clone::clone);
    let mut query_sets = options.query_sets(ir, schema, ':')?;
    let mut model_methods = options.model_methods(ir, schema, ':')?;
    let mine = |name: &str| app.is_none_or(|a| a.models.contains(name));
    let models: Vec<&Model> = schema.models.iter().filter(|m| mine(&m.ir.name)).collect();
    let own_enums: Vec<&crate::ir::EnumIr> = schema.enums.iter().filter(|e| app.is_none_or(|a| a.enums.contains(&e.name))).collect();
    let own_types: Vec<&TypeIr> = ir.types.iter().filter(|t| app.is_none_or(|a| a.types.contains(&t.name))).collect();
    let own_type_models: Vec<&crate::ir::TypeModel> = ir.behavior.type_models.iter().filter(|t| app.is_none_or(|a| a.type_models.contains(&t.name))).collect();
    if app.is_some() {
        query_sets.retain(|m, _| mine(m));
        model_methods.retain(|m, _| mine(m));
    }
    let adapters = super::Adapters::resolve(options, ir, "python")?;
    let field_type = |m: &Model, f: &FieldIr| adapters.value(m, f, "None").unwrap_or_else(|| value_type(f));
    let input_type = |m: &Model, f: &FieldIr| adapters.input(m, f, "None").unwrap_or_else(|| value_type(f));
    // A model view takes the class of its root. That class has the root's `QuerySet[Root]` as a base,
    // which the stub cannot combine with the view's `QuerySet[View]`, so the stub types its methods as `Any`.
    let inherits = |model: &str| query_sets.get(model).is_some_and(|q| q.2);
    // A class that an abstract model declares takes the model as its type parameter (`class UserQueries[M: AbstractUserFields]`).
    let generic = |model: &str| super::declares_generic(ir, &query_sets, model);
    let ir_json = match ir_json { Some(json) => json, None => super::embedded_schema_json(ir)? };
    if ir_json.contains("\"\"\"") {
        return Err("schema text contains \"\"\" which can't be embedded in the generated module".into());
    }
    let names: Vec<&str> = models.iter().map(|m| m.ir.name.as_str()).collect();
    // A SQL view is read-only: it has no write shapes and its write methods are typed `Never`.
    let writable: Vec<&str> = models.iter().filter(|m| m.ir.sql_view.is_none()).map(|m| m.ir.name.as_str()).collect();
    let enums: Vec<&str> = own_enums.iter().map(|e| e.name.as_str()).collect();
    let mut exported: Vec<String> = enums.iter().map(|n| n.to_string()).collect();
    let type_names: Vec<&str> = own_types.iter().map(|t| t.name.as_str()).collect();
    exported.extend(type_names.iter().flat_map(|n| [n.to_string(), format!("{n}Input"), format!("{n}Patch")]));
    exported.extend(names.iter().map(|n| n.to_string()));
    // The keys `scope()` accepts, for editors: a prepared schema names each key an expression reads.
    let scope_keys: Vec<String> = schema.scope_keys().into_iter().map(|k| format!("{k:?}")).collect();
    let scope_key_alias = if scope_keys.is_empty() { String::new() } else { format!("ScopeKey = Literal[{}]\n\n", scope_keys.join(", ")) };
    if !scope_keys.is_empty() {
        exported.push("ScopeKey".into());
    }
    exported.extend(writable.iter().flat_map(|n| [format!("{n}Insert"), format!("{n}Update"), format!("{n}UpdateRow")]));
    exported.extend(names.iter().map(|n| format!("{n}QuerySet")));
    exported.extend(own_type_models.iter().map(|t| format!("{}Fields", t.name)));
    let attach_names: Vec<_> = models.iter().filter(|m| m.ir.sql_view.is_none() && schema.attach_fields(m).is_some()).map(|m| &m.ir.name).collect();
    exported.extend(attach_names.iter().map(|n| format!("{n}Attach")));
    let all = exported.iter().map(|n| format!("    \"{n}\",\n")).collect::<String>();

    // -- models.py -------------------------------------------------------------------
    let mut py = String::new();
    writeln!(py, "# Generated from {source} by `python -m monorm generate`. Do not edit.").unwrap();
    py.push_str(
        "#\n\
         # Runtime half of the generated module: the model classes are built from the compiled\n\
         # schema below. models.pyi carries the static types (columns, relation paths, typed\n\
         # inserts / updates and query sets) for editors and type checkers.\n\n",
    );
    let type_models = &ir.behavior.type_models;
    if !scope_keys.is_empty() {
        py.push_str("from typing import Literal\n");
    }
    writeln!(py, "from monorm import {}QuerySet, define{}\n", if own_type_models.is_empty() { "" } else { "Model, " }, if query_sets.is_empty() { "" } else { ", use_query_set" }).unwrap();
    if !adapters.uses.is_empty() { py.push_str("from monorm.adapters import adapter_group_add, adapter_group_call\n"); }
    for (model, (module, class)) in &model_methods {
        writeln!(py, "from {module} import {class} as _{model}Methods").unwrap();
    }
    if !model_methods.is_empty() {
        py.push('\n');
    }
    // the extensions some model uses, with the models that use each, in chain order
    let model_exts: Vec<(&str, Vec<(usize, &super::ExtensionCode)>)> = names.iter().map(|n| (*n, options.model_extensions(ir, n))).filter(|(_, e)| !e.is_empty()).collect();
    let used_exts: BTreeSet<usize> = model_exts.iter().flat_map(|(_, e)| e.iter().map(|(i, _)| *i)).chain(options.extensions.iter().enumerate().filter(|(_, e)| e.runtime_module.is_some() && !e.members.query_set.is_empty()).map(|(i, _)| i)).collect();
    let ext_base = options.ext_import.as_deref().unwrap_or("monorm_ext");
    let mut ext_kwargs = String::new();
    if !used_exts.is_empty() {
        for i in &used_exts {
            if let Some(module) = &options.extensions[*i].runtime_module {
                writeln!(py, "import {module} as _ext{i}").unwrap();
            } else {
                writeln!(py, "from {ext_base} import {} as _ext{i}", options.extensions[*i].python_package()).unwrap();
            }
        }
        py.push('\n');
        let modules: Vec<String> = used_exts.iter().map(|i| format!("{:?}: _ext{i}", options.extensions[*i].members.extension)).collect();
        let members: Vec<String> = model_exts.iter().map(|(m, e)| format!("{:?}: ({},)", key(m), e.iter().map(|(_, x)| format!("{:?}", x.members.extension)).collect::<Vec<_>>().join(", "))).collect();
        write!(ext_kwargs, ", extensions={{{}}}, members={{{}}}", modules.join(", "), members.join(", ")).unwrap();
    }
    if !model_methods.is_empty() {
        let classes: Vec<String> = model_methods.keys().map(|m| format!("{:?}: _{m}Methods", key(m))).collect();
        write!(ext_kwargs, ", model_methods={{{}}}", classes.join(", ")).unwrap();
    }
    writeln!(py, "_SCHEMA = r\"\"\"\n{ir_json}\n\"\"\"\n").unwrap();
    if let Some(a) = app {
        writeln!(py, "_APP = {}\n", a.project).unwrap();
        ext_kwargs.insert_str(0, ", app=_APP");
    }
    #[cfg(feature = "reference-loading")]
    writeln!(py, "_models = define(_SCHEMA, module=__name__, required_capabilities=(\"reference-loading\",){ext_kwargs})").unwrap();
    #[cfg(not(feature = "reference-loading"))]
    writeln!(py, "_models = define(_SCHEMA, module=__name__{ext_kwargs})").unwrap();
    for (k, module) in adapters.modules.iter().enumerate() { writeln!(py, "import {module} as _pm{k}").unwrap(); }
    for (i, u) in adapters.uses.iter().enumerate() {
        writeln!(py, "from {} import {} as _fa{i}", u.module("python"), u.runtime.install).unwrap();
        writeln!(py, "_FK{i} = {:?}", u.id).unwrap();
        for m in &models {
            let fields: Vec<String> = m.field_adapters.iter().filter(|a| a.owner.is_none() && a.adapter == u.id).map(|a| {
                let name = &m.fields()[a.position].name;
                format!("{name:?}: ({}, {})", adapters.with_class(py_literal(&a.options), &m.ir.name, name, true), if a.nullable { "True" } else { "False" })
            }).collect();
            if fields.is_empty() { continue; }
            writeln!(py, "adapter_group_add(_FK{i}, _fa{i}(_models[{:?}], {{{}}}))", key(&m.ir.name), fields.join(", ")).unwrap();
        }
        for function in &u.runtime.module_functions {
            writeln!(py, "\ndef {}(*args, **kwargs):\n    adapter_group_call(_FK{i}, {:?}, args, kwargs)", function.name, function.method).unwrap();
        }
        py.push('\n');
    }
    for n in enums.iter().chain(&type_names).chain(&names) {
        writeln!(py, "{n} = _models[{:?}]", key(n)).unwrap();
    }
    if !type_names.is_empty() {
        let dicts: Vec<String> = type_names.iter().flat_map(|n| [format!("{n}Input"), format!("{n}Patch")]).collect();
        writeln!(py, "{} = dict", dicts.join(" = ")).unwrap();
    }
    if !query_sets.is_empty() {
        py.push_str("\n# The user's query-set classes, imported on first use of `Model.objects`.\n");
        for (model, (module, class, _)) in &query_sets {
            writeln!(py, "use_query_set({model}, \"{module}:{class}\")").unwrap();
        }
    }
    py.push_str("\n# Typed per model in models.pyi; plain aliases at runtime so the names can be imported.\n");
    let qs: Vec<String> = names.iter().map(|n| format!("{n}QuerySet")).collect();
    if !qs.is_empty() { writeln!(py, "{} = QuerySet", qs.join(" = ")).unwrap(); }
    // An abstract model has no runtime model; the name only has to import.
    let type_stubs: Vec<String> = own_type_models.iter().map(|t| format!("{}Fields", t.name)).collect();
    if !type_stubs.is_empty() { writeln!(py, "{} = Model", type_stubs.join(" = ")).unwrap(); }
    let mut dicts: Vec<String> =
        writable.iter().flat_map(|n| [format!("{n}Insert"), format!("{n}Update"), format!("{n}UpdateRow")]).collect();
    dicts.extend(attach_names.iter().map(|n| format!("{n}Attach")));
    if !dicts.is_empty() { writeln!(py, "{} = dict\n", dicts.join(" = ")).unwrap(); }
    py.push_str(&scope_key_alias);
    writeln!(py, "__all__ = [\n{all}]").unwrap();

    // -- models.pyi ------------------------------------------------------------------
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for m in &models {
        for f in m.fields() {
            let t = base_type(f);
            for (word, import) in
                [("datetime", "datetime"), ("date", "date"), ("time", "time"), ("timedelta", "timedelta"), ("UUID", "UUID"), ("Any", "Any"), ("Decimal", "Decimal")]
            {
                if t.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == word) {
                    used.insert(import);
                }
            }
        }
    }
    for f in own_type_models.iter().flat_map(|t| &t.fields) {
        let t = base_type(f);
        for (word, import) in [("datetime", "datetime"), ("date", "date"), ("time", "time"), ("timedelta", "timedelta"), ("UUID", "UUID"), ("Any", "Any"), ("Decimal", "Decimal")] {
            if t.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == word) {
                used.insert(import);
            }
        }
    }
    for t in &own_types {
        for sf in &t.fields {
            let word = sub_element(sf);
            for (w, import) in [("datetime", "datetime"), ("date", "date"), ("time", "time"), ("timedelta", "timedelta"), ("UUID", "UUID"), ("Any", "Any"), ("Decimal", "Decimal")] {
                if word.split(|c: char| !c.is_alphanumeric() && c != '_').any(|x| x == w) {
                    used.insert(import);
                }
            }
        }
    }
    let mut body = String::new();
    for e in &own_enums {
        writeln!(body, "{}\n", section(&e.name)).unwrap();
        let base = if e.storage == EnumStorage::Int { "IntEnum" } else { "StrEnum" };
        used.insert(if e.storage == EnumStorage::Int { "IntEnum" } else { "StrEnum" });
        writeln!(body, "class {}({base}):", e.name).unwrap();
        if let Some(doc) = py_doc(e.label.as_deref(), e.comment.as_deref(), "    ") {
            writeln!(body, "{doc}").unwrap();
        }
        for v in &e.values {
            writeln!(body, "    {} = {}", v.name, v.value).unwrap();
            if let Some(doc) = py_doc(v.label.as_deref(), v.comment.as_deref(), "    ") {
                writeln!(body, "{doc}").unwrap();
            }
        }
        body.push('\n');
    }
    for t in &own_types {
        write_type(&mut body, ir, t);
    }
    for t in own_type_models.iter().copied() {
        writeln!(body, "{}\n", section(&format!("{}Fields", t.name))).unwrap();
        writeln!(body, "class {}Fields({}):", t.name, type_model_bases(type_models, &t.name)).unwrap();
        let inherited = type_model_lines(type_models, &t.name, false);
        let own = type_model_lines(type_models, &t.name, true);
        for (name, line) in &own {
            let clash = inherited.iter().any(|(n, l)| n == name && l != line);
            writeln!(body, "    {line}{}", if clash { "  # type: ignore[assignment]" } else { "" }).unwrap();
        }
        if own.is_empty() { body.push_str("    ...\n"); }
        body.push('\n');
    }
    for m in &models {
        let name = &m.ir.name;
        let view = m.ir.sql_view.is_some();
        let groups = groups(m);
        writeln!(body, "{}\n", section(name)).unwrap();
        let exts = options.model_extensions(ir, name);
        let instances: String = exts.iter().rev().map(|(i, _)| format!("_ext{i}Instance, ")).collect();
        let methods = if model_methods.contains_key(name.as_str()) { format!("_{name}Methods, ") } else { String::new() };
        let bases = type_model_bases(type_models, name);
        writeln!(body, "class {name}({instances}{methods}{}):", if bases == "Model" { bases } else { format!("{bases}, Model") }).unwrap();
        if let Some(doc) = py_doc(m.ir.label.as_deref(), m.ir.comment.as_deref(), "    ") {
            writeln!(body, "{doc}").unwrap();
        }
        for a in m.field_adapters.iter().filter(|a| a.owner.is_none()) {
            let Some((_, u)) = adapters.of(&a.adapter) else { continue };
            for member in &u.runtime.members {
                writeln!(body, "    {}", monorm::extension::expand_adapter_template(member, "python", &m.fields()[a.position].name)).unwrap();
            }
        }
        let inherited = type_model_lines(type_models, name, false);
        for f in m.fields().iter().filter(|f| f.nested.is_none()) {
            let line = format!("{}: f.{}[{}]", f.name, field_class(f), field_type(m, f));
            let clash = inherited.iter().any(|(n, l)| *n == f.name && *l != line);
            writeln!(body, "    {line}{}", if clash { "  # type: ignore[assignment]" } else { "" }).unwrap();
            if let Some(doc) = py_doc(f.label.as_deref(), f.comment.as_deref(), "    ") {
                writeln!(body, "{doc}").unwrap();
            }
        }
        for g in &groups {
            writeln!(body, "    {}: f.Nested[{}, _{}Ref]", g.name, or_none(g.ty.to_owned(), g.nullable), g.ty).unwrap();
            if let Some(doc) = py_doc(g.label, None, "    ") { writeln!(body, "{doc}").unwrap(); }
        }
        if !m.ir.relations.is_empty() {
            body.push('\n');
        }
        for r in &m.ir.relations {
            if !r.members.is_empty() {
                let targets = r.members.iter().map(|member| member.target.as_str()).collect::<Vec<_>>().join(" | ");
                writeln!(body, "    {}: f.UnionRelation[{targets}, _{name}_{}_Path]", r.name, r.name).unwrap();
                if let Some(doc) = py_doc(r.title.as_deref(), None, "    ") { writeln!(body, "{doc}").unwrap(); }
                continue;
            }
            match r.kind {
                RelKind::Many if !r.path.is_empty() => {
                    writeln!(body, "    {}: f.Linked[list[{}], _{}Path]", r.name, r.target, r.target).unwrap()
                }
                RelKind::One if !r.path.is_empty() => {
                    writeln!(body, "    {}: f.Linked[{} | None, _{}Path]", r.name, r.target, r.target).unwrap()
                }
                RelKind::Many if r.through.is_some() => {
                    writeln!(body, "    {}: f.ManyToMany[{}, _{}Path]", r.name, r.target, r.target).unwrap()
                }
                RelKind::Many => writeln!(body, "    {}: f.HasMany[{}, _{}Path]", r.name, r.target, r.target).unwrap(),
                RelKind::One if !r.foreign_key => {
                    writeln!(body, "    {}: f.HasOne[{} | None, _{}Path]", r.name, r.target, r.target).unwrap()
                }
                RelKind::One => {
                    let nullable = r.from.iter().map(|f| m.field(f).map(|f| f.nullable)).collect::<Result<Vec<_>, _>>()?.contains(&true);
                    let nullable = nullable || super::reference_target_filtered(schema, &r.target);
                    let t = if nullable { format!("{} | None", r.target) } else { r.target.clone() };
                    writeln!(body, "    {}: f.BelongsTo[{t}, _{}Path]", r.name, r.target).unwrap();
                }
            }
            if let Some(doc) = py_doc(r.title.as_deref(), None, "    ") { writeln!(body, "{doc}").unwrap(); }
        }
        let objects = if !exts.is_empty() || query_sets.contains_key(name.as_str()) { format!("_{name}Objects") } else { format!("{name}QuerySet") };
        writeln!(body, "\n    objects: ClassVar[{objects}]").unwrap();
        let indexes = if super::indexes_free(m, str::to_owned) { crate::migrate::model::unique_index_names(m) } else { vec![] };
        if !indexes.is_empty() {
            writeln!(body, "    indexes: ClassVar[_{name}Indexes]").unwrap();
        }
        body.push('\n');
        if let keys @ [_, _, ..] = m.key_fields().as_slice() {
            let parts: Vec<String> = keys.iter().map(|f| value_type(f)).collect();
            writeln!(body, "    @property\n    def pk(self) -> tuple[{}]: ...\n", parts.join(", ")).unwrap();
        }
        if exts.iter().any(|(i, _)| !options.extensions[*i].members.bound_query_set.is_empty()) {
            writeln!(body, "    def qs(self) -> _{name}BoundObjects: ...  # type: ignore[override]\n").unwrap();
        }
        if view {
            writeln!(body, "    async def update(self, _view: Never, /, *args: Never, **values: Never) -> Never: ...  # type: ignore[override]").unwrap();
            writeln!(body, "    async def delete(self, _view: Never, /, *args: Never, **values: Never) -> Never: ...  # type: ignore[override]\n").unwrap();
        } else {
            writeln!(
                body,
                "    async def update(self, **values: Unpack[{name}Update]) -> None: ...  # type: ignore[override]\n"
            )
            .unwrap();
        }

        writeln!(body, "class _{name}Path(RelationPath[{name}]):").unwrap();
        for f in m.fields().iter().filter(|f| f.nested.is_none()) {
            writeln!(body, "    {}: ColumnRef[{}]", f.name, field_type(m, f)).unwrap();
        }
        for g in &groups {
            writeln!(body, "    {}: _{}Ref", g.name, g.ty).unwrap();
        }
        for r in &m.ir.relations {
            if r.members.is_empty() {
                writeln!(body, "    {}: _{}Path", r.name, r.target).unwrap();
            } else {
                writeln!(body, "    {}: _{name}_{}_Path", r.name, r.name).unwrap();
            }
        }
        writeln!(body, "    @property\n    def objects(self) -> {objects}: ...").unwrap();
        body.push('\n');
        for r in m.ir.relations.iter().filter(|r| !r.members.is_empty()) {
            let targets = r.members.iter().map(|member| member.target.as_str()).collect::<Vec<_>>().join(" | ");
            writeln!(body, "class _{name}_{}_Path(RelationPath[{targets}]):", r.name).unwrap();
            for member in &r.members {
                if r.members.len() > 1 { writeln!(body, "    @overload").unwrap(); }
                writeln!(body, "    def of(self, target: type[{}]) -> _{}Path: ...", member.target, member.target).unwrap();
            }
            body.push('\n');
        }
        if !indexes.is_empty() {
            writeln!(body, "class _{name}Indexes:").unwrap();
            for index in indexes.iter().filter(|n| super::is_python_ident(n)) {
                writeln!(body, "    {index}: IndexRef").unwrap();
            }
            writeln!(body, "    def __getitem__(self, name: str) -> IndexRef: ...").unwrap();
            body.push('\n');
        }

        // insert / update shapes; a to-one relation can be given instead of its key
        if !view {
        let belongs = |field: &str| {
            m.ir.relations.iter().find(|r| r.kind == RelKind::One && r.foreign_key && r.from.iter().any(|f| f == field))
        };
        // a relation of several key fields is listed once, after its last one
        let last = |r: &RelationIr, field: &str| r.from.last().is_some_and(|f| f == field);
        writeln!(body, "class {name}Insert(TypedDict):").unwrap();
        for f in m.fields().iter().filter(|f| f.is_writable_column()) {
            let t = input_type(m, f);
            match belongs(&f.name) {
                Some(r) => {
                    let target = if f.nullable { format!("{} | None", r.target) } else { r.target.clone() };
                    if !f.nullable && !has_server_value_in(schema, m, f) && f.client_default.is_none() {
                        writeln!(body, "    # One of {} / {} is required (checked at runtime).", f.name, r.name).unwrap();
                    }
                    writeln!(body, "    {}: NotRequired[{t}]", f.name).unwrap();
                    if last(r, &f.name) { writeln!(body, "    {}: NotRequired[{target}]", r.name).unwrap(); }
                }
                None if f.nullable || has_server_value_in(schema, m, f) || f.client_default.is_some() => writeln!(body, "    {}: NotRequired[{t}]", f.name).unwrap(),
                None => writeln!(body, "    {}: {t}", f.name).unwrap(),
            }
        }
        for g in &groups {
            let t = or_none(format!("{} | {}Input", g.ty, g.ty), g.nullable);
            if g.nullable || !type_requires(ir, g.ty) { writeln!(body, "    {}: NotRequired[{t}]", g.name).unwrap(); } else { writeln!(body, "    {}: {t}", g.name).unwrap(); }
        }
        if attach_names.contains(&&m.ir.name) {
            writeln!(body, "\nclass {name}Attach(TypedDict):").unwrap();
            let local: Vec<_> = schema.attach_fields(m).unwrap_or_default().into_iter().map(|p| &m.fields()[p]).collect();
            if local.is_empty() { writeln!(body, "    pass").unwrap(); }
            for field in local {
                let ty = input_type(m, field);
                let ty = if field.nullable || has_server_value_in(schema, m, field) { format!("NotRequired[{ty}]") } else { ty };
                writeln!(body, "    {}: {ty}", field.name).unwrap();
            }
        }
        writeln!(body, "\nclass {name}Update(TypedDict, total=False):").unwrap();
        for (position, f) in m.fields().iter().enumerate().filter(|(_, f)| f.is_writable_column()) {
            let t = input_type(m, f);
            let expression = !m.hooks.as_ref().is_some_and(|h| h.required.contains(&position));
            let expression = expression && m.adapter_for(&f.name).is_none();
            if expression { writeln!(body, "    {}: {t} | Expression[{t}]", f.name).unwrap(); }
            else { writeln!(body, "    {}: {t}", f.name).unwrap(); }
            if let Some(r) = belongs(&f.name).filter(|r| last(r, &f.name)) {
                let target = if f.nullable { format!("{} | None", r.target) } else { r.target.clone() };
                writeln!(body, "    {}: {target}", r.name).unwrap();
            }
        }
        for g in &groups {
            writeln!(body, "    {}: {}", g.name, or_none(format!("{} | {}Patch", g.ty, g.ty), g.nullable)).unwrap();
        }
        // update_many rows: the primary key plus plain values (no expressions)
        writeln!(body, "\nclass {name}UpdateRow(TypedDict, total=False):").unwrap();
        for f in m.fields().iter().filter(|f| f.is_writable_column()) {
            let t = field_type(m, f);
            if f.primary_key {
                writeln!(body, "    {}: Required[{t}]", f.name).unwrap();
            } else {
                writeln!(body, "    {}: {t}", f.name).unwrap();
            }
            if let Some(r) = belongs(&f.name).filter(|r| last(r, &f.name)) {
                let target = if f.nullable { format!("{} | None", r.target) } else { r.target.clone() };
                writeln!(body, "    {}: {target}", r.name).unwrap();
            }
        }
        for g in &groups {
            writeln!(body, "    {}: {}", g.name, or_none(format!("{} | {}Input", g.ty, g.ty), g.nullable)).unwrap();
        }
        // get_or_insert lookup and defaults: plain values, none required
        writeln!(body, "\nclass {name}Lookup(TypedDict, total=False):").unwrap();
        for f in m.fields().iter().filter(|f| f.nested.is_none()) {
            writeln!(body, "    {}: {}", f.name, field_type(m, f)).unwrap();
            if let Some(r) = belongs(&f.name).filter(|r| last(r, &f.name)) {
                writeln!(body, "    {}: {}", r.name, r.target).unwrap();
            }
        }
        for g in &groups {
            writeln!(body, "    {}: {}", g.name, or_none(format!("{} | {}Input", g.ty, g.ty), g.nullable)).unwrap();
        }
        }
        writeln!(body, "\nclass {name}QuerySet(QuerySet[{name}]):").unwrap();
        let default_names = m.read_defaults.names();
        if !default_names.is_empty() {
            let literal = default_names.iter().map(|n| format!("{n:?}")).collect::<Vec<_>>().join(", ");
            writeln!(body, "    def without_defaults(self, *names: Literal[{literal}]) -> Self: ...  # type: ignore[override]").unwrap();
        }
        if view {
            for method in ["insert", "insert_many", "get_or_insert", "update", "update_many", "attach", "attach_many", "delete"] {
                let asyn = if matches!(method, "insert" | "insert_many" | "update" | "update_many") { "" } else { "async " };
                writeln!(body, "    {asyn}def {method}(self, _view: Never, /, *args: Never, **kwargs: Never) -> Never: ...  # type: ignore[override]").unwrap();
            }
            body.push('\n');
        } else {
        if attach_names.contains(&&m.ir.name) {
            let key_type = value_type(m.pk_field());
            writeln!(body, "    async def attach(self, parent_id: {key_type}, values: {name}Attach) -> {name}: ...  # type: ignore[override]").unwrap();
            writeln!(body, "    async def attach_many(self, items: Iterable[tuple[{key_type}, {name}Attach]]) -> list[{name}]: ...  # type: ignore[override]").unwrap();
        }
        writeln!(
            body,
            "    def insert(self, **values: Unpack[{name}Insert]) -> InsertOne[{name}]: ...  # type: ignore[override]"
        )
        .unwrap();
        writeln!(
            body,
            "    @overload  # type: ignore[override]\n    def insert_many(self, rows: Iterable[{name}Insert], *, batch_size: int | None = None, \
             copy: Literal[False] = False) -> InsertMany[{name}]: ...\n    @overload\n    def insert_many(self, rows: Iterable[{name}Insert], \
             *, copy: Literal[True]) -> CopyInsert[{name}]: ..."
        )
        .unwrap();
        writeln!(
            body,
            "    async def get_or_insert(self, defaults: {name}Lookup | None = None, **lookup: Unpack[{name}Lookup]) \
             -> tuple[{name}, bool]: ...  # type: ignore[override]"
        )
        .unwrap();
        writeln!(
            body,
            "    def update(self, **values: Unpack[{name}Update]) -> Update[{name}]: ...  # type: ignore[override]"
        )
        .unwrap();
        writeln!(
            body,
            "    def update_many(self, rows: Iterable[{name}UpdateRow], *, batch_size: int | None = None) \
             -> UpdateMany[{name}]: ...  # type: ignore[override]\n"
        )
        .unwrap();
        }
        if !exts.is_empty() || inherits(name) || generic(name) {
            // the user's class first, then the extensions, last in the chain first, as at runtime
            let params = if generic(name) { format!("[{name}]") } else { String::new() };
            let user = if query_sets.contains_key(name.as_str()) && !inherits(name) { format!("_{name}UserObjects{params}, ") } else { String::new() };
            let any = if inherits(name) { "    def __getattr__(self, name: str) -> Any: ...\n" } else { "" };
            let mixins: String = exts.iter().rev().map(|(i, _)| format!("_ext{i}QuerySet[{name}], ")).collect();
            let bound: String = exts
                .iter()
                .rev()
                .filter(|(i, _)| !options.extensions[*i].members.bound_query_set.is_empty())
                .map(|(i, _)| format!("_ext{i}BoundQuerySet[{name}], "))
                .collect();
            if bound.is_empty() && any.is_empty() {
                writeln!(body, "class _{name}Objects({user}{mixins}{name}QuerySet): ...\n").unwrap();
            } else if bound.is_empty() {
                writeln!(body, "class _{name}Objects({user}{mixins}{name}QuerySet):\n{any}").unwrap();
            } else {
                writeln!(body, "class _{name}Objects({user}{mixins}{name}QuerySet):").unwrap();
                body.push_str(any);
                writeln!(body, "    def of(self, objs: Iterable[{name}] | {name}) -> _{name}BoundObjects: ...\n").unwrap();
                writeln!(body, "class _{name}BoundObjects({bound}BoundQuerySet[{name}]): ...\n").unwrap();
            }
        }
    }

    let mut pyi = String::new();
    writeln!(pyi, "# Generated from {source} by `python -m monorm generate`. Do not edit.").unwrap();
    pyi.push_str(
        "#\n\
         # Static half of the generated module. Each model gets:\n\
         #   * the model class: column descriptors (`User.email` is a ColumnRef[str] on the class,\n\
         #     a read-only str on an instance), relation descriptors and typed `update()`;\n\
         #   * a path class (`_UserPath`): what a relation to the model evaluates to on the class\n\
         #     side, so `User.posts.created_at` autocompletes and type-checks as ColumnRef[datetime];\n\
         #   * `UserInsert` / `UserUpdate` / `UserUpdateRow` / `UserLookup` TypedDicts: the row\n\
         #     shapes accepted by insert / update / update_many / get_or_insert;\n\
         #   * a query set class (`UserQuerySet`): typed `insert()`, `insert_many()`,\n\
         #     `get_or_insert()`, `update()`, `update_many()`.\n\n\
         from collections.abc import Iterable",
    );
    pyi.push_str(if body.contains("Sequence[") { ", Sequence\n" } else { "\n" });
    let dt: Vec<&str> = ["date", "datetime", "time", "timedelta"].into_iter().filter(|d| used.contains(d)).collect();
    if !dt.is_empty() {
        writeln!(pyi, "from datetime import {}", dt.join(", ")).unwrap();
    }
    if used.contains("Decimal") {
        pyi.push_str("from decimal import Decimal\n");
    }
    let en: Vec<&str> = ["IntEnum", "StrEnum"].into_iter().filter(|d| used.contains(d)).collect();
    if !en.is_empty() {
        writeln!(pyi, "from enum import {}", en.join(", ")).unwrap();
    }
    // `Literal` and `overload` type `insert_many(..., copy=True)`.
    let typing = format!(
        "{}ClassVar, Literal, NotRequired, Required, TypedDict, overload",
        if used.contains("Any") || query_sets.keys().any(|m| inherits(m)) { "Any, " } else { "" },
    );
    writeln!(pyi, "from typing import {typing}").unwrap();
    if used.contains("UUID") {
        pyi.push_str("from uuid import UUID\n");
    }

    pyi.push_str(
        "\nfrom typing_extensions import Self, Unpack\n\n\
         from monorm import ColumnRef, CopyInsert, Expression, InsertMany, InsertOne, Model, ",
    );
    if body.contains("-> IndexRef: ...") {
        pyi.push_str("IndexRef, ");
    }
    for name in ["NestedRef", "NestedValue"] {
        if body.contains(&format!("({name})")) {
            write!(pyi, "{name}, ").unwrap();
        }
    }
    pyi.push_str("QuerySet, RelationPath, Update, UpdateMany\nfrom monorm import fields as f\n\n");
    if let Some(a) = app {
        let tokens: BTreeSet<&str> = body.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).collect();
        for (module, classes) in &a.foreign {
            let used: Vec<String> = classes.iter().filter(|(_, alias)| tokens.contains(alias.as_str())).map(|(name, alias)| if name == alias { name.clone() } else { format!("{name} as {alias}") }).collect();
            if !used.is_empty() { writeln!(pyi, "from {module} import {}", used.join(", ")).unwrap(); }
        }
        if !a.foreign.is_empty() { pyi.push('\n'); }
    }
    if body.contains(": Never") { pyi = pyi.replacen("from typing_extensions import Self, Unpack", "from typing_extensions import Never, Self, Unpack", 1); }
    for (model, (module, class)) in &model_methods {
        writeln!(pyi, "from {module} import {class} as _{model}Methods").unwrap();
    }
    for (model, (module, class, _)) in query_sets.iter().filter(|(m, _)| !inherits(m)) {
        let alias = if (used_exts.is_empty() || options.model_extensions(ir, model).is_empty()) && !generic(model) { "Objects" } else { "UserObjects" };
        writeln!(pyi, "from {module} import {class} as _{model}{alias}").unwrap();
    }
    if used_exts.iter().any(|i| !options.extensions[*i].members.bound_query_set.is_empty()) {
        pyi.push_str("from monorm import BoundQuerySet\n");
    }
    for i in &used_exts {
        let e = &options.extensions[*i];
        if e.members.query_set.is_empty() { continue; }
        let bound = if e.members.bound_query_set.is_empty() { String::new() } else { format!(", {} as _ext{i}BoundQuerySet", e.members.bound_query_set) };
        let module = e.runtime_module.clone().unwrap_or_else(|| format!("{ext_base}.{}", e.python_package()));
        writeln!(pyi, "from {module} import {} as _ext{i}QuerySet, {} as _ext{i}Instance{bound}", e.members.query_set, e.members.instance).unwrap();
    }
    if !query_sets.is_empty() || !used_exts.is_empty() || !model_methods.is_empty() {
        pyi.push('\n');
    }
    for (k, module) in adapters.modules.iter().enumerate() { writeln!(pyi, "import {module} as _pm{k}").unwrap(); }
    for u in &adapters.uses {
        for line in &u.runtime.imports { writeln!(pyi, "{line}").unwrap(); }
    }
    for u in &adapters.uses {
        for function in &u.runtime.module_functions { writeln!(pyi, "\ndef {}{}: ...", function.name, function.stub).unwrap(); }
    }
    if !adapters.uses.is_empty() { pyi.push('\n'); }
    pyi.push_str(&scope_key_alias);
    pyi.push_str(&body);
    writeln!(pyi, "__all__ = [\n{all}]").unwrap();
    Ok(Generated { module: py, stub: pyi })
}

