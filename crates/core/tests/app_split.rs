//! Splitting the IR of a project by app and merging the batches again gives the whole IR, in any order.
use monorm_core::{app_split::split_by_app, behavior::merge_definition, dsl::{compile_project_file_with, Installed}, ir::SchemaIr, settings::{anchor, Settings}};

const TOML: &str = "[database]\nprovider = \"sqlite\"\n[apps]\ncommon = \"common/common.prisma\"\norders = \"orders/orders.prisma\"\nsales = { path = \"sales/sales.prisma\", prefix = \"s_\" }\n";

fn project() -> SchemaIr {
    // each call has its own directory: the tests of this file run in parallel
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("monorm-split-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in [
        ("monorm.toml", TOML),
        ("common/common.prisma", "enum Kind {\n  A\n  B\n}\nmodel Shop {\n id Int @id\n kind Kind\n}\n"),
        ("orders/orders.prisma", "model Order {\n id Int @id\n shop Shop @relation(fields: [shopId], references: [id])\n shopId Int\n}\n"),
        ("sales/sales.prisma", "model Customer {\n id Int @id\n}\nmodel Order {\n id Int @id\n customer Customer @relation(fields: [customerId], references: [id])\n customerId Int\n}\n"),
    ] {
        std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        std::fs::write(dir.join(path), text).unwrap();
    }
    let apps = Settings::load(&dir).unwrap().apps().unwrap();
    let entry = anchor(&apps).unwrap().to_path_buf();
    let mut ir = compile_project_file_with(&entry, &Installed::new().with_apps(apps)).unwrap().ir;
    ir.bypass_roles = vec!["admin".into()];
    ir.hard_delete_setting = "app.hard".into();
    let records = serde_json::json!({
        "model_views": [{"model": "sales.Order", "source": "sales.Order", "root": "x"}],
        "hooks": [{"source": "e", "point": 1, "model": "orders.Order", "export": "x"}],
        "field_storage": [{"model": "common.Shop", "field": "kind", "owner": "common.Shop", "column": "kind"}],
        "owner_links": [{"child": "orders.Order", "parent": "common.Shop", "child_key": "shopId", "parent_key": "id"}],
        "extension_records": [{"source": "e", "model": "sales.Order", "kind": "k", "data": 1}],
        "extension_data": {"e": {"all": true}},
        "model_overrides": {"common.Shop": "orders.Order"},
        "lowered_models": ["common.Shop", "orders.Order", "sales.Order"],
    });
    let mut value = serde_json::to_value(&ir.behavior).unwrap();
    for (k, v) in records.as_object().unwrap() { value[k] = v.clone(); }
    ir.behavior = serde_json::from_value(value).unwrap();
    ir
}

fn rendered(ir: &SchemaIr) -> serde_json::Value {
    let mut value = serde_json::to_value(ir).unwrap();
    let models = value["models"].as_array_mut().unwrap();
    models.sort_by_key(|m| format!("{}.{}", m["app"], m["name"]));
    value
}

fn merge(batches: Vec<SchemaIr>) -> SchemaIr {
    let mut all = batches.into_iter();
    let mut merged = all.next().unwrap();
    for next in all { merged = merge_definition(merged, next).unwrap(); }
    merged
}

fn sorted_records(ir: &SchemaIr) -> serde_json::Value {
    let mut value = serde_json::to_value(&ir.behavior).unwrap();
    for list in ["model_views", "hooks", "field_storage", "owner_links", "extension_records", "lowered_models"] {
        if let Some(items) = value[list].as_array_mut() { items.sort_by_key(|i| i.to_string()); }
    }
    value
}

#[test]
fn merging_the_batches_gives_the_whole_ir_in_any_order() {
    let ir = project();
    let batches = split_by_app(&ir).unwrap();
    let labels: Vec<_> = batches.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(labels, ["common", "orders", "sales"]);
    assert!(batches.iter().all(|(l, b)| b.models.iter().all(|m| &m.app == l)));
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let merged = merge(order.iter().map(|&i| batches[i].1.clone()).collect());
        assert_eq!(rendered(&merged)["models"], rendered(&ir)["models"], "{order:?}");
        assert_eq!(sorted_records(&merged), sorted_records(&ir), "{order:?}");
        assert_eq!(merged.bypass_roles, ir.bypass_roles);
        assert_eq!(merged.enums.len(), ir.enums.len());
    }
}

#[test]
fn a_batch_with_other_database_settings_is_refused() {
    let batches = split_by_app(&project()).unwrap();
    let mut other = batches[1].1.clone();
    other.hard_delete_setting = "other".into();
    let error = merge_definition(batches[0].1.clone(), other).unwrap_err();
    assert!(error.contains("same database settings"), "{error}");
}

#[test]
fn an_override_goes_into_the_batch_of_the_base_app() {
    let batches = split_by_app(&project()).unwrap();
    let holder: Vec<_> = batches.iter().filter(|(_, b)| !b.behavior.model_overrides.is_empty()).map(|(l, _)| l.as_str()).collect();
    assert_eq!(holder, ["common"]);
}
