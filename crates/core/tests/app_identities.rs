//! Models of two apps share a plain name; schema checks compare identities, not plain names.
use monorm_core::{behavior::SCHEMA_CONTRACT, ir::SchemaIr, schema::Schema};
use serde_json::{json, Value};

fn owning(second_owns_first: bool) -> Result<Schema, String> {
    let model = |app: &str, target: &str, owns: bool| -> Value {
        json!({"name":"Item","app":app,"table":format!("{app}_item"),
            "fields":[{"name":"id","column":"id","type":"int","primary_key":true}],
            "relations":[{"name":"next","kind":"one","target":target,"from":"id","to":"id","foreign_key":true,"owns":owns}]})
    };
    let ir: SchemaIr = serde_json::from_value(json!({"dialect":"sqlite","models":[
        model("a", "b.Item", true), model("b", "a.Item", second_owns_first)
    ],"behavior":{"schema_contract":SCHEMA_CONTRACT}})).map_err(|e| e.to_string())?;
    Schema::from_ir(ir)
}

#[test]
fn an_owning_chain_between_equal_names_of_two_apps_is_not_a_cycle_unless_it_closes() {
    assert!(owning(false).is_ok());
    let error = owning(true).err().unwrap();
    assert!(error.contains("owning cycle"), "{error}");
}
