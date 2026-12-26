//! Code generation from the schema, one module per language.
pub mod lookup;
#[cfg(feature = "generate-rust")]
pub mod rust;
#[cfg(feature = "generate-python")]
pub mod python;
#[cfg(feature = "generate-python")]
pub mod python_app;
#[cfg(feature = "generate-typescript")]
pub mod typescript;

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
use crate::ir::{FieldIr, NestedStorage, SchemaIr, TypeFieldIr, TypeIr};
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
use crate::schema::{Model, Schema};

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// A nested field of a model: the `columns` group of its leaf fields, or the one `json` field.
pub(super) struct Group<'a> {
    pub(super) name: &'a str,
    pub(super) ty: &'a str,
    pub(super) nullable: bool,
    pub(super) label: Option<&'a str>,
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// The nested fields of `m`, in field order. Their leaf fields stay out of every public shape.
pub(super) fn groups<'a>(m: &'a Model) -> Vec<Group<'a>> {
    let mut out: Vec<Group<'a>> = vec![];
    for f in m.fields() {
        let Some(n) = &f.nested else { continue };
        if out.iter().any(|g| g.name == n.field) {
            continue;
        }
        let nullable = if n.storage == NestedStorage::Json { f.nullable } else { !n.root_required };
        out.push(Group { name: &n.field, ty: &n.ty, nullable, label: n.label.as_deref() });
    }
    out
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// Whether the query-set class of `model` comes from a type model: the class takes the model (or its spec) as a type parameter.
pub(super) fn declares_generic(ir: &SchemaIr, query_sets: &std::collections::BTreeMap<&str, (&str, &str, bool)>, model: &str) -> bool {
    query_sets.get(model).is_some_and(|q| !q.2)
        && ir.models.iter().any(|m| m.name == model && m.classes_from.as_ref().is_some_and(|c| ir.behavior.type_models.iter().any(|t| &t.name == c)))
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// Whether `Model.indexes` can hold the unique indexes of `m`: no field or relation is named `indexes` once `name` maps the names.
pub(super) fn indexes_free(m: &Model, name: impl Fn(&str) -> String) -> bool {
    !m.fields().iter().any(|f| name(&f.name) == "indexes") && !m.ir.relations.iter().any(|r| name(&r.name) == "indexes")
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(super) fn type_of<'a>(ir: &'a SchemaIr, name: &str) -> Option<&'a TypeIr> {
    ir.types.iter().find(|t| t.identity() == name)
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(super) fn sub_has_default(sf: &TypeFieldIr) -> bool {
    sf.leaf.as_ref().is_some_and(|l| has_server_value(l) || l.client_default.is_some())
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// Whether a value of `name` needs at least one subfield from the caller.
pub(super) fn type_requires(ir: &SchemaIr, name: &str) -> bool {
    type_of(ir, name).is_some_and(|t| {
        t.fields.iter().any(|sf| {
            !sf.nullable && !sf.list && !sub_has_default(sf) && sf.type_name.as_deref().is_none_or(|n| type_requires(ir, n))
        })
    })
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(super) fn has_server_value(f: &FieldIr) -> bool {
    f.auto_increment || f.default.is_some() || f.default_now || f.default_sql.is_some()
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// `has_server_value`, or the key of a child model whose root table fills it.
pub(super) fn has_server_value_in(schema: &Schema, m: &Model, f: &FieldIr) -> bool {
    has_server_value(f) || (std::ptr::eq(f, m.pk_field()) && schema.key_fills_itself(m))
}

/// Generator options that are not part of the schema.
#[derive(Debug, Default, Clone)]
pub struct Options {
    /// The user's query-set class per model: Python `module:Class`, TypeScript
    /// `specifier#Export`.
    pub query_sets: std::collections::BTreeMap<String, String>,
    /// The user's instance-methods class per model, in the same form as `query_sets`.
    pub model_methods: std::collections::BTreeMap<String, String>,
    /// Static language code and packaged runtime imports, dependencies first.
    pub extensions: Vec<ExtensionCode>,
    /// Where the generated models import the extension packages from: the dotted module of
    /// the extension directory in Python (`monorm_ext`), the relative specifier in TypeScript
    /// (`./monorm-ext`).
    pub ext_import: Option<String>,
    /// The project settings: an adapter that resolves a class (`AdapterRuntime.resolve`) reads its package map here.
    pub settings: crate::settings::Settings,
}

/// The language code of one extension: what the artifact records and the files it embeds.
#[derive(Debug, Default, Clone)]
pub struct ExtensionCode {
    /// Installed runtime module; no source files are copied for packaged extensions.
    pub runtime_module: Option<String>,
    pub members: monorm::extension::LanguageMembers,
    /// The attributes of the extension; a model that declares one gets the members.
    pub attributes: Vec<String>,
    /// Path relative to the extension's source directory, with the content.
    pub files: Vec<(String, String)>,
}

impl ExtensionCode {
    /// The Python package name of the extension inside the extension directory.
    pub fn python_package(&self) -> String {
        let name: String = self.members.extension.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
        if name.starts_with(|c: char| c.is_ascii_digit()) { format!("_{name}") } else { name }
    }

    /// The directory name of the extension inside the TypeScript extension directory.
    pub fn typescript_dir(&self) -> String {
        self.members.extension.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect()
    }

    /// Whether the model gets the members of this extension: it, or one of its fields,
    /// declares an attribute of the extension, or a record the extension prepared names it.
    /// A view model declares nothing, but the extension prepares the records of its root for it.
    /// An extension that adds no query-set or instance member and names no bound query-set export never applies.
    /// The manifest always names a query-set and an instance export, so only a bound export counts by its name:
    /// its members can all be private, and the model still needs the class.
    pub fn applies(&self, ir: &crate::ir::SchemaIr, model: &str) -> bool {
        let m = &self.members;
        let adds_nothing = m.query_set_members.is_empty() && m.instance_members.is_empty() && m.bound_query_set.is_empty();
        if adds_nothing && (self.runtime_module.is_none() || m.query_set.is_empty()) {
            return false;
        }
        let id = m.extension.as_str();
        let b = &ir.behavior;
        b.declarations.iter().any(|d| d.model == model && self.attributes.contains(&d.attribute))
            || b.record_sources(model).any(|source| source == id)
    }

    /// The files to write below the extension directory: path, content with the header.
    /// The header is the first three lines; the runtime hashes the content after them.
    pub fn generated_files(&self, language: &str) -> Vec<(String, String)> {
        let (dir, comment) = if language == "python" { (self.python_package(), "#") } else { (self.typescript_dir(), "//") };
        let header = format!(
            "{comment} Generated by `monorm generate` from extension {id}. Do not edit.\n{comment} monorm-ext {id} {version} {hash}\n\n",
            id = self.members.extension, version = self.members.version, hash = self.members.hash,
        );
        self.files.iter().map(|(name, content)| (format!("{dir}/{name}"), format!("{header}{content}"))).collect()
    }
}

impl Options {
    /// Add the packages selected by the schema, using the binding's discovered import names.
    pub fn with_packages(&mut self, ir: &crate::ir::SchemaIr, language: &str, modules: &std::collections::BTreeMap<String, String>) -> Result<(), String> {
        fn visit<'a>(id: &'a String, packages: &'a std::collections::BTreeMap<String, monorm::extension::PackageStamp>, order: &mut Vec<&'a String>, visiting: &mut Vec<&'a String>) -> Result<(), String> {
            if order.contains(&id) { return Ok(()); }
            if visiting.contains(&id) { return Err(format!("cyclic packaged extension dependencies at {id}")); }
            visiting.push(id);
            for dep in packages[id].dependencies.keys() {
                if let Some((key, _)) = packages.get_key_value(dep) { visit(key, packages, order, visiting)?; }
            }
            visiting.pop();
            order.push(id);
            Ok(())
        }
        let mut order = vec![];
        for id in ir.behavior.packages.keys() { visit(id, &ir.behavior.packages, &mut order, &mut vec![])?; }
        for id in order {
            let package = &ir.behavior.packages[id];
            if self.extensions.iter().any(|e| e.members.extension == *id) {
                return Err(format!("extension {id} is in both the generated packages and the native artifact"));
            }
            // A runtime that names its own module needs no `--extension-module`.
            let section = package.language_members.get(language);
            let self_contained = section.is_some_and(|s| s.query_set.is_empty() && !s.field_adapters.is_empty() && s.field_adapters.iter().all(|a| !a.module.is_empty()));
            let module = match modules.get(id) {
                Some(module) => Some(module.clone()),
                None if self_contained => None,
                None => return Err(format!("extension {id}: missing runtime module; pass --extension-module ID=MODULE")),
            };
            let mut members = monorm::extension::LanguageMembers { extension: id.clone(), version: package.version.clone(), language: language.into(), ..Default::default() };
            if let Some(section) = section {
                members.field_adapters = section.field_adapters.clone();
                members.query_set = section.query_set.clone();
                members.instance = section.instance.clone();
                members.bound_query_set = section.bound_query_set.clone();
                members.overrides = section.overrides.clone();
            }
            self.extensions.push(ExtensionCode { runtime_module: module, members, attributes: package.attributes.clone(), files: vec![] });
        }
        Ok(())
    }

    /// The extensions of `model`, dependencies first.
    pub fn model_extensions(&self, ir: &crate::ir::SchemaIr, model: &str) -> Vec<(usize, &ExtensionCode)> {
        self.extensions.iter().enumerate().filter(|(_, e)| e.applies(ir, model)).collect()
    }
}

impl Options {
    /// Rewrite every key of `query_sets` and `model_methods` to a model identity.
    /// A key is an identity, or a plain name that one model has; a plain name of several models is an error.
    /// A key that no model has stays, so the generator reports it.
    pub fn resolve_targets(&mut self, ir: &crate::ir::SchemaIr) -> Result<(), String> {
        for (flag, targets) in [(lookup::ClassKind::QuerySet.flag(), &mut self.query_sets), (lookup::ClassKind::ModelMethods.flag(), &mut self.model_methods)] {
            let mut resolved = std::collections::BTreeMap::new();
            for (key, target) in std::mem::take(targets) {
                let identity = if ir.models.iter().any(|m| m.is_identity(&key)) {
                    key
                } else {
                    let named: Vec<String> = ir.models.iter().filter(|m| m.name == key).map(|m| m.identity()).collect();
                    match named.as_slice() {
                        [] => key,
                        [one] => one.clone(),
                        _ => return Err(format!("{flag} {key}: {} models have this name; use one of {}", named.len(), named.join(", "))),
                    }
                };
                if resolved.insert(identity.clone(), target).is_some() {
                    return Err(format!("{flag} {identity}: given twice, by its identity and by its plain name"));
                }
            }
            *targets = resolved;
        }
        Ok(())
    }

    /// The options for a module in which each model identity in `names` has the display name that `names` gives.
    pub fn in_view(&self, ir: &crate::ir::SchemaIr, names: &std::collections::HashMap<String, String>) -> Result<Options, String> {
        let mut options = self.clone();
        options.resolve_targets(ir)?;
        for targets in [&mut options.query_sets, &mut options.model_methods] {
            *targets = std::mem::take(targets).into_iter().map(|(key, target)| (names.get(&key).cloned().unwrap_or(key), target)).collect();
        }
        Ok(options)
    }
}

impl Options {
    /// The query sets split at `sep` into (module, class, inherited), checked against the schema.
    /// A view model without a class of its own gets the class of its nearest ancestor that has one, and `inherited` is true.
    pub fn query_sets<'a>(&'a self, ir: &'a crate::ir::SchemaIr, schema: &crate::schema::Schema, sep: char) -> Result<std::collections::BTreeMap<&'a str, (&'a str, &'a str, bool)>, String> {
        let mut out: std::collections::BTreeMap<&str, (&str, &str, bool)> =
            split_targets(lookup::ClassKind::QuerySet.flag(), &self.query_sets, schema, sep)?.into_iter().map(|(m, (module, class))| (m, (module, class, false))).collect();
        for view in &ir.behavior.model_views {
            if out.contains_key(view.model.as_str()) { continue; }
            let ancestors = ir.behavior.ancestors(&view.model).unwrap_or_default();
            if let Some(&(module, class, _)) = ancestors.iter().find_map(|a| out.get(a)) {
                out.insert(view.model.as_str(), (module, class, true));
            }
        }
        Ok(out)
    }

    /// The instance-methods classes split at `sep` into (module, class), checked against the schema.
    /// A view model without a class of its own gets the class of its nearest ancestor that has one.
    pub fn model_methods<'a>(&'a self, ir: &'a crate::ir::SchemaIr, schema: &crate::schema::Schema, sep: char) -> Result<std::collections::BTreeMap<&'a str, (&'a str, &'a str)>, String> {
        let mut out = split_targets(lookup::ClassKind::ModelMethods.flag(), &self.model_methods, schema, sep)?;
        for view in &ir.behavior.model_views {
            if out.contains_key(view.model.as_str()) { continue; }
            let ancestors = ir.behavior.ancestors(&view.model).unwrap_or_default();
            if let Some(&target) = ancestors.iter().find_map(|a| out.get(a)) {
                out.insert(view.model.as_str(), target);
            }
        }
        Ok(out)
    }
}

fn split_targets<'a>(flag: &str, targets: &'a std::collections::BTreeMap<String, String>, schema: &crate::schema::Schema, sep: char) -> Result<std::collections::BTreeMap<&'a str, (&'a str, &'a str)>, String> {
    let mut out = std::collections::BTreeMap::new();
    for (model, target) in targets {
        if !schema.models.iter().any(|m| m.ir.is_identity(model)) {
            return Err(format!("{flag} {model}: the schema has no model {model}"));
        }
        let parts = if sep == '#' { target.rsplit_once(sep) } else { target.split_once(sep) }
            .filter(|(m, c)| !m.is_empty() && if sep == ':' { is_python_ident(c) } else { is_js_ident(c) });
        let Some((module, class)) = parts else {
            return Err(format!("{flag} {model}={target}: expected {}", if sep == ':' { "module:Class" } else { "specifier#Export" }));
        };
        if sep == ':' && !module.split('.').all(is_python_ident) {
            return Err(format!("{flag} {model}={target}: {module} is not an absolute module name"));
        }
        out.insert(model.as_str(), (module, class));
    }
    Ok(out)
}

fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_ascii_alphabetic()) && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn is_python_ident(s: &str) -> bool {
    is_ident(s) && !matches!(s,
        "False" | "None" | "True" | "and" | "as" | "assert" | "async" | "await" |
        "break" | "class" | "continue" | "def" | "del" | "elif" | "else" | "except" |
        "finally" | "for" | "from" | "global" | "if" | "import" | "in" | "is" |
        "lambda" | "nonlocal" | "not" | "or" | "pass" | "raise" | "return" | "try" |
        "while" | "with" | "yield")
}

fn is_js_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c == '$' || c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '$' || c == '_' || c.is_ascii_alphanumeric())
}

/// One generated module holds one class per model name; two apps that share a model name need one module each.
pub fn one_name_per_module(ir: &crate::ir::SchemaIr) -> Result<(), String> {
    let mut seen: std::collections::HashMap<&str, String> = Default::default();
    let named = ir.models.iter().map(|m| (m.name.as_str(), m.identity()))
        .chain(ir.enums.iter().map(|e| (e.name.as_str(), e.identity())))
        .chain(ir.types.iter().map(|t| (t.name.as_str(), t.identity())));
    for (name, identity) in named {
        if let Some(first) = seen.insert(name, identity.clone()) {
            return Err(format!(
                "{first} and {identity} have one name; generate writes one module, so rename one of them"));
        }
    }
    Ok(())
}

/// The schema with every model identity written as its plain name, and the prepared schema of it.
/// A generated module names classes by plain name (`one_name_per_module` has checked that they are unique); the embedded schema keeps the identities.
/// `None` when no model has an app.
#[cfg(any(feature = "generate-python", feature = "generate-typescript", feature = "generate-rust"))]
pub fn plain_view(ir: &crate::ir::SchemaIr) -> Result<Option<(crate::ir::SchemaIr, crate::schema::Schema)>, String> {
    if ir.models.iter().all(|m| m.app.is_empty()) {
        return Ok(None);
    }
    display_view(ir, plain_names(ir)).map(Some)
}

/// Identity to plain name, for every model, enum and type of an app.
#[cfg(any(feature = "generate-python", feature = "generate-typescript", feature = "generate-rust"))]
pub(crate) fn plain_names(ir: &crate::ir::SchemaIr) -> std::collections::HashMap<String, String> {
    let mut names: std::collections::HashMap<String, String> = ir.models.iter().filter(|m| !m.app.is_empty()).map(|m| (m.identity(), m.name.clone())).collect();
    names.extend(ir.enums.iter().filter(|e| !e.app.is_empty()).map(|e| (e.identity(), e.name.clone())));
    names.extend(ir.types.iter().filter(|t| !t.app.is_empty()).map(|t| (t.identity(), t.name.clone())));
    names
}

/// The schema with every model in `names` (identity to display name) written under its display name, and the prepared schema of it.
/// An abstract model is no model of the IR; its type model keeps the identity, so its plain name is the display name when `names` has none.
#[cfg(any(feature = "generate-python", feature = "generate-typescript", feature = "generate-rust"))]
pub(crate) fn display_view(ir: &crate::ir::SchemaIr, mut names: std::collections::HashMap<String, String>) -> Result<(crate::ir::SchemaIr, crate::schema::Schema), String> {
    for t in &ir.behavior.type_models {
        if let Some((_, plain)) = t.name.rsplit_once('.') {
            names.entry(t.name.clone()).or_insert_with(|| plain.to_owned());
        }
    }
    fn walk(v: &mut serde_json::Value, names: &std::collections::HashMap<String, String>) {
        match v {
            serde_json::Value::String(s) => if let Some(n) = names.get(s.as_str()) { *s = n.clone(); },
            serde_json::Value::Array(items) => items.iter_mut().for_each(|i| walk(i, names)),
            serde_json::Value::Object(map) => {
                let old = std::mem::take(map);
                for (k, mut item) in old {
                    walk(&mut item, names);
                    map.insert(names.get(&k).cloned().unwrap_or(k), item);
                }
            }
            _ => {}
        }
    }
    let mut renamed = ir.clone();
    let storage = renamed.behavior.storage.iter_mut().flat_map(|s| s.models.iter_mut());
    for m in renamed.models.iter_mut().chain(storage) {
        if let Some(display) = names.get(&m.identity()) { m.name = display.clone(); }
        // The display name is the identity of the view, so the references and records that `walk` renames still match.
        m.app.clear();
    }
    let mut json = serde_json::to_value(&renamed).map_err(|e| e.to_string())?;
    walk(&mut json, &names);
    let mut plain: crate::ir::SchemaIr = serde_json::from_value(json).map_err(|e| e.to_string())?;
    // The walk renamed the references to an enum or type by identity; its own name is the plain name until now.
    for (e, source) in plain.enums.iter_mut().zip(&ir.enums) {
        if let Some(display) = names.get(&source.identity()) { e.name = display.clone(); }
    }
    for (t, source) in plain.types.iter_mut().zip(&ir.types) {
        if let Some(display) = names.get(&source.identity()) { t.name = display.clone(); }
    }
    drop_apps(&mut plain);
    let schema = crate::schema::Schema::from_ir_unbound(plain.clone()).map_err(|e| e.to_string())?;
    Ok((plain, schema))
}

/// Clear the app of every model, enum and type: in a view that writes identities as plain names, the plain name is the identity.
#[cfg(any(feature = "generate-python", feature = "generate-typescript", feature = "generate-rust"))]
pub(crate) fn drop_apps(ir: &mut crate::ir::SchemaIr) {
    let storage = ir.behavior.storage.iter_mut().flat_map(|s| s.models.iter_mut());
    for m in ir.models.iter_mut().chain(ir.partitions.iter_mut().map(|p| &mut p.objects)).chain(storage) { m.app.clear(); }
    ir.enums.iter_mut().for_each(|e| e.app.clear());
    ir.types.iter_mut().for_each(|t| t.app.clear());
}

/// Schema payload for self-contained generated modules in every language.
/// Compilation and validation stay in Rust; runtimes receive the same schema IR.
/// Containers down to depth 4 take one line per child, so a schema change shows as a short diff.
pub fn embedded_schema_json(ir: &crate::ir::SchemaIr) -> Result<String, String> {
    use serde::Serialize;
    let mut out = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut out, LineFormatter::default());
    ir.serialize(&mut ser).map_err(|e| e.to_string())?;
    String::from_utf8(out).map_err(|e| e.to_string())
}

/// The schema on one line: the Rust client puts it into a `{:?}` string literal, which a line break would not survive.
pub fn embedded_schema_json_compact(ir: &crate::ir::SchemaIr) -> Result<String, String> {
    serde_json::to_string(ir).map_err(|e| e.to_string())
}

/// What a name in the module of an app stands for.
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum NameKind {
    Model,
    TypeModel,
    Enum,
    Type,
}

/// A declaration of another app that the module of an app names: where it lives, and the name it has here.
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(crate) struct Foreign {
    pub app: String,
    pub plain: String,
    pub display: String,
    pub kind: NameKind,
}

/// The names in the module of one app.
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(crate) struct NameTable {
    /// Identity to the name in this module, for every model, abstract type model, enum and type of an app.
    pub names: std::collections::HashMap<String, String>,
    /// The declarations of the other apps, in identity order.
    pub foreign: Vec<Foreign>,
}

/// The names in the module of the app `label`.
/// Own declarations keep their plain names. A declaration of another app takes its plain name unless that is taken, then `<label>_<Name>`.
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(crate) fn app_names(ir: &crate::ir::SchemaIr, label: &str) -> Result<NameTable, String> {
    let split = |identity: &str| -> (String, String) {
        identity.split_once('.').map_or((String::new(), identity.to_owned()), |(l, n)| (l.to_owned(), n.to_owned()))
    };
    let mut names = std::collections::HashMap::new();
    let mut taken = std::collections::BTreeSet::new();
    let mut others: Vec<(String, String, String, NameKind)> = Vec::new();
    let mut place = |identity: String, app: String, plain: String, kind: NameKind| {
        if app == label {
            taken.insert(plain.clone());
            names.insert(identity, plain);
        } else {
            others.push((identity, app, plain, kind));
        }
    };
    for m in &ir.models { place(m.identity(), m.app.clone(), m.name.clone(), NameKind::Model); }
    for t in ir.behavior.type_models.iter().filter(|t| !t.name.is_empty()) {
        let (app, plain) = split(&t.name);
        place(t.name.clone(), app, plain, NameKind::TypeModel);
    }
    for e in ir.enums.iter().filter(|e| !e.app.is_empty()) { place(e.identity(), e.app.clone(), e.name.clone(), NameKind::Enum); }
    for t in ir.types.iter().filter(|t| !t.app.is_empty()) { place(t.identity(), t.app.clone(), t.name.clone(), NameKind::Type); }
    others.sort_by(|a, b| (&a.0, a.3).cmp(&(&b.0, b.3)));
    others.dedup_by(|a, b| a.0 == b.0 && a.3 == b.3);
    let mut foreign = Vec::new();
    for (identity, app, plain, kind) in others {
        let display = if taken.contains(&plain) { format!("{app}_{plain}") } else { plain.clone() };
        if !taken.insert(display.clone()) { return Err(format!("{identity} cannot take a name in the module of {label}")); }
        names.insert(identity.clone(), display.clone());
        foreign.push(Foreign { app, plain, display, kind });
    }
    Ok(NameTable { names, foreign })
}

/// The hash of the whole project: a module that was generated from another state of the project does not match.
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(crate) fn project_hash(ir: &crate::ir::SchemaIr) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(embedded_schema_json_compact(ir)?.as_bytes());
    Ok(digest.iter().take(8).map(|b| format!("{b:02x}")).collect())
}

/// Deepest container level that is broken across lines.
const SPREAD_DEPTH: usize = 4;

#[derive(Default)]
struct LineFormatter {
    depth: usize,
    has_value: bool,
}

impl LineFormatter {
    fn spread(&self) -> bool {
        self.depth <= SPREAD_DEPTH
    }
    fn newline<W: ?Sized + std::io::Write>(&self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b"\n")?;
        for _ in 0..self.depth {
            w.write_all(b" ")?;
        }
        Ok(())
    }
    fn open<W: ?Sized + std::io::Write>(&mut self, w: &mut W, c: &[u8]) -> std::io::Result<()> {
        self.depth += 1;
        self.has_value = false;
        w.write_all(c)
    }
    fn close<W: ?Sized + std::io::Write>(&mut self, w: &mut W, c: &[u8]) -> std::io::Result<()> {
        let spread = self.spread();
        self.depth -= 1;
        if self.has_value && spread {
            self.newline(w)?;
        }
        self.has_value = true;
        w.write_all(c)
    }
    fn item<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        if !first {
            w.write_all(b",")?;
        }
        if self.spread() {
            self.newline(w)?;
        }
        Ok(())
    }
}

impl serde_json::ser::Formatter for LineFormatter {
    fn begin_array<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.open(w, b"[")
    }
    fn end_array<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.close(w, b"]")
    }
    fn begin_array_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        self.item(w, first)
    }
    fn end_array_value<W: ?Sized + std::io::Write>(&mut self, _: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
    fn begin_object<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.open(w, b"{")
    }
    fn end_object<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        self.close(w, b"}")
    }
    fn begin_object_key<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
        self.item(w, first)
    }
    fn begin_object_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
        w.write_all(b":")
    }
    fn end_object_value<W: ?Sized + std::io::Write>(&mut self, _: &mut W) -> std::io::Result<()> {
        self.has_value = true;
        Ok(())
    }
}

/// A default filter on `target` can hide it, so a reference to it can be absent.
pub fn reference_target_filtered(schema: &crate::schema::Schema, target: &str) -> bool {
    schema.models.iter().any(|m| m.ir.is_identity(target) && m.read_flags.filtered)
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
/// The field adapter runtimes that the schema needs, one for each adapter id, in first-use order.
pub(super) struct Adapters<'a> {
    pub(super) uses: Vec<AdapterUse<'a>>,
    /// The modules of the resolved classes, in first-use order; the generated code imports module `k` as `_pm{k}`.
    pub(super) modules: Vec<String>,
    /// Model, field and the resolved class: the index in `modules` and the class name in that module.
    classes: Vec<(String, String, usize, String)>,
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
pub(super) struct AdapterUse<'a> {
    pub(super) id: &'a str,
    pub(super) extension: &'a ExtensionCode,
    pub(super) runtime: &'a monorm::extension::AdapterRuntime,
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
impl AdapterUse<'_> {
    /// The runtime module: the entry's own, else the module of the extension.
    pub(super) fn module(&self, language: &str) -> String {
        if !self.runtime.module.is_empty() { return self.runtime.module.clone(); }
        match &self.extension.runtime_module {
            Some(module) => module.clone(),
            None if language == "python" => format!("monorm_ext.{}", self.extension.python_package()),
            None => format!("./{}", self.extension.typescript_dir()),
        }
    }
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
impl<'a> Adapters<'a> {
    /// Finds the runtime entry of each adapter id in the manifests of `options`, and checks the methods of each record against its model.
    pub(super) fn resolve(options: &'a Options, ir: &'a SchemaIr, language: &str) -> Result<Self, String> {
        let mut uses: Vec<AdapterUse<'a>> = vec![];
        let mut modules: Vec<String> = vec![];
        let mut classes = vec![];
        for record in &ir.behavior.field_adapters {
            let found = || options.extensions.iter().filter(|e| e.members.language == language || e.members.language.is_empty())
                .flat_map(|e| e.members.field_adapters.iter().map(move |r| (e, r))).filter(|(_, r)| r.adapter == record.adapter);
            let Some((extension, runtime)) = found().next() else {
                return Err(format!("{}.{}: no {language} runtime entry for field adapter {}; an installed extension must declare it in its manifest", record.model, record.field, record.adapter));
            };
            if let Some((other, _)) = found().nth(1) {
                return Err(format!("field adapter {} has a runtime entry in both {} and {}", record.adapter, extension.members.extension, other.members.extension));
            }
            if let Some(model) = ir.models.iter().find(|m| m.name == record.model) {
                monorm::extension::check_adapter_methods(model, &runtime.method_names(language, &record.field))?;
            }
            if let Some(resolve) = &runtime.resolve {
                let (module, symbol) = options.resolve_class(record, resolve, language)?;
                let k = modules.iter().position(|m| *m == module).unwrap_or_else(|| { modules.push(module); modules.len() - 1 });
                classes.push((record.model.clone(), record.field.clone(), k, symbol));
            }
            if !uses.iter().any(|u| u.id == record.adapter) {
                uses.push(AdapterUse { id: &record.adapter, extension, runtime });
            }
        }
        Ok(Adapters { uses, modules, classes })
    }

    /// The module alias and the class name of the field, when its adapter resolves a class.
    pub(super) fn class_of(&self, model: &str, field: &str) -> Option<(String, &str)> {
        let (_, _, k, symbol) = self.classes.iter().find(|(m, f, _, _)| m == model && f == field)?;
        Some((format!("_pm{k}"), symbol))
    }

    /// `literal` (an object literal of the options) with `module` and `symbol` added when the field resolves a class.
    /// `quote_key` writes a key (Python needs `"module"`, TypeScript `module`).
    pub(super) fn with_class(&self, literal: String, model: &str, field: &str, quote_keys: bool) -> String {
        let Some((alias, symbol)) = self.class_of(model, field) else { return literal };
        let (module_key, symbol_key) = if quote_keys { ("\"module\"", "\"symbol\"") } else { ("module", "symbol") };
        let body = literal.trim_end_matches('}').trim_end();
        let comma = if body.ends_with('{') { "" } else { "," };
        format!("{body}{comma} {module_key}: {alias}, {symbol_key}: {symbol:?}}}")
    }

    fn expand_class(&self, template: &str, m: &Model, f: &FieldIr) -> String {
        let owner = m.adapter_for(&f.name).and_then(|a| a.owner.as_ref());
        let (model, field) = owner.map_or((m.ir.name.as_str(), f.name.as_str()), |(model, field)| (model, field));
        match self.class_of(model, field) {
            Some((alias, symbol)) => template.replace("{class}", &format!("{alias}.{symbol}")),
            None => template.to_owned(),
        }
    }

    pub(super) fn of(&self, id: &str) -> Option<(usize, &AdapterUse<'a>)> {
        self.uses.iter().enumerate().find(|(_, u)| u.id == id)
    }

    /// The type of the field when an adapter owns it: the runtime `value`, with `none` for a nullable field.
    pub(super) fn value(&self, m: &Model, f: &FieldIr, none: &str) -> Option<String> {
        let (_, u) = self.of(&m.adapter_for(&f.name)?.adapter)?;
        Some(nullable(&self.expand_class(&u.runtime.value, m, f), f.nullable, none))
    }

    /// The type that create and update take for the field when an adapter owns it.
    pub(super) fn input(&self, m: &Model, f: &FieldIr, none: &str) -> Option<String> {
        let (_, u) = self.of(&m.adapter_for(&f.name)?.adapter)?;
        let t = if u.runtime.input.is_empty() { &u.runtime.value } else { &u.runtime.input };
        Some(nullable(&self.expand_class(t, m, f), f.nullable, none))
    }
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
impl Options {
    /// The module and the class name of the field that an adapter record names (`AdapterRuntime.resolve`): the longest package of the setting
    /// that is a dotted prefix of the name gives the module; the rest of the name is the class path (TypeScript joins a nested path with `_`).
    fn resolve_class(&self, record: &monorm::extension::FieldAdapter, resolve: &monorm::extension::AdapterResolve, language: &str) -> Result<(String, String), String> {
        let at = format!("{}.{}", record.model, record.field);
        let name = record.options.get(&resolve.option).and_then(|v| v.as_str())
            .ok_or_else(|| format!("{at}: the adapter option {:?} must be a string", resolve.option))?;
        let key = format!("{}.{language}", resolve.setting);
        let table = match self.settings.section(&resolve.setting).and_then(|s| s.get(language)) {
            Some(serde_json::Value::Object(table)) => table,
            Some(_) => return Err(self.settings.wrong(&key, "must be a table of strings")),
            None => return Err(format!("{at}: {name} needs a {language} module: set `{key}`, a table that maps its package to a module")),
        };
        let mut best: Option<(&String, &str)> = None;
        for (package, module) in table {
            let Some(rest) = name.strip_prefix(package.as_str()).and_then(|r| r.strip_prefix('.')).filter(|r| !r.is_empty()) else { continue };
            if !module.is_string() { return Err(self.settings.wrong(&format!("{key}.{package}"), "must be a string")); }
            if best.is_none_or(|(p, _)| package.len() > p.len()) { best = Some((package, rest)); }
        }
        let Some((package, rest)) = best else {
            return Err(format!("{at}: {name} has no entry in `{key}`; add the module of its package"));
        };
        let module = table[package].as_str().unwrap_or_default().to_owned();
        let symbol = if language == "typescript" { rest.replace('.', "_") } else { rest.to_owned() };
        Ok((module, symbol))
    }
}

#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
fn nullable(t: &str, nullable: bool, none: &str) -> String {
    if nullable { format!("{t} | {none}") } else { t.to_owned() }
}

#[cfg(test)]
mod embedded_schema_tests {
    use super::*;
    const SOURCE: &str = "model User {\n id Int @id\n posts Post[]\n}\nmodel Post {\n id Int @id\n author_id Int?\n author User? @relation(fields: [author_id], references: [id])\n}";
    #[test]
    fn many_lines_round_trip_to_the_same_ir() {
        let ir = crate::dsl::compile(SOURCE, None).unwrap();
        let spread = embedded_schema_json(&ir).unwrap();
        assert!(spread.lines().count() > 10);
        let compact = embedded_schema_json_compact(&ir).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&spread).unwrap(), serde_json::from_str::<serde_json::Value>(&compact).unwrap());
        assert_eq!(embedded_schema_json_compact(&crate::ir::SchemaIr::from_json(&spread).unwrap()).unwrap(), compact);
    }
    #[test]
    fn lines_stay_short_for_a_larger_schema() {
        let ir = crate::dsl::compile(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/blog/schema.prisma")).unwrap(), None).unwrap();
        let spread = embedded_schema_json(&ir).unwrap();
        let longest = spread.lines().map(str::len).max().unwrap();
        assert!(longest <= 200, "longest line is {longest} bytes");
    }
    #[test]
    fn a_nested_schema_keeps_one_field_per_line() {
        let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/nested/schema.prisma")).unwrap();
        let spread = embedded_schema_json(&crate::dsl::compile(&source, None).unwrap()).unwrap();
        let fields = spread.lines().filter(|l| l.contains("\"column\":")).count();
        assert!(fields > 10, "the nested example has many fields");
        assert!(spread.lines().all(|l| l.matches("\"column\":").count() <= 1), "two fields share a line");
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;
    fn schema() -> (crate::ir::SchemaIr, crate::schema::Schema) {
        let ir = crate::dsl::compile("model User {\n id Int @id\n posts Post[]\n}\nmodel Post {\n id Int @id\n author_id Int?\n author User? @relation(fields: [author_id], references: [id])\n}", None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        (ir, schema)
    }
    #[test]
    fn loader_generation_matches_artifact_selection() {
        let (ir, schema) = schema();
        let py = python::generate(&ir, &schema, "schema.prisma").unwrap();
        let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
        if cfg!(feature = "reference-loading") {
            assert!(!py.stub.contains("async def load_author"));
            assert!(!ts.contains("loadAuthor("));
            assert!(py.module.contains("required_capabilities=(\"reference-loading\",)"));
            assert!(ts.contains("requiredCapabilities: [\"reference-loading\"]"));
        } else {
            assert!(!py.stub.contains("load_author"));
            assert!(!ts.contains("loadAuthor"));
            assert!(!py.module.contains("reference-loading"));
            assert!(!ts.contains("reference-loading"));
        }
        assert!(!py.stub.contains("load_posts"));
        assert!(!ts.contains("loadPosts"));
    }
    #[cfg(feature = "reference-loading")]
    #[test]
    fn legacy_loader_names_are_available_to_fields() {
        // Declared in the source, so the schema captures its physical column.
        let ir = crate::dsl::compile("model User {\n id Int @id\n posts Post[]\n}\nmodel Post {\n id Int @id\n load_author Int\n author_id Int?\n author User? @relation(fields: [author_id], references: [id])\n}", None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        assert!(python::generate(&ir, &schema, "schema.prisma").unwrap().stub.contains("load_author: f.Integer"));
        assert!(typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap().contains("readonly loadAuthor: number"));
    }

    #[test]
    fn query_sets_reach_both_generators() {
        let (ir, schema) = schema();
        let mut options = Options::default();
        options.query_sets.insert("Post".into(), "app.queries:PostQueries".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("use_query_set(Post, \"app.queries:PostQueries\")"));
        assert!(py.stub.contains("from app.queries import PostQueries as _PostObjects") && py.stub.contains("objects: ClassVar[_PostObjects]"));
        options.query_sets.insert("Post".into(), "./queries.js#PostQueries".into());
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("import * as _q0 from \"./queries.js\";") && ts.contains("useQuerySet(Post, () => _q0.PostQueries);"));
        assert!(ts.contains("readonly queries: _q0.PostQueries;") && ts.contains("RelatedSet<PostSpec, \"authorId\" | \"author\"> & QueriesOf<PostSpec>"));
        assert!(python::generate_with(&ir, &schema, "s", &options).err().unwrap().contains("module:Class"));
        options.query_sets = [("Nope".to_string(), "a:B".to_string())].into();
        assert!(python::generate_with(&ir, &schema, "s", &options).err().unwrap().contains("no model Nope"));
    }

    #[test]
    fn model_methods_reach_both_generators() {
        let (ir, schema) = schema();
        let mut options = Options::default();
        options.model_methods.insert("Post".into(), "app.methods:PostMethods".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("from app.methods import PostMethods as _PostMethods") && py.module.contains("model_methods={\"Post\": _PostMethods}"));
        assert!(py.stub.contains("class Post(_PostMethods, Model):"));
        options.model_methods.insert("Post".into(), "./methods.js#PostMethods".into());
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("import * as _m0 from \"./methods.js\";") && ts.contains("useModelMethods(Post, () => _m0.PostMethods);"));
        assert!(python::generate_with(&ir, &schema, "s", &options).err().unwrap().contains("--model-methods") );
        options.model_methods = [("Nope".to_string(), "a:B".to_string())].into();
        assert!(python::generate_with(&ir, &schema, "s", &options).err().unwrap().contains("no model Nope"));
    }

    #[test]
    fn unique_indexes_reach_both_generators() {
        let src = "model Task {\n id Int @id\n slug String\n @@index([slug], unique: true, map: \"task_slug\")\n @@index([slug, id], unique: true, map: \"a-b\")\n @@index([id])\n}\n\
                   model Odd {\n id Int @id\n code String\n @@index([code], unique: true, map: \"odd-name\")\n}\n\
                   model Shadow {\n id Int @id\n indexes Int\n @@index([indexes], unique: true, map: \"shadow_indexes\")\n}\n\
                   model Plain {\n id Int @id\n}";
        let ir = crate::dsl::compile(src, None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let py = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
        assert!(py.contains("    indexes: ClassVar[_TaskIndexes]"));
        assert!(py.contains("class _TaskIndexes:\n    task_slug: IndexRef\n    def __getitem__(self, name: str) -> IndexRef: ...\n"));
        assert!(py.contains("class _OddIndexes:\n    def __getitem__(self, name: str) -> IndexRef: ...\n"));
        assert!(!py.contains("a-b: IndexRef") && !py.contains("_ShadowIndexes") && !py.contains("_PlainIndexes"));
        assert!(py.contains(" IndexRef, "));
        let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
        assert!(ts.contains("readonly indexes: {\n    readonly task_slug: IndexRef<\"Task\">;\n    readonly \"a-b\": IndexRef<\"Task\">;\n  };"));
        assert!(ts.contains("readonly \"odd-name\": IndexRef<\"Odd\">;"));
        assert!(!ts.contains("IndexRef<\"Shadow\">") && !ts.contains("IndexRef<\"Plain\">"));
        assert!(ts.contains("type IndexRef"));
    }

    #[test]
    fn a_schema_class_name_fills_in_only_where_the_consumer_gave_none() {
        use super::lookup::Language;
        let mut ir = crate::dsl::compile("model Post {\n id Int @id\n @@query_set(\"PostQueries\")\n @@model_methods(\"PostMethods\")\n}\nmodel Tag {\n id Int @id\n @@query_set(\"TagQueries\")\n}", None).unwrap();
        let dir = std::env::temp_dir().join(format!("monorm-schema-classes-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("pkg")).unwrap();
        std::fs::write(dir.join("pyproject.toml"), "").unwrap();
        let unit = || crate::dsl::SchemaUnit { label: String::new(), app: None, path: dir.join("pkg/schema.prisma"), models: vec!["Post".into(), "Tag".into()], enums: vec![], types: vec![] };
        let mut options = Options::default();
        options.query_sets.insert("Post".into(), "mine.queries:PostQueries".into());
        options.with_schema_classes(&ir, &[unit()], Language::Python, &dir).unwrap();
        assert_eq!(options.query_sets["Post"], "mine.queries:PostQueries");
        assert_eq!(options.query_sets["Tag"], "pkg.queries:TagQueries");
        assert_eq!(options.model_methods["Post"], "pkg.methods:PostMethods");
        ir.models[0].query_set = Some("not a class".into());
        let error = Options::default().with_schema_classes(&ir, &[unit()], Language::Python, &dir).unwrap_err();
        assert!(error.contains("is not a class name"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    fn tagged(ir: &mut crate::ir::SchemaIr, model: &str) -> ExtensionCode {
        ir.behavior.declarations.push(crate::behavior::Declaration {
            attribute: "example.tagged".into(), model: model.into(), field: None, field_type: None,
            arguments: Default::default(), positional: vec![],
            location: crate::behavior::SourceLocation { file: "schema.prisma".into(), line: 1, column: 1 }, lowered: false,
        });
        ExtensionCode {
            runtime_module: None,
            members: monorm::extension::LanguageMembers {
                extension: "example.language".into(), version: "1.0.0".into(), language: "python".into(),
                query_set: "TaggedQuerySet".into(), instance: "TaggedInstance".into(), hash: "abc".into(), query_set_members: vec!["tagged".into()], ..Default::default()
            },
            attributes: vec!["example.tagged".into()],
            files: vec![("__init__.py".into(), "x = 1\n".into())],
        }
    }

    #[test]
    fn extension_members_reach_the_models_that_declare_the_attribute() {
        let (mut ir, schema) = schema();
        let ext = tagged(&mut ir, "Post");
        let mut options = Options { extensions: vec![ext.clone()], ..Options::default() };
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("from monorm_ext import example_language as _ext0"));
        assert!(py.module.contains("extensions={\"example.language\": _ext0}, members={\"Post\": (\"example.language\",)})"));
        assert!(py.stub.contains("from monorm_ext.example_language import TaggedQuerySet as _ext0QuerySet, TaggedInstance as _ext0Instance"));
        assert!(py.stub.contains("class Post(_ext0Instance, Model):") && py.stub.contains("class User(Model):"));
        assert!(py.stub.contains("class _PostObjects(_ext0QuerySet[Post], PostQuerySet): ...") && py.stub.contains("objects: ClassVar[_PostObjects]"));
        assert!(py.stub.contains("objects: ClassVar[UserQuerySet]"));
        options.query_sets.insert("Post".into(), "app.queries:PostQueries".into());
        options.ext_import = Some("app.monorm_ext".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.stub.contains("from app.queries import PostQueries as _PostUserObjects"));
        assert!(py.stub.contains("class _PostObjects(_PostUserObjects, _ext0QuerySet[Post], PostQuerySet): ...") && py.module.contains("from app.monorm_ext import example_language"));
        let mut bound_ext = ext.clone();
        bound_ext.members.bound_query_set = "TaggedBoundQuerySet".into();
        bound_ext.members.bound_query_set_members = vec!["tagged".into()];
        let options = Options { extensions: vec![bound_ext], ..Options::default() };
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.stub.contains("TaggedInstance as _ext0Instance, TaggedBoundQuerySet as _ext0BoundQuerySet"));
        assert!(py.stub.contains("class _PostBoundObjects(_ext0BoundQuerySet[Post], BoundQuerySet[Post]): ..."));
        assert!(py.stub.contains("def of(self, objs: Iterable[Post] | Post) -> _PostBoundObjects: ..."));
        assert!(py.stub.contains("def qs(self) -> _PostBoundObjects: ...") && !py.stub.contains("_UserBoundObjects"));
        let mut ts_ext = ext;
        ts_ext.members.language = "typescript".into();
        ts_ext.members.query_set = "taggedQuerySet".into();
        ts_ext.members.bound_query_set = "taggedBoundQuerySet".into();
        let options = Options { extensions: vec![ts_ext], ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("import * as _e0 from \"./monorm-ext/example-language/index.js\";"));
        assert!(ts.contains("export interface Post extends PostData, Instance<PostSpec>, _e0.TaggedInstance {"));
        assert!(ts.contains("export interface PostBaseSpec {") && ts.contains("export interface PostSpec extends PostBaseSpec {"));
        assert!(ts.contains("readonly queries: InstanceType<ReturnType<typeof _e0.taggedQuerySet<new (...args: any[]) => QuerySet<PostBaseSpec>>>>;"));
        assert!(ts.contains("export interface UserSpec {") && ts.contains("QueriesOf<PostSpec>"));
        assert!(ts.contains("readonly boundQueries: InstanceType<ReturnType<typeof _e0.taggedBoundQuerySet<new (...args: any[]) => BoundQuerySet<PostBaseSpec>>>>;"));
        assert!(ts.lines().find(|l| l.starts_with("import { define")).is_some_and(|l| l.contains("type BoundQuerySet")));
        assert!(ts.contains("extensions: { \"example.language\": { module: _e0, hash: \"abc\", dir: new URL(\"./monorm-ext/example-language/\", import.meta.url) } }, members: { \"Post\": [\"example.language\"] }"));
    }

    /// `Post`, its proxy `Draft` and a proxy of that, `Final`, and an unrelated `Note`.
    fn proxied() -> (crate::ir::SchemaIr, crate::schema::Schema) {
        let mut ir = crate::dsl::compile("model Post {\n id Int @id\n}\nmodel Draft {\n id Int @id\n}\nmodel Final {\n id Int @id\n}\nmodel Note {\n id Int @id\n}", None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        for (model, parent) in [("Draft", "Post"), ("Final", "Draft")] {
            ir.behavior.model_views.push(monorm::extension::ModelView { model: model.into(), source: parent.into(), root: "Post".into(), row_filter: None, insert_table: None });
        }
        (ir, schema)
    }

    fn delete_rewrite(model: &str) -> monorm::writes::DeleteRewrite {
        monorm::writes::DeleteRewrite { source: "example.language".into(), model: model.into(), field: "deleted".into(), guard: serde_json::Value::Null }
    }

    #[test]
    fn a_proxy_gets_the_extension_members_of_its_root_through_the_prepared_records() {
        let (mut ir, schema) = proxied();
        let ext = tagged(&mut ir, "Post");
        let options = Options { extensions: vec![ext.clone()], ..Options::default() };
        // The attribute is on the root only and no record names the proxy: only the root has the members.
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("members={\"Post\": (\"example.language\",)})"), "{}", py.module);
        // A prepared record of the extension names a proxy, and a proxy of a proxy, the same way.
        ir.behavior.delete_rewrites.extend([delete_rewrite("Draft"), delete_rewrite("Final")]);
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("members={\"Post\": (\"example.language\",), \"Draft\": (\"example.language\",), \"Final\": (\"example.language\",)})"), "{}", py.module);
        assert!(py.stub.contains("class Draft(_ext0Instance, Model):") && py.stub.contains("class Final(_ext0Instance, Model):"));
        assert!(py.stub.contains("class _DraftObjects(_ext0QuerySet[Draft], DraftQuerySet): ...") && py.stub.contains("class Note(Model):"));
        let mut ts_ext = ext;
        ts_ext.members.language = "typescript".into();
        ts_ext.members.query_set = "taggedQuerySet".into();
        let options = Options { extensions: vec![ts_ext], ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("export interface Draft extends DraftData, Instance<DraftSpec>, _e0.TaggedInstance {"), "{ts}");
        assert!(ts.contains("\"Draft\": [\"example.language\"]") && ts.contains("\"Final\": [\"example.language\"]") && !ts.contains("\"Note\": ["));
    }

    #[test]
    fn a_proxy_takes_the_query_set_class_of_its_root_unless_it_names_its_own() {
        let (ir, schema) = proxied();
        let mut options = Options::default();
        options.query_sets.insert("Post".into(), "app.queries:PostQueries".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        for model in ["Post", "Draft", "Final"] {
            assert!(py.module.contains(&format!("use_query_set({model}, \"app.queries:PostQueries\")")), "{}", py.module);
        }
        assert!(!py.module.contains("use_query_set(Note"));
        // The root's class has the root as its model, so the stub of a proxy types the user's methods as `Any`.
        assert!(py.stub.contains("from app.queries import PostQueries as _PostObjects") && !py.stub.contains("as _DraftObjects"));
        assert!(py.stub.contains("class _DraftObjects(DraftQuerySet):\n    def __getattr__(self, name: str) -> Any: ..."), "{}", py.stub);
        assert!(py.stub.contains("objects: ClassVar[_DraftObjects]") && py.stub.contains("objects: ClassVar[NoteQuerySet]"));
        // The class of the nearest proxy ancestor that has one wins, and a proxy's own class wins over the root's.
        options.query_sets.insert("Draft".into(), "app.queries:DraftQueries".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("use_query_set(Draft, \"app.queries:DraftQueries\")") && py.module.contains("use_query_set(Final, \"app.queries:DraftQueries\")"));
        assert!(py.stub.contains("from app.queries import DraftQueries as _DraftObjects") && py.stub.contains("class _FinalObjects(FinalQuerySet):"));
        let mut options = Options::default();
        options.query_sets.insert("Post".into(), "./queries.js#PostQueries".into());
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("useQuerySet(Post, () => _q0.PostQueries);"), "{ts}");
        for model in ["Draft", "Final"] {
            assert!(ts.contains(&format!("useQuerySet({model}, (() => _q0.PostQueries) as never);")), "{ts}");
        }
        assert!(!ts.contains("useQuerySet(Note") && ts.matches("readonly queries: _q0.PostQueries;").count() == 3);
    }

    #[test]
    fn a_proxy_takes_the_model_methods_of_its_root_unless_it_names_its_own() {
        let (ir, schema) = proxied();
        let mut options = Options::default();
        options.model_methods.insert("Post".into(), "app.methods:PostMethods".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("model_methods={\"Draft\": _DraftMethods, \"Final\": _FinalMethods, \"Post\": _PostMethods}"), "{}", py.module);
        assert!(py.module.contains("from app.methods import PostMethods as _DraftMethods") && !py.module.contains("_NoteMethods"), "{}", py.module);
        assert!(py.stub.contains("class Draft(_DraftMethods, Model):") && py.stub.contains("class Note(Model):"), "{}", py.stub);
        options.model_methods.insert("Draft".into(), "app.methods:DraftMethods".into());
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.module.contains("from app.methods import DraftMethods as _FinalMethods"), "{}", py.module);
        let mut options = Options::default();
        options.model_methods.insert("Post".into(), "./methods.js#PostMethods".into());
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        for model in ["Post", "Draft", "Final"] {
            assert!(ts.contains(&format!("useModelMethods({model}, () => _m0.PostMethods);")), "{ts}");
        }
        assert!(!ts.contains("useModelMethods(Note"), "{ts}");
    }

    #[test]
    fn extension_files_carry_a_header_and_no_extension_means_no_change() {
        let (mut ir, schema) = schema();
        let ext = tagged(&mut ir, "Post");
        let files = ext.generated_files("python");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "example_language/__init__.py");
        assert_eq!(files[0].1, "# Generated by `monorm generate` from extension example.language. Do not edit.\n# monorm-ext example.language 1.0.0 abc\n\nx = 1\n");
        assert_eq!(ext.generated_files("typescript")[0].0, "example-language/__init__.py");
        let plain = Options::default();
        let with_unused = Options { extensions: vec![ExtensionCode { attributes: vec!["other".into()], ..ext }], ..Options::default() };
        assert_eq!(python::generate_with(&ir, &schema, "s", &plain).unwrap().module, python::generate_with(&ir, &schema, "s", &with_unused).unwrap().module);
        assert_eq!(typescript::generate_with(&ir, &schema, "s", "@ufstack/monorm", &plain).unwrap(), typescript::generate_with(&ir, &schema, "s", "@ufstack/monorm", &with_unused).unwrap());
    }

    #[test]
    fn python_query_sets_reject_hard_keywords() {
        let (ir, schema) = schema();
        for (target, message) in [("None:Q", "absolute module name"), ("app.class:Q", "absolute module name"), ("app:class", "module:Class"), ("app:False", "module:Class"), ("async:Q", "absolute module name"), ("./queries.js#PostQueries", "module:Class")] {
            let options = Options { query_sets: [("Post".into(), target.into())].into(), ..Options::default() };
            let error = python::generate_with(&ir, &schema, "s", &options).err().unwrap();
            assert!(error.contains(message), "{target}: {error}");
        }
        let options = Options { query_sets: [("Missing".into(), "app.queries:PostQueries".into())].into(), ..Options::default() };
        assert!(python::generate_with(&ir, &schema, "s", &options).err().unwrap().contains("no model Missing"));
    }

    #[test]
    fn python_query_sets_accept_soft_keywords() {
        let (ir, schema) = schema();
        for name in ["match", "case", "type", "_"] {
            let options = Options { query_sets: [("Post".into(), format!("app.{name}:{name}"))].into(), ..Options::default() };
            let py = python::generate_with(&ir, &schema, "s", &options).unwrap();
            assert!(py.stub.contains(&format!("from app.{name} import {name} as _PostObjects")));
        }
    }

    /// `User` extends the abstract `AbstractUser`, which declares the query-set class `UserQueries`.
    fn abstract_user() -> (crate::ir::SchemaIr, crate::schema::Schema) {
        let mut ir = crate::dsl::compile("model User {\n id Int @id\n email String\n}", None).unwrap();
        ir.behavior.type_models = serde_json::from_value(serde_json::json!([
            {"name": "AbstractUser", "fields": [
                {"name": "id", "column": "id", "type": "int", "primary_key": true},
                {"name": "email", "column": "email", "type": "string"}], "extended_by": ["User"]},
            {"name": "Timestamped", "fields": [{"name": "created_at", "column": "created_at", "type": "date_time"}]}
        ]))
        .unwrap();
        ir.models[0].classes_from = Some("AbstractUser".into());
        ir.behavior.schema_contract = monorm::extension::SCHEMA_CONTRACT;
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        (ir, schema)
    }

    #[test]
    fn python_abstract_models_become_stub_classes_without_a_runtime_model() {
        let (ir, schema) = abstract_user();
        let options = Options { query_sets: [("User".into(), "app.queries:UserQueries".into())].into(), ..Options::default() };
        let py = python::generate_with(&ir, &schema, "schema.prisma", &options).unwrap();
        assert!(py.stub.contains("class AbstractUserFields(Model):") && py.stub.contains("class TimestampedFields(Model):"), "{}", py.stub);
        assert!(py.stub.contains("class AbstractUserFields(Model):\n") && py.stub.contains("    email: f.String[str]\n"), "{}", py.stub);
        assert!(py.stub.contains("class User(AbstractUserFields, Model):"), "{}", py.stub);
        assert!(py.stub.contains("from app.queries import UserQueries as _UserUserObjects") && py.stub.contains("class _UserObjects(_UserUserObjects[User], UserQuerySet)"), "{}", py.stub);
        assert!(py.module.contains("AbstractUserFields = TimestampedFields = Model"), "{}", py.module);
        assert!(!py.module.contains("class AbstractUserFields"));
    }

    #[test]
    fn typescript_abstract_models_become_a_data_type_and_a_spec_bound() {
        let (ir, schema) = abstract_user();
        let options = Options { query_sets: [("User".into(), "./queries.js#UserQueries".into())].into(), ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("export interface AbstractUserData {") && ts.contains("export interface AbstractUserSpec extends ModelSpec {"), "{ts}");
        assert!(ts.contains("export interface TimestampedSpec extends ModelSpec {") && ts.contains("readonly createdAt: Date;"), "{ts}");
        assert!(ts.contains("readonly queries: _q0.UserQueries<UserSpec>;") && ts.contains("useQuerySet(User, () => _q0.UserQueries<UserSpec>);"), "{ts}");
        assert!(!ts.contains("export const AbstractUser ") && !ts.contains("export const Timestamped "));
    }

    #[test]
    fn a_class_of_a_plain_model_is_not_generic() {
        let (mut ir, schema) = abstract_user();
        ir.models[0].classes_from = None;
        let options = Options { query_sets: [("User".into(), "./queries.js#UserQueries".into())].into(), ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("readonly queries: _q0.UserQueries;") && ts.contains("useQuerySet(User, () => _q0.UserQueries);"), "{ts}");
    }

    #[test]
    fn an_extension_without_members_does_not_apply() {
        let (mut ir, _) = schema();
        let mut ext = tagged(&mut ir, "Post");
        assert!(ext.applies(&ir, "Post"));
        ext.members.query_set_members.clear();
        assert!(!ext.applies(&ir, "Post"));
    }

    #[test]
    fn a_bound_export_with_only_private_members_still_applies() {
        let (mut ir, schema) = schema();
        let mut ext = tagged(&mut ir, "Post");
        ext.members.query_set_members.clear();
        ext.members.bound_query_set = "TaggedBoundQuerySet".into();
        assert!(ext.applies(&ir, "Post") && !ext.applies(&ir, "User"));
        let py = python::generate_with(&ir, &schema, "schema.prisma", &Options { extensions: vec![ext.clone()], ..Options::default() }).unwrap();
        assert!(py.module.contains("members={\"Post\": (\"example.language\",)}"), "{}", py.module);
        ext.members.language = "typescript".into();
        ext.members.query_set = "taggedQuerySet".into();
        ext.members.bound_query_set = "taggedBoundQuerySet".into();
        let ts = typescript::generate_with(&ir, &schema, "schema.prisma", "@ufstack/monorm", &Options { extensions: vec![ext], ..Options::default() }).unwrap();
        assert!(ts.contains("members: { \"Post\": [\"example.language\"] }"), "{ts}");
    }

    #[test]
    fn typescript_query_sets_accept_subpaths_and_dollar_exports() {
        let (ir, schema) = schema();
        for (module, export) in [("#app/queries", "Q"), ("./queries.js", "$Q$"), ("#app/queries", "default")] {
            let options = Options { query_sets: [("Post".into(), format!("{module}#{export}"))].into(), ..Options::default() };
            let ts = typescript::generate_with(&ir, &schema, "s", "@ufstack/monorm", &options).unwrap();
            assert!(ts.contains(&format!("import * as _q0 from \"{module}\";")));
            assert!(ts.contains(&format!("useQuerySet(Post, () => _q0.{export});")));
            assert!(ts.contains(&format!("readonly queries: _q0.{export};")));
        }
        for target in ["#Q", "app#", "app#1Q", "app#bad-name"] {
            let options = Options { query_sets: [("Post".into(), target.into())].into(), ..Options::default() };
            assert!(typescript::generate_with(&ir, &schema, "s", "@ufstack/monorm", &options).is_err());
        }
    }

    #[test]
    fn non_null_group_with_a_nullable_middle_level_is_not_nullable() {
        let src = "type Geo {\n  lat Float\n}\n\ntype Wrap {\n  inner Geo?\n}\n\ntype Tagged {\n  tag String\n  inner Geo?\n}\n\nmodel S {\n  id Int @id\n  w Wrap\n  t Tagged?\n}\n";
        let ir = crate::dsl::compile(src, None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let py = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
        assert!(py.contains("    w: f.Nested[Wrap, _WrapRef]\n"), "{py}");
        assert!(py.contains("    t: f.Nested[Tagged | None, _TaggedRef]\n"), "{py}");
        let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
        assert!(ts.contains("  readonly w: Wrap;\n"), "{ts}");
        assert!(ts.contains("  readonly t: Tagged | null;\n"), "{ts}");
    }

    #[test]
    fn client_defaults_make_insert_fields_optional() {
        let ir = crate::dsl::compile("model A {\n id String @id @client_default(uuid())\n name String\n}", None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let py = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
        assert!(py.contains("    id: NotRequired[str]\n    name: str\n"), "{py}");
        let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
        assert!(ts.contains("  id?: In<string>;\n  name: In<string>;\n"), "{ts}");
    }

    #[test]
    fn pyi_imports_only_the_names_it_uses() {
        let ir = crate::dsl::compile("model A {\n id Int @id\n}", None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let py = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
        for name in ["Sequence", "NestedRef", "NestedValue"] {
            assert!(!py.contains(name), "{name} in {py}");
        }
        let src = "type Geo {\n  lat Float\n  tags String[]\n}\n\nmodel S {\n  id Int @id\n  g Geo\n}\n";
        let ir = crate::dsl::compile(src, None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let py = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
        assert!(py.contains("from collections.abc import Iterable, Sequence\n"), "{py}");
        assert!(py.contains("Model, NestedRef, NestedValue, QuerySet"), "{py}");
    }

    #[test]
    fn value_comment_names_the_type_without_a_wrong_article() {
        let src = "type Address {\n  city String\n}\n\nmodel S {\n  id Int @id\n  a Address\n}\n";
        let ir = crate::dsl::compile(src, None).unwrap();
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
        assert!(ts.contains("/** Immutable `Address` value, compared with `equals()`. */"), "{ts}");
        assert!(!ts.contains("A `Address`"), "{ts}");
    }

    const TEST_ADAPTER: &str = "acme.reference.v1";

    fn adapter_ir() -> (crate::ir::SchemaIr, crate::schema::Schema) {
        use crate::behavior::{FieldAdapter, SCHEMA_CONTRACT};
        let mut ir = crate::dsl::compile("model Report {\n id Int @id\n file Json?\n}\nmodel Plain {\n id Int @id\n}", None).unwrap();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        ir.behavior.field_adapters.push(FieldAdapter { model: "Report".into(), field: "file".into(), adapter: TEST_ADAPTER.into(), options: serde_json::json!({"storage": "reports"}), null_only: false });
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        (ir, schema)
    }

    fn adapter_extension(language: &str) -> ExtensionCode {
        use monorm::extension::{AdapterRuntime, ModuleFunction};
        let python = language == "python";
        let runtime = AdapterRuntime {
            adapter: TEST_ADAPTER.into(),
            install: "install".into(),
            module: "acme_runtime".into(),
            imports: vec![if python { "from acme_runtime import Ref, Reg, Up".into() } else { "import type { Ref, Reg, Up } from \"acme-runtime\";".into() }],
            value: "Ref".into(),
            input: "Ref | Up".into(),
            members: vec![if python { "def {field}_url(self) -> str: ...".into() } else { "{field}Url(): string;".into() }],
            methods: vec![if python { "{field}_url".into() } else { "{field}Url".into() }],
            module_functions: vec![ModuleFunction { name: "configure_acme".into(), method: "configure".into(), stub: if python { "(registry: Reg) -> None".into() } else { "(registry: Reg) => void".into() } }],
            resolve: None,
        };
        ExtensionCode {
            runtime_module: None,
            members: monorm::extension::LanguageMembers { extension: "acme.runtime".into(), version: "1.0.0".into(), language: language.into(), field_adapters: vec![runtime], ..Default::default() },
            attributes: vec![],
            files: vec![],
        }
    }

    #[test]
    fn adapter_runtime_data_drives_the_generated_code() {
        let (ir, schema) = adapter_ir();
        let options = Options { extensions: vec![adapter_extension("python")], ..Options::default() };
        let py = python::generate_with(&ir, &schema, "report.prisma", &options).unwrap();
        assert!(py.module.contains("from acme_runtime import install as _fa0"), "{}", py.module);
        assert!(py.module.contains("adapter_group_add(_FK0, _fa0(_models[\"Report\"], {\"file\": ({\"storage\": \"reports\"}, True)}))"), "{}", py.module);
        assert!(py.module.contains("def configure_acme(*args, **kwargs):") && py.module.contains("adapter_group_call(_FK0, \"configure\", args, kwargs)"));
        assert!(py.stub.contains("from acme_runtime import Ref, Reg, Up") && py.stub.contains("def configure_acme(registry: Reg) -> None: ..."), "{}", py.stub);
        assert!(py.stub.contains("def file_url(self) -> str: ...") && py.stub.contains("file: f.Json[Ref | None]"), "{}", py.stub);
        assert!(py.stub.contains("file: NotRequired[Ref | Up | None]"), "{}", py.stub);
        let options = Options { extensions: vec![adapter_extension("typescript")], ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "report.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("import { install as _fa0 } from \"acme_runtime\";"), "{ts}");
        assert!(ts.contains("_fa0(models[\"Report\"]!, new Map([[\"file\", { options: {\"storage\":\"reports\"}, nullable: true }]]))"), "{ts}");
        assert!(ts.contains("export const configure_acme: (registry: Reg) => void = (...args) =>"), "{ts}");
        assert!(ts.contains("fileUrl(): string;") && ts.contains("readonly file: Ref | null;") && ts.contains("file?: Ref | Up | null"), "{ts}");
    }

    fn resolving_extension(language: &str) -> ExtensionCode {
        let mut ext = adapter_extension(language);
        let runtime = &mut ext.members.field_adapters[0];
        runtime.value = "{class}".into();
        runtime.input = "{class} | bytes".into();
        runtime.resolve = Some(monorm::extension::AdapterResolve { option: "message".into(), setting: "acme".into() });
        ext
    }

    fn resolving_ir(message: &str) -> (crate::ir::SchemaIr, crate::schema::Schema) {
        let (mut ir, _) = adapter_ir();
        ir.behavior.field_adapters[0].options = serde_json::json!({"message": message});
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        (ir, schema)
    }

    fn settings_of(text: &str) -> crate::settings::Settings {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("monorm-codegen-settings-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("monorm.toml"), text).unwrap();
        let settings = crate::settings::Settings::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        settings
    }

    #[test]
    fn an_adapter_that_resolves_a_class_imports_its_module_and_passes_module_and_symbol() {
        let settings = settings_of("[acme.python]\n\"shop\" = \"shop_pb2\"\n\"shop.inner\" = \"inner_pb2\"\n[acme.typescript]\n\"shop\" = \"./gen/shop_pb.js\"\n");
        let (ir, schema) = resolving_ir("shop.Order");
        let options = Options { extensions: vec![resolving_extension("python")], settings: settings.clone(), ..Options::default() };
        let py = python::generate_with(&ir, &schema, "report.prisma", &options).unwrap();
        assert!(py.module.contains("import shop_pb2 as _pm0"), "{}", py.module);
        assert!(py.module.contains("{\"file\": ({\"message\": \"shop.Order\", \"module\": _pm0, \"symbol\": \"Order\"}, True)}"), "{}", py.module);
        assert!(py.stub.contains("import shop_pb2 as _pm0") && py.stub.contains("file: f.Json[_pm0.Order | None]"), "{}", py.stub);
        assert!(py.stub.contains("file: NotRequired[_pm0.Order | bytes | None]"), "{}", py.stub);
        let options = Options { extensions: vec![resolving_extension("typescript")], settings: settings.clone(), ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "report.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("import * as _pm0 from \"./gen/shop_pb.js\";"), "{ts}");
        assert!(ts.contains("options: {\"message\":\"shop.Order\", module: _pm0, symbol: \"Order\"}"), "{ts}");
        assert!(ts.contains("readonly file: _pm0.Order | null;"), "{ts}");
        // The longest package wins; a nested message joins its path with `_` in TypeScript only.
        let (ir, schema) = resolving_ir("shop.inner.Line.Part");
        let options = Options { extensions: vec![resolving_extension("python")], settings: settings.clone(), ..Options::default() };
        let py = python::generate_with(&ir, &schema, "report.prisma", &options).unwrap();
        assert!(py.module.contains("import inner_pb2 as _pm0") && py.module.contains("\"symbol\": \"Line.Part\""), "{}", py.module);
    }

    #[test]
    fn a_class_without_a_package_entry_is_an_error_that_names_the_setting() {
        let (ir, schema) = resolving_ir("shop.Order");
        for (language, settings) in [("python", settings_of("[acme.typescript]\n\"shop\" = \"x\"\n")), ("typescript", settings_of("[acme.python]\n\"other\" = \"x\"\n")), ("python", crate::settings::Settings::default())] {
            let options = Options { extensions: vec![resolving_extension(language)], settings, ..Options::default() };
            let error = if language == "python" { python::generate_with(&ir, &schema, "r", &options).err() } else { typescript::generate_with(&ir, &schema, "r", "@ufstack/monorm", &options).err() }.unwrap();
            assert!(error.contains("Report.file") && error.contains("shop.Order") && error.contains(&format!("acme.{language}")), "{error}");
        }
        let options = Options { extensions: vec![resolving_extension("python")], settings: settings_of("[acme.python]\n\"shop\" = 3\n"), ..Options::default() };
        assert!(python::generate_with(&ir, &schema, "r", &options).err().unwrap().contains("must be a string"));
    }

    #[test]
    fn a_proxy_with_a_copied_adapter_record_gets_the_members_and_the_install() {
        use crate::behavior::{FieldAdapter, SCHEMA_CONTRACT};
        let mut ir = crate::dsl::compile("model Report {\n id Int @id\n file Json?\n}\nmodel ReportView {\n id Int @id\n file Json?\n}", None).unwrap();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        for model in ["Report", "ReportView"] {
            ir.behavior.field_adapters.push(FieldAdapter { model: model.into(), field: "file".into(), adapter: TEST_ADAPTER.into(), options: serde_json::json!({"storage": "reports"}), null_only: false });
        }
        let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
        let options = Options { extensions: vec![adapter_extension("python")], ..Options::default() };
        let py = python::generate_with(&ir, &schema, "report.prisma", &options).unwrap();
        for model in ["Report", "ReportView"] {
            assert!(py.module.contains(&format!("_fa0(_models[\"{model}\"], {{\"file\": ({{\"storage\": \"reports\"}}, True)}})")), "{}", py.module);
        }
        assert_eq!(py.stub.matches("def file_url(self) -> str: ...").count(), 2, "{}", py.stub);
        let options = Options { extensions: vec![adapter_extension("typescript")], ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "report.prisma", "@ufstack/monorm", &options).unwrap();
        assert_eq!(ts.matches("fileUrl(): string;").count(), 2, "{ts}");
    }

    #[test]
    fn a_child_model_has_the_adapter_types_of_its_parent_and_no_install_of_its_own() {
        let field = |name: &str, ty: &str, pk: bool| serde_json::json!({"name": name, "column": name, "type": ty, "primary_key": pk, "nullable": !pk});
        let parent = serde_json::json!({"name": "Report", "table": "reports", "fields": [field("id", "int", true), field("file", "json", false)]});
        let to_parent = serde_json::json!([{"name": "report", "kind": "one", "target": "Report", "from": "id", "to": "id", "foreign_key": true}]);
        let child = |fields: Vec<serde_json::Value>| serde_json::json!({"name": "Invoice", "table": "invoices", "fields": fields, "relations": to_parent});
        let own = vec![field("id", "int", true), field("cover", "json", false)];
        let adapter = |model: &str, field: &str| serde_json::json!({"model": model, "field": field, "adapter": TEST_ADAPTER, "options": {"storage": "reports"}});
        let value = serde_json::json!({
            "models": [parent, child([own.clone(), vec![field("file", "json", false)]].concat())],
            "behavior": {
                "schema_contract": crate::behavior::SCHEMA_CONTRACT, "schema_contract_minor": 6,
                "storage": {"models": [parent, child(own)]},
                "field_storage": [{"model": "Invoice", "field": "file", "owner": "Report", "column": "file"}],
                "owner_links": [{"child": "Invoice", "parent": "Report", "child_key": "id", "parent_key": "id"}],
                "field_adapters": [adapter("Report", "file"), adapter("Invoice", "cover")],
            },
        });
        let ir: crate::ir::SchemaIr = serde_json::from_value(value).unwrap();
        let schema = crate::schema::Schema::from_ir(ir.clone()).unwrap();
        let options = Options { extensions: vec![adapter_extension("python")], ..Options::default() };
        let py = python::generate_with(&ir, &schema, "report.prisma", &options).unwrap();
        assert!(py.module.contains("_models[\"Invoice\"], {\"cover\": ({\"storage\": \"reports\"}, True)})"), "{}", py.module);
        assert_eq!(py.stub.matches("file: f.Json[Ref | None]").count(), 2, "{}", py.stub);
        assert_eq!(py.stub.matches("def file_url(self)").count(), 1, "{}", py.stub);
        assert_eq!(py.stub.matches("cover: NotRequired[Ref | Up | None]").count(), py.stub.matches("cover: NotRequired[").count(), "{}", py.stub);
        let options = Options { extensions: vec![adapter_extension("typescript")], ..Options::default() };
        let ts = typescript::generate_with(&ir, &schema, "report.prisma", "@ufstack/monorm", &options).unwrap();
        assert!(ts.contains("_fa0(models[\"Invoice\"]!, new Map([[\"cover\", { options: {\"storage\":\"reports\"}, nullable: true }]]))"), "{ts}");
        assert_eq!(ts.matches("readonly file: Ref | null;").count(), 2, "{ts}");
        assert_eq!(ts.matches("fileUrl(): string;").count(), 1, "{ts}");
        let attach = ts.split("export interface InvoiceAttach {").nth(1).unwrap().split('}').next().unwrap();
        assert!(attach.contains("cover?: Ref | Up | null;"), "{attach}");
    }

    #[test]
    fn a_schema_without_adapter_records_emits_no_adapter_code() {
        let (_, schema) = schema();
        let ir = crate::dsl::compile("model Plain {\n id Int @id\n data Json?\n}", None).unwrap();
        let options = Options { extensions: vec![adapter_extension("python")], ..Options::default() };
        assert!(!python::generate_with(&ir, &schema, "plain", &options).unwrap().module.contains("_fa0"));
        let options = Options { extensions: vec![adapter_extension("typescript")], ..Options::default() };
        assert!(!typescript::generate_with(&ir, &schema, "plain", "@ufstack/monorm", &options).unwrap().contains("_fa0"));
    }

    #[test]
    fn a_record_without_a_runtime_entry_names_model_field_and_adapter() {
        let (ir, schema) = adapter_ir();
        let python = python::generate_with(&ir, &schema, "report.prisma", &Options::default()).err().unwrap();
        let typescript = typescript::generate_with(&ir, &schema, "report.prisma", "@ufstack/monorm", &Options::default()).err().unwrap();
        for (language, error) in [("python", python), ("typescript", typescript)] {
            assert!(error.contains("Report.file") && error.contains(TEST_ADAPTER) && error.contains(language), "{error}");
        }
    }

    #[test]
    fn an_adapter_method_that_collides_with_a_field_fails_in_each_language_form() {
        for (language, field) in [("python", "file_url"), ("typescript", "fileUrl")] {
            let mut ir = crate::dsl::compile(&format!("model Report {{\n id Int @id\n file Json?\n {field} Int?\n}}"), None).unwrap();
            ir.behavior.schema_contract = crate::behavior::SCHEMA_CONTRACT;
            ir.behavior.field_adapters.push(monorm::extension::FieldAdapter { model: "Report".into(), field: "file".into(), adapter: TEST_ADAPTER.into(), options: serde_json::json!({"storage": "reports"}), null_only: false });
            let schema = crate::schema::Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
            let options = Options { extensions: vec![adapter_extension(language)], ..Options::default() };
            let error = if language == "python" {
                python::generate_with(&ir, &schema, "report.prisma", &options).err().unwrap()
            } else {
                typescript::generate_with(&ir, &schema, "report.prisma", "@ufstack/monorm", &options).err().unwrap()
            };
            assert!(error.contains(field), "{language}: {error}");
        }
    }
}

