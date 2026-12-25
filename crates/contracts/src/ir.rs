//! The ORM intermediate representation exchanged with language frontends.
//!
//! Frontends describe the schema once (at connect time) and then send one query IR
//! document per operation. The IR speaks in models, fields and relation paths; it never
//! mentions tables, joins or a database driver. Literal values travel out of band as a positional
//! parameter list (`Param { i }`) so the document itself stays plain JSON.
//!
//! The schema half also carries what migrations need: indexes, constraints, triggers,
//! functions and database extensions. None of it affects query planning except the
//! per-column `read_sql` / `write_sql` templates extension types use.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn yes() -> bool {
    true
}

/// Key columns: one name serializes as a string, several as a list.
pub mod columns {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }

    pub fn serialize<S: Serializer>(v: &[String], s: S) -> Result<S::Ok, S::Error> {
        match v {
            [one] => one.serialize(s),
            many => many.serialize(s),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
        Ok(match OneOrMany::deserialize(d)? {
            OneOrMany::One(one) => vec![one],
            OneOrMany::Many(many) => many,
        })
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ColType {
    BigInt,
    Int,
    Float,
    Bool,
    String,
    Text,
    DateTime,
    Date,
    Time,
    Uuid,
    /// `jsonb`; values are JSON-compatible Python objects.
    Json,
    /// `numeric`; exact decimal values (Python `decimal.Decimal`), any precision.
    Decimal,
    /// `bytea` / `BLOB`; binary values (Python `bytes`, TypeScript `Uint8Array`).
    Bytes,
    /// `interval` / `INTEGER`; a signed whole number of microseconds (Python `timedelta`, TypeScript `Duration`).
    Duration,
}

/// How a column's values travel: the scalar type, whether the column is an array of
/// it, and the enum (index into the schema's enums) its values belong to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ValueType {
    pub ty: ColType,
    pub array: bool,
    pub enum_idx: Option<u32>,
}

impl ValueType {
    pub const fn scalar(ty: ColType) -> Self {
        ValueType { ty, array: false, enum_idx: None }
    }

    /// The type of one element of an array.
    pub const fn element(self) -> Self {
        ValueType { array: false, ..self }
    }
}

impl From<ColType> for ValueType {
    fn from(ty: ColType) -> Self {
        ValueType::scalar(ty)
    }
}

/// How an enum is stored.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnumStorage {
    /// A database enum type (`CREATE TYPE ... AS ENUM`), where the dialect has one.
    #[default]
    Native,
    /// A text column limited to the labels by a `CHECK` constraint.
    Text,
    /// An integer column limited to the values by a `CHECK` constraint.
    Int,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct EnumValueIr {
    /// The name in the schema (and of the language-side member).
    pub name: String,
    /// What the database stores: the label (`native`, `text`) or an integer (`int`).
    pub value: serde_json::Value,
    /// `@label("...")`: the short human name of the member. Apps read it; it changes no SQL.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// `@comment("...")` on the member: a longer note. Apps read it; it changes no SQL.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment: Option<String>,
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
pub struct EnumIr {
    pub name: String,
    /// The label of the app that declares the enum; empty for an enum no app declares.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub app: String,
    /// The database type name (`native` storage).
    pub db_name: String,
    #[serde(default)]
    pub storage: EnumStorage,
    /// Whether the table has a `CHECK` that limits the column to the members; `@@storage(text, check: false)` leaves it out.
    #[serde(skip_serializing_if = "is_true", default = "yes")]
    pub check: bool,
    /// Empty only in a migration state, for an enum with `check: false`: see [`EnumIr::members_known`].
    pub values: Vec<EnumValueIr>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment: Option<String>,
    /// `@@label("...")`: the short human name of the enum. Apps read it; it changes no SQL.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
}

/// How the values of a nested type are stored.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NestedStorage {
    /// One column for each scalar leaf.
    #[default]
    Columns,
    /// One JSON column for the whole tree.
    Json,
}

/// A `type` block: the shape of a nested value.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct TypeIr {
    pub name: String,
    /// The label of the app that declares the type; empty for a type no app declares.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub app: String,
    /// Default storage of every model field of this type (`@@storage`).
    #[serde(default)]
    pub storage: NestedStorage,
    pub fields: Vec<TypeFieldIr>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment: Option<String>,
}

/// A subfield of a nested type: a scalar or enum leaf, or another nested type.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct TypeFieldIr {
    pub name: String,
    pub nullable: bool,
    /// A list of the leaf type or of the nested type.
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub list: bool,
    /// The nested type of this subfield; `leaf` is `None` then.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none", default)]
    pub type_name: Option<String>,
    /// A scalar subfield: its column template (`column` is the name segment).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub leaf: Option<FieldIr>,
    /// The old name of a nested-type subfield (`@renamed_from`); a scalar subfield keeps it in `leaf`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub renamed_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
}

impl TypeFieldIr {
    pub fn display_label(&self) -> Option<&str> {
        self.label.as_deref().or_else(|| self.leaf.as_ref()?.label.as_deref())
    }
}

/// Where a lowered field sits in a nested value.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct NestedIr {
    /// The nested type of the model field.
    #[serde(rename = "type")]
    pub ty: String,
    pub storage: NestedStorage,
    /// The model field the value belongs to.
    pub field: String,
    /// The display label of the model field.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// Subfield names from the model field to this column; empty for a JSON field.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub path: Vec<String>,
    /// The model field is a list of the type (`A[]`); only JSON storage holds one.
    #[serde(skip_serializing_if = "is_false", default)]
    pub list: bool,
    /// A nullable level lies above this leaf. Its column carries no database `DEFAULT`:
    /// the engine applies the default when the group is set.
    #[serde(skip_serializing_if = "is_false", default)]
    pub under_null: bool,
    /// The model field of a `columns` group is non-null. A nullable middle level can put every
    /// leaf under a null, so the leaves alone do not tell whether the group is nullable.
    #[serde(skip_serializing_if = "is_false", default)]
    pub root_required: bool,
    /// Columns of the other leaves below the nearest nullable level, which has a CHECK. A
    /// migration that adds this leaf fills its default in the rows where one of them is set.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub present_with: Vec<String>,
}

#[derive(Deserialize, Serialize, Debug, Default, Clone)]
pub struct SchemaIr {
    /// Native source slots for migration reconciliation. Not part of database snapshots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_expression_slots: Vec<(String, String)>,
    /// Frozen storage identities for the complete application schema set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identities: Option<crate::identity::IdentityManifest>,
    /// The table prefix of each app that has one (label to prefix). A pass reads it for a table that it names itself.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub app_prefixes: std::collections::BTreeMap<String, String>,
    /// Human titles keyed by app identity.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub app_titles: std::collections::BTreeMap<String, String>,
    /// Database targeted by compilation. Older artifacts imply PostgreSQL.
    #[serde(default, skip_serializing_if = "crate::dialect::Dialect::is_postgres")]
    pub dialect: crate::dialect::Dialect,
    pub models: Vec<ModelIr>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partitions: Vec<PartitionIr>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub enums: Vec<EnumIr>,
    /// Nested types (`type` blocks).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub types: Vec<TypeIr>,
    /// Database extensions the schema needs (`CREATE EXTENSION`), on top of the ones
    /// required implicitly by column types, index methods and operator classes.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub extensions: Vec<ExtensionIr>,
    /// Stand-alone SQL functions (trigger functions declared next to their trigger are
    /// collected from the models instead).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub functions: Vec<FunctionIr>,
    /// Extensions the schema knows about (imported extension files) without
    /// requiring them: they are created only once something they provide is used.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub catalog: Vec<ExtensionIr>,
    /// Behavioral requirements are separate from the database extension catalog.
    #[serde(default, skip_serializing_if = "crate::extension::Requirements::is_empty")]
    pub behavior: crate::extension::Requirements,
    /// Roles of the `[database]` table's `exempt_roles` list: roles that an extension may give read access to the rows of its tables.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub exempt_roles: Vec<String>,
    /// Roles of the `[database]` table's `bypass_roles` list. A trigger that is skippable runs no skip in the database
    /// for any other role, so an empty list means no skip.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub bypass_roles: Vec<String>,
    /// The names of the database settings that scope reads and the runtimes send. Not written at the default.
    #[serde(skip_serializing_if = "ScopeSettingsIr::is_default", default)]
    pub scope_settings: ScopeSettingsIr,
    /// The `[database]` table's `hard_delete_setting`: the database setting that a hard delete sets to `'on'` in its transaction.
    /// An empty name means no setting: a hard delete sends nothing and no trigger reads one.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub hard_delete_setting: String,
}

/// The default setting of a scope key is `scope.<key>`.
pub const SCOPE_SETTING_PREFIX: &str = "scope.";
/// The default setting that lists the keys an `unscoped` block opens.
pub const BYPASS_SETTING: &str = "monorm.bypass";

/// The names of the database settings of scope. Every reader takes a name from here: the policy and fill trigger,
/// the history extension and the engine, which hands the names to the language bindings.
#[derive(Deserialize, Serialize, Debug, Default, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ScopeSettingsIr {
    /// The `[database]` table's `scope_prefix`: the setting of key `k` is `<prefix>.k`. Empty means `scope.<k>` and the typed
    /// comparison. A prefix also selects the list form: a value is `,`-separated text.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub prefix: String,
    /// The setting that lists the open keys, or that holds `bypass_value`; empty means `monorm.bypass`.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub bypass: String,
    /// The value of the bypass setting that opens every key. Empty means the key-list form.
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub bypass_value: String,
    /// The `[database]` table's `scope_role_check`: the bypass branch of the scope policy also needs a role of `bypass_roles`.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub role_check: bool,
}

impl ScopeSettingsIr {
    pub fn is_default(&self) -> bool { *self == Self::default() }

    /// The setting that holds the value of scope key `key`.
    pub fn key_setting(&self, key: &str) -> String {
        if self.prefix.is_empty() { format!("{SCOPE_SETTING_PREFIX}{key}") } else { format!("{}.{key}", self.prefix) }
    }

    /// True when a key value is `,`-separated text, so that one key can hold a list.
    pub fn list_form(&self) -> bool { !self.prefix.is_empty() }

    /// The setting that lists the keys an `unscoped` block opens, or that holds the bypass value.
    pub fn bypass_setting(&self) -> &str {
        if self.bypass.is_empty() { BYPASS_SETTING } else { &self.bypass }
    }

    /// The value that opens every key, when the bypass has the value form.
    pub fn bypass_value(&self) -> Option<&str> {
        (!self.bypass_value.is_empty()).then_some(self.bypass_value.as_str())
    }
}

impl SchemaIr {
    /// The model called `name` in the logical list, then in the storage snapshot.
    /// `identity` is a model identity (`orders.Order`; the plain name for a model with no app).
    pub fn models_named_mut<'a>(&'a mut self, identity: &'a str) -> impl Iterator<Item = &'a mut ModelIr> + 'a {
        self.models.iter_mut().chain(self.behavior.storage.iter_mut().flat_map(|s| s.models.iter_mut())).filter(move |m| m.identity() == identity)
    }

    /// The model with the identity `identity`.
    pub fn find_model(&self, identity: &str) -> Option<&ModelIr> {
        self.models.iter().find(|m| m.identity() == identity)
    }

    /// Stamps the schema contract that the IR needs, so that an older engine refuses the IR with both
    /// versions in the text and not with a parse error: the major when a record of slice 2c is in use (a hook of
    /// point 5 to 7, an `Expr` or `ExprHook` write assignment, an `Expr` or `Hook` client default), and the minor
    /// for a later field (`generated`, `managed`).
    /// Call it after the generate-time evaluation of expression hooks: that step swaps a binding for an `Expr` record.
    pub fn stamp_schema_contract(&mut self) {
        use crate::{extension::SCHEMA_CONTRACT, writes::AssignValue};
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        let defaults = self.models.iter().chain(physical).flat_map(|m| &m.fields)
            .any(|f| matches!(f.client_default, Some(ClientDefaultIr::Expr(_) | ClientDefaultIr::Hook { .. })));
        let assigns = self.behavior.write_assignments.iter().any(|a| matches!(a.value, AssignValue::Expr(_) | AssignValue::ExprHook { .. }));
        let hooks = self.behavior.hooks.iter().any(|h| (5..=7).contains(&h.point));
        if defaults || assigns || hooks { self.behavior.schema_contract = SCHEMA_CONTRACT; }
        // Contract 5.1 holds `FieldIr.generated`. An engine of 5.0 would read the field as a plain, writable column.
        let generated = self.models.iter().flat_map(|m| &m.fields).any(|f| f.generated.is_some());
        if generated {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(1);
        }
        // Contract 5.2 holds default filters of any expression shape. An engine of 5.1 reads only the shapes in `filter_needs_5_2`'s allow list.
        if self.behavior.read_defaults.iter().filter_map(|r| r.filter.as_ref()).any(filter_needs_5_2) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(2);
        }
        // Contract 5.3 holds `scoped_fields`, `ModelIr.rls`, `ModelIr.policies`, `extension_records` and `FieldAdapter.null_only`. An engine of 5.2 would skip the fill, the check and the policies, and refuse the records as an unknown field.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        let secured = self.models.iter().chain(physical).any(|m| !m.rls.is_off() || !m.policies.is_empty());
        if !self.behavior.scoped_fields.is_empty() || !self.behavior.extension_records.is_empty() || secured || !self.exempt_roles.is_empty() || self.behavior.field_adapters.iter().any(|a| a.null_only) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(3);
        }
        // Contract 5.5 holds `ColType::Duration`. An engine of 5.4 cannot parse the column type.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).flat_map(|m| &m.fields).any(|f| f.ty == ColType::Duration) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(5);
        }
        // Contract 5.6 holds `RelationIr.owns`. An engine of 5.5 would ignore the flag and leave the owned row behind.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).flat_map(|m| &m.relations).any(|r| r.owns) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(6);
        }
        // Contract 5.7 holds `RelationIr.path` and `RelationIr.constraint`. An engine of 5.6 would read a linked relation as a has-many with no key, and would add the foreign key that `constraint: false` leaves out.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).flat_map(|m| &m.relations).any(|r| !r.path.is_empty() || !r.constraint) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(7);
        }
        // An older engine cannot enforce write rules or parse insert assignments.
        if !self.behavior.write_rules.is_empty() || self.behavior.write_assignments.iter().any(|a| a.on.contains(&crate::writes::WriteKind::Insert)) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(10);
        }
        // Contract 5.8 holds the new `TriggerIr` fields. An engine of 5.7 would drop a transition table, a deferral, a helper or a guard silently.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        let uses_5_8_fields = |t: &TriggerIr| t.old_table.is_some() || t.new_table.is_some() || t.deferrable.is_some() || t.declare.is_some() || !t.changes.is_empty() || t.guard;
        if self.models.iter().chain(physical).flat_map(|m| &m.triggers).any(uses_5_8_fields) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(8);
        }
        // Contract 5.9 holds `RelationIr.conditions` and `RelationIr.members`. An engine of 5.8 would drop a fixed condition and read a union as one relation.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).flat_map(|m| &m.relations).any(RelationIr::is_conditioned) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(9);
        }
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).any(|m| !m.managed) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(11);
        }
        // Contract 5.12 holds `scope_settings`. An engine of 5.11 would read every scope setting at its default name.
        if !self.scope_settings.is_default() {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(12);
        }
        // Contract 5.13 holds `hard_delete_setting`. An engine of 5.12 would not send it and a library of 5.12 would make triggers that never skip.
        if !self.hard_delete_setting.is_empty() {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(13);
        }
        // Contract 5.15 holds `ModelIr.app` and the identities (`label.Model`) in every field that names a model. An engine of 5.14 would look a model up by its plain name.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).any(|m| !m.app.is_empty()) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(15);
        }
        // Contract 5.19 holds `ModelIr.table_app`. An engine of 5.18 would put the table of an override in the history of the override's own app.
        let physical = self.behavior.storage.iter().flat_map(|s| &s.models);
        if self.models.iter().chain(physical).any(|m| !m.table_app.is_empty()) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(19);
        }
        // Contract 5.22 holds `EnumIr.check`. An engine of 5.21 would ignore the flag and add the check to the table.
        if self.enums.iter().any(|e| !e.check) {
            self.behavior.schema_contract = SCHEMA_CONTRACT;
            self.behavior.schema_contract_minor = self.behavior.schema_contract_minor.max(22);
        }
    }

    /// Parse the IR that generated models embed; an older ORM can write fields this one rejects.
    pub fn from_json(json: &str) -> Result<Self, String> {
        // The version comes first: an IR of a newer contract fails with both versions, not with a serde error about a record.
        #[derive(Deserialize)]
        struct Head {
            #[serde(default)]
            behavior: HeadBehavior,
            #[serde(default)]
            models: Vec<LegacyModel>,
        }
        #[derive(Deserialize)]
        struct LegacyModel { #[serde(default)] protected_write: bool }
        #[derive(Default, Deserialize)]
        struct HeadBehavior { #[serde(default)] schema_contract: u32, #[serde(default)] schema_contract_minor: u32 }
        if let Ok(Head { behavior, models }) = serde_json::from_str(json) {
            let found = crate::version::ContractVersion::new(behavior.schema_contract.min(u16::MAX.into()) as u16, behavior.schema_contract_minor.min(u16::MAX.into()) as u16);
            if found > crate::extension::SCHEMA_CONTRACT_VERSION {
                return Err(format!("schema contract {found} is newer than this engine ({}); update the ORM, or regenerate the models with an older one", crate::extension::SCHEMA_CONTRACT_VERSION));
            }
            if models.iter().any(|m| m.protected_write) {
                return Err("schema IR contains removed write protection; update the schema and regenerate the models".into());
            }
        }
        let ir: Self = serde_json::from_str(json).map_err(|e| format!("invalid schema IR: {e}; if another ORM version generated the models, regenerate the models and rebuild the native artifact"))?;
        let (found, engine) = (ir.behavior.schema_contract, crate::extension::SCHEMA_CONTRACT);
        if found != 0 && found < engine {
            return Err(format!("schema contract {found} is older than this engine (schema contract {}); regenerate the models and rebuild the native artifact", crate::extension::SCHEMA_CONTRACT_VERSION));
        }
        Ok(ir)
    }
}

/// True when a default filter holds an `Expr` that an engine of contract 5.1 cannot read: only a column of the root model,
/// a comparison, `and`, `or`, `not`, a null test and an `int`, `text`, `const` or `scope` operand are 5.1 shapes.
fn filter_needs_5_2(filter: &serde_json::Value) -> bool {
    use serde_json::Value;
    let Value::Object(node) = filter else { return true };
    let children = |keys: &[&str]| keys.iter().filter_map(|k| node.get(*k)).any(filter_needs_5_2);
    match node.get("t").and_then(Value::as_str) {
        Some("col") => node.get("path").and_then(Value::as_array).is_none_or(|p| !p.is_empty()) || node.get("sub").is_some_and(|s| s.as_array().is_none_or(|s| !s.is_empty())),
        Some("cmp") => children(&["l", "r"]),
        Some("and" | "or") => node.get("items").and_then(Value::as_array).is_none_or(|items| items.iter().any(filter_needs_5_2)),
        Some("not" | "is_null") => children(&["item"]),
        Some("int" | "text" | "const" | "scope") => false,
        _ => true,
    }
}

#[cfg(test)]
mod schema_json {
    #[test]
    fn old_query_defaults_require_regeneration_and_rebuild() {
        let old = r#"{"models":[],"behavior":{"schema_contract":1,"query_defaults":[]}}"#;
        let error = super::SchemaIr::from_json(old).unwrap_err();
        assert!(error.contains("query_defaults") && error.contains("regenerate") && error.contains("rebuild"), "{error}");
    }
    #[test]
    fn an_ir_of_a_newer_contract_names_both_versions_before_any_record_error() {
        let engine = crate::extension::SCHEMA_CONTRACT_VERSION;
        let newer = format!(r#"{{"models":[],"behavior":{{"schema_contract":{},"schema_contract_minor":{},"hooks":[{{"from_the_future":1}}]}}}}"#, engine.major, engine.minor + 1);
        let error = super::SchemaIr::from_json(&newer).unwrap_err();
        assert!(error.contains(&format!("schema contract {}.{} is newer than this engine ({engine})", engine.major, engine.minor + 1)), "{error}");
        let major = format!(r#"{{"models":[],"behavior":{{"schema_contract":{}}}}}"#, engine.major + 1);
        assert!(super::SchemaIr::from_json(&major).unwrap_err().contains(&format!("schema contract {}.0 is newer than this engine ({engine})", engine.major + 1)));
        let older = r#"{"models":[],"behavior":{"schema_contract":2}}"#;
        let error = super::SchemaIr::from_json(older).unwrap_err();
        assert!(error.contains(&format!("schema contract 2 is older than this engine (schema contract {engine})")) && error.contains("regenerate"), "{error}");
        let records = r#"{"models":[],"behavior":{"schema_contract":2,"generic_relations":[{"model":"A"}]}}"#;
        assert!(super::SchemaIr::from_json(records).unwrap_err().contains("regenerate"));
        let same = r#"{"models":[],"behavior":{"schema_contract":5,"hooks":[{"source":"a","point":2,"model":"M","export":"e"}]}}"#;
        assert_eq!(super::SchemaIr::from_json(same).unwrap().behavior.hooks.len(), 1);
    }
    #[test]
    fn an_ir_with_proxy_records_of_the_old_major_names_the_cure() {
        let key = ["proxy", "models"].join("_");
        let old = format!(r#"{{"models":[],"behavior":{{"schema_contract":3,"{key}":[{{"model":"A","parent":"U"}}]}}}}"#);
        let error = super::SchemaIr::from_json(&old).unwrap_err();
        assert!(error.contains(&format!("unknown field `{key}`")) && error.contains("regenerate the models and rebuild the native artifact"), "{error}");
    }
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct ModelIr {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<PartitionKeyIr>,
    pub name: String,
    /// The label of the app that owns the model; empty only for a derived model. A pass sets it on the model that it makes, from the model that declares it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app: String,
    /// The label of the app whose history owns the table, when it is not `app`: a pass that makes a model replace another one gives it the app of its own schema and the table of the replaced model.
    /// `app` names the model (its identity, its permissions, its pages in a host such as an admin page); `table_app` names the migration history that creates its table. Empty means `app`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub table_app: String,
    pub table: String,
    /// Whether the schema explicitly declares `@@map`, independently of import prefixes.
    #[serde(default, skip_serializing_if = "crate::ir::is_false")]
    pub mapped: bool,
    /// Whether migrations own the table. Queries and writes use the model either way.
    #[serde(default = "managed_by_default", skip_serializing_if = "is_true")]
    pub managed: bool,
    pub fields: Vec<FieldIr>,
    /// `@@id([a, b])`: the key fields in key order. Empty for a one-field `@id`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub primary_key: Vec<String>,
    /// The primary key constraint's database name (`@@id(map:)`); default `<table>_pkey`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub pk_name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub relations: Vec<RelationIr>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub indexes: Vec<IndexIr>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub constraints: Vec<ConstraintIr>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub triggers: Vec<TriggerIr>,
    /// Row-level security of the table (PostgreSQL only).
    #[serde(skip_serializing_if = "RlsIr::is_off", default)]
    pub rls: RlsIr,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub policies: Vec<PolicyIr>,
    /// Previous table name, so the migration generator emits a rename instead of a
    /// drop + create.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub renamed_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment: Option<String>,
    /// `@@label("...")`: the short human name of the model. Apps read it; it changes no SQL.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// `@@query_set("Class")`: the class name only. Codegen finds the module.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub query_set: Option<String>,
    /// `@@model_methods("Class")`: a class whose methods go on each instance.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub model_methods: Option<String>,
    /// The model whose declaration gave the two class names, when a pass copied them (inheritance).
    /// Codegen looks for the classes in the package of that model's schema file; empty means this model.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub classes_from: Option<String>,
    /// A SQL view (a `view` block): the model reads a database view and never writes. It has no table.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub sql_view: Option<SqlViewIr>,
}

/// The database view behind a `view` block. The body is opaque SQL from the sidecar file; the core never parses it.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct SqlViewIr {
    pub body: String,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub materialized: bool,
    /// Views (by model name) that this view reads: they come first on create and last on drop.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub depends_on: Vec<String>,
}

/// Why a name cannot be a new field or relation of a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewMemberError {
    /// Empty, or not an identifier.
    Invalid,
    /// A field or a relation of the model has the name.
    Collides,
}

/// The identity `label.Name` of the model `name` that the app `app` owns; the plain name when the app is empty.
pub fn model_identity(app: &str, name: &str) -> String {
    if app.is_empty() { name.to_owned() } else { format!("{app}.{name}") }
}

impl EnumIr {
    /// `label.Name`; the plain name for an enum with no app.
    pub fn identity(&self) -> String { model_identity(&self.app, &self.name) }

    /// Whether `values` lists the members. A schema always has members; a migration state leaves them out for an enum with `check: false`.
    pub fn members_known(&self) -> bool { self.check || !self.values.is_empty() }
}

impl TypeIr {
    /// `label.Name`; the plain name for a type with no app.
    pub fn identity(&self) -> String { model_identity(&self.app, &self.name) }
}

impl ModelIr {
    /// `label.Name`; the plain name for a model with no app.
    pub fn identity(&self) -> String { model_identity(&self.app, &self.name) }

    /// Whether `identity` is the identity of this model, without building it.
    pub fn is_identity(&self, identity: &str) -> bool {
        if self.app.is_empty() { self.name == identity } else { identity.strip_prefix(self.app.as_str()).and_then(|r| r.strip_prefix('.')) == Some(self.name.as_str()) }
    }

    /// The identity of a model `name` in the app of this model.
    pub fn app_identity(&self, name: &str) -> String { model_identity(&self.app, name) }

    /// Add `policy`; a policy of the same name is an error.
    pub fn push_policy(&mut self, policy: PolicyIr) -> Result<(), String> {
        if self.policies.iter().any(|p| p.name == policy.name) { return Err(format!("{} already has a policy {}", self.name, policy.name)); }
        self.policies.push(policy);
        Ok(())
    }

    /// Add `trigger`; a trigger of the same name is an error.
    pub fn push_trigger(&mut self, trigger: TriggerIr) -> Result<(), String> {
        if self.triggers.iter().any(|t| t.name == trigger.name) { return Err(format!("{} already has a trigger {}", self.name, trigger.name)); }
        self.triggers.push(trigger);
        Ok(())
    }

    /// `name` may become a new field or relation: a nonempty identifier that no member of the model has.
    pub fn check_new_member(&self, name: &str) -> Result<(), NewMemberError> {
        let identifier = !name.is_empty() && name.chars().enumerate().all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || i > 0 && c.is_ascii_digit());
        if !identifier { return Err(NewMemberError::Invalid); }
        if self.fields.iter().any(|f| f.name == name) || self.relations.iter().any(|r| r.name == name) { return Err(NewMemberError::Collides); }
        Ok(())
    }

    /// The primary key field names in key order.
    pub fn key_fields(&self) -> Vec<&str> {
        if self.primary_key.is_empty() {
            self.fields.iter().filter(|f| f.primary_key).map(|f| f.name.as_str()).collect()
        } else {
            self.primary_key.iter().map(String::as_str).collect()
        }
    }
}

/// A generated column: the SQL of its expression for the schema dialect, and STORED or VIRTUAL.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct GeneratedIr {
    pub sql: String,
    pub stored: bool,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct FieldIr {
    pub name: String,
    pub column: String,
    #[serde(rename = "type")]
    pub ty: ColType,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub nullable: bool,
    /// An array of `type` (`text[]`, `integer[]`, ...).
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub array: bool,
    /// The schema enum the values belong to; `type` is how they are stored.
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none", default)]
    pub enum_name: Option<String>,
    /// Index of `enum_name` in the schema's enums, set when the schema is validated.
    #[serde(skip)]
    pub enum_idx: Option<u32>,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub primary_key: bool,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub auto_increment: bool,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub unique: bool,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub index: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_length: Option<u32>,
    /// Literal server-side default (number, bool or string).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default: Option<serde_json::Value>,
    /// A Decimal `@default` with every digit as written (`"1.50"`, or a list of such texts); `default` holds the JSON number.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_decimal: Option<serde_json::Value>,
    /// Server-side `DEFAULT now()`.
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub default_now: bool,
    /// Server-side default as a raw SQL expression (`gen_random_uuid()`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub default_sql: Option<String>,
    /// ORM insert default (`@client_default`); never in the DDL or a migration snapshot.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub client_default: Option<ClientDefaultIr>,
    /// Enum members a proxy field expects (`Status(ACTIVE)`); the proxy pass consumes it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub enum_subset: Option<Vec<String>>,
    /// SQL type overriding the one derived from `type` (`citext`, `vector(3)`). `type`
    /// then only says how values convert to and from the frontend language.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub db_type: Option<String>,
    /// SQL wrapped around the column when it is read, `{}` standing for the column
    /// (`CAST({} AS text)`), for types the driver can't decode directly.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub read_sql: Option<String>,
    /// SQL wrapped around every bound value written to or compared with the column,
    /// `{}` standing for the parameter (`CAST({} AS citext)`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub write_sql: Option<String>,
    /// Column-level `CHECK` expression (raw SQL).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub check: Option<String>,
    /// `GENERATED ALWAYS AS (sql)`: the database computes the column, so no write can set it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub generated: Option<GeneratedIr>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub renamed_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub comment: Option<String>,
    /// `@label("...")`: the short human name of the field. Apps read it; it changes no SQL.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// Extensions this column's type needs.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub requires: Vec<String>,
    /// Per-language type hints for generated code (`{"python": "list[float]"}`).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty", default)]
    pub hints: std::collections::BTreeMap<String, String>,
    /// Set on the columns (or the JSON column) a nested field lowers to.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub nested: Option<NestedIr>,
}

/// A value the ORM fills into an omitted insert value, before native transforms.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ClientDefaultIr {
    /// A literal in the field's stored form (an enum value, not its member name).
    Value(serde_json::Value),
    /// A value made for each row.
    Call(ClientCall),
    /// A query IR expression (the JSON of `Expr`) over `scope.<name>` and literals. The insert puts it in the
    /// VALUES of each row that omits the field; the field takes no transform or validator.
    Expr(serde_json::Value),
    /// A query IR expression that a library hook (point 7) returns. The hook reads the request context, and the
    /// engine calls it once for each insert statement. `monorm generate` evaluates a hook that reads no context once
    /// and stores the result as `Expr`.
    Hook { export: String },
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClientCall {
    Uuid,
    Uuid7,
    Now,
}

/// Why a client default value does not fit its column; `Display` is the text that callers show after the field name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientDefaultError {
    NotAnArray,
    Int32,
    Int64,
    Number,
    Bool,
    Text,
    TextOrNumber,
    BytesUnsupported,
    DurationUnsupported,
}

impl std::fmt::Display for ClientDefaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAnArray => "requires an array",
            Self::Int32 => "requires int32",
            Self::Int64 => "requires int64",
            Self::Number => "requires a number",
            Self::Bool => "requires a bool",
            Self::Text => "requires text",
            Self::TextOrNumber => "requires text or a number",
            Self::BytesUnsupported => "is not supported on a Bytes field",
            Self::DurationUnsupported => "is not supported on a Duration field",
        })
    }
}

impl FieldIr {
    pub fn value_type(&self) -> ValueType {
        ValueType { ty: self.ty, array: self.array, enum_idx: self.enum_idx }
    }

    /// A column a write can name: not a group of nested columns, and not computed by the database.
    pub fn is_writable_column(&self) -> bool {
        self.nested.is_none() && self.generated.is_none()
    }

    /// The database fills the column when a write leaves it out: a default, a sequence or a generated expression.
    pub fn has_server_default(&self) -> bool {
        self.default.is_some() || self.default_now || self.default_sql.is_some() || self.auto_increment || self.generated.is_some()
    }

    /// Whether `value` has the JSON shape that a client default of this column stores: the reason when it does not.
    /// The check covers the shape only; a null is always accepted, and the host parses the text of dates and UUIDs.
    pub fn check_client_default(&self, value: &serde_json::Value) -> Result<(), ClientDefaultError> {
        if value.is_null() { return Ok(()); }
        if self.array {
            let values = value.as_array().ok_or(ClientDefaultError::NotAnArray)?;
            let element = FieldIr { array: false, ..self.clone() };
            return values.iter().try_for_each(|v| element.check_client_default(v));
        }
        let fits = match self.ty {
            ColType::Int => value.as_i64().is_some_and(|v| i32::try_from(v).is_ok()),
            ColType::BigInt => value.is_i64(),
            ColType::Float => value.is_number(),
            ColType::Bool => value.is_boolean(),
            ColType::Json => true,
            ColType::Decimal => value.is_string() || value.is_number(),
            ColType::Bytes => false,
            ColType::String | ColType::Text | ColType::DateTime | ColType::Date | ColType::Time | ColType::Uuid => value.is_string(),
            ColType::Duration => false,
        };
        if fits { return Ok(()); }
        Err(match self.ty {
            ColType::Int => ClientDefaultError::Int32,
            ColType::BigInt => ClientDefaultError::Int64,
            ColType::Float => ClientDefaultError::Number,
            ColType::Bool => ClientDefaultError::Bool,
            ColType::Decimal => ClientDefaultError::TextOrNumber,
            ColType::Bytes => ClientDefaultError::BytesUnsupported,
            ColType::Duration => ClientDefaultError::DurationUnsupported,
            _ => ClientDefaultError::Text,
        })
    }

    /// A column named `name` that holds the key `key`: the type and the storage encoding of `key`, nothing else.
    pub fn key_like(name: &str, key: &FieldIr) -> FieldIr {
        FieldIr {
            enum_name: key.enum_name.clone(),
            max_length: key.max_length,
            db_type: key.db_type.clone(),
            read_sql: key.read_sql.clone(),
            write_sql: key.write_sql.clone(),
            requires: key.requires.clone(),
            ..FieldIr::plain(name, key.ty)
        }
    }

    /// A plain column: no key, default or SQL templates.
    pub fn plain(name: &str, ty: ColType) -> FieldIr {
        FieldIr {
            name: name.to_owned(),
            column: name.to_owned(),
            ty,
            nullable: true,
            array: false,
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
            hints: Default::default(),
            nested: None,
        }
    }
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelKind {
    /// At most one target row per source row (belongs-to / has-one).
    One,
    /// Any number of target rows per source row (has-many, many-to-many).
    Many,
}

/// The join model of a many-to-many relation: `source.from == join.source` and
/// `join.target == target.to`.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ThroughIr {
    pub model: String,
    /// Field of the join model holding the source row's key.
    pub source: String,
    /// Field of the join model holding the target row's key.
    pub target: String,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OnDelete {
    Cascade,
    SetNull,
    SetDefault,
    Restrict,
    NoAction,
}

/// `source.from == target.to` links a source row to its related target rows, or, with
/// `through`, a row of the join model links them.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct RelationIr {
    pub name: String,
    pub kind: RelKind,
    pub target: String,
    /// `source.from[i] == target.to[i]`, one pair per key column.
    #[serde(with = "columns")]
    pub from: Vec<String>,
    #[serde(with = "columns")]
    pub to: Vec<String>,
    /// True on the side that owns the foreign key constraint (`from` is the FK column).
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub foreign_key: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub on_delete: Option<OnDelete>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub on_update: Option<OnDelete>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deferrable: Option<Deferrable>,
    /// The foreign key's database name (`map:`); default `<table>_<column>_fkey`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fk_name: Option<String>,
    /// Many-to-many through a join model.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub through: Option<ThroughIr>,
    /// The `@relation("name")` text of a back relation that has no owning relation yet,
    /// in a model whose pass derives it (`from` and `to` are empty). A pass consumes it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// The join model name template (`through: "{model}Role"`) of a many-to-many relation that has no
    /// join model yet, set together with `label`. A pass consumes it.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub join_label: Option<String>,
    /// The human name supplied by the relation field's @label.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub title: Option<String>,
    /// The owner holds the key of a row that lives only while an owner points at it (schema contract 5.6).
    /// Only a to-one side with key fields sets it; the database deletes the target with its last owner.
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub owns: bool,
    /// The relations to follow, in order, for a linked relation (schema contract 5.7): each name is a relation of the model
    /// the previous hop reaches. A linked relation is read-only and has no key fields; `kind` is `One` when every hop is to-one.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub path: Vec<String>,
    /// False on a to-one side with key fields that has no `FOREIGN KEY` constraint (schema contract 5.7).
    /// `foreign_key` still marks the side that holds the key.
    #[serde(skip_serializing_if = "crate::ir::is_true", default = "crate::ir::yes")]
    pub constraint: bool,
    /// Constant equalities on the source or target of this relation.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub conditions: Vec<RelationCondition>,
    /// Mutually exclusive to-one relations exposed through this relation name.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub members: Vec<RelationIr>,
}

/// A constant equality that every plan of the relation adds: `field` of the `side` model equals `value`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RelationCondition {
    pub side: RelationSide,
    pub field: String,
    pub value: serde_json::Value,
}

/// The model of a relation that a fixed condition reads.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RelationSide { Source, Target }

impl RelationIr {
    /// True when the relation has fixed conditions or union members: a consumer that reads only `from` and `to` must refuse it.
    pub fn is_conditioned(&self) -> bool {
        !self.conditions.is_empty() || !self.members.is_empty()
    }

    /// The relation itself, then each union member: the relations a plan reads for one name.
    pub fn with_members(&self) -> impl Iterator<Item = &RelationIr> {
        std::iter::once(self).chain(&self.members)
    }

    /// A to-one relation from `from` of the owner to `to` of `target`, with no foreign key and no other option.
    pub fn one(name: &str, target: &str, from: &str, to: &str) -> RelationIr {
        RelationIr {
            name: name.to_owned(), kind: RelKind::One, target: target.to_owned(), from: vec![from.to_owned()], to: vec![to.to_owned()],
            foreign_key: false, on_delete: None, on_update: None, deferrable: None, fk_name: None, through: None, label: None, join_label: None, title: None, owns: false,
            path: vec![], constraint: true, conditions: vec![], members: vec![],
        }
    }
}

/// The fields of a model that has no table. Codegen emits a type for it and no runtime model.
#[derive(Deserialize, Serialize, Clone, Debug)]
pub struct TypeModel {
    pub name: String,
    pub fields: Vec<FieldIr>,
    /// The models that extend this one directly, in schema order; they are the models
    /// whose generated type includes this one.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub extended_by: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// Schema objects for migrations
// ---------------------------------------------------------------------------------------

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Deferrable {
    /// `DEFERRABLE INITIALLY IMMEDIATE`
    Immediate,
    /// `DEFERRABLE INITIALLY DEFERRED`
    Deferred,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Nulls {
    First,
    Last,
}

/// One key of an index: a field of the model or a raw SQL expression.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Default)]
pub struct IndexColumnIr {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub opclass: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub collation: Option<String>,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub desc: bool,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub nulls: Option<Nulls>,
}

#[derive(Deserialize, Serialize, Debug, Clone, Default)]
pub struct IndexIr {
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub name: Option<String>,
    pub columns: Vec<IndexColumnIr>,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub unique: bool,
    /// Access method (`btree` when absent): `gin`, `gist`, `brin`, `hnsw`, ...
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub method: Option<String>,
    /// Partial index predicate (raw SQL).
    #[serde(skip_serializing_if = "Option::is_none", default, rename = "where")]
    pub where_: Option<String>,
    /// Non-key fields stored in the index (`INCLUDE`).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub include: Vec<String>,
    /// Storage parameters (`WITH (m = 16)`), values rendered as given.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub with: Vec<(String, String)>,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub nulls_not_distinct: bool,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub requires: Vec<String>,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConstraintIr {
    Unique {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        name: Option<String>,
        fields: Vec<String>,
        #[serde(skip_serializing_if = "crate::ir::is_false", default)]
        nulls_not_distinct: bool,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        deferrable: Option<Deferrable>,
    },
    Check {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        name: Option<String>,
        expr: String,
    },
    /// `EXCLUDE USING <method> (<element> WITH <operator>, ...)`.
    Exclude {
        #[serde(skip_serializing_if = "Option::is_none", default)]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        method: Option<String>,
        elements: Vec<ExcludeElementIr>,
        #[serde(skip_serializing_if = "Option::is_none", default, rename = "where")]
        where_: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none", default)]
        deferrable: Option<Deferrable>,
        #[serde(skip_serializing_if = "Vec::is_empty", default)]
        requires: Vec<String>,
    },
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct ExcludeElementIr {
    #[serde(flatten)]
    pub column: IndexColumnIr,
    pub operator: String,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TriggerEvent {
    Insert,
    Update,
    Delete,
    Truncate,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TriggerTiming {
    #[default]
    Before,
    After,
    InsteadOf,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ForEach {
    #[default]
    Row,
    Statement,
}

/// A trigger runs either a schema-level function (`function`) or its own body
/// (`body`), from which a function named `<table>_<trigger>` is generated.
#[derive(Deserialize, Serialize, Debug, Clone, Default)]
pub struct TriggerIr {
    pub name: String,
    pub timing: TriggerTiming,
    pub events: Vec<TriggerEvent>,
    /// `UPDATE OF <fields>`.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub update_of: Vec<String>,
    #[serde(default)]
    pub for_each: ForEach,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub when: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub function: Option<String>,
    /// Literal arguments passed to the function (`TG_ARGV`).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub language: Option<String>,
    /// The name that a caller gives to `skip_triggers` to switch this trigger off for a block. The extension that
    /// generates the trigger adds the test of `monorm.skip` to its `WHEN` clause (see `sql::skip_guard`).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub skippable: Option<String>,
    /// The name of a database rule on the table that this trigger replaces (schema contract 5.3). A baseline
    /// snapshot leaves the trigger out and records the rule; the next migration drops the rule and creates the trigger.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub replaces_rule: Option<String>,
    /// `REFERENCING OLD TABLE AS <name>` (schema contract 5.8). Needs an `after` statement or row trigger on one event.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub old_table: Option<String>,
    /// `REFERENCING NEW TABLE AS <name>` (schema contract 5.8).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub new_table: Option<String>,
    /// `CREATE CONSTRAINT TRIGGER ... DEFERRABLE INITIALLY <mode>` (schema contract 5.8).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub deferrable: Option<Deferrable>,
    /// The `DECLARE` section of a generated function body, without the keyword (schema contract 5.8).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub declare: Option<String>,
    /// Change helpers of the condition (schema contract 5.8). The migration builder expands them, joined with AND, after `when`:
    /// `exclude_auto` needs the write assignments that the extensions add.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub changes: Vec<ChangeIr>,
    /// The migration builder ANDs the core skip guard of `skippable` into `WHEN` (schema contract 5.8). An extension that
    /// builds its own guard leaves this off.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub guard: bool,
}

/// What a change helper tests: `any_change`, `all_change`, `any_dont_change` or `all_dont_change`.
#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    AnyChange,
    AllChange,
    AnyDontChange,
    AllDontChange,
}

/// One change helper of a trigger condition. An empty `fields` means every field of the model.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ChangeIr {
    pub kind: ChangeKind,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fields: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub exclude: Vec<String>,
    /// Leave out the fields that a write assignment sets on every update (such as `updated_at`).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub exclude_auto: bool,
}

/// Row-level security of a table. `forced` makes the table owner obey the policies as well.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RlsIr {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub forced: bool,
}

impl RlsIr {
    pub fn is_off(&self) -> bool { !self.enabled && !self.forced }
}

/// The statements that a policy covers.
#[derive(Deserialize, Serialize, Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum PolicyCommand {
    #[default]
    All,
    Select,
    Insert,
    Update,
    Delete,
}

/// The serde default of a `managed` flag: a model or table is managed unless it says otherwise.
pub fn managed_by_default() -> bool { true }

/// The serde `skip_serializing_if` of a flag that is true by default.
pub fn is_true(b: &bool) -> bool { *b }

/// A row-level security policy. `using` filters the rows that a statement sees; `with_check` tests the rows that it writes.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
pub struct PolicyIr {
    pub name: String,
    #[serde(default)]
    pub command: PolicyCommand,
    /// Empty means every role (`PUBLIC`).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub using: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub with_check: Option<String>,
    #[serde(skip_serializing_if = "is_true", default = "yes")]
    pub permissive: bool,
    /// The migration creates the policy only when every role of `roles` exists in the database.
    #[serde(skip_serializing_if = "is_false", default)]
    pub if_roles_exist: bool,
}

impl Default for PolicyIr {
    fn default() -> Self {
        PolicyIr { name: String::new(), command: PolicyCommand::All, roles: vec![], using: None, with_check: None, permissive: true, if_roles_exist: false }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct FunctionIr {
    pub name: String,
    /// Argument list as SQL (`a integer, b text`); empty for trigger functions.
    #[serde(default)]
    pub args: String,
    pub returns: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub language: Option<String>,
    pub body: String,
    /// `immutable`, `stable` or `volatile`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub volatility: Option<String>,
    #[serde(skip_serializing_if = "crate::ir::is_false", default)]
    pub security_definer: bool,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct ExtensionIr {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub schema: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub version: Option<String>,
    /// What the extension adds, so references to it pull it in automatically. Known
    /// extensions (`pg_trgm`, `vector`, ...) don't need this; see `ext.rs`.
    #[serde(skip_serializing_if = "Provides::is_empty", default)]
    pub provides: Provides,
}

#[derive(Deserialize, Serialize, Debug, Clone, Default)]
pub struct Provides {
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub types: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub index_methods: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub opclasses: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub functions: Vec<String>,
}

// ---------------------------------------------------------------------------------------
// Query IR
// ---------------------------------------------------------------------------------------

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// Arrays: `l @> r` (every element of `r` is in `l`).
    Contains,
    /// Arrays: `l <@ r`.
    ContainedBy,
    /// Arrays: `l && r` (an element in common).
    Overlaps,
    /// JSON: `l ? r`, the object has the key `r` (or the array the string element).
    HasKey,
    /// Full-text search: `l @@ r`, the tsvector `l` matches the tsquery `r`.
    Match,
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    /// `l || r`: string concatenation; NULL when either side is NULL.
    Concat,
    /// `l || r` on `jsonb`: the objects merged (keys of `r` win), or the arrays joined.
    JsonMerge,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Expr {
    /// A field reached from the query's root model through `path` (relation names).
    /// With `sub`, a subfield of a nested `json` field: `address.geo.lat` is `name: "address"`, `sub: ["geo", "lat"]`.
    /// `alias` (empty, or one entry per `path` hop) tags a hop `User.posts.alias()`: a hop with the same
    /// nonzero tag is one related row for the whole query, a different tag is another row.
    Col { path: Vec<String>, name: String, #[serde(default, skip_serializing_if = "Vec::is_empty")] sub: Vec<String>, #[serde(default, skip_serializing_if = "Vec::is_empty")] alias: Vec<u32> },
    Param { i: usize },
    Const { value: bool },
    /// SQL `NULL`; as a whole nested field, every leaf is null.
    Null,
    /// A value of a nested type: its subfields by name. A subfield left out is null.
    /// Compared with a nested field it is the `AND` of the subfield comparisons;
    /// assigned to one it replaces the whole value.
    Object { fields: Vec<ObjectField> },
    Cmp { op: CmpOp, l: Box<Expr>, r: Box<Expr> },
    Arith { op: ArithOp, l: Box<Expr>, r: Box<Expr> },
    And { items: Vec<Expr> },
    Or { items: Vec<Expr> },
    Not { item: Box<Expr> },
    In { item: Box<Expr>, values: Vec<Expr>, #[serde(default)] neg: bool },
    /// `item IN (<param i>)` where parameter `i` is a list of any length (`in_(param("ids"))`): one array or JSON bind.
    InParam { item: Box<Expr>, i: usize, #[serde(default)] neg: bool },
    IsNull { item: Box<Expr>, #[serde(default)] neg: bool },
    Like { item: Box<Expr>, pattern: Box<Expr>, #[serde(default)] ci: bool, #[serde(default)] neg: bool },
    /// `EXCLUDED.<field>`: the row proposed for insertion, in an upsert's `DO UPDATE`.
    Excluded { name: String },
    /// A SQL function. Aggregates (`count`, `sum`, ...) whose arguments go through a
    /// to-many relation are computed per row in a correlated subquery; `count` with no
    /// argument (or a relation path in `rel`) counts rows.
    Func {
        name: String,
        #[serde(default)]
        args: Vec<Expr>,
        /// `count(User.posts)`: the relation whose rows are counted.
        #[serde(default)]
        rel: Option<Vec<String>>,
        #[serde(default)]
        distinct: bool,
        /// Aggregates: `FILTER (WHERE <filter>)`, the rows the aggregate reads.
        #[serde(default)]
        filter: Option<Box<Expr>>,
        /// Ordered-input aggregates (`array_agg`): `ORDER BY` inside the call.
        #[serde(default)]
        order_by: Vec<Order>,
    },
    /// `CASE WHEN <cond> THEN <value> ... ELSE <default> END`; `ELSE NULL` without one.
    Case {
        whens: Vec<When>,
        #[serde(default)]
        default: Option<Box<Expr>>,
    },
    /// `<item> -> <key> -> ...`: a `jsonb` value inside a JSON column; with `text`, the
    /// last step is `->>` and the value is text.
    JsonPath {
        item: Box<Expr>,
        path: Vec<JsonKey>,
        #[serde(default)]
        text: bool,
    },
    /// `<item> [NOT] IN (SELECT <one column> ...)`.
    InSelect { item: Box<Expr>, select: Box<Select>, #[serde(default)] neg: bool },
    /// An integer written into the SQL (window function offsets, `ntile` buckets).
    Int { value: i64 },
    /// Bound schema-policy string literal.
    Text { value: String },
    /// `scope.<name>` in a default filter: the value the frontend's `scope(...)` gives,
    /// bound like a parameter. A statement without that value fails (closed by default).
    Scope { name: String },
    /// A field of an enclosing query's root model (or CTE), `depth` queries up:
    /// `outer(User.id)` in a subquery of a `User` query. A `path` of to-one relations
    /// reaches a related row's field: `outer(Post.author.name)`.
    Outer {
        depth: usize,
        #[serde(default)]
        path: Vec<String>,
        name: String,
    },
    /// A column of a CTE (`cte.c.<name>`), in a query reading that CTE, or in the
    /// recursive part of the CTE itself.
    CteCol { cte: String, name: String },
    /// `EXISTS (<select>)`.
    Exists { select: Box<Select> },
    /// `(<select>)` returning one column and at most one row.
    Subquery { select: Box<Select> },
    /// `<func> OVER (PARTITION BY ... ORDER BY ... <frame>)`, or over a named window of
    /// the query (`base`), which `order_by` / `frame` may extend: `OVER (w1 ROWS ...)`.
    Window {
        func: Box<Expr>,
        #[serde(default)]
        base: Option<String>,
        #[serde(default)]
        partition_by: Vec<Expr>,
        #[serde(default)]
        order_by: Vec<Order>,
        #[serde(default)]
        frame: Option<Frame>,
    },
}

impl Expr {
    /// A column of the query's root model.
    pub fn col(name: &str) -> Expr { Expr::Col { path: vec![], name: name.to_owned(), sub: vec![], alias: vec![] } }
    /// An integer literal.
    pub fn int(value: i64) -> Expr { Expr::Int { value } }
    /// A text literal.
    pub fn text(value: &str) -> Expr { Expr::Text { value: value.to_owned() } }
    /// A boolean constant: `Expr::Const`.
    pub fn boolean(value: bool) -> Expr { Expr::Const { value } }
    /// A named scope value that the caller of the query sets.
    pub fn scope(name: &str) -> Expr { Expr::Scope { name: name.to_owned() } }
    /// `l <op> r`.
    pub fn cmp(op: CmpOp, l: Expr, r: Expr) -> Expr { Expr::Cmp { op, l: Box::new(l), r: Box::new(r) } }
    /// All `items` hold.
    pub fn and(items: Vec<Expr>) -> Expr { Expr::And { items } }
    /// At least one of `items` holds.
    pub fn or(items: Vec<Expr>) -> Expr { Expr::Or { items } }
    /// `NOT item`.
    #[allow(clippy::should_implement_trait)]
    pub fn not(item: Expr) -> Expr { Expr::Not { item: Box::new(item) } }
    /// `item IS NULL`, or `IS NOT NULL` when `neg`.
    pub fn is_null(item: Expr, neg: bool) -> Expr { Expr::IsNull { item: Box::new(item), neg } }
    /// The expression as the JSON that the ABI carries.
    pub fn to_json(&self) -> serde_json::Value { serde_json::to_value(self).expect("an expression serializes") }
}

/// One subfield of an `Expr::Object`.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct ObjectField {
    pub name: String,
    pub value: Expr,
}

/// One `WHEN <cond> THEN <value>` branch of `Expr::Case`.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct When {
    pub cond: Expr,
    pub value: Expr,
}

/// One step of a JSON path: an object key or an array index.
#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(untagged)]
pub enum JsonKey {
    Index(i64),
    Key(String),
}

#[derive(Deserialize, Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FrameKind {
    Rows,
    Range,
}

/// A window frame. Bounds: `None` is unbounded, `0` the current row, negative values
/// rows (or values) preceding, positive ones following.
#[derive(Deserialize, Serialize, Clone, Copy, Debug)]
pub struct Frame {
    pub kind: FrameKind,
    #[serde(default)]
    pub start: Option<i64>,
    #[serde(default)]
    pub end: Option<i64>,
}

/// `WINDOW <name> AS (...)`: a window definition several window functions share.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct NamedWindow {
    pub name: String,
    #[serde(default)]
    pub partition_by: Vec<Expr>,
    #[serde(default)]
    pub order_by: Vec<Order>,
    #[serde(default)]
    pub frame: Option<Frame>,
}

/// `[LEFT] JOIN <cte> ON <on>`: a CTE of the statement joined to the root rows, so its
/// columns (`CteCol`) can be read next to them.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct CteJoin {
    pub cte: String,
    pub on: Expr,
    /// `LEFT JOIN` instead of `JOIN`.
    #[serde(default)]
    pub outer: bool,
}

/// `WITH <name> AS (<query> [UNION [ALL] <recursive>])`.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Cte {
    pub name: String,
    pub query: Select,
    /// The recursive part: may read the CTE's own columns (`CteCol`), which joins it.
    #[serde(default)]
    pub recursive: Option<Select>,
    /// `UNION` instead of `UNION ALL` between the two parts.
    #[serde(default)]
    pub distinct: bool,
    /// `MATERIALIZED` / `NOT MATERIALIZED`.
    #[serde(default)]
    pub materialized: Option<bool>,
}

/// A relation loaded with a separate `IN (...)` query once the parent rows are known.
/// `query` (on the relation's target model) filters, orders and slices the related rows
/// (a slice applies per parent row) and nests further prefetches.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Prefetch {
    pub relation: String,
    /// Attribute the rows are stored under; the relation's name when absent.
    #[serde(default)]
    pub attr: Option<String>,
    /// Store the first related row (or none) instead of a list: a to-many relation
    /// read with a limit of one per parent.
    #[serde(default)]
    pub one: bool,
    /// The names of the `select(...)` columns, for bindings that build named rows.
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(flatten)]
    pub query: Select,
}

/// One entry of `select(...)`: every column of the root model, or an expression.
#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum SelectItem {
    Model,
    /// `name` is the column's name when the select is a CTE.
    Expr {
        expr: Expr,
        #[serde(default)]
        name: Option<String>,
    },
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Order {
    pub expr: Expr,
    #[serde(default)]
    pub desc: bool,
    /// `NULLS FIRST` / `NULLS LAST`; the database default when absent.
    #[serde(default)]
    pub nulls: Option<Nulls>,
}

/// Defaults to bypass: none (`false`), all (`true`), or the named entries.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(untagged)]
pub enum Bypass {
    All(bool),
    Names(Vec<String>),
}
impl Default for Bypass {
    fn default() -> Self { Self::All(false) }
}
impl From<bool> for Bypass {
    fn from(all: bool) -> Self { Self::All(all) }
}
impl Bypass {
    pub fn skips(&self, name: &str) -> bool {
        match self { Self::All(all) => *all, Self::Names(names) => names.iter().any(|n| n == name) }
    }
    pub fn merge(&mut self, other: &Self) {
        match (&mut *self, other) {
            (_, Self::All(true)) => *self = Self::All(true),
            (Self::All(true), _) | (_, Self::All(false)) => {},
            (Self::All(false), Self::Names(names)) => *self = Self::Names(names.clone()),
            (Self::Names(names), Self::Names(more)) => for name in more {
                if !names.contains(name) { names.push(name.clone()); }
            },
        }
    }
}

/// The public fields of the model a `select_related` path joins (columns named beside a `load()` path).
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct RelatedFields {
    pub path: Vec<String>,
    pub fields: Vec<String>,
    /// Load the model's default selection too (all public fields without one).
    #[serde(default)]
    pub with_default_fields: bool,
}

/// One entry per `filter()` call. Entries are AND-ed, but each is planned on its own:
/// conditions inside one entry that go through the same to-many relation must hold for
/// the same related row, while separate entries are independent (Django semantics).
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Select {
    /// Public model fields; helpers are selected separately by the planner.
    #[serde(default)]
    pub model_fields: Option<Vec<String>>,
    /// `model_fields` adds to the model's default selection (all public fields without one).
    #[serde(default)]
    pub with_default_fields: bool,
    /// The parameter index of each `scope.<name>` value (statement level only).
    #[serde(default)]
    pub scope: BTreeMap<String, usize>,
    #[serde(default)]
    pub model_helpers: Vec<String>,
    #[serde(default)]
    pub without_defaults: Bypass,
    /// Skip the root model's default filter only; joined and aggregated targets keep theirs.
    #[serde(default)]
    pub without_root_filter: bool,
    #[serde(default)]
    pub without_related: bool,
    /// The root model, or a CTE of this statement when the query reads a CTE that has no
    /// model.
    pub model: String,
    /// CTEs this statement declares (`WITH ...`). Subqueries don't declare their own:
    /// frontends hoist them to the statement.
    #[serde(default)]
    pub with: Vec<Cte>,
    /// Read the root model's rows from this CTE instead of its table.
    #[serde(default)]
    pub from: Option<String>,
    /// CTEs joined to the root rows.
    #[serde(default)]
    pub joins: Vec<CteJoin>,
    /// Named windows (`WINDOW ...`) the query's window functions refer to.
    #[serde(default)]
    pub windows: Vec<NamedWindow>,
    #[serde(default)]
    pub filters: Vec<Expr>,
    #[serde(default)]
    pub order: Vec<Order>,
    #[serde(default)]
    pub limit: Option<Count>,
    #[serde(default)]
    pub offset: Option<Count>,
    /// To-one relation paths loaded with LEFT JOINs in the same statement.
    #[serde(default)]
    pub select_related: Vec<Vec<String>>,
    /// The fields of joined models that columns beside a `load()` path name, by `select_related` path.
    #[serde(default)]
    pub related_fields: Vec<RelatedFields>,
    /// Relations of the root model loaded with one extra `IN (...)` query each, inside
    /// the same frontend call.
    #[serde(default)]
    pub prefetch: Vec<Prefetch>,
    /// Row lock on the root model's rows (`FOR UPDATE` / `FOR SHARE`). Select only.
    #[serde(default)]
    pub lock: Option<Lock>,
    /// `select(...)`: the columns to return instead of the root model's fields.
    #[serde(default)]
    pub columns: Option<Vec<SelectItem>>,
    #[serde(default)]
    pub group_by: Vec<Expr>,
    /// Conditions on groups, AND-ed.
    #[serde(default)]
    pub having: Vec<Expr>,
    /// `SELECT DISTINCT`; with `distinct_on`, `DISTINCT ON (...)`.
    #[serde(default)]
    pub distinct: bool,
    #[serde(default)]
    pub distinct_on: Vec<Expr>,
    /// Relation aggregates a model-returning query sets on each object, one column per entry.
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

/// A labeled expression of `load()`: `name` is the attribute of the object.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Annotation {
    pub name: String,
    pub expr: Expr,
}

/// A row count (`LIMIT` / `OFFSET`): a number, or a parameter holding one, so one IR
/// document serves every page.
#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
#[serde(untagged)]
pub enum Count {
    Value(u64),
    Param(ParamRef),
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ParamRef {
    Param { i: usize },
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy)]
pub struct Lock {
    /// `FOR UPDATE` when true, `FOR SHARE` otherwise.
    #[serde(default = "crate::ir::yes")]
    pub exclusive: bool,
    /// Fail at once instead of waiting for rows locked by others (`NOWAIT`).
    #[serde(default)]
    pub nowait: bool,
    /// Leave out rows locked by others (`SKIP LOCKED`).
    #[serde(default)]
    pub skip_locked: bool,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Assignment {
    pub field: String,
    /// With `sub`, only that subfield (or nested subfield group) of the nested field `field` changes.
    #[serde(default)]
    pub sub: Vec<String>,
    pub value: Expr,
}

#[derive(Deserialize, Debug)]
pub struct Update {
    #[serde(default)]
    pub model_fields: Option<Vec<String>>,
    /// The parameter index of each `scope.<name>` value.
    #[serde(default)]
    pub scope: BTreeMap<String, usize>,
    #[serde(default)]
    pub without_defaults: Bypass,
    /// Skip the root model's default filter only; joined and aggregated targets keep theirs.
    #[serde(default)]
    pub without_root_filter: bool,
    pub model: String,
    #[serde(default)]
    pub with: Vec<Cte>,
    #[serde(default)]
    pub filters: Vec<Expr>,
    /// CTEs joined to the updated rows: their columns are readable in `set` and `filters`.
    #[serde(default)]
    pub joins: Vec<CteJoin>,
    pub set: Vec<Assignment>,
    /// Return the updated rows (`model_fields`, else the default selection) instead of a row count.
    #[serde(default)]
    pub returning: bool,
}

#[derive(Deserialize, Debug)]
pub struct Delete {
    #[serde(default)]
    pub model_fields: Option<Vec<String>>,
    /// The parameter index of each `scope.<name>` value.
    #[serde(default)]
    pub scope: BTreeMap<String, usize>,
    #[serde(default)]
    pub without_defaults: Bypass,
    /// Skip the root model's default filter only; joined and aggregated targets keep theirs.
    #[serde(default)]
    pub without_root_filter: bool,
    pub model: String,
    #[serde(default)]
    pub with: Vec<Cte>,
    #[serde(default)]
    pub filters: Vec<Expr>,
    /// Return the deleted rows (`model_fields`, else the default selection) instead of a row count.
    #[serde(default)]
    pub returning: bool,
    /// Send `DELETE` to a soft-delete model instead of setting its soft-delete field.
    #[serde(default)]
    pub hard: bool,
}

#[derive(Deserialize, Debug)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Operation {
    Select(Select),
    Count(Select),
    Exists(Select),
    Update(Update),
    Delete(Delete),
    /// `UNION` / `UNION ALL` of `select(...)` queries, read as rows, counted or tested.
    Compound(Compound),
}

/// What a compound query returns.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompoundTerminal {
    Read,
    Count,
    Exists,
}

/// The set operator of one compound node. Only the two union forms exist.
#[derive(Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SetOperator {
    Union,
    UnionAll,
}

/// A tree of set operations over leaf selects. Every leaf keeps its own filters, order
/// and slice. `order`, `limit` and `offset` of a node apply to its whole result.
#[derive(Deserialize, Debug, Clone)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum SetExpr {
    Leaf(Box<Select>),
    Set {
        operator: SetOperator,
        left: Box<SetExpr>,
        right: Box<SetExpr>,
        /// Output names, `-` before the name for descending.
        #[serde(default)]
        order: Vec<String>,
        #[serde(default)]
        limit: Option<Count>,
        #[serde(default)]
        offset: Option<Count>,
    },
}

#[derive(Deserialize, Debug, Clone)]
pub struct Compound {
    pub terminal: CompoundTerminal,
    /// The parameter index of each `scope.<name>` value; the leaves carry none.
    #[serde(default)]
    pub scope: BTreeMap<String, usize>,
    pub expr: SetExpr,
}

impl Operation {
    /// The parameter index of each `scope.<name>` value.
    pub fn scope(&self) -> &BTreeMap<String, usize> {
        match self {
            Operation::Select(q) | Operation::Count(q) | Operation::Exists(q) => &q.scope,
            Operation::Update(q) => &q.scope,
            Operation::Delete(q) => &q.scope,
            Operation::Compound(q) => &q.scope,
        }
    }
}

impl Provides {
    pub fn is_empty(&self) -> bool {
        self.types.is_empty() && self.index_methods.is_empty() && self.opclasses.is_empty() && self.functions.is_empty()
    }
}

/// Declarative PostgreSQL partitioning. Keys use the same field/expression form as indexes.
#[derive(Deserialize, Serialize, Debug, Clone, PartialEq)]
pub struct PartitionKeyIr {
    pub strategy: String,
    pub keys: Vec<IndexColumnIr>,
}

/// A physical partition shares its root model's fields; `objects` contains only local rules.
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct PartitionIr {
    pub of: String,
    pub bound: String,
    pub objects: ModelIr,
}

#[cfg(test)]
mod key_copy {
    use super::*;
    #[test]
    fn a_key_copy_keeps_the_enum_and_the_storage_encoding_only() {
        let mut key = FieldIr::plain("id", ColType::String);
        key.primary_key = true;
        key.enum_name = Some("Kind".into());
        key.db_type = Some("kind".into());
        key.default_sql = Some("x".into());
        let copy = FieldIr::key_like("kind_id", &key);
        assert_eq!((copy.name.as_str(), copy.column.as_str(), copy.ty), ("kind_id", "kind_id", ColType::String));
        assert_eq!((copy.enum_name.as_deref(), copy.db_type.as_deref()), (Some("Kind"), Some("kind")));
        assert!(!copy.primary_key && copy.default_sql.is_none() && copy.nullable);
    }

    #[test]
    fn a_client_default_must_have_the_json_shape_of_the_column() {
        let field = |ty, array| FieldIr { array, ..FieldIr::plain("f", ty) };
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(field(ColType::Int, false).check_client_default(&json("\"x\"")), Err(ClientDefaultError::Int32));
        assert_eq!(field(ColType::Int, false).check_client_default(&json("3000000000")), Err(ClientDefaultError::Int32));
        assert_eq!(field(ColType::Int, false).check_client_default(&json("7")), Ok(()));
        assert_eq!(field(ColType::BigInt, false).check_client_default(&json("3000000000")), Ok(()));
        assert_eq!(field(ColType::Bool, false).check_client_default(&json("1")), Err(ClientDefaultError::Bool));
        assert_eq!(field(ColType::Decimal, false).check_client_default(&json("1.5")), Ok(()));
        assert_eq!(field(ColType::Json, false).check_client_default(&json("{\"a\":1}")), Ok(()));
        assert_eq!(field(ColType::Text, false).check_client_default(&json("null")), Ok(()));
        assert_eq!(field(ColType::Int, true).check_client_default(&json("1")), Err(ClientDefaultError::NotAnArray));
        assert_eq!(field(ColType::Int, true).check_client_default(&json("[1, \"x\"]")), Err(ClientDefaultError::Int32));
    }
}
