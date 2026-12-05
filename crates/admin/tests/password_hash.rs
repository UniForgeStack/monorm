//! The user page never shows, lists, searches or writes the password hash; a person sets a password with the `set_password` action.
mod common;
use std::sync::Arc;

use monorm_admin::{call_body, Site};
use monorm_core::{dsl, migrate, schema::Schema};
use monorm_engine::db::{self, Executor};
use serde_json::{json, Value};

/// The shape of the auth user: to-many `roles` and `permissions` through join models, and a required `password`.
const USERS: &str = r#"
model User {
  id          Int          @id @default(autoincrement())
  username    String       @unique
  password    String
  roles       Role[]       @relation(through: UserRole)
  permissions Permission[] @relation(through: UserPermission)
}

model Role {
  id   Int    @id @default(autoincrement())
  name String @unique
}

model Permission {
  id   Int    @id @default(autoincrement())
  name String @unique
}

model UserRole {
  id      Int  @id @default(autoincrement())
  user_id Int
  role_id Int
  user    User @relation(fields: [user_id], references: [id])
  role    Role @relation(fields: [role_id], references: [id])
}

model UserPermission {
  id            Int        @id @default(autoincrement())
  user_id       Int
  permission_id Int
  user          User       @relation(fields: [user_id], references: [id])
  permission    Permission @relation(fields: [permission_id], references: [id])
}
"#;

fn schema() -> Arc<Schema> {
    let source = format!("{USERS}\n{}", common::ADMIN);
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
    conn.batch("INSERT INTO \"User\" (id, username, password) VALUES (1, 'ann', 'pbkdf2$secret-hash');".into()).await.unwrap();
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
    let w = world(json!({"model": "User", "list": {"search": ["username"]}})).await;
    let (status, meta) = w.send("GET", "/resources", None).await;
    assert_eq!(status, 200, "{meta}");
    let meta: Value = serde_json::from_str(&meta).unwrap();
    let user = meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == "User").unwrap().to_string();
    assert!(user.contains("username"), "{user}");
    assert!(!user.contains("password"), "{user}");
    for uri in ["/resources/User", "/resources/User/1", "/resources/User?q=secret-hash"] {
        let (status, body) = w.send("GET", uri, None).await;
        assert_eq!(status, 200, "{uri}: {body}");
        assert_eq!(body.contains("ann"), !uri.ends_with("hash"), "{uri}: {body}");
        assert!(!body.contains("secret-hash") && !body.contains("password"), "{uri}: {body}");
    }
}

#[tokio::test]
async fn a_write_with_the_password_hash_is_refused() {
    let w = world(json!({"model": "User"})).await;
    let (status, body) = w.send("PATCH", "/resources/User/1", Some(json!({"set": {"password": "x", "username": "bob"}, "loaded": {"username": "ann"}}))).await;
    assert!(status == 400 || status == 422, "{status} {body}");
    assert!(body.contains("This field cannot be written."), "{body}");
    let (_, body) = w.send("GET", "/resources/User/1", None).await;
    assert!(body.contains("ann"), "{body}");
}

#[tokio::test]
async fn an_explicit_column_filter_search_or_order_on_the_hash_is_a_build_error() {
    for resource in [
        json!({"model": "User", "list": {"columns": ["username", "password"]}}),
        json!({"model": "User", "list": {"search": ["password"]}}),
        json!({"model": "User", "list": {"order": ["password"]}}),
    ] {
        let message = error(resource.clone());
        assert!(message.contains("password hash"), "{resource}: {message}");
    }
}

#[tokio::test]
async fn the_user_page_cannot_create_and_an_explicit_create_is_a_build_error() {
    let w = world(json!({"model": "User"})).await;
    let (status, body) = w.send("POST", "/resources/User", Some(json!({"set": {"username": "bob"}}))).await;
    assert_eq!(status, 403, "{body}");
    assert!(error(json!({"model": "User", "allow": ["read", "create"]})).contains("leave create out"));
}
