//! The lowered IR of a project, split into one batch per app. The runtime merges the batches again
//! with `merge_definition`: merging all batches in any order gives the whole IR back.
use crate::ir::SchemaIr;
use std::collections::BTreeMap;

/// The label of a model identity (`label.Name`); empty for a plain name.
fn label_of(identity: &str) -> &str { identity.split_once('.').map_or("", |(label, _)| label) }

/// One batch per app, in label order. A record that names a model goes to the batch of the app of that model.
/// A record that names none (enums, types, functions, settings of the database) goes to every batch, which
/// `merge_definition` accepts when the copies are equal; the two records that it cannot compare, the data of an
/// extension and the published scope keys, go to the first batch only.
pub fn split_by_app(ir: &SchemaIr) -> Result<Vec<(String, SchemaIr)>, String> {
    let mut labels: Vec<String> = ir.models.iter().map(|m| m.app.clone()).collect();
    labels.sort();
    labels.dedup();
    if labels.is_empty() { labels.push(String::new()); }
    let known: Vec<&str> = labels.iter().map(String::as_str).collect();
    macro_rules! part {
        ($list:expr, $label:expr, $field:ident) => {{
            let mut taken = Vec::new();
            for record in $list.iter() {
                let owner = label_of(record.$field.as_str());
                if !known.contains(&owner) { return Err(format!("a record names {} but no app has that label", record.$field)); }
                if owner == $label { taken.push(record.clone()); }
            }
            taken
        }};
    }
    let b = &ir.behavior;
    let mut batches = Vec::new();
    for (position, label) in labels.iter().enumerate() {
        let mut batch = SchemaIr {
            native_expression_slots: ir.native_expression_slots.clone(),
            identities: ir.identities.clone(),
            app_prefixes: ir.app_prefixes.clone(),
            app_titles: ir.app_titles.get(label).map(|title| (label.clone(), title.clone())).into_iter().collect(),
            dialect: ir.dialect,
            models: ir.models.iter().filter(|m| &m.app == label).cloned().collect(),
            partitions: ir.partitions.clone(),
            enums: ir.enums.clone(),
            types: ir.types.clone(),
            extensions: ir.extensions.clone(),
            functions: ir.functions.clone(),
            catalog: ir.catalog.clone(),
            behavior: Default::default(),
            exempt_roles: ir.exempt_roles.clone(),
            bypass_roles: ir.bypass_roles.clone(),
            scope_settings: ir.scope_settings.clone(),
            hard_delete_setting: ir.hard_delete_setting.clone(),
        };
        let n = &mut batch.behavior;
        n.schema_contract = b.schema_contract;
        n.schema_contract_minor = b.schema_contract_minor;
        n.packages = b.packages.clone();
        n.type_models = b.type_models.clone();
        n.lowered_models = b.lowered_models.iter().filter(|m| label_of(m) == label).cloned().collect();
        n.model_views = part!(b.model_views, label.as_str(), model);
        n.result_checks = part!(b.result_checks, label.as_str(), model);
        n.read_defaults = part!(b.read_defaults, label.as_str(), model);
        n.hooks = part!(b.hooks, label.as_str(), model);
        n.declarations = part!(b.declarations, label.as_str(), model);
        n.result_fields = part!(b.result_fields, label.as_str(), model);
        n.field_storage = part!(b.field_storage, label.as_str(), model);
        n.owner_links = part!(b.owner_links, label.as_str(), child);
        n.field_adapters = part!(b.field_adapters, label.as_str(), model);
        n.write_assignments = part!(b.write_assignments, label.as_str(), model);
        n.write_rules = part!(b.write_rules, label.as_str(), model);
        n.delete_rewrites = part!(b.delete_rewrites, label.as_str(), model);
        n.instance_guards = part!(b.instance_guards, label.as_str(), model);
        n.scoped_fields = part!(b.scoped_fields, label.as_str(), model);
        n.extension_records = part!(b.extension_records, label.as_str(), model);
        n.added_triggers = part!(b.added_triggers, label.as_str(), model);
        // An override belongs to the app of the base model.
        n.model_overrides = b.model_overrides.iter().filter(|(base, _)| label_of(base) == label).map(|(k, v)| (k.clone(), v.clone())).collect::<BTreeMap<_, _>>();
        if let Some(storage) = &b.storage {
            n.storage = Some(monorm::extension::PhysicalSchema { models: storage.models.iter().filter(|m| &m.app == label).cloned().collect() });
        }
        if position == 0 {
            n.extension_data = b.extension_data.clone();
            n.published_scope_keys = b.published_scope_keys.clone();
        }
        batches.push((label.clone(), batch));
    }
    let total = b.model_views.len() + b.result_checks.len() + b.read_defaults.len() + b.hooks.len() + b.declarations.len()
        + b.result_fields.len() + b.field_storage.len() + b.owner_links.len() + b.field_adapters.len() + b.write_assignments.len()
        + b.write_rules.len() + b.delete_rewrites.len() + b.instance_guards.len() + b.scoped_fields.len()
        + b.extension_records.len() + b.added_triggers.len();
    let kept: usize = batches.iter().map(|(_, s)| {
        let n = &s.behavior;
        n.model_views.len() + n.result_checks.len() + n.read_defaults.len() + n.hooks.len() + n.declarations.len()
            + n.result_fields.len() + n.field_storage.len() + n.owner_links.len() + n.field_adapters.len() + n.write_assignments.len()
            + n.write_rules.len() + n.delete_rewrites.len() + n.instance_guards.len() + n.scoped_fields.len()
            + n.extension_records.len() + n.added_triggers.len()
    }).sum();
    if kept != total { return Err(format!("the split of the behavior records lost {} of {total}", total - kept)); }
    Ok(batches)
}
