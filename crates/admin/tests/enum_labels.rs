//! `@label` on an enum member: the list column, the filter and the cell reach the admin with the label of the member.
mod common;
use std::sync::Arc;

use monorm_admin::{call, Site};
use monorm_core::{dsl, schema::Schema};
use monorm_engine::db::{self, Executor};
use serde_json::{json, Value};

const SOURCE: &str = r#"
enum Judgement {
  fair   @map("f") @label("Fair play")
  foul   @map("x") @comment("A foul")
  @@storage(text)
  @@label("Ruling")
}

enum Rank {
  low  @value(1) @label("Low rank") @comment("The lowest")
  high @value(300)
  @@storage(int)
}

enum Plain {
  one
  two
  @@storage(text)
}

model Match {
  id      Int       @id
  verdict Judgement
  rank    Rank
  plain   Plain
}

model Pick {
  id    Int       @id
  own   Judgement @label("Own title")
  set   Judgement
  bare  Judgement
}
"#;

fn schema() -> Arc<Schema> {
    let source = format!("{SOURCE}\n{}", common::ADMIN);
    Arc::new(dsl::check(common::compile(&source, common::SQLITE).unwrap()).unwrap().1)
}

async fn empty(schema: &Schema) -> Arc<dyn Executor> {
    let conn = db::connect("sqlite://:memory:", 1).await.unwrap();
    for step in monorm_core::migrate::plan(schema, &Default::default()).unwrap().up {
        conn.batch(step.sql).await.unwrap();
    }
    conn
}

async fn database(schema: &Schema) -> Arc<dyn Executor> {
    let conn = empty(schema).await;
    conn.batch("INSERT INTO \"Match\" (id, verdict, rank, plain) VALUES (1, 'f', 1, 'one'), (2, 'x', 300, 'two')".into()).await.unwrap();
    conn
}

async fn get(site: &Arc<Site>, conn: &Arc<dyn Executor>, uri: &str) -> Value {
    let (status, body) = call(site.clone(), conn.clone(), "GET", uri, Some(json!({"is_superuser": true}))).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

fn column<'a>(resource: &'a Value, name: &str) -> &'a Value {
    resource["columns"].as_array().unwrap().iter().find(|c| c["label"] == name || c["name"] == name).unwrap()
}

#[tokio::test]
async fn a_member_label_reaches_the_column_and_the_filter_by_name_and_by_stored_value() {
    let schema = schema();
    let conn = database(&schema).await;
    let config = json!({"resources": [{"model": "Match", "list": {"columns": ["verdict", "rank", "plain"], "order": ["id"], "filters": ["verdict", "rank", "plain"]}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let m = get(&site, &conn, "/admin/api/resources").await;
    let resource = m["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Match").unwrap();
    let verdict = column(resource, "verdict");
    assert_eq!(verdict["choice_titles"], json!({"fair": "Fair play", "f": "Fair play"}), "the name and the stored text; the unlabelled member is absent");
    assert_eq!(column(resource, "rank")["choice_titles"], json!({"low": "Low rank"}), "an int enum is keyed by the name only");
    assert!(column(resource, "plain").get("choice_titles").is_none(), "no label, no map");
    assert_eq!(verdict["choice_help"], json!({"foul": "A foul", "x": "A foul"}), "a comment is keyed like a label and needs no label");
    assert_eq!(column(resource, "rank")["choice_help"], json!({"low": "The lowest"}));
    assert!(column(resource, "plain").get("choice_help").is_none());
    let filters = resource["filters"].as_array().unwrap();
    assert_eq!(filters[0]["choice_titles"], json!({"fair": "Fair play", "f": "Fair play"}));
    assert_eq!(filters[1]["choice_titles"], json!({"low": "Low rank"}));
    assert!(filters[2].get("choice_titles").is_none());
    assert_eq!(filters[0]["choice_help"], json!({"foul": "A foul", "x": "A foul"}));
    assert!(filters[2].get("choice_help").is_none());
    assert_eq!(verdict["choices"], json!(["fair", "foul"]), "the values sent back stay the member names");
    let field = column(&Value::Object([("columns".into(), resource["fields"].clone())].into_iter().collect()), "verdict").clone();
    assert_eq!(field["choice_titles"], verdict["choice_titles"], "the detail and the form read the same metadata");
}

#[tokio::test]
async fn an_enum_label_titles_a_filter_with_no_field_label_and_nothing_else() {
    let schema = schema();
    let conn = database(&schema).await;
    let config = json!({"resources": [{"model": "Match", "list": {"columns": ["verdict", "rank"], "order": ["id"], "filters": ["verdict", "rank"], "labels": {"rank": "Position"}}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let m = get(&site, &conn, "/admin/api/resources").await;
    let resource = m["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Match").unwrap();
    let filters = resource["filters"].as_array().unwrap();
    assert_eq!(filters[0]["title"], "Ruling", "the enum has `@@label`");
    assert_eq!(filters[1]["title"], "Position", "a config label wins; Rank has no `@@label`");
    assert_eq!(column(resource, "verdict")["title"], "Verdict", "the column keeps its own title");
}

#[tokio::test]
async fn a_field_label_and_a_config_label_win_over_the_enum_label_in_a_filter_title() {
    let schema = schema();
    let conn = empty(&schema).await;
    let config = json!({"resources": [{"model": "Pick", "list": {"columns": ["own", "set", "bare"], "order": ["id"], "filters": ["own", "set", "bare"], "labels": {"set": "Config title"}}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let m = get(&site, &conn, "/admin/api/resources").await;
    let resource = m["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Pick").unwrap();
    let titles: Vec<&Value> = resource["filters"].as_array().unwrap().iter().map(|f| &f["title"]).collect();
    assert_eq!(titles, ["Own title", "Config title", "Ruling"], "all three fields hold the enum `@@label(\"Ruling\")`");
}

#[tokio::test]
async fn the_cell_keeps_the_stored_value_that_the_label_map_covers() {
    let schema = schema();
    let conn = database(&schema).await;
    let config = json!({"resources": [{"model": "Match", "list": {"columns": ["verdict", "rank"], "order": ["id"]}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let body = get(&site, &conn, "/admin/api/resources/Match").await;
    assert_eq!(body["rows"], json!([["f", "low", 1], ["x", "high", 2]]));
}

#[tokio::test]
async fn a_key_that_two_members_give_with_different_labels_has_no_title() {
    let source = "enum Swap {\n  a @map(\"b\") @label(\"A\")\n  b @map(\"c\") @label(\"B\")\n  d @map(\"d\") @label(\"D\")\n  @@storage(text)\n}\nmodel Item {\n  id Int @id\n  swap Swap\n}\n";
    let schema = Arc::new(dsl::check(common::compile(&format!("{source}\n{}", common::ADMIN), common::SQLITE).unwrap()).unwrap().1);
    let conn = empty(&schema).await;
    let config = json!({"resources": [{"model": "Item", "list": {"columns": ["swap"], "order": ["id"]}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let m = get(&site, &conn, "/admin/api/resources").await;
    let resource = m["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Item").unwrap();
    assert_eq!(column(resource, "swap")["choice_titles"], json!({"a": "A", "c": "B", "d": "D"}), "the key b is the stored text of a and the name of b: no title");
}

#[tokio::test]
async fn a_key_that_one_labelled_and_one_unlabelled_member_give_has_no_title() {
    let source = "enum Swap {\n  a @map(\"b\") @label(\"X\")\n  b @map(\"c\")\n  @@storage(text)\n}\nmodel Item {\n  id Int @id\n  swap Swap\n}\n";
    let schema = Arc::new(dsl::check(common::compile(&format!("{source}\n{}", common::ADMIN), common::SQLITE).unwrap()).unwrap().1);
    let conn = empty(&schema).await;
    let config = json!({"resources": [{"model": "Item", "list": {"columns": ["swap"], "order": ["id"]}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let m = get(&site, &conn, "/admin/api/resources").await;
    let resource = m["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Item").unwrap();
    assert_eq!(column(resource, "swap")["choice_titles"], json!({"a": "X"}), "the key b is the stored text of a and the name of the unlabelled b: the select option b must not read X");
}
