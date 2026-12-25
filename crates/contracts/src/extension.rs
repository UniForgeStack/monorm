//! Declarations are setup data. Native execution consumes resolved host identities.
use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use crate::ir::{ColType, SchemaIr, ValueType};
pub use crate::version::ContractVersion;

/// The IR records. A library of the same major and a lower or equal minor fits.
pub const SCHEMA_CONTRACT_VERSION: ContractVersion = ContractVersion::new(5, 22);
/// The C ABI that `monorm::extension!` writes.
pub const ABI_VERSION: ContractVersion = ContractVersion::new(0, 2);
/// The stamps of an IR and an artifact keep the major only.
pub const SCHEMA_CONTRACT: u32 = SCHEMA_CONTRACT_VERSION.major as u32;
/// The version of `monorm.ext` / `monorm/ext`, the host module that extension language code imports.
pub const LANGUAGE_CONTRACT: u32 = 1;
/// The languages that an extension can ship code for, as the manifest names them.
pub const LANGUAGES: [&str; 2] = ["python", "typescript"];

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceLocation {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub attribute: String,
    pub model: String,
    pub field: Option<String>,
    /// The declared type of the field a field attribute is on, as written: `Tag[]`, `Taggable?`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_type: Option<String>,
    pub arguments: BTreeMap<String, serde_json::Value>,
    pub positional: Vec<serde_json::Value>,
    pub location: SourceLocation,
    #[serde(default)]
    pub lowered: bool,
}

impl Declaration {
    /// `file:line:column: <prefix><attribute>: message`; `prefix` is `@` for a field and `@@` for a model attribute.
    pub fn error_with(&self, prefix: &str, message: impl std::fmt::Display) -> String {
        format!("{}:{}:{}: {prefix}{}: {message}", self.location.file, self.location.line, self.location.column, self.attribute)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Requirements {
    /// Models that read and write the table of another model, with an optional fixed row filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_views: Vec<ModelView>,
    /// Checks on the rows that a read returns; a failed check is a warning, never an error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result_checks: Vec<ResultCheck>,
    #[serde(default)]
    pub read_defaults: Vec<ReadDefault>,
    #[serde(default)]
    pub schema_contract: u32,
    /// Zero unless the IR has a 2.1 record. An engine of contract 2.0 reads such an IR only when this is zero.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub schema_contract_minor: u32,
    /// Typed hook bindings that extension passes wrote; the engine calls them through the library.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<HookBinding>,
    /// The data of each extension that has a library, by extension id. Only its `init` reads it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extension_data: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub declarations: Vec<Declaration>,
    /// The extensions that ran as libraries, by id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub packages: BTreeMap<String, PackageStamp>,
    #[serde(default)]
    pub lowered_models: Vec<String>,
    #[serde(default)]
    pub result_fields: Vec<ResultDeclaration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage: Option<PhysicalSchema>,
    #[serde(default)]
    pub field_storage: Vec<FieldStorage>,
    #[serde(default)]
    pub owner_links: Vec<OwnerLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_adapters: Vec<FieldAdapter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_assignments: Vec<crate::writes::WriteAssignment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_rules: Vec<crate::writes::WriteRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delete_rewrites: Vec<crate::writes::DeleteRewrite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_guards: Vec<crate::writes::InstanceGuard>,
    /// Fields that hold a scope value: the insert fills them and a write checks them (contract 5.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scoped_fields: Vec<crate::writes::ScopedField>,
    /// Scope keys that an object of the database reads: the engine sends each as the setting `scope.<key>` (contract 5.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub published_scope_keys: Vec<crate::writes::PublishedScopeKey>,
    /// Records that an extension pass keeps for its language code and for `pull`; the host reads none of them (contract 5.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extension_records: Vec<ExtensionRecord>,
    /// Triggers for a model of an earlier schema batch, which a later batch cannot change: `merge_definition` adds each to that model and drops the list (contract 5.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added_triggers: Vec<AddedTrigger>,
    /// Models that have no table: the fields of each, for the generated types.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub type_models: Vec<crate::ir::TypeModel>,
    /// A model that took the table of another one: `{"User": "MyUser"}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_overrides: BTreeMap<String, String>,
}
fn is_zero(n: &u32) -> bool { *n == 0 }

/// One record of an extension about a model: `kind` names the record type and `data` holds it.
/// Each batch keeps its own records, so schemas that declare the same extension merge.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExtensionRecord {
    pub source: String,
    pub model: String,
    pub kind: String,
    pub data: serde_json::Value,
}

/// A trigger that a later batch adds to the model `model` of an earlier batch.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddedTrigger {
    pub model: String,
    pub trigger: crate::ir::TriggerIr,
}

/// One hook of an extension library, bound to a model and a field.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HookBinding {
    /// The extension that owns the export.
    pub source: String,
    /// The hook point, 1 to 7.
    pub point: u8,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// The id of the export in the manifest of `source`.
    pub export: String,
    /// The fields of the model that the hook reads (point 5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads_context: bool,
}

/// What the IR records about an extension that ran as a library.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PackageStamp {
    pub version: String,
    /// SHA-256 of the raw installed `monorm-extension.toml` bytes (lowercase hex).
    /// Empty only for schemas generated before package locks carried a hash.
    #[serde(default)]
    pub manifest_hash: String,
    /// The passes that ran, in order.
    #[serde(default)]
    pub passes: Vec<String>,
    /// The attribute names of the manifest: a lowered declaration of one of them needs no compiled manifest.
    #[serde(default)]
    pub attributes: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub databases: Vec<String>,
    #[serde(default)]
    pub language_members: BTreeMap<String, LanguageSection>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
}

impl Requirements {
    /// The view ancestors of `model`, nearest first, ending at the root.
    /// `None` when the view sources form a cycle.
    pub fn ancestors<'a>(&'a self, model: &'a str) -> Option<Vec<&'a str>> {
        let mut out = vec![];
        let mut current = model;
        while let Some(view) = self.model_views.iter().find(|v| v.model == current) {
            if view.source == model || out.contains(&view.source.as_str()) { return None; }
            out.push(view.source.as_str());
            current = view.source.as_str();
        }
        Some(out)
    }

    /// The model that `model` derives its fields from: its view source, else its owner-link parent.
    pub fn derived_parent<'a>(&'a self, model: &str) -> Option<&'a str> {
        self.model_views.iter().find(|v| v.model == model).map(|v| v.source.as_str())
            .or_else(|| self.owner_links.iter().find(|l| l.child == model).map(|l| l.parent.as_str()))
    }

    /// The extensions that prepared behavior records for `model`.
    pub fn record_sources<'a>(&'a self, model: &'a str) -> impl Iterator<Item = &'a str> {
        self.read_defaults.iter().filter(move |r| r.model == model).map(|r| r.source.as_str())
            .chain(self.delete_rewrites.iter().filter(move |r| r.model == model).map(|r| r.source.as_str()))
            .chain(self.write_assignments.iter().filter(move |r| r.model == model).map(|r| r.source.as_str()))
            .chain(self.write_rules.iter().filter(move |r| r.model == model).map(|r| r.source.as_str()))
            .chain(self.instance_guards.iter().filter(move |r| r.model == model).map(|r| r.source.as_str()))
            .chain(self.scoped_fields.iter().filter(move |r| r.model == model).map(|r| r.source.as_str()))
    }

    pub fn is_empty(&self) -> bool {
        self.read_defaults.is_empty() && self.model_views.is_empty() && self.result_checks.is_empty() && self.declarations.is_empty() && self.packages.is_empty()
            && self.lowered_models.is_empty() && self.result_fields.is_empty() && self.storage.is_none() && self.field_storage.is_empty() && self.owner_links.is_empty() && self.field_adapters.is_empty()
            && self.write_rules.is_empty() && self.write_assignments.is_empty() && self.delete_rewrites.is_empty() && self.instance_guards.is_empty() && self.scoped_fields.is_empty() && self.published_scope_keys.is_empty() && self.extension_records.is_empty() && self.added_triggers.is_empty() && self.type_models.is_empty() && self.model_overrides.is_empty() && self.schema_contract == 0
            && self.schema_contract_minor == 0 && self.hooks.is_empty() && self.extension_data.is_empty()
    }
}

/// The model views of one root, split by whether the model of the view holds a field.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ViewsKeeping {
    /// The views whose model holds the field.
    pub keeping: Vec<String>,
    /// The views whose model lacks the field; the caller decides whether that is an error or a skip.
    pub lacking: Vec<String>,
}

/// The views of `root`, split by whether their model holds `field`. A view for which `has_record` is true is in neither list.
/// The function only selects: the caller builds and pushes its own records, for the views in `keeping`.
pub fn views_keeping(ir: &SchemaIr, root: &str, field: &str, has_record: impl Fn(&str) -> bool) -> ViewsKeeping {
    let mut split = ViewsKeeping::default();
    for view in ir.behavior.model_views.iter().filter(|v| v.root == root && !has_record(&v.model)) {
        let holds = ir.models.iter().find(|m| m.identity() == view.model).is_some_and(|m| m.fields.iter().any(|f| f.name == field));
        if holds { split.keeping.push(view.model.clone()) } else { split.lacking.push(view.model.clone()) }
    }
    split
}

/// A build-selected binding codec identity, never a provider or import path.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FieldAdapter {
    pub model: String,
    pub field: String,
    pub adapter: String,
    /// Configuration for the language runtime of the adapter; the core never reads it, and the code generator writes it into the generated code unchanged.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub options: serde_json::Value,
    /// The stored bytes mean nothing to the database: a query may test the field for null and select it, and no more. Schema contract 5.3.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub null_only: bool,
}

/// Names the host runtimes give meaning to on models and instances.
pub const RESERVED_MEMBERS: [&str; 14] =
    ["objects", "qs", "_meta", "DoesNotExist", "MultipleObjectsReturned", "pk", "update", "delete", "refresh", "load", "toJSON", "constructor", "toString", "then"];

/// Reject an adapter field whose generated operations (`names`) collide with a model member.
pub fn check_adapter_methods(model: &crate::ir::ModelIr, names: &[String]) -> Result<(), String> {
    for method in names {
        let taken = |name: &str| name == method || camel(name) == *method;
        if RESERVED_MEMBERS.contains(&method.as_str()) || model.fields.iter().any(|f| taken(&f.name)) || model.relations.iter().any(|r| taken(&r.name)) {
            return Err(format!("{}.{method}: generated adapter method collides with a model member", model.name));
        }
    }
    Ok(())
}

/// Expands a runtime template for `field`: Python `{field}` is the field name; TypeScript `{field}` is its camel form and `{Field}` the same with a capital first letter.
pub fn expand_adapter_template(template: &str, language: &str, field: &str) -> String {
    if language != "typescript" { return template.replace("{field}", field); }
    let lower = camel(field);
    let mut chars = lower.chars();
    let upper: String = chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default();
    template.replace("{field}", &lower).replace("{Field}", &upper)
}

/// `author_id` -> `authorId`: an underscore after a letter or digit is dropped and the
/// next letter or digit upper-cased (leading and trailing underscores stay).
pub fn camel(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '_' && i > 0 && chars[i - 1].is_ascii_alphanumeric() {
            let mut j = i;
            while j < chars.len() && chars[j] == '_' {
                j += 1;
            }
            if j < chars.len() && chars[j].is_ascii_alphanumeric() {
                out.extend(chars[j].to_uppercase());
                i = j + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Validate field codec shapes once, before usable models are published.
pub fn validate_field_adapters(ir: &SchemaIr) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for adapter in &ir.behavior.field_adapters {
        let model = ir.models.iter().find(|m| m.identity() == adapter.model)
            .ok_or_else(|| format!("unknown field adapter model {}", adapter.model))?;
        let field = model.fields.iter().find(|f| f.name == adapter.field)
            .ok_or_else(|| format!("{}.{}: unknown adapter field", adapter.model, adapter.field))?;
        if !matches!(field.ty, ColType::Json | ColType::Bytes) || field.array || field.enum_name.is_some() {
            return Err(format!("{}.{}: field adapters require a scalar Json or Bytes field", adapter.model, adapter.field));
        }
        if adapter.null_only && field.ty != ColType::Bytes {
            return Err(format!("{}.{}: null_only needs a Bytes field", adapter.model, adapter.field));
        }
        if !seen.insert((&adapter.model, &adapter.field)) || adapter.adapter.is_empty() {
            return Err(format!("{}.{}: duplicate/empty field adapter", adapter.model, adapter.field));
        }
    }
    Ok(())
}

/// A model that reads and writes the table of its `root`, with fields taken from its `source`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModelView {
    pub model: String,
    /// The nearest parent: the model whose fields this one keeps.
    pub source: String,
    /// The model that owns the table.
    pub root: String,
    /// Reads, joins, updates and deletes through the view see only these rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_filter: Option<RowFilter>,
    /// Inserts go to this table instead of the table of the root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insert_table: Option<String>,
}

/// The rows of `field` that a view keeps. The core builds the SQL literal from `values` at `define()`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RowFilter {
    pub field: String,
    /// Enum member names when `field` is an enum field, else the values as text.
    pub values: Vec<String>,
}

/// A warning check on the rows of one model. `code` names the check in the warning.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResultCheck {
    pub model: String,
    pub field: String,
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub non_null: bool,
    /// Enum member names that the field may hold. None means no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed: Option<Vec<String>>,
    pub code: String,
}

/// Setup contribution connecting a logical field to one physical owner.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FieldStorage {
    pub model: String,
    pub field: String,
    pub owner: String,
    pub column: String,
}
/// Shared-identity owner edge. Each child has at most one parent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OwnerLink {
    pub child: String,
    pub parent: String,
    pub child_key: String,
    pub parent_key: String,
}
#[derive(Clone, Copy, Debug)]
pub struct PreparedOwnerLink {
    pub child: OwnerId,
    pub parent: OwnerId,
    pub child_key: usize,
    pub parent_key: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResultDeclaration {
    pub model: String,
    pub field: String,
    pub dependencies: Vec<String>,
}

/// A database rule that `pull` reads as a model attribute instead of a `// gap:` line, and that the first migration
/// after `baseline` drops when the triggers of the extension replace it (see `TriggerIr::replaces_rule`).
/// A pattern is the rule text as PostgreSQL deparses it, with the placeholders `{rule}`, `{table}`, `{column}` and `{key}`:
/// each names one identifier, and the same placeholder must match the same identifier. `{key}` must be the single
/// primary key column of the table, and `{column}` a nullable timestamp column. A rule that matches no pattern stays a gap.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RuleClaim {
    /// The model attribute that `pull` writes, with the column as its field name: `@@<attribute>("<field>", <rule_argument>: "<rule>")`;
    /// `map: "<column>"` is added when the database column name differs from the field name.
    pub attribute: String,
    /// The argument of the attribute that carries the rule name.
    pub rule_argument: String,
    pub patterns: Vec<String>,
}

/// Database objects that an attribute of this extension makes, so `pull` writes the attribute and leaves the objects out
/// (schema contract 5.3). The host matches names only and knows no extension.
/// A name is a pattern with placeholders such as `{table}`: each matches one or more identifier characters, and the same
/// placeholder matches the same text everywhere in one claim. `{table}` is the table that gets the attribute. A claim matches
/// a table when each of its `triggers`, `indexes` and `columns` exists on it and each of its `tables` exists; a claim that
/// matches only in part is not used, and the objects stay as the database shows them. Every claim that matches applies, in manifest
/// order, and a claim can match one table more than once (two trackers of one table); an object is in one match only, so claims of
/// one attribute are alternative forms that do not exclude each other. A placeholder takes the first name that fits and the host does
/// not try another name when a later pattern fails, so such a claim does not match that table. `pull` then compares the database
/// with the schema, and falls back to the pull without claims when a difference is left.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObjectClaim {
    /// The model attribute that `pull` writes, with `arguments` in this order.
    pub attribute: String,
    /// Each argument is text with placeholders. `{x:field}` is the field of the column named by `x`, `{x:pascal}` the name `x` as a type name,
    /// `{x:claimed}` the field name that the attribute gives the claimed column `x`, and `{x:map}` the argument `map: "<x>"` when that field name differs from the column. An argument that expands to nothing is left out.
    #[serde(default)]
    pub arguments: Vec<String>,
    /// Triggers of the table; each one is left out of the schema, with the function that only it calls.
    #[serde(default)]
    pub triggers: Vec<String>,
    /// Indexes of the table; each one is left out.
    #[serde(default)]
    pub indexes: Vec<String>,
    /// Columns of the table that the attribute adds; each one is left out, with the foreign keys that use only such columns.
    #[serde(default)]
    pub columns: Vec<String>,
    /// Check constraints of the table that the attribute adds; each one is left out when it exists.
    #[serde(default)]
    pub checks: Vec<String>,
    /// Tables, other than the table of the attribute, that the attribute makes; each one is left out.
    #[serde(default)]
    pub tables: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub schema_contract: ContractVersion,
    /// The C ABI of the library. Only the manifest of a library has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi: Option<ContractVersion>,
    /// The library file name; the loader adds the platform prefix and suffix when the name has no extension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    #[serde(default)]
    pub dependencies: BTreeMap<String, String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub languages: Vec<String>,
    pub databases: Vec<String>,
    #[serde(default)]
    pub attributes: Vec<Attribute>,
    /// Database rules that `pull` reads as one of the attributes of this extension (schema contract 5.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_claims: Vec<RuleClaim>,
    /// Tables, columns, indexes and triggers that `pull` reads as one of the attributes of this extension (schema contract 5.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_claims: Vec<ObjectClaim>,
    #[serde(default)]
    pub passes: Vec<Pass>,
    #[serde(default)]
    pub exports: Vec<Export>,
    /// The `monorm.ext` version that the language code needs; required when a language section exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_contract: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<LanguageSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typescript: Option<LanguageSection>,
}
impl Manifest {
    /// The contract versions against this engine; the error names both versions.
    pub fn check_contracts(&self) -> Result<(), String> {
        self.schema_contract.check("schema contract", SCHEMA_CONTRACT_VERSION, &self.id)?;
        match self.abi {
            Some(abi) => abi.check("ABI", ABI_VERSION, &self.id),
            None => Err(format!("{}: a manifest needs `abi`", self.id)),
        }
    }

    /// The language section of `language` (`python` or `typescript`).
    pub fn language_section(&self, language: &str) -> Option<&LanguageSection> {
        match language { "python" => self.python.as_ref(), "typescript" => self.typescript.as_ref(), _ => None }
    }
    /// The languages with a section, in manifest order.
    pub fn language_sections(&self) -> impl Iterator<Item = (&'static str, &LanguageSection)> {
        LANGUAGES.into_iter().filter_map(|l| self.language_section(l).map(|s| (l, s)))
    }
}

/// The code that an extension ships for one language.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageSection {
    /// The source directory, relative to the extension crate. Empty when the runtime is an installed package that `field_adapters` names.
    #[serde(default)]
    pub source: String,
    /// The export that adds query-set members: a `QuerySet` subclass in Python, a mixin function in TypeScript. Empty only when `field_adapters` is not.
    #[serde(default)]
    pub query_set: String,
    /// The export that adds instance members. Empty only when `field_adapters` is not.
    #[serde(default)]
    pub instance: String,
    /// Optional export for the bound query set (`monorm.of(objs)`): a `BoundQuerySet` subclass in Python, a mixin function in TypeScript, whose members keep "at most one row per bound object". Its members are a subset of the `query_set` members; empty means none.
    #[serde(default)]
    pub bound_query_set: String,
    /// The host members that the extension replaces; every other name collision is an error.
    #[serde(default)]
    pub overrides: Vec<String>,
    /// The language runtimes of the field adapters that this extension binds.
    #[serde(default)]
    pub field_adapters: Vec<AdapterRuntime>,
    /// Runtime dependencies of the built package: a list of requirements in Python, a map of names to ranges in TypeScript.
    #[serde(default, skip_serializing_if = "Dependencies::is_empty")]
    pub dependencies: Dependencies,
    /// npm subpath exports of the built package (TypeScript only): a subpath such as `./model` to the compiled file, such as `model.js`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exports: BTreeMap<String, String>,
}

/// The `dependencies` of a language section; the package builder checks the shape that its language needs.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Dependencies {
    List(Vec<String>),
    Map(BTreeMap<String, String>),
}

impl Default for Dependencies {
    fn default() -> Self { Dependencies::List(Vec::new()) }
}

impl Dependencies {
    pub fn is_empty(&self) -> bool {
        match self { Dependencies::List(l) => l.is_empty(), Dependencies::Map(m) => m.is_empty() }
    }
}

impl LanguageSection {
    /// The keys that only the package builder reads, against the shape of `language`.
    pub fn check_package_keys(&self, language: &str) -> Result<(), String> {
        match (language, &self.dependencies) {
            ("python", Dependencies::Map(m)) if !m.is_empty() => return Err("python.dependencies must be a list of requirements".into()),
            ("typescript", Dependencies::List(l)) if !l.is_empty() => return Err("typescript.dependencies must be a table of package names to ranges".into()),
            _ => {}
        }
        if language != "typescript" && !self.exports.is_empty() {
            return Err(format!("{language}.exports is not allowed; only typescript has subpath exports"));
        }
        for (subpath, file) in &self.exports {
            let relative = file.strip_suffix(".js").filter(|f| !f.is_empty() && !f.starts_with('/') && !f.split('/').any(|p| p.is_empty() || p == ".."));
            if !subpath.starts_with("./") || subpath.len() < 3 || relative.is_none() {
                return Err(format!("typescript.exports entry {subpath:?} = {file:?}: use a subpath like \"./model\" and a compiled file like \"model.js\" inside the package"));
            }
        }
        Ok(())
    }
}

/// The language runtime of one field adapter: what the generated code imports, calls, types and re-exports.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdapterRuntime {
    /// The adapter id, equal to `FieldAdapter.adapter`.
    pub adapter: String,
    /// The export of the runtime module that the generated code calls once for each model with such a field.
    pub install: String,
    /// The module of the runtime. Empty: the module of the language section (`--extension-module` or the derived one).
    #[serde(default)]
    pub module: String,
    /// The stub import lines (Python `.pyi`, TypeScript type imports).
    #[serde(default)]
    pub imports: Vec<String>,
    /// The field value type; a nullable field gets `| None` (Python) or `| null` (TypeScript).
    pub value: String,
    /// The input type for create and update. Empty: `value`.
    #[serde(default)]
    pub input: String,
    /// Member stub templates, one per member, with `{field}` (and `{Field}` in TypeScript).
    #[serde(default)]
    pub members: Vec<String>,
    /// The method name templates for the collision check.
    #[serde(default)]
    pub methods: Vec<String>,
    /// Functions that the generated module defines as a call of `method` on each install result.
    #[serde(default)]
    pub module_functions: Vec<ModuleFunction>,
    /// The generator finds the user's class for a field from a name in the options. `value` and `input` write it as `{class}`,
    /// and the options that the generated code passes to the runtime gain `module` (the imported module) and `symbol` (the class name in it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolve: Option<AdapterResolve>,
}

/// Where the class of an adapter field comes from: the option that names it, and the project setting that maps its package to a module.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdapterResolve {
    /// The key of `FieldAdapter.options` that holds the dotted name, for example `pkg.sub.Message`.
    pub option: String,
    /// The settings section of the extension. Its `<language>` table maps a package (the dotted prefix of the name) to a module.
    pub setting: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModuleFunction {
    pub name: String,
    pub method: String,
    /// The stub signature. Python: the parameters and the return type, `(registry: Registry) -> None`.
    /// TypeScript: the function type, `(registry: Registry) => void`.
    pub stub: String,
}

impl AdapterRuntime {
    /// The method names of this runtime for `field`.
    pub fn method_names(&self, language: &str, field: &str) -> Vec<String> {
        self.methods.iter().map(|m| expand_adapter_template(m, language, field)).collect()
    }
}

/// What the artifact records about the language code of one extension and language.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LanguageMembers {
    pub extension: String,
    pub version: String,
    pub language: String,
    pub query_set: String,
    pub instance: String,
    /// Member names that the query-set class and the instance class add, sorted.
    pub query_set_members: Vec<String>,
    pub instance_members: Vec<String>,
    /// The export of the bound query set, empty when the extension has none, and its member names, sorted.
    #[serde(default)]
    pub bound_query_set: String,
    #[serde(default)]
    pub bound_query_set_members: Vec<String>,
    pub overrides: Vec<String>,
    #[serde(default)]
    pub field_adapters: Vec<AdapterRuntime>,
    /// SHA-256 of the embedded source files (name, length and content of each, in name order).
    pub hash: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Attribute {
    pub name: String,
    pub target: AttributeTarget,
    #[serde(default)]
    pub arguments: BTreeMap<String, Argument>,
    #[serde(default)]
    pub positional: Vec<Argument>,
    /// Contract 5.3: the attribute takes named arguments of any name, each of this kind (`@@attr(shop: shop_id)`).
    /// A name in `arguments` keeps its own kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_arguments: Option<Argument>,
    /// A field attribute only: the DSL type that this attribute owns. A field of that type lowers to a placeholder column that the extension pass replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_type: Option<String>,
    /// `false` on a field attribute: the field is no model member, and lowering keeps only its declaration.
    #[serde(default = "member_default", skip_serializing_if = "is_true")]
    pub member: bool,
    /// A schema that uses this attribute needs model identities.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub identities: bool,
    /// A model attribute only: the model that declares it is a view of the model that its first positional argument names.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub view_source: bool,
    /// A model attribute only: the model that declares it has no table, so it has no model identity.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub no_table: bool,
    /// Contract 5.21, a model attribute only: the schema writes this attribute as `...Name` lines, and its one positional argument takes their names.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub spread: bool,
}
fn member_default() -> bool { true }
fn is_true(b: &bool) -> bool { *b }
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Argument {
    pub kind: ArgumentKind,
    #[serde(default)]
    pub required: bool,
    /// The last positional argument only: it takes any number of values of `kind`.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub variadic: bool,
}
impl Attribute {
    /// The name of the argument of kind `union`; `resolve` allows one.
    pub fn union_argument(&self) -> Option<&str> {
        self.arguments.iter().find(|(_, arg)| arg.kind == ArgumentKind::Union).map(|(name, _)| name.as_str())
    }
    /// The positional argument that describes value `i`.
    pub fn positional_at(&self, i: usize) -> Option<&Argument> {
        self.positional.get(i).or_else(|| self.positional.last().filter(|a| a.variadic))
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArgumentKind {
    String, Integer, Boolean, List, Value,
    TriggerEvents, TriggerCondition,
    /// A schema expression of the default-filter context. The core checks it and passes the engine filter form (JSON); `null` is `"none"`.
    /// A string is the string form of a filter, which the core reads into the same tree.
    Expression,
    /// The name of a declared model (`User`, bare or quoted). The core resolves it to the model identity before any pass runs; an unknown name is an error at the argument (schema contract 5.14).
    Model,
    /// One model name or a list of them; the value keeps its shape and each name becomes an identity (schema contract 5.14).
    ModelList,
    /// A named union of models, as the sorted list of the member identities (schema contract 5.20).
    /// A model attribute writes the bare name of the union. On a field attribute the type of the field is the union, and the core fills the argument.
    Union,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AttributeTarget { Model, Field }
/// The pass phases in run order. A pass orders itself against a pass of another manifest by its phase, never by `after`.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Rewrites the declarations into ordinary models, before any pass reads them (schema contract 5.4).
    Expansion,
    /// Adds fields and models that the logical passes then see.
    Declaration,
    /// Lowers models that stand for other models.
    Logical,
    /// Builds objects on the lowered models.
    Storage,
    /// Writes the behavior records of a model.
    Behavior,
    /// Runs after every `behavior` pass, so the records of those passes exist (schema contract 5.4).
    LateBehavior,
    Validation,
    Generation,
}
impl Phase {
    /// The name that a manifest writes.
    pub fn name(self) -> &'static str {
        match self {
            Phase::Expansion => "expansion", Phase::Declaration => "declaration", Phase::Logical => "logical", Phase::Storage => "storage",
            Phase::Behavior => "behavior", Phase::LateBehavior => "late_behavior", Phase::Validation => "validation", Phase::Generation => "generation",
        }
    }
    /// The phase that runs right after this one.
    pub fn next(self) -> Option<Phase> {
        match self {
            Phase::Expansion => Some(Phase::Declaration), Phase::Declaration => Some(Phase::Logical), Phase::Logical => Some(Phase::Storage),
            Phase::Storage => Some(Phase::Behavior), Phase::Behavior => Some(Phase::LateBehavior), Phase::LateBehavior => Some(Phase::Validation),
            Phase::Validation => Some(Phase::Generation), Phase::Generation => None,
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    pub id: String,
    pub phase: Phase,
    /// Passes of this manifest that run first. A pass of another manifest is ordered by `phase`, and `resolve` refuses its id here.
    #[serde(default)]
    pub after: Vec<String>,
    /// Exclusive effects, e.g. `model.User.field.name.type`: a pass sets one value, so no other pass may claim an overlapping effect.
    #[serde(default)]
    pub effects: Vec<String>,
    /// Additive effects, e.g. `behavior.read_defaults`: a pass adds entries to a per-model list.
    /// Any number of passes may claim one; the pass order (`phase`, `after`, pass id) orders the entries.
    #[serde(default)]
    pub additive: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Export {
    pub id: String,
    /// The hook point, 1 to 7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<u8>,
    /// The type of the value that the hook takes. Points 3, 6 and 7 take none, and then it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<ColType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<ColType>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub schema_contract: u32,
    #[serde(default)]
    pub capabilities: Vec<String>,
}
impl Default for Artifact {
    fn default() -> Self {
        Self { schema_contract: SCHEMA_CONTRACT, capabilities: vec![] }
    }
}

/// Stable resolved positions within an immutable schema snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModelId(pub usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FieldId { pub model: ModelId, pub position: usize }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StorageId { pub owner: OwnerId, pub column: usize }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OwnerId(pub usize);
#[derive(Clone, Debug)]
pub struct ResolvedField {
    pub logical: FieldId,
    pub storage: StorageId,
    pub logical_type: ValueType,
    pub physical_type: ValueType,
}
#[derive(Debug, Clone)]
pub struct ResultField {
    pub field: FieldId,
    pub physical: Option<usize>,
    pub public: bool,
    pub dependencies: Vec<FieldId>,
}
#[derive(Debug, Clone)]
pub struct ResultShape { pub model: ModelId, pub fields: Vec<ResultField> }
#[derive(Debug)]
pub struct QueryContract<'a> {
    pub expression: &'a crate::ir::Expr,
    pub owner: OwnerId,
    pub shape: &'a ResultShape,
}

/// The part of an attribute name before the dot: `acme` for `acme.stamp`.
pub fn attribute_namespace(attribute: &str) -> &str {
    attribute.split_once('.').map_or(attribute, |(namespace, _)| namespace)
}

/// The error for a declaration whose attribute no installed manifest owns.
pub fn unowned_declaration_error(d: &Declaration) -> String {
    let prefix = if d.field.is_some() { "@" } else { "@@" };
    d.error_with("@", format!("not compiled into this artifact and no installed extension owns it; install its package or rebuild with its extension (namespace {prefix}{}.*, see docs/README.md)", attribute_namespace(&d.attribute)))
}

pub fn validate_declarations(ir: &SchemaIr, manifests: &[Manifest], language: Option<&str>) -> Result<(), String> {
    let fail = |d: &Declaration, msg: String| d.error_with("@", msg);
    for d in &ir.behavior.declarations {
        if d.lowered {
            if let Some((id, package)) = ir.behavior.packages.iter().find(|(_, p)| p.attributes.contains(&d.attribute)) {
                validate_package_support(id, package, ir.dialect.name(), language).map_err(|e| fail(d, e))?;
                continue;
            }
        }
        // One name can have a model entry (`@@x`) and a field entry (`@x`).
        let named = || manifests.iter().flat_map(|m| m.attributes.iter().map(move |a| (m, a))).filter(|(_, a)| a.name == d.attribute);
        let found = named().find(|(_, a)| (a.target == AttributeTarget::Field) == d.field.is_some()).or_else(|| named().next());
        let (m, a) = found.ok_or_else(|| unowned_declaration_error(d))?;
        if let Err(e) = m.check_contracts() { return Err(fail(d, e)); }
        if !m.databases.iter().any(|s| s == ir.dialect.name()) {
            return Err(fail(d, format!("{} does not support {}", m.id, ir.dialect.name())));
        }
        if language.is_some_and(|l| !m.languages.iter().any(|s| s == l)) {
            return Err(fail(d, format!("{} does not support this language binding", m.id)));
        }
        if (d.field.is_some()) != (a.target == AttributeTarget::Field) {
            let place = if a.target == AttributeTarget::Field { format!("a field attribute; write @{} on a field", d.attribute) } else { format!("a model attribute; write @@{} in the model block", d.attribute) };
            return Err(fail(d, format!("invalid declaration target: it is {place}")));
        }
        // Only `value` arguments take null and objects, also inside a list.
        fn literal(v: &serde_json::Value) -> bool {
            match v { serde_json::Value::Null | serde_json::Value::Object(_) => false, serde_json::Value::Array(items) => items.iter().all(literal), _ => true }
        }
        let matches = |v: &serde_json::Value, arg: &Argument| match arg.kind {
            ArgumentKind::String => v.is_string(), ArgumentKind::Integer => v.is_i64(),
            ArgumentKind::Boolean => v.is_boolean(), ArgumentKind::List => v.is_array() && literal(v),
            ArgumentKind::Model => v.is_string(),
            // A migration state of an older contract can hold one name.
            ArgumentKind::ModelList | ArgumentKind::Union => v.is_string() || v.as_array().is_some_and(|items| items.iter().all(serde_json::Value::is_string)),
            ArgumentKind::Value | ArgumentKind::Expression | ArgumentKind::TriggerEvents | ArgumentKind::TriggerCondition => true,
        };
        for (name, value) in &d.arguments {
            let arg = a.arguments.get(name).or(a.open_arguments.as_ref()).ok_or_else(|| fail(d, format!("unknown argument {name}")))?;
            if !matches(value, arg) { return Err(fail(d, format!("wrong type for {name}"))); }
        }
        for (name, arg) in &a.arguments {
            if arg.required && !d.arguments.contains_key(name) { return Err(fail(d, format!("missing argument {name}"))); }
        }
        if a.positional.iter().rev().skip(1).any(|arg| arg.variadic) {
            return Err(fail(d, "only the last positional argument can be variadic".into()));
        }
        if d.positional.len() > a.positional.len() && !a.positional.last().is_some_and(|arg| arg.variadic) {
            return Err(fail(d, "too many positional arguments".into()));
        }
        for (i, arg) in a.positional.iter().enumerate() {
            if d.positional.get(i).is_none() && arg.required { return Err(fail(d, format!("missing positional argument {i}"))); }
        }
        for (i, v) in d.positional.iter().enumerate() {
            if !a.positional_at(i).is_some_and(|arg| matches(v, arg)) { return Err(fail(d, format!("wrong type for positional argument {i}"))); }
        }
    }
    Ok(())
}

/// Contract compatibility is checked once at definition, never at materialization.
pub fn check_requirements(ir: &SchemaIr, artifact: &Artifact) -> Result<(), String> {
    validate_field_adapters(ir)?;
    let r = &ir.behavior;
    if !r.is_empty() && r.schema_contract != artifact.schema_contract {
        return Err(format!("schema contract {} unavailable (artifact {}); rebuild native artifact", r.schema_contract, artifact.schema_contract));
    }
    if r.schema_contract_minor > SCHEMA_CONTRACT_VERSION.minor as u32 {
        return Err(format!("schema contract {}.{} is newer than this engine ({SCHEMA_CONTRACT_VERSION}); update the ORM or regenerate the models", r.schema_contract, r.schema_contract_minor));
    }
    if r.storage.is_some() && !artifact.capabilities.iter().any(|c| c == "physical-schema") {
        return Err(format!("physical schema contributions are not compiled into this artifact (capabilities {:?}); rebuild", artifact.capabilities));
    }
    for result in &r.result_fields {
        let hooked = r.hooks.iter().any(|h| h.point == 5 && h.model == result.model && h.field.as_deref() == Some(result.field.as_str()));
        if !hooked {
            return Err(format!("{}.{}: a computed field needs a hook at point 5", result.model, result.field));
        }
    }
    Ok(())
}

fn validate_package_support(id: &str, package: &PackageStamp, database: &str, language: Option<&str>) -> Result<(), String> {
    if !package.databases.iter().any(|d| d == database) {
        return Err(format!("{id}@{} does not support {database}", package.version));
    }
    if language.is_some_and(|l| !package.languages.iter().any(|s| s == l)) {
        return Err(format!("{id}@{} does not support this language binding", package.version));
    }
    Ok(())
}

/// Validate active compiled contributions even when a normalized schema carries no
/// source declarations (e.g. generated code or a matching native specialization).
pub fn validate_requirements(ir: &SchemaIr, manifests: &[Manifest], language: Option<&str>) -> Result<(), String> {
    for (id, package) in &ir.behavior.packages {
        validate_package_support(id, package, ir.dialect.name(), language)?;
    }
    for hook in &ir.behavior.hooks { validate_hook(ir, hook, manifests)?; }
    validate_expression_hooks(ir)
}

/// An expression hook record (`ExprHook`, `ClientDefaultIr::Hook`) needs the binding of its point. A field with an
/// expression default takes no transform or validator, because the value of the expression is not a value that a hook could check.
fn validate_expression_hooks(ir: &SchemaIr) -> Result<(), String> {
    let bound = |point: u8, source: Option<&str>, model: &str, field: &str, export: &str|
        ir.behavior.hooks.iter().any(|h| h.point == point && source.is_none_or(|s| h.source == s) && h.model == model && h.field.as_deref() == Some(field) && h.export == export);
    for a in &ir.behavior.write_assignments {
        let crate::writes::AssignValue::ExprHook { export } = &a.value else { continue };
        if !bound(6, Some(&a.source), &a.model, &a.field, export) {
            return Err(format!("{}.{}: the write assignment from {} runs expression hook {export}, but no point-6 binding names it; bind it to the field", a.model, a.field, a.source));
        }
    }
    for model in &ir.models {
        for field in &model.fields {
            let hook = match &field.client_default {
                Some(crate::ir::ClientDefaultIr::Hook { export }) => {
                    if !bound(7, None, &model.name, &field.name, export) {
                        return Err(format!("{}.{}: the expression default runs hook {export}, but no point-7 binding names it; bind it to the field", model.name, field.name));
                    }
                    true
                }
                Some(crate::ir::ClientDefaultIr::Expr(_)) => true,
                _ => false,
            };
            if hook {
                if let Some(h) = ir.behavior.hooks.iter().find(|h| matches!(h.point, 1 | 2) && h.model == model.identity() && h.field.as_deref() == Some(field.name.as_str())) {
                    return Err(format!("{}.{}: a field with an expression default takes no transform or validator, but {} binds hook {} at point {}", model.name, field.name, h.source, h.export, h.point));
                }
            }
        }
    }
    Ok(())
}

fn col_name(ty: ColType) -> String {
    serde_json::to_value(ty).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_else(|| format!("{ty:?}"))
}

/// The typed values of ABI 0.2 that one column type takes: integers, and strings, travel as one value type each.
pub fn same_value_type(a: ColType, b: ColType) -> bool {
    let family = |t: ColType| match t { ColType::Int | ColType::BigInt => ColType::Int, ColType::String | ColType::Text => ColType::String, t => t };
    family(a) == family(b)
}

/// One hook binding. The model, field and dependency checks run always. The export, point and type checks need the
/// manifest of `source`; `Plan::lower` has it, so they run at `monorm generate`. A generated model carries only the stamp of the
/// package, so there `source` must be in `behavior.packages`.
fn validate_hook(ir: &SchemaIr, hook: &HookBinding, manifests: &[Manifest]) -> Result<(), String> {
    let at = |field: Option<&str>| match field { Some(f) => format!("{}.{f}", hook.model), None => hook.model.clone() };
    let who = format!("hook {} of {}", hook.export, hook.source);
    if !(1..=7).contains(&hook.point) { return Err(format!("{}: {who} has point {}; use 1 to 7", at(hook.field.as_deref()), hook.point)); }
    let model = ir.models.iter().find(|m| m.identity() == hook.model)
        .ok_or_else(|| format!("{who} is bound to unknown model {}", hook.model))?;
    for name in &hook.dependencies {
        if !model.fields.iter().any(|f| f.name == *name) { return Err(format!("{}: {who} depends on unknown field {name}", hook.model)); }
    }
    let field = match (hook.point, &hook.field) {
        (3, None) => None,
        (3, Some(f)) => return Err(format!("{}: {who} is a record validator (point 3); bind it to the model, not to a field", at(Some(f)))),
        (point, None) => return Err(format!("{}: {who} at point {point} needs a field", hook.model)),
        (_, Some(name)) => Some(model.fields.iter().find(|f| f.name == *name)
            .ok_or_else(|| format!("{who} is bound to unknown field {}", at(Some(name))))?),
    };
    let Some(manifest) = manifests.iter().find(|m| m.id == hook.source) else {
        if ir.behavior.packages.contains_key(&hook.source) { return Ok(()); }
        return Err(format!("{}: {who} names the source {}, but no manifest and no package of the schema has that id; select the extension or fix the source", at(hook.field.as_deref()), hook.source));
    };
    let export = manifest.exports.iter().find(|e| e.id == hook.export)
        .ok_or_else(|| format!("{}: {who} is not in the manifest of {}", at(hook.field.as_deref()), hook.source))?;
    if export.point != Some(hook.point) {
        return Err(format!("{}: {who} is bound at point {}, and the manifest says point {}", at(hook.field.as_deref()), hook.point, export.point.map_or("none".into(), |p| p.to_string())));
    }
    let Some(field) = field else { return Ok(()) };
    if hook.point == 5 {
        let result = |name: &str| ir.behavior.result_fields.iter().any(|r| r.model == hook.model && r.field == name);
        if !result(&field.name) { return Err(format!("{}.{}: {who} is a computed field (point 5), so the pass must declare the field in `result_fields`", model.name, field.name)); }
        if hook.dependencies.is_empty() { return Err(format!("{}.{}: {who} is a computed field and names no dependencies", model.name, field.name)); }
        if let Some(d) = hook.dependencies.iter().find(|d| result(d)) { return Err(format!("{}.{}: {who} depends on the computed field {d}; a computed field may read stored fields only", model.name, field.name)); }
    }
    let mismatch = |role: &str, export_type: ColType, wanted: String| format!(
        "{}.{}: {who} {role} {} but the field is {wanted}", model.name, field.name, col_name(export_type));
    if field.array { return Err(format!("{}.{}: {who} cannot bind an array field; ABI 0.2 has no typed array value", model.name, field.name)); }
    let field_type = format!("{}{}", col_name(field.ty), if field.nullable { "?" } else { "" });
    // A point-1 transform and a point-4 or 5 hook give back a value of the field type; points 6 and 7 give back query IR as json.
    if matches!(hook.point, 1 | 2 | 4) {
        if let Some(input) = export.input {
            if !same_value_type(input, field.ty) { return Err(mismatch("takes", input, field_type)); }
        }
    }
    match (hook.point, export.output) {
        (1 | 4 | 5, Some(output)) if !same_value_type(output, field.ty) => return Err(mismatch("returns", output, field_type)),
        (1 | 4 | 5, None) => return Err(format!("{}.{}: {who} has no output type for a value of {field_type}", model.name, field.name)),
        (6 | 7, Some(output)) if output != ColType::Json => return Err(mismatch("returns", output, "bound to query IR, which is json".into())),
        (6 | 7, None) => return Err(format!("{}.{}: {who} must return json (query IR)", model.name, field.name)),
        (2, Some(output)) => return Err(mismatch("returns", output, "validated, so it returns nothing".into())),
        _ => {}
    }
    Ok(())
}

/// Physical schema state is explicit. Removing or renaming a logical field does not
/// alter this snapshot; a compiler pass must contribute physical changes here.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicalSchema { pub models: Vec<crate::ir::ModelIr> }

/// A later batch (for example a second class `prepare()`) adds the owners of its new
/// tables; the snapshot of earlier batches stays unchanged.
/// Test support for pass authors. Captures storage and runs `pass` on a copy of `ir`, as
/// the generated `prepare` does, and returns the IR sections that the pass changed
/// (`models`, `enums`, `behavior.<key>`, ...) to compare with its declared effects.
/// Then marks the batch lowered and fails if a second run changes anything.
pub fn pass_effects(ir: &SchemaIr, pass: impl Fn(&mut SchemaIr) -> Result<(), String>) -> Result<std::collections::BTreeSet<String>, String> {
    fn sections(value: &serde_json::Value, prefix: &str, out: &mut BTreeMap<String, serde_json::Value>) {
        for (key, value) in value.as_object().into_iter().flatten() {
            if prefix.is_empty() && key == "behavior" { sections(value, "behavior.", out); }
            else { out.insert(format!("{prefix}{key}"), value.clone()); }
        }
    }
    let snapshot = |ir: &SchemaIr| -> Result<BTreeMap<String, serde_json::Value>, String> {
        let mut out = BTreeMap::new();
        sections(&serde_json::to_value(ir).map_err(|e| e.to_string())?, "", &mut out);
        Ok(out)
    };
    let changed = |a: &BTreeMap<String, serde_json::Value>, b: &BTreeMap<String, serde_json::Value>| -> std::collections::BTreeSet<String> {
        a.keys().chain(b.keys()).filter(|k| a.get(*k) != b.get(*k)).cloned().collect()
    };
    let mut lowered: SchemaIr = ir.clone();
    capture_storage(&mut lowered)?;
    let before = snapshot(&lowered)?;
    pass(&mut lowered)?;
    let effects = changed(&before, &snapshot(&lowered)?);
    for declaration in &mut lowered.behavior.declarations { declaration.lowered = true; }
    lowered.behavior.lowered_models = lowered.models.iter().map(|m| m.identity()).collect();
    capture_storage(&mut lowered)?;
    let once = snapshot(&lowered)?;
    pass(&mut lowered)?;
    let again = changed(&once, &snapshot(&lowered)?);
    if !again.is_empty() { return Err(format!("the pass lowered an already lowered batch again; it changed {again:?}")); }
    Ok(effects)
}

pub fn capture_storage(ir: &mut SchemaIr) -> Result<(), String> {
    let mut models = physical_models(ir)?;
    match &mut ir.behavior.storage {
        None => ir.behavior.storage = Some(PhysicalSchema { models }),
        Some(storage) => {
            models.retain(|m| !ir.behavior.lowered_models.contains(&m.identity())
                && !storage.models.iter().any(|s| s.identity() == m.identity() || s.table == m.table));
            storage.models.extend(models);
        }
    }
    Ok(())
}

pub const HOST_CAPABILITIES: &[&str] = &[
    "schema-transformations", "physical-schema",
];

/// Combine one new declaration batch with an immutable definition context. Lowered
/// declarations retain their phase state; new declarations are the only pass inputs.
pub fn merge_definition(mut context: SchemaIr, mut incoming: SchemaIr) -> Result<SchemaIr, String> {
    if context.dialect != incoming.dialect { return Err("schemas in one registry must target the same database".into()); }
    match (&context.identities, incoming.identities.take()) {
        (Some(old), Some(new)) if old != &new => return Err("different identity manifests in one registry; define the complete application schema together".into()),
        (None, new) => context.identities = new,
        _ => {}
    }
    for model in &incoming.models {
        if context.models.iter().any(|m| m.identity() == model.identity()) {
            return Err(format!("a model named {} is already registered", model.name));
        }
    }
    for e in incoming.enums.drain(..) {
        if let Some(known) = context.enums.iter().find(|k| k.identity() == e.identity()) {
            if known != &e { return Err(format!("an enum named {} is already registered", e.name)); }
        } else { context.enums.push(e); }
    }
    for t in incoming.types.drain(..) {
        if let Some(known) = context.types.iter().find(|k| k.identity() == t.identity()) {
            let same = serde_json::to_value(known).map_err(|e| e.to_string())? == serde_json::to_value(&t).map_err(|e| e.to_string())?;
            if !same { return Err(format!("a type named {} is already registered", t.name)); }
        } else { context.types.push(t); }
    }
    fn append<T: Serialize>(target: &mut Vec<T>, incoming: Vec<T>) -> Result<(), String> {
        for value in incoming {
            let encoded = serde_json::to_value(&value).map_err(|e| e.to_string())?;
            if !target.iter().any(|v| serde_json::to_value(v).ok().as_ref() == Some(&encoded)) { target.push(value); }
        }
        Ok(())
    }
    // The database fields come from the settings file, which every batch of one project shares.
    if context.models.is_empty() && context.behavior.declarations.is_empty() {
        context.exempt_roles = incoming.exempt_roles.clone();
        context.bypass_roles = incoming.bypass_roles.clone();
        context.scope_settings = incoming.scope_settings.clone();
        context.hard_delete_setting = incoming.hard_delete_setting.clone();
    } else if context.exempt_roles != incoming.exempt_roles || context.bypass_roles != incoming.bypass_roles
        || context.scope_settings != incoming.scope_settings || context.hard_delete_setting != incoming.hard_delete_setting {
        return Err("schemas in one registry must have the same database settings (bypass_roles, exempt_roles, scope settings and hard_delete_setting); run generate for every app".into());
    }
    for (label, prefix) in std::mem::take(&mut incoming.app_prefixes) {
        if context.app_prefixes.get(&label).is_some_and(|known| known != &prefix) { return Err(format!("the app {label} has two table prefixes")); }
        context.app_prefixes.insert(label, prefix);
    }
    for (app, title) in std::mem::take(&mut incoming.app_titles) {
        if context.app_titles.get(&app).is_some_and(|known| known != &title) { return Err(format!("the app {app} has two titles")); }
        context.app_titles.insert(app, title);
    }
    append(&mut context.extensions, std::mem::take(&mut incoming.extensions))?;
    append(&mut context.functions, std::mem::take(&mut incoming.functions))?;
    append(&mut context.catalog, std::mem::take(&mut incoming.catalog))?;
    append(&mut context.partitions, std::mem::take(&mut incoming.partitions))?;
    append(&mut context.native_expression_slots, std::mem::take(&mut incoming.native_expression_slots))?;
    let prior_physical = context.behavior.storage.take();
    let new_physical = incoming.behavior.storage.take();
    if prior_physical.is_some() || new_physical.is_some() {
        let prior = match prior_physical {
            Some(p) => p.models,
            None => physical_models(&context)?,
        };
        let new = match new_physical {
            Some(p) => p.models,
            None => physical_models(&incoming)?,
        };
        let mut models = prior;
        for model in new {
            if models.iter().any(|m| m.identity() == model.identity()) { return Err(format!("duplicate physical owner {}", model.identity())); }
            models.push(model);
        }
        context.behavior.storage = Some(PhysicalSchema { models });
    }
    context.models.extend(incoming.models);
    let c = &mut context.behavior;
    let mut n = incoming.behavior;
    for added in std::mem::take(&mut n.added_triggers) {
        let mut found = false;
        let storage = c.storage.iter_mut().flat_map(|p| p.models.iter_mut());
        for model in context.models.iter_mut().chain(storage).filter(|m| m.identity() == added.model) {
            found = true;
            if !model.triggers.iter().any(|t| t.name == added.trigger.name) { model.push_trigger(added.trigger.clone())?; }
        }
        if !found { return Err(format!("a trigger is added to the unknown model {}", added.model)); }
    }
    if c.schema_contract != 0 && n.schema_contract != 0 && c.schema_contract != n.schema_contract {
        return Err("incompatible schema contracts; rebuild dependent schemas together".into());
    }
    c.schema_contract = c.schema_contract.max(n.schema_contract);
    c.schema_contract_minor = c.schema_contract_minor.max(n.schema_contract_minor);
    c.lowered_models.extend(n.lowered_models);
    c.lowered_models.sort(); c.lowered_models.dedup();
    c.declarations.extend(n.declarations);
    c.model_views.extend(n.model_views);
    c.result_checks.extend(n.result_checks);
    c.read_defaults.extend(n.read_defaults);
    c.result_fields.extend(n.result_fields);
    c.field_storage.extend(n.field_storage);
    c.owner_links.extend(n.owner_links);
    c.field_adapters.extend(n.field_adapters);
    c.write_assignments.extend(n.write_assignments);
    c.write_rules.extend(n.write_rules);
    c.delete_rewrites.extend(n.delete_rewrites);
    c.instance_guards.extend(n.instance_guards);
    c.scoped_fields.extend(n.scoped_fields);
    c.published_scope_keys.extend(n.published_scope_keys);
    c.extension_records.extend(n.extension_records);
    c.hooks.extend(n.hooks);
    for (id, data) in n.extension_data {
        if c.extension_data.insert(id.clone(), data).is_some() {
            return Err(format!("extension_data of {id} is declared twice; keep one entry per extension"));
        }
    }
    for t in n.type_models {
        match c.type_models.iter().find(|known| known.name == t.name) {
            Some(known) if serde_json::to_value(known).ok() != serde_json::to_value(&t).ok() => return Err(format!("{} is declared as an abstract type twice with different content; rebuild dependent schemas together", t.name)),
            Some(_) => {}
            None => c.type_models.push(t),
        }
    }
    for (base, child) in n.model_overrides {
        if c.model_overrides.get(&base).is_some_and(|known| known != &child) { return Err(format!("{base} is overridden by two models; rebuild dependent schemas together")); }
        c.model_overrides.insert(base, child);
    }
    for (id, stamp) in n.packages {
        if c.packages.get(&id).is_some_and(|known| known != &stamp) { return Err(format!("incompatible extension package {id}; rebuild dependent schemas together")); }
        c.packages.insert(id, stamp);
    }
    Ok(context)
}
fn physical_models(ir: &SchemaIr) -> Result<Vec<crate::ir::ModelIr>, String> {
    let mut models = ir.models.clone();
    for model in &mut models {
        let id = model.identity();
        model.fields.retain(|f| !ir.behavior.result_fields.iter().any(|r| r.model == id && r.field == f.name));
    }
    Ok(models)
}

/// Physical assumptions relevant to one specialization, including inherited owners.
pub fn specialization_storage(model: &crate::ir::ModelIr, requirements: &Requirements, computed: &[String]) -> Result<Vec<crate::ir::ModelIr>, String> {
    if let Some(storage) = &requirements.storage {
        let mut names: std::collections::BTreeSet<String> = requirements.field_storage.iter().filter(|f| f.model == model.identity()).map(|f| f.owner.clone()).collect();
        if let Some(local) = storage.models.iter().find(|m| m.table == model.table) { names.insert(local.identity()); }
        loop {
            let count = names.len();
            for link in &requirements.owner_links { if names.contains(&link.child) { names.insert(link.parent.clone()); } }
            if names.len() == count { break; }
        }
        return Ok(storage.models.iter().filter(|m| names.contains(&m.identity())).cloned().collect());
    }
    let mut physical = model.clone();
    physical.fields.retain(|f| !computed.contains(&f.name));
    Ok(vec![physical])
}

/// The tag (`t`) of the node that stands for `parent.default_filter` until an extension puts the inherited filter in its place.
pub const PARENT_PLACEHOLDER: &str = "parent_default_filter";

/// A named read default contributed by any extension. Expressions are query IR, never SQL.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadDefault {
    pub source: String,
    pub name: String,
    pub model: String,
    #[serde(default)] pub filter: Option<serde_json::Value>,
    #[serde(default)] pub order: Option<Vec<OrderKey>>,
    #[serde(default)] pub annotate: BTreeMap<String, serde_json::Value>,
    #[serde(default)] pub load: Vec<Vec<String>>,
    #[serde(default)] pub fields: Option<Vec<String>>,
}

/// One column of a default order.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OrderKey {
    pub field: String,
    #[serde(default, skip_serializing_if = "crate::ir::is_false")] pub desc: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub nulls: Option<crate::ir::Nulls>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(languages: &[&str], databases: &[&str]) -> Manifest {
        serde_json::from_value(serde_json::json!({
            "id": "app", "version": "1.0.0", "abi": "0.2", "library": "lib", "schema_contract": SCHEMA_CONTRACT,
            "languages": languages, "databases": databases,
            "attributes": [{"name": "app.trim", "target": "field"}],
        })).unwrap()
    }
    fn schema(dialect: crate::dialect::Dialect) -> SchemaIr {
        let mut ir = SchemaIr { dialect, ..SchemaIr::default() };
        ir.behavior.declarations.push(Declaration {
            attribute: "app.trim".into(), model: "User".into(), field: Some("name".into()), field_type: None,
            arguments: BTreeMap::new(), positional: vec![],
            location: SourceLocation { file: "schema.prisma".into(), line: 3, column: 7 }, lowered: false,
        });
        ir
    }

    #[test]
    fn packaged_declarations_and_requirements_check_the_stamped_support() {
        let mut ir = schema(crate::dialect::Dialect::Sqlite);
        ir.behavior.declarations[0].lowered = true;
        let mut stamp = PackageStamp { version: "1.0.0".into(), attributes: vec!["app.trim".into()], ..PackageStamp::default() };
        // Deserialize the stamped manifest data, as generated models do.
        let mut value = serde_json::to_value(&stamp).unwrap();
        value["languages"] = serde_json::json!(["python"]);
        value["databases"] = serde_json::json!(["sqlite"]);
        stamp = serde_json::from_value(value).unwrap();
        ir.behavior.packages.insert("app".into(), stamp);
        assert!(validate_declarations(&ir, &[], Some("python")).is_ok());
        assert!(validate_declarations(&ir, &[], Some("typescript")).unwrap_err().contains("does not support this language binding"));
        ir.behavior.declarations.clear();
        assert!(validate_requirements(&ir, &[], Some("typescript")).unwrap_err().contains("does not support this language binding"));
        ir.dialect = crate::dialect::Dialect::Postgres;
        assert!(validate_requirements(&ir, &[], Some("python")).unwrap_err().contains("does not support postgres"));
    }

    #[test]
    fn a_disabled_extension_error_names_the_namespace_and_the_readme() {
        let error = validate_declarations(&schema(crate::dialect::Dialect::Sqlite), &[], None).unwrap_err();
        assert_eq!(error, "schema.prisma:3:7: @app.trim: not compiled into this artifact and no installed extension owns it; install its package or rebuild with its extension (namespace @app.*, see docs/README.md)");
    }

    #[test]
    fn unsupported_database_names_the_declaration() {
        let error = validate_declarations(&schema(crate::dialect::Dialect::Sqlite), &[manifest(&["python"], &["postgres"])], None).unwrap_err();
        assert!(error.starts_with("schema.prisma:3:7: @app.trim:") && error.contains("does not support sqlite"), "{error}");
    }

    #[test]
    fn only_value_arguments_take_null_and_objects() {
        let mut manifest = manifest(&["python"], &["sqlite"]);
        manifest.attributes[0].arguments = serde_json::from_value(serde_json::json!({"tags": {"kind": "list"}, "payload": {"kind": "value"}})).unwrap();
        let check = |name: &str, value: serde_json::Value| {
            let mut ir = schema(crate::dialect::Dialect::Sqlite);
            ir.behavior.declarations[0].arguments.insert(name.into(), value);
            validate_declarations(&ir, std::slice::from_ref(&manifest), None)
        };
        assert!(check("tags", serde_json::json!(["a", [1]])).is_ok());
        assert!(check("tags", serde_json::json!(["a", null])).unwrap_err().contains("wrong type for tags"));
        assert!(check("tags", serde_json::json!([{"k": 1}])).is_err());
        assert!(check("payload", serde_json::json!({"labels": [null]})).is_ok());
    }

    #[test]
    fn an_expression_argument_takes_a_string_a_marker_or_a_tree() {
        let mut manifest = manifest(&["python"], &["sqlite"]);
        manifest.attributes[0].arguments = serde_json::from_value(serde_json::json!({"filter": {"kind": "expression"}})).unwrap();
        for value in [serde_json::json!("a == 1"), serde_json::json!(null), serde_json::json!({"t": "col", "path": [], "name": "a"})] {
            let mut ir = schema(crate::dialect::Dialect::Sqlite);
            ir.behavior.declarations[0].arguments.insert("filter".into(), value.clone());
            validate_declarations(&ir, std::slice::from_ref(&manifest), None).unwrap_or_else(|e| panic!("{value}: {e}"));
        }
    }

    #[test]
    fn a_variadic_last_positional_takes_any_number_of_values() {
        let mut manifest = manifest(&["python"], &["sqlite"]);
        manifest.attributes[0].positional = serde_json::from_value(serde_json::json!([{"kind": "string", "variadic": true}])).unwrap();
        let check = |manifest: &Manifest, values: serde_json::Value| {
            let mut ir = schema(crate::dialect::Dialect::Sqlite);
            ir.behavior.declarations[0].positional = serde_json::from_value(values).unwrap();
            validate_declarations(&ir, std::slice::from_ref(manifest), None)
        };
        assert!(check(&manifest, serde_json::json!([])).is_ok());
        assert!(check(&manifest, serde_json::json!(["-a", "b", "c nulls last"])).is_ok());
        assert!(check(&manifest, serde_json::json!(["a", 1])).unwrap_err().contains("wrong type for positional argument 1"));
        manifest.attributes[0].positional[0].variadic = false;
        assert!(check(&manifest, serde_json::json!(["a", "b"])).unwrap_err().contains("too many positional arguments"));
        manifest.attributes[0].positional = serde_json::from_value(serde_json::json!([{"kind": "string", "variadic": true}, {"kind": "string"}])).unwrap();
        assert!(check(&manifest, serde_json::json!(["a"])).unwrap_err().contains("only the last positional argument"));
    }

    #[test]
    fn one_name_has_a_model_entry_and_a_field_entry() {
        let mut manifest = manifest(&["python"], &["sqlite"]);
        manifest.attributes.push(serde_json::from_value(serde_json::json!({"name": "app.trim", "target": "model", "arguments": {"all": {"kind": "boolean", "required": true}}})).unwrap());
        let mut ir = schema(crate::dialect::Dialect::Sqlite);
        assert!(validate_declarations(&ir, std::slice::from_ref(&manifest), None).is_ok());
        let field = ir.behavior.declarations[0].field.take();
        assert!(validate_declarations(&ir, std::slice::from_ref(&manifest), None).unwrap_err().contains("missing argument all"));
        manifest.attributes.pop();
        let error = validate_declarations(&ir, std::slice::from_ref(&manifest), None).unwrap_err();
        assert!(error.contains("invalid declaration target: it is a field attribute; write @app.trim on a field"), "{error}");
        manifest.attributes[0].target = AttributeTarget::Model;
        ir.behavior.declarations[0].field = field;
        let error = validate_declarations(&ir, std::slice::from_ref(&manifest), None).unwrap_err();
        assert!(error.contains("invalid declaration target: it is a model attribute; write @@app.trim in the model block"), "{error}");
    }

    #[test]
    fn write_records_merge_count_and_reject_unknown_keys() {
        use crate::writes::{AssignValue, UpsertDefault, WriteAssignment, WriteKind};
        let record = WriteAssignment { source: "a".into(), model: "User".into(), field: "n".into(), on: vec![WriteKind::Update], value: AssignValue::Increment, upsert: UpsertDefault::Drop };
        let mut first = schema(crate::dialect::Dialect::Sqlite);
        first.behavior.write_assignments.push(record.clone());
        let mut second = schema(crate::dialect::Dialect::Sqlite);
        second.behavior.declarations.clear();
        second.behavior.delete_rewrites.push(crate::writes::DeleteRewrite { source: "b".into(), model: "User".into(), field: "d".into(), guard: serde_json::json!({"t": "is_null"}) });
        second.behavior.instance_guards.push(crate::writes::InstanceGuard { source: "a".into(), model: "User".into(), field: "n".into() });
        let merged = merge_definition(first, second).unwrap().behavior;
        assert_eq!((merged.write_assignments.len(), merged.delete_rewrites.len(), merged.instance_guards.len()), (1, 1, 1));
        assert!(!merged.is_empty());
        let mut value = serde_json::to_value(&record).unwrap();
        value["role"] = "x".into();
        assert!(serde_json::from_value::<WriteAssignment>(value).unwrap_err().to_string().contains("unknown field"));
        assert_eq!(serde_json::from_value::<WriteAssignment>(serde_json::json!({"source": "a", "model": "U", "field": "f", "on": ["upsert"], "value": "now"})).unwrap().upsert, UpsertDefault::Drop);
    }

    #[test]
    fn unsupported_language_fails() {
        let error = validate_declarations(&schema(crate::dialect::Dialect::Sqlite), &[manifest(&["python"], &["sqlite"])], Some("typescript")).unwrap_err();
        assert!(error.contains("does not support this language binding"), "{error}");
        assert!(validate_declarations(&schema(crate::dialect::Dialect::Sqlite), &[manifest(&["python"], &["sqlite"])], Some("python")).is_ok());
    }

    #[test]
    fn unknown_metadata_and_wrong_export_types_fail() {
        let mut value = serde_json::to_value(manifest(&["python"], &["sqlite"])).unwrap();
        value["unknown"] = serde_json::json!(true);
        assert!(serde_json::from_value::<Manifest>(value).unwrap_err().to_string().contains("unknown field"));
        let mut export = serde_json::json!({"id": "app.x", "point": 2, "input": "string"});
        assert!(serde_json::from_value::<Export>(export.clone()).is_ok());
        export["kind"] = "string_validator".into();
        assert!(serde_json::from_value::<Export>(export).unwrap_err().to_string().contains("unknown field `kind`"));
    }

    #[test]
    fn a_computed_field_without_a_point_5_hook_names_the_model_and_field() {
        let mut ir = SchemaIr::default();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        ir.behavior.result_fields = vec![ResultDeclaration { model: "User".into(), field: "full".into(), dependencies: vec!["name".into()] }];
        let error = check_requirements(&ir, &Artifact::default()).unwrap_err();
        assert_eq!(error, "User.full: a computed field needs a hook at point 5");
    }

    #[test]
    fn the_state_of_another_artifact_fails_the_requirements() {
        let state = |change: &dyn Fn(&mut SchemaIr)| {
            let mut ir = SchemaIr::default();
            ir.behavior.schema_contract = SCHEMA_CONTRACT;
            change(&mut ir);
            ir
        };
        let storage = |ir: &mut SchemaIr| ir.behavior.storage = Some(PhysicalSchema { models: vec![] });
        let artifact = Artifact::default();
        let mut other = state(&|_| {});
        other.behavior.schema_contract = SCHEMA_CONTRACT + 1;
        let error = check_requirements(&other, &artifact).unwrap_err();
        assert!(error.contains(&format!("schema contract {}", SCHEMA_CONTRACT + 1)) && error.contains("rebuild"), "{error}");
        let error = check_requirements(&state(&storage), &artifact).unwrap_err();
        assert!(error.contains("physical schema") && error.contains("rebuild"), "{error}");
        let capable = Artifact { capabilities: vec!["physical-schema".into()], ..Artifact::default() };
        assert!(check_requirements(&state(&storage), &capable).is_ok());
    }

    #[test]
    fn a_manifest_of_another_contract_version_names_both_versions_and_the_fix() {
        let check = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut value = serde_json::to_value(manifest(&["python"], &["sqlite"])).unwrap();
            change(&mut value);
            serde_json::from_value::<Manifest>(value).unwrap().check_contracts()
        };
        let next_minor = |v: ContractVersion| format!("{}.{}", v.major, v.minor + 1);
        assert!(check(&|_| {}).is_ok());
        let error = check(&|v| v["schema_contract"] = format!("{}.0", SCHEMA_CONTRACT_VERSION.major + 1).into()).unwrap_err();
        assert!(error.contains(&format!("schema contract {}.0", SCHEMA_CONTRACT_VERSION.major + 1)) && error.contains(&format!("schema contract {SCHEMA_CONTRACT_VERSION}")) && error.contains("major versions differ"), "{error}");
        let error = check(&|v| v["schema_contract"] = next_minor(SCHEMA_CONTRACT_VERSION).into()).unwrap_err();
        assert!(error.contains(&format!("schema contract {} is newer than this engine (schema contract {SCHEMA_CONTRACT_VERSION})", next_minor(SCHEMA_CONTRACT_VERSION))) && error.contains("update the ORM"), "{error}");
        let error = check(&|v| v["abi"] = next_minor(ABI_VERSION).into()).unwrap_err();
        assert!(error.contains("ABI 0.3 is newer than this engine (ABI 0.2)") && error.contains("update the ORM"), "{error}");
        let error = check(&|v| { v.as_object_mut().unwrap().remove("abi"); }).unwrap_err();
        assert_eq!(error, "app: a manifest needs `abi`");
    }

    fn adapter_ir() -> SchemaIr {
        serde_json::from_value(serde_json::json!({
            "models": [{"name": "Note", "table": "notes", "fields": [
                {"name": "id", "column": "id", "type": "int", "primary_key": true},
                {"name": "note", "column": "note", "type": "json"},
                {"name": "note_unwrap", "column": "note_unwrap", "type": "string"},
            ], "relations": []}],
        })).unwrap()
    }

    #[test]
    fn adapter_templates_expand_by_language() {
        assert_eq!(expand_adapter_template("{field}_unwrap", "python", "note_text"), "note_text_unwrap");
        assert_eq!(expand_adapter_template("{field}Unwrap", "typescript", "note_text"), "noteTextUnwrap");
        assert_eq!(expand_adapter_template("{Field}Unwrap", "typescript", "note_text"), "NoteTextUnwrap");
        let runtime = AdapterRuntime { adapter: "a.b.v1".into(), install: "install".into(), value: "X".into(), methods: vec!["{field}_unwrap".into()], ..Default::default() };
        assert_eq!(runtime.method_names("python", "note"), ["note_unwrap"]);
    }

    #[test]
    fn an_adapter_method_that_collides_names_the_model_and_the_method() {
        let ir = adapter_ir();
        let model = &ir.models[0];
        let error = check_adapter_methods(model, &["note_unwrap".into()]).unwrap_err();
        assert_eq!(error, "Note.note_unwrap: generated adapter method collides with a model member");
        let error = check_adapter_methods(model, &["noteUnwrap".into()]).unwrap_err();
        assert!(error.contains("Note.noteUnwrap"), "{error}");
        let error = check_adapter_methods(model, &["toJSON".into()]).unwrap_err();
        assert!(error.contains("Note.toJSON"), "{error}");
        assert!(check_adapter_methods(model, &["note_wrap".into(), "noteWrap".into()]).is_ok());
    }

    #[test]
    fn a_language_section_of_adapters_needs_no_query_set() {
        let section: LanguageSection = serde_json::from_value(serde_json::json!({
            "field_adapters": [{"adapter": "a.b.v1", "install": "install", "value": "X", "module_functions": [{"name": "configure", "method": "configure", "stub": "(x: int) -> None"}]}],
        })).unwrap();
        assert!(section.query_set.is_empty() && section.source.is_empty() && section.field_adapters[0].module_functions.len() == 1);
        assert!(serde_json::from_value::<LanguageSection>(serde_json::json!({"field_adapters": [{"adapter": "a", "install": "i", "value": "X", "extra": 1}]})).is_err());
        let mut ir = adapter_ir();
        ir.behavior.field_adapters.push(FieldAdapter { model: "Note".into(), field: "note".into(), adapter: "a.b.v1".into(), options: serde_json::Value::Null, null_only: false });
        assert!(!serde_json::to_string(&ir.behavior.field_adapters).unwrap().contains("options"));
        ir.behavior.field_adapters[0].options = serde_json::json!({"prefix": "x"});
        assert!(serde_json::to_string(&ir.behavior.field_adapters).unwrap().contains("options"));
    }

    #[test]
    fn a_null_only_adapter_needs_a_bytes_field_and_contract_5_3() {
        let mut ir: SchemaIr = serde_json::from_value(serde_json::json!({
            "models": [{"name": "Doc", "table": "docs", "fields": [
                {"name": "id", "column": "id", "type": "int", "primary_key": true},
                {"name": "msg", "column": "msg", "type": "bytes", "nullable": true},
                {"name": "doc", "column": "doc", "type": "json"}], "relations": []}],
            "behavior": {"field_adapters": [{"model": "Doc", "field": "msg", "adapter": "a.b.v1", "null_only": true}]},
        })).unwrap();
        assert!(validate_field_adapters(&ir).is_ok());
        ir.stamp_schema_contract();
        assert_eq!((ir.behavior.schema_contract, ir.behavior.schema_contract_minor), (SCHEMA_CONTRACT, 3));
        assert!(serde_json::to_string(&ir.behavior.field_adapters).unwrap().contains("null_only"));
        ir.behavior.field_adapters[0].field = "doc".into();
        assert!(validate_field_adapters(&ir).unwrap_err().contains("null_only needs a Bytes field"));
        ir.behavior.field_adapters[0].null_only = false;
        assert!(!serde_json::to_string(&ir.behavior.field_adapters).unwrap().contains("null_only"));
        ir.behavior.field_adapters[0].field = "id".into();
        assert!(validate_field_adapters(&ir).unwrap_err().contains("Json or Bytes"));
    }

    fn hook_ir(binding: serde_json::Value) -> SchemaIr {
        let ir: SchemaIr = serde_json::from_value(serde_json::json!({
            "models": [{"name": "User", "table": "users", "fields": [
                {"name": "id", "column": "id", "type": "int", "primary_key": true},
                {"name": "name", "column": "name", "type": "string"},
                {"name": "age", "column": "age", "type": "int", "nullable": true},
                {"name": "tags", "column": "tags", "type": "string", "array": true},
            ]}],
            "behavior": {"hooks": [binding]},
        })).unwrap();
        ir
    }
    fn hook_manifest(exports: serde_json::Value) -> Manifest {
        serde_json::from_value(serde_json::json!({
            "id": "acme.lib", "version": "1.0.0", "schema_contract": "5.0", "abi": "0.2", "library": "lib",
            "languages": ["python"], "databases": ["sqlite"], "exports": exports,
        })).unwrap()
    }
    fn binding(point: u8, field: Option<&str>, export: &str) -> serde_json::Value {
        let mut value = serde_json::json!({"source": "acme.lib", "point": point, "model": "User", "export": export});
        if let Some(field) = field { value["field"] = field.into(); }
        value
    }

    #[test]
    fn a_hook_binding_of_the_wrong_type_names_the_model_field_export_and_both_types() {
        let manifest = hook_manifest(serde_json::json!([{"id": "acme.lib.check", "point": 2, "input": "int"}]));
        let error = validate_requirements(&hook_ir(binding(2, Some("name"), "acme.lib.check")), &[manifest.clone()], None).unwrap_err();
        for part in ["User.name", "acme.lib.check", "takes int", "string"] {
            assert!(error.contains(part), "{part} is missing from: {error}");
        }
        assert!(validate_requirements(&hook_ir(binding(2, Some("age"), "acme.lib.check")), &[manifest], None).is_ok());
    }

    #[test]
    fn a_hook_binding_checks_the_output_the_point_and_the_export() {
        let exports = hook_manifest(serde_json::json!([
            {"id": "acme.lib.up", "point": 1, "input": "string", "output": "int"},
            {"id": "acme.lib.up_ok", "point": 1, "input": "string", "output": "text"},
            {"id": "acme.lib.expr", "point": 6, "output": "string"},
            {"id": "acme.lib.rec", "point": 3},
        ]));
        let check = |b: serde_json::Value| validate_requirements(&hook_ir(b), &[exports.clone()], None);
        let error = check(binding(1, Some("name"), "acme.lib.up")).unwrap_err();
        assert!(error.contains("User.name") && error.contains("acme.lib.up") && error.contains("returns int") && error.contains("string"), "{error}");
        assert!(check(binding(1, Some("name"), "acme.lib.up_ok")).is_ok());
        assert!(check(binding(6, Some("name"), "acme.lib.expr")).unwrap_err().contains("returns string"));
        assert!(check(binding(3, None, "acme.lib.rec")).is_ok());
        assert!(check(binding(2, Some("name"), "acme.lib.up")).unwrap_err().contains("is bound at point 2, and the manifest says point 1"));
        assert!(check(binding(2, Some("name"), "acme.lib.missing")).unwrap_err().contains("is not in the manifest of acme.lib"));
        assert!(check(binding(1, Some("tags"), "acme.lib.up_ok")).unwrap_err().contains("array"));
    }

    #[test]
    fn a_hook_binding_on_an_unknown_model_field_or_dependency_fails() {
        let check = |b: serde_json::Value| validate_requirements(&hook_ir(b), &[], None);
        assert!(check(binding(2, Some("nope"), "x")).unwrap_err().contains("unknown field User.nope"));
        let mut other = binding(2, Some("name"), "x");
        other["model"] = "Ghost".into();
        assert!(check(other).unwrap_err().contains("unknown model Ghost"));
        let mut depends = binding(5, Some("name"), "x");
        depends["dependencies"] = serde_json::json!(["missing"]);
        assert!(check(depends).unwrap_err().contains("depends on unknown field missing"));
        assert!(check(binding(2, None, "x")).unwrap_err().contains("needs a field"));
        assert!(check(binding(3, Some("name"), "x")).unwrap_err().contains("bind it to the model"));
        assert!(check(binding(9, Some("name"), "x")).unwrap_err().contains("use 1 to 7"));
    }

    #[test]
    fn a_hook_needs_the_manifest_or_the_package_stamp_of_its_source() {
        let manifests = [manifest(&["python"], &["sqlite"])];
        let mut ir = hook_ir(binding(2, Some("name"), "acme.lib.check"));
        let error = validate_requirements(&ir, &manifests, None).unwrap_err();
        for part in ["User.name", "acme.lib.check", "names the source acme.lib", "no manifest and no package"] {
            assert!(error.contains(part), "{part} is missing from: {error}");
        }
        // A generated model carries the stamp of the package, not its manifest.
        let stamp = PackageStamp { version: "1.0.0".into(), databases: vec![ir.dialect.name().into()], ..PackageStamp::default() };
        ir.behavior.packages.insert("acme.lib".into(), stamp);
        assert!(validate_requirements(&ir, &manifests, None).is_ok());
    }

    #[test]
    fn a_newer_minor_is_refused_and_extension_data_merges() {
        let ir = hook_ir(binding(2, Some("name"), "acme.lib.check"));
        assert!(!ir.behavior.is_empty());
        let json = serde_json::to_string(&ir).unwrap();
        assert!(!json.contains("schema_contract_minor"), "{json}");
        let mut newer = SchemaIr::default();
        newer.behavior.schema_contract = SCHEMA_CONTRACT;
        newer.behavior.schema_contract_minor = SCHEMA_CONTRACT_VERSION.minor as u32 + 1;
        let error = check_requirements(&newer, &Artifact::default()).unwrap_err();
        assert!(error.contains(&format!("schema contract {}.{} is newer than this engine ({SCHEMA_CONTRACT_VERSION})", SCHEMA_CONTRACT_VERSION.major, SCHEMA_CONTRACT_VERSION.minor + 1)), "{error}");
        let data = |id: &str| { let mut ir = SchemaIr::default(); ir.behavior.extension_data.insert(id.into(), serde_json::json!({"prefix": "x"})); ir };
        let merged = merge_definition(data("a"), data("b")).unwrap();
        assert_eq!(merged.behavior.extension_data.len(), 2);
        let error = merge_definition(data("a"), data("a")).unwrap_err();
        assert!(error.contains("extension_data of a is declared twice"), "{error}");
    }

    #[test]
    fn extension_records_of_two_batches_merge() {
        let records = |model: &str| { let mut ir = SchemaIr::default(); ir.behavior.extension_records.push(ExtensionRecord { source: "acme.lib".into(), model: model.into(), kind: "k".into(), data: serde_json::json!({"n": 1}) }); ir };
        assert!(!records("A").behavior.is_empty());
        let merged = merge_definition(records("A"), records("B")).unwrap();
        assert_eq!(merged.behavior.extension_records.iter().map(|r| r.model.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        let json = serde_json::to_string(&SchemaIr::default()).unwrap();
        assert!(!json.contains("extension_records"), "{json}");
    }

    #[test]
    fn a_later_batch_adds_a_trigger_to_an_earlier_model() {
        let mut first = SchemaIr::default();
        first.models.push(serde_json::from_value(serde_json::json!({"name": "User", "table": "user", "fields": [{"name": "id", "column": "id", "type": "int", "primary_key": true}]})).unwrap());
        let mut second = SchemaIr::default();
        let trigger = crate::ir::TriggerIr { name: "h_events_ins".into(), ..Default::default() };
        second.behavior.added_triggers.push(AddedTrigger { model: "User".into(), trigger });
        assert!(!second.behavior.is_empty());
        let merged = merge_definition(first, second).unwrap();
        assert_eq!(merged.models[0].triggers.len(), 1);
        assert!(merged.behavior.added_triggers.is_empty());
        let mut third = SchemaIr::default();
        third.behavior.added_triggers.push(AddedTrigger { model: "Nope".into(), trigger: Default::default() });
        assert!(merge_definition(merged, third).unwrap_err().contains("unknown model Nope"));
    }

    #[test]
    fn expression_records_set_the_major_that_an_older_engine_refuses() {
        let stamped = |behavior: serde_json::Value, client_default: serde_json::Value| {
            let mut name = serde_json::json!({"name": "name", "column": "name", "type": "string"});
            if !client_default.is_null() { name["client_default"] = client_default; }
            let mut ir: SchemaIr = serde_json::from_value(serde_json::json!({
                "models": [{"name": "User", "table": "users", "fields": [{"name": "id", "column": "id", "type": "int", "primary_key": true}, name]}],
                "behavior": behavior,
            })).unwrap();
            ir.stamp_schema_contract();
            ir
        };
        let assign = |value: serde_json::Value| serde_json::json!({"write_assignments": [{"source": "acme.lib", "model": "User", "field": "name", "on": ["update"], "value": value}]});
        let hooked = |point| serde_json::json!({"hooks": [binding(point, Some("name"), "acme.lib.x")]});
        let expr = serde_json::json!({"t": "scope", "name": "shop"});
        let minor = |ir: &SchemaIr| ir.behavior.schema_contract_minor;
        let none = serde_json::Value::Null;
        assert_eq!(minor(&stamped(serde_json::json!({}), none.clone())), 0);
        let records = stamped(serde_json::json!({"extension_records": [{"source": "acme.lib", "model": "User", "kind": "k", "data": {}}]}), none.clone());
        assert_eq!((records.behavior.schema_contract, minor(&records)), (SCHEMA_CONTRACT, 3), "extension records need 5.3");
        assert_eq!(minor(&stamped(assign(serde_json::json!("now")), none.clone())), 0);
        assert_eq!(stamped(hooked(2), none.clone()).behavior.schema_contract, 0);
        // a generated field needs contract 5.1: the minor is set, and the major with it
        let mut generated: SchemaIr = serde_json::from_value(serde_json::json!({
            "models": [{"name": "Line", "table": "line", "fields": [
                {"name": "id", "column": "id", "type": "int", "primary_key": true},
                {"name": "total", "column": "total", "type": "int", "generated": {"sql": "quantity * price", "stored": true}}]}],
        })).unwrap();
        generated.stamp_schema_contract();
        assert_eq!((generated.behavior.schema_contract, minor(&generated)), (SCHEMA_CONTRACT, 1));
        assert!(check_requirements(&generated, &Artifact { schema_contract: SCHEMA_CONTRACT, ..Artifact::default() }).is_ok());
        // a fixed condition or a union member needs contract 5.9, in a logical or a physical model; a plain relation keeps the stamp
        let related = |relation: serde_json::Value, physical: bool| {
            let model = serde_json::json!({"name": "Tag", "table": "tag", "fields": [{"name": "id", "column": "id", "type": "int", "primary_key": true}], "relations": [relation]});
            let mut ir: SchemaIr = serde_json::from_value(if physical {
                serde_json::json!({"models": [], "behavior": {"storage": {"models": [model]}}})
            } else {
                serde_json::json!({"models": [model]})
            }).unwrap();
            ir.stamp_schema_contract();
            ir
        };
        let relation = |extra: serde_json::Value| {
            let mut r = serde_json::json!({"name": "posts", "kind": "many", "target": "Post", "from": ["id"], "to": ["tag_id"]});
            r.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            r
        };
        let condition = serde_json::json!({"conditions": [{"side": "target", "field": "kind", "value": 2}]});
        let member = serde_json::json!({"members": [{"name": "posts#Post", "kind": "one", "target": "Post", "from": ["id"], "to": ["id"], "conditions": [{"side": "source", "field": "kind", "value": 2}]}]});
        for physical in [false, true] {
            let plain = related(relation(serde_json::json!({})), physical);
            assert_eq!((plain.behavior.schema_contract, minor(&plain)), (0, 0), "a plain relation, physical {physical}");
            for (what, extra) in [("a condition", &condition), ("a union member", &member)] {
                let ir = related(relation(extra.clone()), physical);
                assert_eq!((ir.behavior.schema_contract, minor(&ir)), (SCHEMA_CONTRACT, 9), "{what}, physical {physical}");
            }
        }
        // a default filter needs contract 5.2 only with a shape that the string form could not write
        let col = |name: &str| serde_json::json!({"t": "col", "path": [], "name": name});
        let filtered = |filter: serde_json::Value| {
            let mut ir: SchemaIr = serde_json::from_value(serde_json::json!({
                "models": [{"name": "User", "table": "users", "fields": [{"name": "id", "column": "id", "type": "int", "primary_key": true}, {"name": "name", "column": "name", "type": "string"}]}],
                "behavior": {"read_defaults": [{"source": "acme.lib", "name": "query", "model": "User", "filter": filter}]},
            })).unwrap();
            ir.stamp_schema_contract();
            ir
        };
        let plain = serde_json::json!({"t": "and", "items": [
            {"t": "cmp", "op": "eq", "l": col("name"), "r": {"t": "text", "value": "a"}},
            {"t": "not", "item": {"t": "or", "items": [{"t": "is_null", "item": col("id"), "neg": false}, {"t": "cmp", "op": "gt", "l": col("id"), "r": {"t": "scope", "name": "shop"}}]}},
            col("name"),
        ]});
        let plain = filtered(plain);
        assert_eq!((plain.behavior.schema_contract, minor(&plain)), (0, 0), "a 5.1 filter keeps the stamp");
        let new_shapes = [
            ("a to-one path", serde_json::json!({"t": "cmp", "op": "eq", "l": {"t": "col", "path": ["owner"], "name": "name"}, "r": {"t": "text", "value": "a"}})),
            ("in", serde_json::json!({"t": "in", "item": col("id"), "values": [{"t": "int", "value": 1}], "neg": false})),
            ("like", serde_json::json!({"t": "like", "item": col("name"), "pattern": {"t": "text", "value": "a%"}, "ci": false, "neg": false})),
            ("arith", serde_json::json!({"t": "cmp", "op": "gt", "l": {"t": "arith", "op": "add", "l": col("id"), "r": {"t": "int", "value": 1}}, "r": {"t": "int", "value": 2}})),
            ("func", serde_json::json!({"t": "cmp", "op": "eq", "l": {"t": "func", "name": "lower", "args": [col("name")]}, "r": {"t": "text", "value": "a"}})),
            ("a shape inside and, not and or", serde_json::json!({"t": "and", "items": [col("name"), {"t": "not", "item": {"t": "or", "items": [col("id"), {"t": "in", "item": col("id"), "values": [], "neg": true}]}}]})),
        ];
        for (what, filter) in new_shapes {
            let ir = filtered(filter);
            assert_eq!((ir.behavior.schema_contract, minor(&ir)), (SCHEMA_CONTRACT, 2), "{what}");
            let error = check_requirements(&ir, &Artifact { schema_contract: SCHEMA_CONTRACT, ..Artifact::default() });
            assert!(error.is_ok(), "{what}: {error:?}");
        }
        for (what, ir) in [
            ("an expression default", stamped(serde_json::json!({}), serde_json::json!({"expr": expr}))),
            ("a hook default", stamped(serde_json::json!({}), serde_json::json!({"hook": {"export": "acme.lib.x"}}))),
            ("an expression assignment", stamped(assign(serde_json::json!({"expr": expr})), none.clone())),
            ("a hook assignment", stamped(assign(serde_json::json!({"expr_hook": {"export": "acme.lib.x"}})), none.clone())),
            ("a hook of point 5", stamped(hooked(5), none.clone())),
            ("a hook of point 6", stamped(hooked(6), none.clone())),
            ("a hook of point 7", stamped(hooked(7), none.clone())),
        ] {
            assert_eq!((ir.behavior.schema_contract, minor(&ir)), (SCHEMA_CONTRACT, 0), "{what}");
        }
    }

    #[test]
    fn merge_definition_dedupes_type_models_by_name_and_rejects_a_different_one() {
        let model = |field: &str| -> crate::ir::TypeModel {
            serde_json::from_value(serde_json::json!({"name": "AbstractUser", "fields": [{"name": field, "column": field, "type": "int"}], "extended_by": ["User"]})).unwrap()
        };
        let batch = |m: crate::ir::TypeModel| { let mut ir = SchemaIr::default(); ir.behavior.type_models = vec![m]; ir };
        let merged = merge_definition(batch(model("a")), batch(model("a"))).unwrap();
        assert_eq!(merged.behavior.type_models.len(), 1);
        let error = merge_definition(batch(model("a")), batch(model("b"))).unwrap_err();
        assert!(error.contains("AbstractUser") && error.contains("rebuild"), "{error}");
    }

    #[test]
    fn merge_definition_keeps_the_packages_of_a_later_batch() {
        let stamp = |version: &str| PackageStamp { version: version.into(), attributes: vec!["soft_delete.deleted_at".into()], ..PackageStamp::default() };
        let batch = |version: Option<&str>| { let mut ir = SchemaIr::default(); if let Some(v) = version { ir.behavior.packages.insert("monorm.soft-delete".into(), stamp(v)); } ir };
        let merged = merge_definition(batch(None), batch(Some("1"))).unwrap();
        assert_eq!(merged.behavior.packages["monorm.soft-delete"], stamp("1"));
        assert!(merge_definition(batch(Some("1")), batch(Some("1"))).is_ok());
        let error = merge_definition(batch(Some("1")), batch(Some("2"))).unwrap_err();
        assert!(error.contains("monorm.soft-delete") && error.contains("rebuild"), "{error}");
    }

    #[test]
    fn pass_effects_reports_sections_and_rejects_a_second_lowering() {
        let ir = schema(crate::dialect::Dialect::Sqlite);
        let once = |ir: &mut SchemaIr| -> Result<(), String> {
            if ir.behavior.declarations.iter().any(|d| !d.lowered) { ir.behavior.extension_data.insert("app".into(), serde_json::json!(true)); }
            Ok(())
        };
        assert_eq!(pass_effects(&ir, once).unwrap().into_iter().collect::<Vec<_>>(), ["behavior.extension_data"]);
        let always = |ir: &mut SchemaIr| -> Result<(), String> { ir.behavior.lowered_models.push("again".into()); Ok(()) };
        assert!(pass_effects(&ir, always).unwrap_err().contains("behavior.lowered_models"));
    }

    #[test]
    fn a_later_batch_adds_the_owners_of_its_new_tables() {
        let model = |name: &str, table: &str| -> crate::ir::ModelIr {
            serde_json::from_value(serde_json::json!({"name": name, "table": table, "fields": [{"name": "id", "column": "id", "type": "int", "primary_key": true}]})).unwrap()
        };
        let mut ir = SchemaIr { models: vec![model("User", "user")], ..SchemaIr::default() };
        capture_storage(&mut ir).unwrap();
        ir.behavior.lowered_models = vec!["User".into()];
        ir.models[0].table = "renamed".into();
        ir.models.push(model("Other", "other"));
        ir.models.push(model("ActiveUser", "user"));
        capture_storage(&mut ir).unwrap();
        let owners: Vec<_> = ir.behavior.storage.unwrap().models.into_iter().map(|m| (m.name, m.table)).collect();
        assert_eq!(owners, [("User".to_string(), "user".to_string()), ("Other".into(), "other".into())]);
    }

    fn view(model: &str, source: &str, root: &str) -> ModelView {
        ModelView { model: model.into(), source: source.into(), root: root.into(), row_filter: None, insert_table: None }
    }

    #[test]
    fn ancestors_follow_the_view_sources_to_the_root_and_stop_at_a_cycle() {
        let mut r = Requirements::default();
        r.model_views = vec![view("C", "B", "A"), view("B", "A", "A")];
        assert_eq!(r.ancestors("C"), Some(vec!["B", "A"]));
        assert_eq!(r.ancestors("A"), Some(vec![]));
        r.model_views = vec![view("A", "B", "B"), view("B", "A", "A")];
        assert_eq!(r.ancestors("A"), None);
    }

    #[test]
    fn the_derived_parent_is_the_view_source_else_the_owner_link_parent() {
        let mut r = Requirements::default();
        r.model_views = vec![view("V", "Src", "Root")];
        r.owner_links = vec![OwnerLink { child: "Child".into(), parent: "Base".into(), child_key: "id".into(), parent_key: "id".into() }];
        assert_eq!(r.derived_parent("V"), Some("Src"));
        assert_eq!(r.derived_parent("Child"), Some("Base"));
        assert_eq!(r.derived_parent("Base"), None);
    }

    #[test]
    fn view_and_check_records_merge_and_count_as_behavior() {
        let mut ir = SchemaIr::default();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        ir.behavior.model_views.push(ModelView { row_filter: Some(RowFilter { field: "kind".into(), values: vec!["a".into()] }), insert_table: Some("t_a".into()), ..view("V", "S", "S") });
        assert!(!ir.behavior.is_empty());
        let json = serde_json::to_string(&ir).unwrap();
        assert!(json.contains("\"model_views\"") && !json.contains("schema_contract_minor") && !json.contains("result_checks"), "{json}");
        let mut checks = SchemaIr::default();
        checks.behavior.result_checks.push(ResultCheck { model: "V".into(), field: "n".into(), non_null: true, allowed: None, code: "acme.shape".into() });
        assert!(!checks.behavior.is_empty());
        let merged = merge_definition(ir, checks).unwrap();
        assert_eq!((merged.behavior.model_views.len(), merged.behavior.result_checks.len()), (1, 1));
        let error = check_requirements(&SchemaIr { behavior: Requirements { schema_contract: SCHEMA_CONTRACT, schema_contract_minor: SCHEMA_CONTRACT_VERSION.minor as u32 + 1, ..Requirements::default() }, ..SchemaIr::default() }, &Artifact::default()).unwrap_err();
        assert!(error.contains(&format!("schema contract {}.{} is newer than this engine ({SCHEMA_CONTRACT_VERSION})", SCHEMA_CONTRACT_VERSION.major, SCHEMA_CONTRACT_VERSION.minor + 1)), "{error}");
    }

    #[test]
    fn a_view_source_attribute_is_a_manifest_key_that_defaults_to_false() {
        let attribute: Attribute = serde_json::from_value(serde_json::json!({"name": "acme.view", "target": "model"})).unwrap();
        assert!(!attribute.view_source);
        assert!(!serde_json::to_string(&attribute).unwrap().contains("view_source"));
        let attribute: Attribute = serde_json::from_value(serde_json::json!({"name": "acme.view", "target": "model", "view_source": true})).unwrap();
        assert!(attribute.view_source);
        assert!(serde_json::to_string(&attribute).unwrap().contains("\"view_source\":true"));
    }

    /// A root with a field, a view that keeps it and a view that drops it.
    fn views_of(root: &str) -> SchemaIr {
        let model = |name: &str, field: bool| {
            let mut m: crate::ir::ModelIr = serde_json::from_value(serde_json::json!({"name": name, "table": "t", "fields": []})).unwrap();
            if field { m.fields.push(crate::ir::FieldIr::plain("f", crate::ir::ColType::Int)); }
            m
        };
        let mut ir = SchemaIr { models: vec![model(root, true), model("Keeps", true), model("Drops", false)], ..SchemaIr::default() };
        for view in ["Keeps", "Drops"] {
            ir.behavior.model_views.push(ModelView { model: view.into(), source: root.into(), root: root.into(), row_filter: None, insert_table: None });
        }
        ir
    }

    #[test]
    fn views_keeping_splits_the_views_by_the_field() {
        let ir = views_of("Root");
        let split = views_keeping(&ir, "Root", "f", |_| false);
        assert_eq!((split.keeping, split.lacking), (vec!["Keeps".to_owned()], vec!["Drops".to_owned()]));
        let split = views_keeping(&ir, "Root", "f", |m| m == "Drops");
        assert_eq!((split.keeping, split.lacking), (vec!["Keeps".to_owned()], vec![]));
        assert_eq!(views_keeping(&ir, "Other", "f", |_| false), ViewsKeeping::default());
    }
}
