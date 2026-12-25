//! Validated, indexed form of [`SchemaIr`] used by the planner.

use std::collections::HashMap;

use crate::ir::{ColType, EnumIr, EnumStorage, ExtensionIr, FieldIr, FunctionIr, ModelIr, RelKind, RelationIr, RelationSide, SchemaIr};

pub type Result<T> = std::result::Result<T, String>;

/// Static facts about a model's read defaults, set when the schema is prepared.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct ReadFlags {
    /// Some default carries a filter, so a to-one reference to the model can be absent.
    pub filtered: bool,
    /// The default field list of the model, if one is set.
    pub fields: Option<Vec<String>>,
    /// The relation paths a default read loads with it.
    pub related: Vec<Vec<String>>,
}

pub struct Model {
    pub ir: ModelIr,
    /// The first primary key field's position.
    pub pk: usize,
    /// Every primary key field's position, in key order.
    pub key: Vec<usize>,
    /// Prepared `@client_default`s by field position.
    pub client_defaults: Vec<(usize, crate::client_default::ClientDefault)>,
    /// The field adapters bound to this model's fields, in record order.
    pub field_adapters: Vec<crate::field_adapters::PreparedAdapter>,
    pub read_defaults: crate::selection::PreparedDefaults,
    /// What read defaults mean for this model, for codegen and bindings; empty without any default.
    pub read_flags: ReadFlags,
    /// Columns the ORM assigns on writes, from the neutral write records.
    pub assignments: Vec<crate::writes::PreparedAssignment>,
    /// The delete rewrite of this model, if an extension asked for one.
    pub delete_rewrite: Option<crate::writes::PreparedDeleteRewrite>,
    /// Fields that hold a scope value: an insert fills them, a write checks them.
    pub scoped: Vec<crate::writes::PreparedScoped>,
    /// Field positions an instance write must match against the loaded value.
    pub guards: Vec<usize>,
    /// The row filter and insert table when this model is a view over a shared table.
    pub view: Option<crate::view::PreparedView>,
    /// The change-set hooks of this model; `None` when it has no binding.
    pub hooks: Option<Box<crate::hooks::HookPlan>>,
    pub resolved_fields: Vec<crate::behavior::ResolvedField>,
    pub owner: crate::behavior::OwnerId,
    /// Some field lives in another table than the model's own, or the model's table joins a parent table.
    pub has_foreign_storage: bool,
    field_index: HashMap<String, usize>,
    /// relation name -> (index into `ir.relations`, target model index)
    pub(crate) relation_index: HashMap<String, (usize, usize)>,
    /// Member path -> (union index, member index, target model index).
    union_index: HashMap<String, (usize, usize, usize)>,
}

impl Model {
    /// The columns of a derived table (a CTE): no table of its own, no relations, no
    /// primary key (`pk` points at the first column).
    pub fn derived(name: &str, fields: Vec<FieldIr>) -> Result<Model> {
        let mut field_index = HashMap::new();
        for (i, f) in fields.iter().enumerate() {
            if field_index.insert(f.name.clone(), i).is_some() {
                return Err(format!("{name} has several columns named {:?}", f.name));
            }
        }
        let ir = ModelIr {
            partition: None,
            name: name.to_owned(),
            app: String::new(),
            table_app: String::new(),
            table: name.to_owned(),
            mapped: false,
            managed: true,
            fields,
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
        Ok(Model {
            field_adapters: vec![],
            ir, pk: 0, key: vec![0], field_index, relation_index: HashMap::new(), union_index: HashMap::new(), client_defaults: vec![],
            read_defaults: Default::default(),
            read_flags: ReadFlags::default(),
            assignments: vec![], delete_rewrite: None, scoped: vec![], guards: vec![], view: None, hooks: None,
            owner: crate::behavior::OwnerId(0), resolved_fields: vec![], has_foreign_storage: false })
    }

    pub fn table(&self) -> &str {
        &self.ir.table
    }

    pub fn fields(&self) -> &[FieldIr] {
        &self.ir.fields
    }

    pub fn field(&self, name: &str) -> Result<&FieldIr> {
        self.field_index
            .get(name)
            .map(|&i| &self.ir.fields[i])
            .ok_or_else(|| format!("model {} has no field {name:?}", self.ir.name))
    }

    /// The field adapter bound to the field, if any.
    pub fn adapter_for(&self, name: &str) -> Option<&crate::field_adapters::PreparedAdapter> {
        self.field_adapters.iter().find(|a| self.fields()[a.position].name == name)
    }

    /// True when an adapter marks the field at `position` as opaque to the database: a query may only test it for null.
    pub fn null_only(&self, position: usize) -> bool {
        self.field_adapters.iter().any(|a| a.position == position && a.null_only)
    }

    pub fn field_pos(&self, name: &str) -> Result<usize> {
        self.field_index
            .get(name)
            .copied()
            .ok_or_else(|| format!("model {} has no field {name:?}", self.ir.name))
    }

    /// True when the value of the field at `position` is computed on read, not stored: a hook of point 5.
    pub fn computed(&self, position: usize) -> bool {
        self.hooks.as_ref().is_some_and(|h| h.computed_at(position).is_some())
    }

    /// True when the database computes the value of the field at `position` (`@generated`): a write is an error.
    pub fn generated(&self, position: usize) -> bool {
        self.fields().get(position).is_some_and(|f| f.generated.is_some())
    }

    /// The positions of the fields that a read must select to compute the field at `position`; empty for a stored field.
    pub fn dependencies(&self, position: usize) -> Vec<usize> {
        if let Some((_, deps)) = self.hooks.as_ref().and_then(|h| h.computed_at(position)) { return deps.to_vec(); }
        vec![]
    }

    pub fn pk_field(&self) -> &FieldIr {
        &self.ir.fields[self.pk]
    }

    /// The primary key fields in key order; `pk_field()` is the first.
    pub fn key_fields(&self) -> Vec<&FieldIr> {
        self.key.iter().map(|&i| &self.ir.fields[i]).collect()
    }

    /// Returns the relation and the index of its target model.
    pub fn relation(&self, name: &str) -> Result<(&RelationIr, usize)> {
        if let Some(&(union, member, target)) = self.union_index.get(name) {
            return Ok((&self.ir.relations[union].members[member], target));
        }
        self.relation_index
            .get(name)
            .map(|&(r, t)| (&self.ir.relations[r], t))
            .ok_or_else(|| format!("model {} has no relation {name:?}", self.ir.name))
    }

    /// The union a selected member belongs to.
    pub fn relation_union(&self, member: &str) -> Option<&RelationIr> {
        self.union_index.get(member).map(|&(union, _, _)| &self.ir.relations[union])
    }
}

pub struct Schema {
    pub(crate) native_expression_slots: Vec<(String, String)>,
    /// The prepared result checks by model index; empty when no model has one.
    pub result_checks: Vec<Option<crate::result_check::PreparedChecks>>,
    pub dialect: crate::dialect::Dialect,
    pub models: Vec<Model>,
    pub enums: Vec<EnumIr>,
    /// Nested types (`type` blocks), for the shape of a `json` field.
    pub types: Vec<crate::ir::TypeIr>,
    pub app_titles: std::collections::BTreeMap<String, String>,
    pub identities: Option<crate::identity::IdentityManifest>,
    pub extensions: Vec<ExtensionIr>,
    pub functions: Vec<FunctionIr>,
    pub partitions: Vec<crate::ir::PartitionIr>,
    pub catalog: Vec<ExtensionIr>,
    /// Model position by identity.
    model_index: HashMap<String, usize>,
    storage: Option<Box<Schema>>,
    pub owner_links: Vec<crate::behavior::PreparedOwnerLink>,
    /// The roles of the `[database]` table's `bypass_roles`: the skip guard of a skippable trigger names them.
    pub bypass_roles: Vec<String>,
    pub write_rules: Vec<monorm::writes::WriteRule>,
    published_scope_keys: std::collections::BTreeSet<String>,
    scope_settings: monorm::ir::ScopeSettingsIr,
    hard_delete_setting: String,
}

/// The view and check records must name known models, and a view shares the table of its root.
fn validate_views(behavior: &crate::behavior::Requirements, models: &[Model], model_index: &HashMap<String, usize>, physical: Option<&Schema>) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for view in &behavior.model_views {
        let known = |name: &str| model_index.get(name).map(|&i| &models[i]);
        let (Some(model), Some(_), Some(root)) = (known(&view.model), known(&view.source), known(&view.root)) else {
            return Err(format!("{}: unresolved model view; rebuild schema", view.model));
        };
        if !seen.insert(&view.model) { return Err(format!("{}: duplicate model view; rebuild schema", view.model)); }
        let ancestors = behavior.ancestors(&view.model).ok_or_else(|| format!("{}: cyclic model view; rebuild schema", view.model))?;
        if ancestors.last().copied() != Some(view.root.as_str()) { return Err(format!("{}: stale view root; rebuild schema", view.model)); }
        if model.table() != root.table() { return Err(format!("{}: a view must share the table of its root {}", view.model, view.root)); }
        if let Some(physical) = physical {
            if !physical.models.iter().any(|m| m.ir.is_identity(&view.root) && m.table() == model.table()) {
                return Err(format!("{}: a view must share its root storage owner {}", view.model, view.root));
            }
        }
    }
    if let Some(check) = behavior.result_checks.iter().find(|c| !model_index.contains_key(&c.model)) {
        return Err(format!("{}: result check names an unknown model; rebuild schema", check.model));
    }
    Ok(())
}

/// A SQL view (`view` block) is read only: it needs a key, only a materialized view on PostgreSQL has indexes,
/// and `@@depends_on` names other SQL views with no cycle.
pub(crate) fn validate_sql_views(ir: &SchemaIr) -> Result<()> {
    let views: HashMap<&str, &ModelIr> = ir.models.iter().filter(|m| m.sql_view.is_some()).map(|m| (m.name.as_str(), m)).collect();
    for m in views.values() {
        let v = m.sql_view.as_ref().expect("filtered");
        let name = &m.name;
        if v.body.trim().is_empty() { return Err(format!("{name}: a view needs a SQL body")); }
        if v.materialized && !ir.dialect.is_postgres() { return Err(format!("{name}: @@materialized requires PostgreSQL")); }
        if m.primary_key.is_empty() && !m.fields.iter().any(|f| f.primary_key) { return Err(format!("{name}: a view needs @id or @@id on the columns that identify a row")); }
        if m.partition.is_some() || !m.triggers.is_empty() || !m.constraints.is_empty() {
            return Err(format!("{name}: a view takes no @@partition, trigger or constraint"));
        }
        if !v.materialized && (!m.indexes.is_empty() || m.fields.iter().any(|f| f.index || f.unique)) {
            return Err(format!("{name}: an index belongs on a materialized view; add @@materialized"));
        }
        for dep in &v.depends_on {
            if dep == name { return Err(format!("{name}: @@depends_on names the view itself")); }
            if !views.contains_key(dep.as_str()) { return Err(format!("{name}: @@depends_on names `{dep}`, which is not a view of this schema")); }
        }
    }
    for mv in &ir.behavior.model_views {
        if let Some(sql) = [&mv.model, &mv.source, &mv.root].into_iter().find(|n| views.contains_key(n.as_str())) {
            return Err(format!("{}: a model view cannot have the SQL view {sql} as its source or root; a SQL view is read only", mv.model));
        }
    }
    // a cycle of @@depends_on has no creation order
    let mut done = std::collections::HashSet::new();
    fn visit<'a>(n: &'a str, views: &HashMap<&'a str, &'a ModelIr>, path: &mut Vec<&'a str>, done: &mut std::collections::HashSet<&'a str>) -> Result<()> {
        if done.contains(n) { return Ok(()); }
        if let Some(at) = path.iter().position(|p| *p == n) {
            return Err(format!("{n}: @@depends_on makes a cycle ({})", path[at..].iter().chain([&n]).copied().collect::<Vec<_>>().join(" -> ")));
        }
        path.push(n);
        for d in &views[n].sql_view.as_ref().expect("view").depends_on { visit(d.as_str(), views, path, done)?; }
        path.pop();
        done.insert(n);
        Ok(())
    }
    let mut order: Vec<&str> = views.keys().copied().collect();
    order.sort_unstable();
    for n in order { visit(n, &views, &mut vec![], &mut done)?; }
    Ok(())
}

impl Schema {
    /// The scope keys that this schema reads or writes: `scope.<name>` in a read default, a write assignment, a
    /// client default or a delete rewrite guard, the key of every scoped field and every published key. `scope()` accepts these only.
    pub fn scope_keys(&self) -> std::collections::BTreeSet<String> {
        fn walk(json: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
            match json {
                serde_json::Value::Object(map) => {
                    if map.get("t").and_then(|t| t.as_str()) == Some("scope") {
                        if let Some(name) = map.get("name").and_then(|n| n.as_str()) { out.insert(name.to_owned()); }
                    }
                    map.values().for_each(|v| walk(v, out));
                }
                serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let mut out = std::collections::BTreeSet::new();
        for m in &self.models {
            for part in &m.read_defaults.parts { out.extend(part.scopes.iter().cloned()); }
            out.extend(m.scoped.iter().map(|s| s.key.clone()));
            for a in &m.assignments { if let Some(e) = &a.expr { if let Ok(json) = serde_json::to_value(e) { walk(&json, &mut out); } } }
            if let Some(rewrite) = &m.delete_rewrite { if let Ok(json) = serde_json::to_value(&rewrite.guard) { walk(&json, &mut out); } }
            for (_, default) in &m.client_defaults {
                if let crate::client_default::ClientDefault::Expr(e) = default { if let Ok(json) = serde_json::to_value(e) { walk(&json, &mut out); } }
            }
        }
        out.extend(self.published_scope_keys.iter().cloned());
        out
    }

    /// The scope keys that an object of the database reads (a policy, a trigger), each with the setting that
    /// carries its value. A statement sends each key that has a value as that transaction setting.
    pub fn published_scope_settings(&self) -> impl Iterator<Item = (&str, String)> {
        self.published_scope_keys.iter().map(|key| (key.as_str(), self.scope_settings.key_setting(key)))
    }

    /// The setting a hard delete sets to `'on'` in its transaction; empty when the `[database]` table names none.
    pub fn hard_delete_setting(&self) -> &str {
        &self.hard_delete_setting
    }

    /// The setting that lists the keys an `unscoped` block opens.
    pub fn bypass_setting(&self) -> &str {
        self.scope_settings.bypass_setting()
    }

    /// True when the bypass has the value form (`scope_bypass`): one value opens every key.
    pub fn bypass_is_value(&self) -> bool {
        self.scope_settings.bypass_value().is_some()
    }

    /// The text of the bypass setting for an `unscoped` block that opens the keys `open`.
    /// The key-list form lists them. The value form has one value for all keys, so it needs every key that an object
    /// of the database reads, and a block that opens only some of them is an error.
    pub fn bypass_text(&self, open: &[String]) -> Result<String> {
        let Some(value) = self.scope_settings.bypass_value() else {
            let mut keys: Vec<&str> = open.iter().map(String::as_str).collect();
            keys.sort_unstable();
            return Ok(format!("{{{}}}", keys.join(",")));
        };
        match self.published_scope_keys.iter().filter(|k| !open.contains(k)).collect::<Vec<_>>().as_slice() {
            [] => Ok(value.to_owned()),
            closed => Err(format!(
                "unscoped() opens only some scope keys, but the bypass setting {} opens all of them; also open {}",
                self.scope_settings.bypass_setting(),
                closed.iter().map(|k| k.as_str()).collect::<Vec<_>>().join(", "),
            )),
        }
    }

    /// True when the `[database]` table sets `scope_prefix`: a scope key can then hold a list of values.
    pub fn scope_list_form(&self) -> bool {
        self.scope_settings.list_form()
    }

    /// The text of the setting of a scope key that holds a list: the values separated by `,`.
    /// A list is an error without `scope_prefix`, when it is empty, or when a value is empty or has a `,`.
    pub fn scope_list_text(&self, key: &str, items: &[String]) -> Result<String> {
        if !self.scope_settings.list_form() {
            return Err(format!("scope({key}=[...]): a list of values needs scope_prefix in [database]; without it a scope key takes one value"));
        }
        if items.is_empty() {
            return Err(format!("scope({key}=[...]): a list of values has at least one value"));
        }
        if let Some(bad) = items.iter().find(|v| v.is_empty() || v.contains(',')) {
            return Err(format!("scope({key}=[...]): the value {bad:?} is empty or has a `,`; the setting is text separated by `,`"));
        }
        Ok(items.join(","))
    }

    /// The names that `skip_triggers` accepts: the `skippable` name of each trigger of a model.
    pub fn skippable_triggers(&self) -> std::collections::BTreeSet<String> {
        self.physical().models.iter().flat_map(|m| m.ir.triggers.iter()).filter_map(|t| t.skippable.clone()).collect()
    }

    /// A model's table followed by its shared-key ancestors.
    pub fn storage_chain(&self, index: usize) -> impl Iterator<Item = &Model> {
        let owners = &self.physical().models;
        std::iter::successors(Some(self.model(index).owner), |owner| {
            self.owner_links.iter().find(|link| link.child == *owner).map(|link| link.parent)
        }).map(|owner| &owners[owner.0])
    }

    /// Rules on the table a logical model writes, including a proxy's root table.
    pub fn rules_for_model(&self, index: usize) -> impl Iterator<Item = &monorm::writes::WriteRule> {
        let owner = self.physical().models[self.model(index).owner.0].ir.identity();
        self.write_rules.iter().filter(move |rule| rule.model == owner)
    }

    /// The physical table rules that a scope for these logical models may skip.
    pub fn write_rule_skips(&self, models: &[String]) -> Vec<String> {
        if !self.dialect.is_postgres() || self.bypass_roles.is_empty() { return vec![]; }
        let tables: std::collections::BTreeSet<_> = models.iter().filter_map(|name| self.model_idx(name).ok())
            .map(|index| self.model(index).table()).collect();
        self.physical().models.iter().filter(|m| tables.contains(m.table()))
            .flat_map(|model| self.write_rules.iter().filter(move |r| model.ir.is_identity(&r.model) && r.skippable && r.layer.db())
                .map(|rule| crate::write_rules::skip_name(&model.ir, rule)))
            .collect()
    }

    /// True when a hook of a model reads the request context. A hook names no key it reads, so `scope()` accepts any
    /// key for such a schema.
    pub fn scope_keys_open(&self) -> bool {
        self.models.iter().any(|m| m.hooks.as_ref().is_some_and(|h| h.reads_context()))
    }

    pub fn from_ir(ir: SchemaIr) -> Result<Self> { Self::from_ir_impl(ir, true, Some(&Default::default()), crate::identity::validate) }

    /// Like `from_ir`, and leaves the hook bindings unresolved: code generation, migrations and compile-time checks
    /// need no extension library.
    pub fn from_ir_unbound(ir: SchemaIr) -> Result<Self> { Self::from_ir_impl(ir, true, None, crate::identity::validate) }

    /// Like `from_ir_unbound`, for the state after any migration file, also one before the last (see `identity::validate_between`).
    pub(crate) fn from_ir_between(ir: SchemaIr) -> Result<Self> { Self::from_ir_impl(ir, true, None, crate::identity::validate_between) }

    /// Like `from_ir`, and loads the library of each package in `packages` (extension id to package directory)
    /// that has hook bindings in the IR.
    pub fn from_ir_with_packages(ir: SchemaIr, packages: &std::collections::BTreeMap<String, std::path::PathBuf>) -> Result<Self> {
        Self::from_ir_impl(ir, true, Some(packages), crate::identity::validate)
    }

    fn from_ir_impl(mut ir: SchemaIr, behavioral: bool, packages: Option<&std::collections::BTreeMap<String, std::path::PathBuf>>, check_identities: fn(&SchemaIr, &[crate::behavior::Manifest]) -> std::result::Result<(), String>) -> Result<Self> {
        check_identities(&ir, crate::behavior::manifests())?;
        if behavioral { crate::behavior::prepare(&mut ir, None)?; }
        if behavioral { crate::write_rules::prepare(&mut ir)?; }
        crate::partition::validate(&ir)?;
        validate_sql_views(&ir)?;
        let storage = match ir.behavior.storage.take() {
            Some(storage) => {
                let physical = serde_json::from_value(serde_json::json!({
                    "models": storage.models, "enums": ir.enums, "types": ir.types, "dialect": ir.dialect,
                    "native_expression_slots": ir.native_expression_slots,
                    "extensions": ir.extensions, "catalog": ir.catalog, "functions": ir.functions, "identities": ir.identities, "partitions": ir.partitions,
                    "bypass_roles": ir.bypass_roles,
                })).map_err(|e| e.to_string())?;
                Some(Box::new(Self::from_ir_impl(physical, false, None, check_identities)?))
            }
            None => None,
        };
        crate::features::emulate(&mut ir);
        crate::features::validate(&ir)?;
        let model_index: HashMap<String, usize> = ir
            .models
            .iter()
            .enumerate()
            .map(|(i, m)| (m.identity(), i))
            .collect();
        if model_index.len() != ir.models.len() {
            return Err("duplicate model identity in schema".into());
        }
        let mut field_adapters = crate::field_adapters::prepare(&ir)?.into_iter();
        let enums = ir.enums;
        let types = ir.types;
        let mut models = Vec::with_capacity(ir.models.len());
        for mut m in ir.models {
            // Parameters carry TIME, including filters and relation keys. Give TIMETZ
            // an explicit zero offset instead of PostgreSQL's session-zone cast.
            if ir.dialect == crate::dialect::Dialect::Postgres {
                for f in &mut m.fields {
                    if f.ty == crate::ir::ColType::Time && f.db_type.as_deref().is_some_and(|t| t.starts_with("timetz")) && (f.write_sql.is_none() || f.write_sql.as_deref() == Some(&format!("CAST({{}} AS {})", crate::migrate::model::sql_type(f)))) {
                        f.write_sql = Some(if f.array {
                            "CASE WHEN {} IS NULL THEN NULL ELSE ARRAY(SELECT (t::time::text || '+00')::timetz FROM unnest({}) AS t) END"
                        } else { "({}::time::text || '+00')::timetz" }.into());
                    }
                }
            }
            for f in &mut m.fields {
                let Some(name) = &f.enum_name else { continue };
                let i = enums
                    .iter()
                    .position(|e| &e.identity() == name)
                    .ok_or_else(|| format!("{}.{}: unknown enum {name}", m.name, f.name))?;
                let ok = match enums[i].storage {
                    EnumStorage::Native | EnumStorage::Text => matches!(f.ty, ColType::String | ColType::Text),
                    EnumStorage::Int => matches!(f.ty, ColType::Int | ColType::BigInt),
                };
                if !ok {
                    return Err(format!("{}.{}: enum {name} can't be stored as {:?}", m.name, f.name, f.ty));
                }
                f.enum_idx = Some(i as u32);
            }
            let field_index: HashMap<String, usize> =
                m.fields.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect();
            if field_index.len() != m.fields.len() { return Err(format!("model {} has duplicate field names", m.name)); }
            let flagged = m.fields.iter().filter(|f| f.primary_key).count();
            let key: Vec<usize> = m.key_fields().iter().filter_map(|f| field_index.get(*f).copied()).collect();
            let pk = match key.as_slice() {
                [pk] if flagged == 1 => *pk,
                [pk, ..] if flagged == key.len() && m.primary_key.len() == key.len() => *pk,
                _ => return Err(format!("model {} must have exactly one primary key: @id on one field or @@id([...])", m.name)),
            };
            let mut relation_index = HashMap::new();
            let mut union_index = HashMap::new();
            let mut relation_names = std::collections::HashSet::new();
            for (i, r) in m.relations.iter().enumerate() {
                if field_index.contains_key(&r.name) {
                    return Err(format!("{}.{} is both a field and a relation", m.name, r.name));
                }
                if !relation_names.insert(&r.name) || r.name.contains('#') {
                    return Err(format!("{}.{} is an invalid or repeated relation name", m.name, r.name));
                }
                let validate = |rel: &RelationIr| -> Result<usize> {
                    let what = |message| format!("relation {}.{}: {message}", m.name, rel.name);
                    let target = *model_index.get(&rel.target).ok_or_else(|| {
                        format!("relation {}.{} targets unknown model {}", m.name, rel.name, rel.target)
                    })?;
                    if let Some(missing) = rel.from.iter().find(|f| !field_index.contains_key(*f)) {
                        return Err(format!("relation {}.{}: no field {missing:?}", m.name, rel.name));
                    }
                    if rel.path.is_empty() && (rel.from.is_empty() || rel.from.len() != rel.to.len()) {
                        return Err(what("from and to need the same number of fields"));
                    }
                    if rel.through.is_some() && rel.from.len() != 1 {
                        return Err(what("a many-to-many relation has one key field on each side"));
                    }
                    Ok(target)
                };
                if r.members.is_empty() {
                    relation_index.insert(r.name.clone(), (i, validate(r)?));
                    continue;
                }
                let invalid = || format!("relation {}.{} needs distinct, conditioned to-one members", m.name, r.name);
                if r.kind != RelKind::One || r.foreign_key || r.through.is_some() || !r.path.is_empty() || !r.conditions.is_empty() {
                    return Err(invalid());
                }
                let mut source_fields = None;
                let mut values = std::collections::HashSet::new();
                for (j, member) in r.members.iter().enumerate() {
                    let mut source: Vec<_> = member.conditions.iter().filter(|c| c.side == RelationSide::Source).collect();
                    source.sort_by_key(|c| &c.field);
                    let fields: Vec<_> = source.iter().map(|c| &c.field).collect();
                    if member.kind != RelKind::One || member.foreign_key || member.through.is_some() || !member.path.is_empty() || !member.members.is_empty()
                        || member.name != format!("{}#{}", r.name, member.target) || source.is_empty()
                        || fields.windows(2).any(|w| w[0] == w[1])
                        || source_fields.get_or_insert_with(|| fields.clone()) != &fields
                        || !values.insert(source.iter().map(|c| c.value.to_string()).collect::<Vec<_>>())
                        || union_index.insert(member.name.clone(), (i, j, validate(member)?)).is_some() {
                        return Err(invalid());
                    }
                }
            }
            if let Some(f) = m.fields.iter().find(|f| f.enum_subset.is_some()) {
                return Err(format!("{}.{}: an enum subset is only allowed on a field of a view model", m.name, f.name));
            }
            let client_defaults = crate::client_default::prepare(&m.name, &m.fields, &enums)?;
            models.push(Model {
                field_adapters: field_adapters.next().expect("prepared adapter model"),
                ir: m, pk, key, field_index, relation_index, union_index, client_defaults,
                read_defaults: Default::default(),
                read_flags: ReadFlags::default(),
                assignments: vec![], delete_rewrite: None, scoped: vec![], guards: vec![], view: None,
                hooks: None,
                owner: crate::behavior::OwnerId(0), resolved_fields: vec![], has_foreign_storage: false });
        }
        // Validate relation targets now that every model is indexed.
        for m in &models {
            for r in m.ir.relations.iter().flat_map(|r| if r.members.is_empty() { std::slice::from_ref(r) } else { &r.members }) {
                let (_, t) = m.relation(&r.name)?;
                let what = |e: String| format!("relation {}.{}: {e}", m.ir.name, r.name);
                for to in &r.to {
                    models[t].field(to).map_err(what)?;
                }
                for condition in &r.conditions {
                    let model = if condition.side == RelationSide::Source { m } else { &models[t] };
                    let f = model.field(&condition.field).map_err(what)?;
                    if condition.value.is_null() || f.array {
                        return Err(what("a fixed condition needs a non-null scalar".into()));
                    }
                    crate::client_default::Literal::parse(&condition.value, f.value_type()).map_err(what)?;
                }
                if let Some(th) = &r.through {
                    if r.kind != RelKind::Many {
                        return Err(what("a relation through a join model is to-many".into()));
                    }
                    let j = *model_index.get(&th.model).ok_or_else(|| what(format!("unknown join model {}", th.model)))?;
                    models[j].field(&th.source).map_err(what)?;
                    models[j].field(&th.target).map_err(what)?;
                }
            }
        }
        crate::linked::validate(&models)?;
        crate::owning::validate(&models, &model_index, ir.dialect, &ir.behavior.scoped_fields, &ir.behavior.owner_links, &ir.behavior.field_storage)?;
        crate::selection::prepare(&mut models, &ir.behavior.read_defaults)?;
        crate::writes::prepare(&mut models, &model_index, &ir.behavior)?;
        if let (true, Some(packages)) = (behavioral, packages) { crate::hooks::bind(&mut models, &model_index, &ir.behavior, packages)?; }
        let owner_links = crate::ownership::resolve(&mut models, storage.as_deref(), &ir.behavior.field_storage, &ir.behavior.owner_links)?;
        let owner_names: Vec<String> = storage.as_ref().map(|s| s.models.as_slice()).unwrap_or(&models).iter().map(|m| m.ir.identity()).collect();
        crate::writes::resolve_composed(&mut models, &owner_names, &owner_links, &ir.behavior)?;
        let physical = storage.as_deref();
        validate_views(&ir.behavior, &models, &model_index, physical)?;
        let mut result_checks = Vec::with_capacity(models.len());
        for m in models.iter_mut() {
            let checks: Vec<_> = ir.behavior.result_checks.iter().filter(|c| m.ir.is_identity(&c.model)).collect();
            let view = crate::view::prepare(&m.ir.name, m.fields(), &enums, ir.behavior.model_views.iter().find(|v| m.ir.is_identity(&v.model)))?;
            let prepared = crate::result_check::prepare(&m.ir.name, m.fields(), &enums, &checks)?;
            m.view = view;
            result_checks.push(prepared);
        }
        if result_checks.iter().all(Option::is_none) { result_checks.clear(); }
        Ok(Schema {
            native_expression_slots: ir.native_expression_slots,
            result_checks,
            dialect: ir.dialect,
            models,
            enums,
            types,
            app_titles: ir.app_titles,
            identities: ir.identities,
            extensions: ir.extensions,
            functions: ir.functions,
            partitions: ir.partitions,
            catalog: ir.catalog,
            model_index,
            storage,
            owner_links,
            bypass_roles: ir.bypass_roles,
            write_rules: ir.behavior.write_rules,
            published_scope_keys: ir.behavior.published_scope_keys.iter().map(|k| k.key.clone()).collect(),
            scope_settings: ir.scope_settings,
            hard_delete_setting: ir.hard_delete_setting,
        })
    }

    /// Schema used by physical migrations; logical views retain their storage.
    pub fn physical(&self) -> &Schema {
        if let Some(storage) = &self.storage { return storage; }
        self
    }

    /// The distinct SQL types of the stored fields that name a type of their own (`"user_role"`,
    /// `citext`, `vector(3)[]`). A connection behind a transaction pooler reads them once at connect.
    pub fn declared_types(&self) -> Vec<String> {
        let mut out = std::collections::BTreeSet::new();
        for f in self.physical().models.iter().flat_map(|m| m.fields()) {
            if let Some(t) = &f.db_type {
                out.insert(if f.array { format!("{t}[]") } else { t.clone() });
            }
        }
        out.into_iter().collect()
    }

    pub fn model_idx(&self, name: &str) -> Result<usize> {
        self.model_index.get(name).copied().ok_or_else(|| format!("unknown model {name:?}"))
    }

    /// The name that the engine and a user see for the model: its identity.
    pub fn model_label(&self, idx: usize) -> String {
        self.models[idx].ir.identity()
    }

    pub fn model(&self, idx: usize) -> &Model {
        &self.models[idx]
    }

    /// Walks `path` (relation names) from `root` and returns the model reached.
    pub fn walk(&self, root: usize, path: &[String]) -> Result<usize> {
        let mut cur = root;
        for hop in path {
            cur = self.models[cur].relation(hop)?.1;
        }
        Ok(cur)
    }
}
