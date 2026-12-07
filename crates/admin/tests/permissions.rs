//! Permission strategies: the names, the grants of one user, the 403 with its audit row, and the metadata.
mod common;
use std::sync::Arc;

use monorm_admin::permissions::{Grants, Op};
use monorm_admin::{call, Site};
use monorm_core::{dsl, migrate, schema::Schema};
use monorm_engine::db::{self, Driver, Executor};
use monorm_engine::trace::{wrap, Trace};
use serde_json::{json, Value};

const ADMIN: &str = common::ADMIN_AUTH;
// The shape of apps/auth without its extension attributes: a user with roles and permissions through join models.

fn schema() -> Arc<Schema> {
    let source = format!("model Note {{\n  id Int @id\n}}\n\nmodel Order {{\n  id Int @id\n}}\n{ADMIN}");
    Arc::new(dsl::check(common::compile(&source, common::SQLITE).unwrap()).unwrap().1)
}

/// The same models in the app `shop`: the app label is the label of the permission names.
fn shop_schema() -> Arc<Schema> {
    let source = format!("{}{ADMIN}", common::SHOP);
    Arc::new(dsl::check(common::compile(&source, common::SQLITE).unwrap()).unwrap().1)
}

/// Users 1 (reads Note through the role `reader`), 2 (a direct `admin.access` and `admin.manage_order`), 3 (no grant).
async fn database(schema: &Schema) -> Arc<dyn Driver> {
    let driver = db::connect("sqlite://:memory:", 1).await.unwrap();
    for step in migrate::plan(schema, &Default::default()).unwrap().up {
        driver.batch(step.sql).await.unwrap();
    }
    let seed = [
        "INSERT INTO \"auth_user\" (id, username) VALUES (1, 'ann'), (2, 'bob'), (3, 'cy')",
        "INSERT INTO \"auth_permission\" (id, label, codename, name) VALUES (1, 'admin', 'access', 'a'), (2, 'admin', 'read_note', 'b'), (3, 'admin', 'manage_order', 'c')",
        "INSERT INTO \"auth_role\" (id, name) VALUES (1, 'reader')",
        "INSERT INTO \"auth_rolepermission\" (role_id, permission_id) VALUES (1, 1), (1, 2)",
        "INSERT INTO \"auth_userrole\" (user_id, role_id) VALUES (1, 1)",
        "INSERT INTO \"auth_userpermission\" (user_id, permission_id) VALUES (2, 1), (2, 3)",
    ];
    for sql in seed {
        driver.batch(sql.to_string()).await.unwrap();
    }
    driver
}

fn site(schema: &Arc<Schema>, config: Value) -> Arc<Site> {
    Arc::new(common::build_with_user(schema.clone(), config).unwrap())
}

async fn get(site: &Arc<Site>, conn: Arc<dyn Executor>, uri: &str, user: Value) -> (u16, Value) {
    let (status, body) = call(site.clone(), conn, "GET", uri, Some(user)).await;
    (status, serde_json::from_str(&body).unwrap())
}

async fn audit_rows(conn: &Arc<dyn Driver>) -> Vec<Vec<Option<String>>> {
    conn.query_text("SELECT user_key, action, resource FROM admin_adminlogentry ORDER BY id".to_string()).await.unwrap()
}

#[tokio::test]
async fn page_names_are_read_and_manage_and_a_split_delete_adds_one() {
    let schema = schema();
    let site = site(&schema, json!({"resources": [{"model": "Note"}, {"model": "Order", "perms": ["read", "manage", "delete"]}]}));
    let built_in = ["admin.read_adminlogentry", "admin.manage_adminlogentry", "auth.read_permission", "auth.manage_permission", "auth.read_role", "auth.manage_role", "auth.read_userrole", "auth.manage_userrole"];
    let mut expected = vec!["admin.access", "admin.read_note", "admin.manage_note", "admin.read_order", "admin.manage_order", "admin.delete_order"];
    expected.extend(built_in);
    assert_eq!(site.permission_names(), expected, "the built-in resources of the auth and admin tables follow the strategy");
}

#[tokio::test]
async fn model_names_are_the_four_codenames_and_access_is_the_gate_only() {
    let schema = shop_schema();
    let resources = json!([{"model": "shop.Note", "actions": [{"name": "publish", "permission": "publish"}], "field_permissions": ["see_cost"]}]);
    let model = site(&schema, json!({"permissions": "model", "resources": resources}));
    assert_eq!(
        model.permission_names(),
        [
            "admin.access", "shop.add_note", "shop.change_note", "shop.delete_note", "shop.view_note", "shop.see_cost", "shop.publish_note",
            "admin.add_adminlogentry", "admin.change_adminlogentry", "admin.delete_adminlogentry", "admin.view_adminlogentry",
            "auth.add_permission", "auth.change_permission", "auth.delete_permission", "auth.view_permission",
            "auth.add_role", "auth.change_role", "auth.delete_role", "auth.view_role",
            "auth.add_userrole", "auth.change_userrole", "auth.delete_userrole", "auth.view_userrole",
        ]
    );
    let access = site(&schema, json!({"permissions": "access", "resources": [{"model": "shop.Note"}]}));
    assert_eq!(access.permission_names(), ["admin.access"]);
}

#[test]
fn the_label_setting_is_an_error_because_the_app_label_decides() {
    let schema = shop_schema();
    let build = |config: Value| common::build_with_user(schema.clone(), config).err().expect("the config is wrong").to_string();
    for config in [json!({"label": "staff", "resources": [{"model": "shop.Note"}]}), json!({"resources": [{"model": "shop.Note", "label": "staff"}]})] {
        let error = build(config);
        assert!(error.contains("label is not an option") && error.contains("label of the app of the model"), "{error}");
    }
}

#[test]
fn the_page_of_a_record_is_the_app_label_and_the_lower_case_model_name() {
    let site = site(&shop_schema(), json!({"resources": [{"model": "shop.Note"}]}));
    assert_eq!(site.url("shop.Note", &json!(7)).unwrap(), "/admin/shop/note/7");
    let pages: Vec<String> = site.resources.iter().map(|r| r.path()).collect();
    assert_eq!(pages[0], "shop/note");
    assert!(pages.contains(&"auth/role".to_owned()) && pages.contains(&"admin/adminlogentry".to_owned()), "{pages:?}");
}

#[test]
fn a_wrong_permission_config_is_rejected_with_the_model_name() {
    let schema = schema();
    let build = |config: Value| common::build_with_user(schema.clone(), config).err().unwrap().to_string();
    assert!(build(json!({"permissions": "role"})).contains("not \"page\", \"model\" or \"access\""));
    assert!(build(json!({"resources": [{"model": "Note", "allow": ["write"]}]})).contains("Note: allow has \"write\""));
    assert!(build(json!({"resources": [{"model": "Note", "perms": ["read"]}]})).contains("Note: perms must name read and manage"));
    assert!(build(json!({"permissions": "model", "resources": [{"model": "Note", "perms": ["read", "manage"]}]})).contains("page strategy only"));
    assert!(build(json!({"permissions": "access", "resources": [{"model": "Note", "actions": [{"name": "x", "permission": "x"}]}]})).contains("page or model strategy"));
    assert!(build(json!({"resources": [{"model": "Note", "actions": [{"name": "a.b", "permission": "a.b"}]}]})).contains("lowercase letters"));
    assert!(build(json!({"permissions": "access", "resources": [{"model": "Note", "actions": [{"name": "x"}]}]})).contains("has no permission"));
}

#[tokio::test]
async fn a_role_grant_and_a_direct_grant_both_count_and_a_missing_grant_is_a_403_with_a_row() {
    let schema = schema();
    let driver = database(&schema).await;
    let site = site(&schema, json!({"resources": [{"model": "Note"}, {"model": "Order"}]}));
    let conn: Arc<dyn Executor> = driver.clone();
    // 1 reads Note through the role; 2 has manage_order directly, and manage includes read.
    assert_eq!(get(&site, conn.clone(), "/admin/api/resources/Note", json!({"key": 1})).await.0, 200);
    assert_eq!(get(&site, conn.clone(), "/admin/api/resources/Order", json!({"key": 2})).await.0, 200);
    assert!(audit_rows(&driver).await.is_empty());
    let (status, body) = get(&site, conn.clone(), "/admin/api/resources/Order", json!({"key": 1})).await;
    assert_eq!((status, body["error"]["kind"].as_str()), (403, Some("Forbidden")));
    assert_eq!(get(&site, conn.clone(), "/admin/api/resources/Note", json!({"key": 3})).await.0, 403);
    assert_eq!(get(&site, conn.clone(), "/admin/api/resources/Nope", json!({"key": 3})).await.0, 403);
    assert_eq!(get(&site, conn.clone(), "/admin/api/resources/Nope", json!({"key": 1})).await.0, 404);
    let rows = audit_rows(&driver).await;
    let rows: Vec<Vec<&str>> = rows.iter().map(|r| r.iter().map(|c| c.as_deref().unwrap_or("")).collect()).collect();
    assert_eq!(rows, [["1", "permission_denied", "Order"], ["3", "permission_denied", ""], ["3", "permission_denied", ""]]);
}

#[tokio::test]
async fn an_inactive_superuser_and_a_missing_key_get_nothing_and_an_active_one_gets_everything() {
    let schema = schema();
    let driver = database(&schema).await;
    let site = site(&schema, json!({}));
    let conn: Arc<dyn Executor> = driver;
    let uri = "/admin/api/resources/Note";
    assert_eq!(get(&site, conn.clone(), uri, json!({"is_superuser": true})).await.0, 200);
    assert_eq!(get(&site, conn.clone(), uri, json!({"is_superuser": true, "is_active": false})).await.0, 403);
    assert_eq!(get(&site, conn.clone(), uri, json!({"is_superuser": false})).await.0, 403);
    assert_eq!(get(&site, conn.clone(), uri, json!({"key": 1, "is_active": false})).await.0, 403);
}

#[tokio::test]
async fn allow_limits_a_resource_for_a_superuser_too() {
    let schema = schema();
    let driver = database(&schema).await;
    let site = site(&schema, json!({"resources": [{"model": "Note", "allow": ["create"]}, {"model": "Order"}]}));
    let conn: Arc<dyn Executor> = driver.clone();
    assert_eq!(get(&site, conn.clone(), "/admin/api/resources/Note", json!({"is_superuser": true})).await.0, 403);
    let rows = driver.query_text("SELECT changes FROM admin_adminlogentry ORDER BY id".to_string()).await.unwrap();
    let changes: Value = serde_json::from_str(rows[0][0].as_deref().unwrap()).unwrap();
    assert_eq!(changes, json!({"reason": "allow"}));
    let (_, body) = get(&site, conn, "/admin/api/resources", json!({"is_superuser": true})).await;
    let names: Vec<&str> = body["resources"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Order", "admin.AdminLogEntry", "auth.Permission", "auth.Role", "auth.UserRole"], "Note allows create only, so a superuser sees no page of it; the built-in pages follow");
}

#[tokio::test]
async fn the_access_strategy_needs_only_the_gate_and_the_page_strategy_needs_the_gate_too() {
    let schema = schema();
    let driver = database(&schema).await;
    let conn: Arc<dyn Executor> = driver;
    let access = site(&schema, json!({"permissions": "access"}));
    assert_eq!(get(&access, conn.clone(), "/admin/api/resources/Order", json!({"key": 1})).await.0, 200);
    assert_eq!(get(&access, conn.clone(), "/admin/api/resources/Order", json!({"key": 3})).await.0, 403);
    let model = site(&schema, json!({"permissions": "model"}));
    assert_eq!(get(&model, conn.clone(), "/admin/api/resources/Order", json!({"key": 2})).await.0, 403);
}

#[tokio::test]
async fn metadata_lists_only_what_the_user_can_use_with_the_filtered_names() {
    let schema = schema();
    let site = site(&schema, json!({"resources": [{"model": "Note", "actions": [{"name": "publish", "permission": "publish"}]}, {"model": "Order"}]}));
    let mut grants = Grants::default();
    grants.names.extend(["admin.access", "admin.read_note", "admin.publish_note", "admin.manage_order", "other.x"].map(String::from));
    let meta = site.metadata(&grants);
    let names: Vec<&str> = meta["resources"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Note", "Order"]);
    assert_eq!(meta["resources"][0]["actions"], json!([]), "an action with no placement is a permission only");
    assert_eq!(meta["permissions"], json!(["admin.access", "admin.read_note", "admin.publish_note", "admin.manage_order"]));
    grants.names.remove("admin.access");
    assert_eq!(site.metadata(&grants), json!({"resources": [], "permissions": []}));
    assert!(!site.allows(&grants, &site.resources[0], Op::Read));
}

#[tokio::test]
async fn metadata_carries_the_variant_icon_and_menu_of_an_action() {
    let schema = schema();
    let actions = json!([
        {"name": "close", "placement": "detail", "variant": "danger", "icon": "x-circle", "menu": "Status"},
        {"name": "plain", "placement": "detail"}
    ]);
    let site = site(&schema, json!({"resources": [{"model": "Note", "actions": actions}]}));
    let mut grants = Grants::default();
    grants.names.extend(["admin.access", "admin.manage_note"].map(String::from));
    let meta = site.metadata(&grants);
    let shown = &meta["resources"][0]["actions"];
    assert_eq!((&shown[0]["variant"], &shown[0]["icon"], &shown[0]["menu"]), (&json!("danger"), &json!("x-circle"), &json!("Status")));
    assert_eq!((&shown[1]["variant"], &shown[1]["icon"], &shown[1]["menu"]), (&Value::Null, &Value::Null, &Value::Null));
}

#[tokio::test]
async fn metadata_offers_bulk_delete_only_to_a_user_who_may_delete() {
    let schema = schema();
    let site = site(&schema, json!({"resources": [{"model": "Note"}, {"model": "Order"}]}));
    let mut grants = Grants::default();
    grants.names.extend(["admin.access", "admin.read_note", "admin.manage_order"].map(String::from));
    let meta = site.metadata(&grants);
    let flag = |name: &str| meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == name).map(|r| r["bulk_delete"].clone());
    assert_eq!((flag("Note"), flag("Order")), (Some(json!(false)), Some(json!(true))));
}

#[tokio::test]
async fn the_grants_cost_one_statement_for_a_user_and_none_for_a_superuser() {
    let schema = schema();
    let driver = database(&schema).await;
    let site = site(&schema, json!({"permissions": "access"}));
    let count = |trace: &Trace| trace.take().len();
    let trace = Trace::default();
    let conn: Arc<dyn Executor> = wrap(driver.clone(), Some(&trace));
    get(&site, conn.clone(), "/admin/api/resources", json!({"is_superuser": true})).await;
    let superuser = count(&trace);
    get(&site, conn.clone(), "/admin/api/resources", json!({"key": 1})).await;
    assert_eq!(count(&trace), superuser + 1);
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn role_globs_add_remove_and_keep_the_order_of_the_names() {
    let names = strings(&["admin.access", "admin.read_role", "orders.view_order"]);
    let got = monorm_admin::permissions::role_grants(&strings(&["admin.*", "-admin.acce??"]), &names, "r").unwrap();
    assert_eq!(got, strings(&["admin.read_role"]));
    let all = monorm_admin::permissions::role_grants(&strings(&["orders.*", "admin.*"]), &names, "r").unwrap();
    assert_eq!(all, names);
}

#[test]
fn a_role_glob_that_matches_nothing_or_has_brackets_is_an_error_with_a_code() {
    let names = strings(&["admin.access", "admin.read_role"]);
    let e = monorm_admin::permissions::role_grants(&strings(&["admin.READ_*"]), &names, "r").unwrap_err();
    assert_eq!(e.code, "config.role_grant");
    assert_eq!(e.message, "role 'r': the pattern 'admin.READ_*' matches no permission name of the site");
    let e = monorm_admin::permissions::role_grants(&strings(&["admin.[ar]*"]), &names, "r").unwrap_err();
    assert_eq!(e.message, "role 'r': the pattern 'admin.[ar]*' has [ or ]; a glob here has only * and ?");
    let e = monorm_admin::permissions::role_grants(&strings(&["admin.*", "-orders.*"]), &names, "r").unwrap_err();
    assert!(e.message.contains("'-orders.*' matches no permission name"));
}

#[tokio::test]
async fn a_site_without_the_user_model_setting_has_no_role_pages_and_no_set_password() {
    let schema = schema();
    let driver = database(&schema).await;
    let site = Arc::new(Site::build(schema.clone(), &json!({"resources": [{"model": "Note"}]}).to_string()).unwrap());
    let (_, body) = get(&site, driver, "/admin/api/resources", json!({"is_superuser": true})).await;
    let names: Vec<&str> = body["resources"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Note", "admin.AdminLogEntry"]);
    let err = Site::build(schema, &json!({"identity": ["identity.set_password"], "resources": [{"model": "auth.User", "set_password": true}]}).to_string()).err().expect("set_password needs the setting");
    assert!(err.to_string().contains("set_password needs the user model"), "{err}");
}

#[test]
fn a_user_model_that_is_no_concrete_model_of_the_schema_is_an_error() {
    let err = Site::build(schema(), &json!({"user_model": "auth.Nobody"}).to_string()).err().expect("an unknown model");
    assert!(err.to_string().contains("user_model") && err.to_string().contains("auth.Nobody"), "{err}");
}

#[test]
fn set_password_on_another_model_than_the_user_model_is_an_error() {
    let err = common::build_with_user(schema(), json!({"identity": ["identity.set_password"], "resources": [{"model": "Note", "set_password": true}]})).err().expect("set_password on Note");
    assert!(err.to_string().contains("set_password needs the user model"), "{err}");
}

#[test]
fn set_password_without_an_identity_is_an_error_with_its_own_code() {
    let err = common::build_with_user(schema(), json!({"resources": [{"model": "auth.User", "set_password": true}]})).err().expect("set_password needs an identity");
    assert_eq!(err.code, "config.missing_identity", "{err}");
    assert!(err.to_string().contains("set_password needs an identity"), "{err}");
}

#[test]
fn an_identity_function_outside_the_five_names_is_an_error_with_its_own_code() {
    let err = common::build_with_user(schema(), json!({"identity": ["identity.user", "auth.user"], "resources": []})).err().expect("a foreign name");
    assert_eq!(err.code, "config.invalid_identity", "{err}");
    assert!(err.to_string().contains("identity has no function \"auth.user\""), "{err}");
}
