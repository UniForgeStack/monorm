//! The roles of fields: what a page config says about a field that the schema cannot say.
//!
//! `field_roles` marks a field `password` or `secret`. The table covers every registered model, and every path to a field
//! (a list column, a filter, a relation hop, an inline) reads it through `column()`, so the page that reaches a model by a relation
//! takes the roles of that model's own registration.

use std::collections::BTreeMap;

use monorm_core::ir::ColType;
use monorm_core::schema::Schema;

use crate::error::{code, Fault};
use crate::site::{err_code_in, invalid_in};
use crate::site_config::ResourceConfig;

/// What the admin does with a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A hash: no page, form, search, filter, sort, export or write ever reaches it. A host hashes a password on write.
    Password,
    /// A value that the admin shows as `*` and never reads or writes.
    Secret,
}

/// The roles of the fields of each model, by the index of the model.
#[derive(Debug, Clone, Default)]
pub struct Roles(BTreeMap<usize, BTreeMap<String, Role>>);

impl Roles {
    /// The role of `field` of the model `model`.
    pub(crate) fn get(&self, model: usize, field: &str) -> Option<Role> {
        self.0.get(&model)?.get(field).copied()
    }

    /// The first field of `model` with the role `password`.
    pub(crate) fn password(&self, model: usize) -> Option<&str> {
        self.0.get(&model)?.iter().find(|(_, r)| **r == Role::Password).map(|(f, _)| f.as_str())
    }

    /// Reads and checks the `field_roles` of every page config.
    pub(crate) fn build(schema: &Schema, configs: &[ResourceConfig]) -> Result<Roles, Fault> {
        let mut table = BTreeMap::new();
        for c in configs.iter().filter(|c| !c.field_roles.is_empty()) {
            let idx = schema.model_idx(&c.model).map_err(|_| Fault::new(code::UNKNOWN_MODEL, format!("unknown model {:?}", c.model)))?;
            let model = schema.model(idx);
            let mut roles = BTreeMap::new();
            for (field, name) in &c.field_roles {
                let Some(f) = model.ir.fields.iter().find(|f| &f.name == field) else {
                    return err_code_in(&c.model, code::UNKNOWN_FIELD, format!("field_roles names {field:?}, which is not a field"));
                };
                let role = match name.as_str() {
                    "password" => Role::Password,
                    "secret" => Role::Secret,
                    other => return invalid_in(&c.model, format!("field_roles gives {field:?} the role {other:?}, not password or secret")),
                };
                if role == Role::Password && (f.ty != ColType::String || f.array) {
                    return invalid_in(&c.model, format!("field_roles gives {field:?} the role password, but it is not a String field"));
                }
                roles.insert(field.clone(), role);
            }
            table.insert(idx, roles);
        }
        Ok(Roles(table))
    }
}
