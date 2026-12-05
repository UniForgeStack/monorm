//! The count cards of the home page: the opt-in, the number per database and the permission to view.
mod common;
use std::sync::Arc;

use monorm_admin::{call, Site};
use monorm_core::{dsl, migrate, schema::Schema};
use monorm_engine::db::{self, Driver, Executor};
use serde_json::{json, Value};

const SOURCE: &str = "model Note {\n  id Int @id\n  hidden Boolean @default(false)\n}\n\nmodel Order {\n  id Int @id\n}\n\nmodel Tag {\n  id Int @id\n}\n\nmodel Blank {\n  id Int @id\n}\n";

fn schema(database: &str) -> Arc<Schema> {
    Arc::new(dsl::check(common::compile(&format!("{SOURCE}{}", common::ADMIN_AUTH), database).unwrap()).unwrap().1)
}

/// Users 1 (reads Note) and 2 (manages Order); Note holds 3 rows (one hidden), Order 2, Tag 1.
async fn database(schema: &Schema, url: &str) -> Arc<dyn Driver> {
    let driver = db::connect(url, 1).await.unwrap();
    if url.starts_with("postgres") {
        driver.batch("DROP TABLE IF EXISTS \"note\", \"order\", \"tag\", \"blank\" CASCADE; DROP TABLE IF EXISTS auth_user, auth_permission, auth_role, auth_rolepermission, auth_userrole, auth_userpermission, admin_adminlogentry, admin_userpreference, admin_adminsessionrevocation CASCADE".into()).await.unwrap();
    }
    for step in migrate::plan(schema, &Default::default()).unwrap().up {
        driver.batch(step.sql).await.unwrap();
    }
    let seed = [
        "INSERT INTO \"auth_user\" (id, username) VALUES (1, 'ann'), (2, 'bob')",
        "INSERT INTO \"auth_permission\" (id, label, codename, name) VALUES (1, 'admin', 'access', 'a'), (2, 'admin', 'read_note', 'b'), (3, 'admin', 'manage_order', 'c')",
        "INSERT INTO \"auth_userpermission\" (user_id, permission_id) VALUES (1, 1), (1, 2), (2, 1), (2, 3)",
        "INSERT INTO \"note\" (id, hidden) VALUES (1, false), (2, false), (3, true)",
        "INSERT INTO \"order\" (id) VALUES (1), (2)",
        "INSERT INTO \"tag\" (id) VALUES (1)",
    ];
    for sql in seed {
        driver.batch(sql.to_string()).await.unwrap();
    }
    driver
}

fn config(count: bool) -> Value {
    let queryset = json!({"filter": {"t": "cmp", "op": "eq", "l": {"t": "col", "path": [], "name": "hidden"}, "r": {"t": "const", "value": false}}, "slots": []});
    json!({"resources": [
        {"model": "Note", "count": count, "queryset": queryset},
        {"model": "Order", "count": count},
        {"model": "Tag"},
        {"model": "Blank", "count": count},
    ]})
}

async fn home(site: &Arc<Site>, conn: &Arc<dyn Driver>, user: Value) -> Value {
    let conn: Arc<dyn Executor> = conn.clone();
    let (status, body) = call(site.clone(), conn, "GET", "/admin/api/resources", Some(user)).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["counts"].clone()
}

#[tokio::test]
async fn sqlite_counts_the_whole_table_exactly_with_no_estimate_mark() {
    let schema = schema(common::SQLITE);
    let conn = database(&schema, "sqlite://:memory:").await;
    let site = Arc::new(Site::build(schema, &config(true).to_string()).unwrap());
    let counts = home(&site, &conn, json!({"key": 1, "is_superuser": true})).await;
    assert_eq!(counts, json!({"Note": {"count": 3, "estimate": false}, "Order": {"count": 2, "estimate": false}, "Blank": {"count": 0, "estimate": false}}), "the queryset hides one note and the card ignores it; Tag did not opt in");
}

#[tokio::test]
async fn a_resource_without_the_option_has_no_card() {
    let schema = schema(common::SQLITE);
    let conn = database(&schema, "sqlite://:memory:").await;
    let site = Arc::new(Site::build(schema, &config(false).to_string()).unwrap());
    assert_eq!(home(&site, &conn, json!({"key": 1, "is_superuser": true})).await, json!({}));
}

#[tokio::test]
async fn a_user_without_the_view_permission_gets_no_card() {
    let schema = schema(common::SQLITE);
    let conn = database(&schema, "sqlite://:memory:").await;
    let site = Arc::new(Site::build(schema, &config(true).to_string()).unwrap());
    assert_eq!(home(&site, &conn, json!({"key": 1})).await, json!({"Note": {"count": 3, "estimate": false}}), "ann reads Note only");
    assert_eq!(home(&site, &conn, json!({"key": 2})).await, json!({"Order": {"count": 2, "estimate": false}}), "bob manages Order only");
}

#[tokio::test]
async fn postgres_gives_the_planner_estimate_after_analyze_and_no_number_before() {
    let Ok(url) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else {
        eprintln!("skipped: ORM_RUST_TEST_POSTGRES_URL is not set");
        return;
    };
    let schema = schema(common::PG);
    let conn = database(&schema, &url).await;
    let site = Arc::new(Site::build(schema, &config(true).to_string()).unwrap());
    let user = json!({"key": 1, "is_superuser": true});
    // One pooled connection, so the pending statistics of the inserts flush before ANALYZE and the numbers are exact.
    conn.batch("SELECT pg_stat_force_next_flush()".into()).await.unwrap();
    let counts = home(&site, &conn, user.clone()).await;
    assert_eq!(counts["Note"], json!({"count": 3, "estimate": true}), "n_live_tup, before any ANALYZE: {counts}");
    assert!(counts["Blank"]["count"].is_null(), "no statistics yet (n_live_tup 0, reltuples -1): no number: {counts}");
    conn.batch("ANALYZE \"note\"; ANALYZE \"blank\"; SELECT pg_stat_force_next_flush()".into()).await.unwrap();
    let counts = home(&site, &conn, user.clone()).await;
    assert_eq!((&counts["Note"], &counts["Order"]), (&json!({"count": 3, "estimate": true}), &json!({"count": 2, "estimate": true})), "{counts}");
    assert_eq!(counts["Blank"], json!({"count": 0, "estimate": true}), "an analyzed empty table: reltuples 0: {counts}");
}
