//! A field with the role `password` is never shown, listed, searched, sorted, filtered, exported or written; a field with the role `secret` shows `*`.
mod common;
use std::sync::Arc;

use monorm_admin::{call_body, Site};
use monorm_core::{dsl, migrate, schema::Schema};
use monorm_engine::db::{self, Executor};
use serde_json::{json, Value};

fn schema() -> Arc<Schema> {
    let source = format!("{}{}", common::ADMIN, common::AUTH_APP);
    Arc::new(dsl::check(common::compile(&source, common::SQLITE).unwrap()).unwrap().1)
}

struct World {
    site: Arc<Site>,
    conn: Arc<dyn Executor>,
}

async fn world(user: Value) -> World {
    let schema = schema();
    let conn = db::connect("sqlite://:memory:", 1).await.unwrap();
    for step in migrate::plan(&schema, &Default::default()).unwrap().up {
        conn.batch(step.sql).await.unwrap();
    }
    conn.batch("INSERT INTO \"auth_user\" (id, username, password) VALUES (1, 'ann', 'pbkdf2$secret-hash');".into()).await.unwrap();
    let site = Arc::new(Site::build(schema, &json!({"resources": [user]}).to_string()).unwrap());
    World { site, conn }
}

impl World {
    async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (u16, String) {
        let text = body.map(|b| b.to_string());
        call_body(self.site.clone(), self.conn.clone(), method, &format!("/admin/api{uri}"), Some(json!({"key": 1, "is_superuser": true})), None, text.as_deref()).await
    }
}

fn error(resource: Value) -> String {
    Site::build(schema(), &json!({"resources": [resource]}).to_string()).err().expect("the build fails").to_string()
}

#[tokio::test]
async fn the_user_page_has_no_password_hash_in_the_meta_the_list_or_the_detail() {
    let w = world(json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"search": ["username"]}})).await;
    let (status, meta) = w.send("GET", "/resources", None).await;
    assert_eq!(status, 200, "{meta}");
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let user = meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == "auth.User").unwrap().to_string();
    assert!(user.contains("username"), "{user}");
    assert!(!user.contains("password"), "{user}");
    for uri in ["/resources/auth.User", "/resources/auth.User/1", "/resources/auth.User?q=secret-hash"] {
        let (status, body) = w.send("GET", uri, None).await;
        assert_eq!(status, 200, "{uri}: {body}");
        assert_eq!(body.contains("ann"), !uri.ends_with("hash"), "{uri}: {body}");
        assert!(!body.contains("secret-hash") && !body.contains("password"), "{uri}: {body}");
    }
}

#[tokio::test]
async fn a_write_with_the_password_hash_is_refused() {
    let w = world(json!({"model": "auth.User", "field_roles": {"password": "password"}})).await;
    let (status, body) = w.send("PATCH", "/resources/auth.User/1", Some(json!({"set": {"password": "x", "username": "bob"}, "loaded": {"username": "ann"}}))).await;
    assert!(status == 400 || status == 422, "{status} {body}");
    assert!(body.contains("This field cannot be written."), "{body}");
    let (_, body) = w.send("GET", "/resources/auth.User/1", None).await;
    assert!(body.contains("ann"), "{body}");
}

#[tokio::test]
async fn an_explicit_column_filter_search_or_order_on_the_hash_is_a_build_error() {
    for resource in [
        json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"columns": ["username", "password"]}}),
        json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"search": ["password"]}}),
        json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"order": ["password"]}}),
    ] {
        let message = error(resource.clone());
        assert!(message.contains("role password"), "{resource}: {message}");
    }
}

#[tokio::test]
async fn the_user_page_cannot_create_and_an_explicit_create_is_a_build_error() {
    let w = world(json!({"model": "auth.User", "field_roles": {"password": "password"}})).await;
    let (status, body) = w.send("POST", "/resources/auth.User", Some(json!({"set": {"username": "bob"}}))).await;
    assert_eq!(status, 403, "{body}");
    assert!(error(json!({"model": "auth.User", "field_roles": {"password": "password"}, "allow": ["read", "create"]})).contains("leave create out"));
}

#[tokio::test]
async fn a_filter_in_the_config_on_the_hash_is_a_build_error() {
    for resource in [
        json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"filters": ["password"]}}),
        json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"sortable": ["password"]}}),
    ] {
        let message = error(resource.clone());
        assert!(message.contains("role password"), "{resource}: {message}");
    }
}

#[tokio::test]
async fn a_request_that_sorts_or_filters_by_the_hash_never_reaches_it_and_the_export_leaves_it_out() {
    let w = world(json!({"model": "auth.User", "field_roles": {"password": "password"}, "list": {"search": ["username"], "filters": ["username"]}})).await;
    for uri in ["/resources/auth.User?sort=password", "/resources/auth.User?sort=-password", "/resources/auth.User?f.password=pbkdf2%24secret-hash", "/resources/auth.User?f.password:contains=secret"] {
        let (status, body) = w.send("GET", uri, None).await;
        assert!(status == 400 || status == 422 || (status == 200 && !body.contains("ann")), "{uri}: {status} {body}");
        assert!(!body.contains("secret-hash"), "{uri}: {body}");
    }
    let (status, body) = w.send("GET", "/export/auth.User", None).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("ann") && !body.contains("secret-hash") && !body.contains("password"), "{body}");
}

#[tokio::test]
async fn a_user_page_without_the_password_mark_shows_the_stored_value() {
    let w = world(json!({"model": "auth.User"})).await;
    let (status, body) = w.send("GET", "/resources/auth.User/1", None).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("secret-hash"), "{body}");
}

#[tokio::test]
async fn a_secret_field_shows_a_star_in_the_list_and_the_detail_and_never_its_value() {
    let w = world(json!({"model": "auth.User", "field_roles": {"password": "secret"}, "list": {"columns": ["username", "password"]}})).await;
    for uri in ["/resources/auth.User", "/resources/auth.User/1"] {
        let (status, body) = w.send("GET", uri, None).await;
        assert_eq!(status, 200, "{uri}: {body}");
        assert!(body.contains("\"*\"") && !body.contains("secret-hash"), "{uri}: {body}");
    }
}

#[tokio::test]
async fn a_field_role_with_an_unknown_field_an_unknown_role_or_a_wrong_type_is_a_build_error() {
    assert!(error(json!({"model": "auth.User", "field_roles": {"nope": "password"}})).contains("not a field"));
    assert!(error(json!({"model": "auth.User", "field_roles": {"password": "hidden"}})).contains("not password or secret"));
    assert!(error(json!({"model": "auth.User", "field_roles": {"is_active": "password"}})).contains("not a String field"));
}

#[tokio::test]
async fn the_role_follows_the_field_through_a_relation_and_the_export() {
    let w = world(json!({"model": "auth.User", "field_roles": {"password": "password"}})).await;
    w.conn.batch("INSERT INTO \"auth_role\" (id, name) VALUES (1, 'staff'); INSERT INTO \"auth_userrole\" (id, user_id, role_id) VALUES (1, 1, 1);".into()).await.unwrap();
    for uri in ["/resources/auth.UserRole?sort=user.password", "/resources/auth.UserRole?f.user.password=x", "/resources/auth.UserRole?q=secret-hash"] {
        let (status, body) = w.send("GET", uri, None).await;
        assert!(status != 200 || !body.contains("secret-hash"), "{uri}: {status} {body}");
    }
    let (_, body) = w.send("GET", "/export/auth.User", None).await;
    assert!(!body.contains("secret-hash"), "{body}");
}
