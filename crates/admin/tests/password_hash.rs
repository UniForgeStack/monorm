//! The user page of the auth app never shows, lists, searches or writes the password hash; a person sets a password with the `set_password` action.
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
    let w = world(json!({"model": "auth.User", "list": {"search": ["username"]}})).await;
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
    let w = world(json!({"model": "auth.User"})).await;
    let (status, body) = w.send("PATCH", "/resources/auth.User/1", Some(json!({"set": {"password": "x", "username": "bob"}, "loaded": {"username": "ann"}}))).await;
    assert!(status == 400 || status == 422, "{status} {body}");
    assert!(body.contains("This field cannot be written."), "{body}");
    let (_, body) = w.send("GET", "/resources/auth.User/1", None).await;
    assert!(body.contains("ann"), "{body}");
}

#[tokio::test]
async fn an_explicit_column_filter_search_or_order_on_the_hash_is_a_build_error() {
    for resource in [
        json!({"model": "auth.User", "list": {"columns": ["username", "password"]}}),
        json!({"model": "auth.User", "list": {"search": ["password"]}}),
        json!({"model": "auth.User", "list": {"order": ["password"]}}),
    ] {
        let message = error(resource.clone());
        assert!(message.contains("password hash"), "{resource}: {message}");
    }
}

#[tokio::test]
async fn the_user_page_cannot_create_and_an_explicit_create_is_a_build_error() {
    let w = world(json!({"model": "auth.User"})).await;
    let (status, body) = w.send("POST", "/resources/auth.User", Some(json!({"set": {"username": "bob"}}))).await;
    assert_eq!(status, 403, "{body}");
    assert!(error(json!({"model": "auth.User", "allow": ["read", "create"]})).contains("leave create out"));
}

#[tokio::test]
async fn a_filter_in_the_config_on_the_hash_is_a_build_error() {
    for resource in [
        json!({"model": "auth.User", "list": {"filters": ["password"]}}),
        json!({"model": "auth.User", "list": {"sortable": ["password"]}}),
    ] {
        let message = error(resource.clone());
        assert!(message.contains("password hash"), "{resource}: {message}");
    }
}

#[tokio::test]
async fn a_request_that_sorts_or_filters_by_the_hash_never_reaches_it_and_the_export_leaves_it_out() {
    let w = world(json!({"model": "auth.User", "list": {"search": ["username"], "filters": ["username"]}})).await;
    for uri in ["/resources/auth.User?sort=password", "/resources/auth.User?sort=-password", "/resources/auth.User?f.password=pbkdf2%24secret-hash", "/resources/auth.User?f.password:contains=secret"] {
        let (status, body) = w.send("GET", uri, None).await;
        assert!(status == 400 || status == 422 || (status == 200 && !body.contains("ann")), "{uri}: {status} {body}");
        assert!(!body.contains("secret-hash"), "{uri}: {body}");
    }
    let (status, body) = w.send("GET", "/export/auth.User", None).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("ann") && !body.contains("secret-hash") && !body.contains("password"), "{body}");
}
