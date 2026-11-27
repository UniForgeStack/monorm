//! A project with one model name in two apps: the admin finds each model by its identity.
use monorm_admin::Site;
use monorm_core::dsl::{self, Installed};
use monorm_core::settings::{anchor, Settings};
use serde_json::json;

fn schema(name: &str) -> std::sync::Arc<monorm_core::schema::Schema> {
    let dir = std::env::temp_dir().join(format!("monorm-admin-apps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n[apps]\norders = \"orders.prisma\"\nsales = { path = \"sales.prisma\", prefix = \"s_\" }\n").unwrap();
    std::fs::write(dir.join("orders.prisma"), "model Item {\n id Int @id\n title String\n}\n").unwrap();
    std::fs::write(dir.join("sales.prisma"), "model Item {\n id Int @id\n price Int\n}\n").unwrap();
    let apps = Settings::load(&dir).unwrap().apps().unwrap();
    let file = anchor(&apps).unwrap().to_path_buf();
    let project = dsl::compile_project_file_with(&file, &Installed::new().with_apps(apps)).unwrap();
    let out = dsl::check(project.ir).unwrap().1;
    std::fs::remove_dir_all(dir).unwrap();
    std::sync::Arc::new(out)
}

#[test]
fn every_model_is_a_resource_under_its_identity() {
    let site = Site::build(schema("default"), &json!({}).to_string()).unwrap();
    let mut names: Vec<_> = site.resources.iter().map(|r| r.name.clone()).collect();
    names.sort();
    assert_eq!(names, ["orders.Item", "sales.Item"]);
}

#[test]
fn a_config_names_a_model_by_its_identity_and_a_plain_name_is_ambiguous() {
    let one = json!({"resources": [{"model": "sales.Item"}]});
    let site = Site::build(schema("named"), &one.to_string()).unwrap();
    assert_eq!(site.resources.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["sales.Item"]);
    let plain = json!({"resources": [{"model": "Item"}]});
    let error = Site::build(schema("plain"), &plain.to_string()).err().expect("a build error").to_string();
    assert!(error.contains("unknown model"), "{error}");
}
