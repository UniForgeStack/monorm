//! Field adapter records resolved to field positions for the code generators.
//! The adapter id, its runtime and its options stay opaque here: the manifest of the extension names the runtime.
use crate::ir::SchemaIr;

#[derive(Clone, Debug)]
pub struct PreparedAdapter {
    pub position: usize,
    pub adapter: String,
    pub options: serde_json::Value,
    pub nullable: bool,
    pub null_only: bool,
    /// The model and the field of the record, when the model takes the field from a parent (`FieldStorage`).
    /// The host finds the adapter of the parent at run time, so the generated code installs none here.
    pub owner: Option<(String, String)>,
}

/// The adapters of each model, in model order.
pub fn prepare(ir: &SchemaIr) -> Result<Vec<Vec<PreparedAdapter>>, String> {
    crate::behavior::validate_field_adapters(ir)?;
    let mut prepared = vec![vec![]; ir.models.len()];
    for record in &ir.behavior.field_adapters {
        let model = ir.models.iter().position(|m| m.identity() == record.model)
            .ok_or_else(|| format!("unknown field adapter model {}", record.model))?;
        let position = ir.models[model].fields.iter().position(|f| f.name == record.field)
            .ok_or_else(|| format!("{}.{}: unknown adapter field", record.model, record.field))?;
        prepared[model].push(PreparedAdapter {
            position, adapter: record.adapter.clone(), options: record.options.clone(), nullable: ir.models[model].fields[position].nullable, null_only: record.null_only, owner: None,
        });
    }
    if ir.behavior.field_adapters.is_empty() { return Ok(prepared); }
    for storage in ir.behavior.field_storage.iter().filter(|s| s.owner != s.model) {
        let Some(owner) = ir.models.iter().position(|m| m.identity() == storage.owner) else { continue };
        // The owner can keep the field under another name; the physical column connects the two.
        let Some(source) = prepared[owner].iter().find(|a| a.owner.is_none() && ir.models[owner].fields[a.position].column == storage.column).cloned() else { continue };
        let Some(model) = ir.models.iter().position(|m| m.identity() == storage.model) else { continue };
        let Some(position) = ir.models[model].fields.iter().position(|f| f.name == storage.field) else { continue };
        if prepared[model].iter().any(|a| a.position == position) { continue; }
        let field = ir.models[owner].fields[source.position].name.clone();
        prepared[model].push(PreparedAdapter { position, nullable: ir.models[model].fields[position].nullable, owner: Some((storage.owner.clone(), field)), ..source });
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use crate::behavior::{FieldAdapter, SCHEMA_CONTRACT};

    #[test]
    fn definition_resolves_positions_and_options() {
        let mut ir = crate::dsl::compile("model Report {\n id Int @id\n file Json?\n}", None).unwrap();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        ir.behavior.field_adapters.push(FieldAdapter { model: "Report".into(), field: "file".into(), adapter: "acme.reference.v1".into(), options: serde_json::json!({"storage": "reports"}), null_only: false });
        let schema = crate::schema::Schema::from_ir(ir).unwrap();
        let adapter = schema.models[0].adapter_for("file").unwrap();
        assert_eq!(adapter.position, 1);
        assert_eq!(adapter.options, serde_json::json!({"storage": "reports"}));
        assert!(schema.models[0].adapter_for("id").is_none());
    }
    #[test]
    fn a_field_of_a_parent_takes_the_adapter_of_its_owner() {
        use crate::behavior::FieldStorage;
        let mut ir = crate::dsl::compile("model Person {\n id Int @id\n pet Bytes @map(\"pet_data\")\n}\nmodel Customer {\n id Int @id\n animal Bytes @map(\"pet_data\")\n own Bytes\n}", None).unwrap();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        let record = |model: &str, field: &str, adapter: &str| FieldAdapter { model: model.into(), field: field.into(), adapter: adapter.into(), options: serde_json::Value::Null, null_only: true };
        ir.behavior.field_adapters = vec![record("Person", "pet", "a.v1"), record("Customer", "own", "b.v1")];
        ir.behavior.field_storage = vec![
            FieldStorage { model: "Customer".into(), field: "animal".into(), owner: "Person".into(), column: "pet_data".into() },
            FieldStorage { model: "Customer".into(), field: "own".into(), owner: "Customer".into(), column: "own".into() },
        ];
        let seen = |ir: &crate::ir::SchemaIr| super::prepare(ir).unwrap()[1].iter().map(|a| (a.position, a.adapter.clone(), a.null_only, a.owner.clone())).collect::<Vec<_>>();
        assert_eq!(seen(&ir), [(2, "b.v1".into(), true, None), (1, "a.v1".into(), true, Some(("Person".into(), "pet".into())))]);
        ir.behavior.field_adapters.push(record("Customer", "animal", "c.v1"));
        assert_eq!(seen(&ir), [(2, "b.v1".into(), true, None), (1, "c.v1".into(), true, None)]);
    }
}
