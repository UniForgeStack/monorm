//! `@label` and `@comment`: the title, the help text and the model description reach the metadata, the export header
//! and the filter bar; the `labels` of the list config still win.
mod common;
use std::sync::Arc;

use monorm_admin::{call, call_full, Site};
use monorm_core::{dsl, schema::Schema};
use monorm_engine::db::{self, Executor};
use serde_json::{json, Value};

const SOURCE: &str = r#"
model Author {
  id       Int       @id
  name     String    @label("Full name") @comment("As printed on the cover")
  pen      String?   @comment("Needs no label")
  comments Comment[]
  @@label("Writer")
  @@comment("A person who writes comments")
}

model Comment {
  id        Int     @id
  body      String  @label("Text")
  rank      Int     @label("Position")
  author_id Int?    @label("Written by")
  author    Author? @relation(fields: [author_id], references: [id])
}
"#;

/// PostgreSQL: SQLite refuses `@comment`. The metadata tests never open a connection to it.
fn schema() -> Arc<Schema> {
    Arc::new(dsl::check(common::compile(SOURCE, common::PG).unwrap()).unwrap().1)
}

fn site(comment_list: Value) -> Arc<Site> {
    let config = json!({"resources": [
        {"model": "Author", "list": {"columns": ["name", "pen"], "order": ["id"]}},
        {"model": "Comment", "list": comment_list},
    ]});
    Arc::new(Site::build(schema(), &config.to_string()).unwrap())
}

async fn meta(site: &Arc<Site>, conn: &Arc<dyn Executor>) -> Value {
    let (_, body) = call(site.clone(), conn.clone(), "GET", "/admin/api/resources", Some(json!({"is_superuser": true}))).await;
    serde_json::from_str(&body).unwrap()
}

fn resource<'a>(meta: &'a Value, name: &str) -> &'a Value {
    meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == name).unwrap()
}

async fn database() -> Arc<dyn Executor> {
    db::connect("sqlite://:memory:", 1).await.unwrap()
}

#[tokio::test]
async fn a_label_and_a_comment_reach_the_titles_the_help_texts_and_the_description() {
    let conn = database().await;
    let m = meta(&site(json!({"columns": ["body", "rank", "author_id"], "order": ["id"], "filters": ["rank"]})), &conn).await;
    let author = resource(&m, "Author");
    assert_eq!((author["title"].as_str(), author["description"].as_str()), (Some("Writer"), Some("A person who writes comments")));
    assert_eq!(author["columns"][0]["title"], "Full name");
    assert_eq!(author["columns"][0]["help"], "As printed on the cover");
    assert_eq!(author["columns"][1]["title"], "Pen", "no label: the humanized name");
    assert_eq!(author["columns"][1]["help"], "Needs no label");
    let comment = resource(&m, "Comment");
    assert_eq!(comment["title"], "Comment");
    assert!(comment.get("description").is_none(), "no comment, no description");
    let titles: Vec<&Value> = comment["columns"].as_array().unwrap().iter().map(|c| &c["title"]).take(3).collect();
    assert_eq!(titles, ["Text", "Position", "Written by"]);
    assert!(comment["columns"][0].get("help").is_none());
    assert_eq!(comment["filters"][0]["title"], "Position", "the filter bar uses the label");
}

#[tokio::test]
async fn the_labels_of_the_list_config_beat_the_label_of_the_schema() {
    let conn = database().await;
    let m = meta(&site(json!({"columns": ["body", "rank"], "order": ["id"], "filters": ["rank"], "labels": {"body": "Message", "rank": "Order"}})), &conn).await;
    let comment = resource(&m, "Comment");
    assert_eq!(comment["columns"][0]["title"], "Message");
    assert_eq!(comment["columns"][1]["title"], "Order");
    assert_eq!(comment["filters"][0]["title"], "Order");
}

#[tokio::test]
async fn a_label_on_a_foreign_key_beats_the_name_of_the_relation_in_the_list_header() {
    let conn = database().await;
    let with = meta(&site(json!({"columns": ["body", "author_id"], "order": ["id"]})), &conn).await;
    assert_eq!(resource(&with, "Comment")["columns"][1]["title"], "Written by");
}

#[tokio::test]
async fn a_relation_filter_takes_the_label_of_its_foreign_key() {
    let conn = database().await;
    let m = meta(&site(json!({"columns": ["body"], "order": ["id"], "filters": ["author"]})), &conn).await;
    assert_eq!(resource(&m, "Comment")["filters"][0]["title"], "Written by");
}

#[tokio::test]
async fn two_models_with_one_model_label_get_no_shared_title() {
    let source = "model Cat {\n  id Int @id\n  @@label(\"Pet\")\n}\nmodel Dog {\n  id Int @id\n  @@label(\"Pet\")\n}\nmodel Fish {\n  id Int @id\n  @@label(\"Water pet\")\n}\n";
    let schema = Arc::new(dsl::check(common::compile(&format!("{source}\n{}", common::ADMIN), common::SQLITE).unwrap()).unwrap().1);
    let config = json!({"resources": [{"model": "Cat"}, {"model": "Dog"}, {"model": "Fish"}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let m = meta(&site, &database().await).await;
    let titles: Vec<&str> = ["Cat", "Dog", "Fish"].iter().map(|n| resource(&m, n)["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Cat", "Dog", "Water pet"], "a label that two models share names neither");
}

#[tokio::test]
async fn the_export_header_uses_the_label_and_the_config_labels() {
    let source = "model Comment {\n  id Int @id\n  body String @label(\"Text\")\n  rank Int @label(\"Position\")\n}";
    let source = format!("{source}\n{}", common::ADMIN);
    let schema = Arc::new(dsl::check(common::compile(&source, common::SQLITE).unwrap()).unwrap().1);
    let conn = database().await;
    for step in monorm_core::migrate::plan(&schema, &Default::default()).unwrap().up {
        conn.batch(step.sql).await.unwrap();
    }
    let config = json!({"resources": [{"model": "Comment", "list": {"columns": ["body", "rank"], "order": ["id"], "labels": {"rank": "Order"}}}]});
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    let (status, _, body) = call_full(site, conn, "GET", "/admin/api/export/Comment", Some(json!({"key": 1, "is_superuser": true})), None, None).await;
    assert_eq!(status, 200);
    assert_eq!(String::from_utf8(body).unwrap().lines().next(), Some("Text,Order,Id"));
}

#[tokio::test]
async fn nested_relation_and_app_labels_reach_the_admin() {
    let source = r#"
app settings {
  title = "Publishing"
}
type Address {
  city String @label("City")
  zip String
  @@label("Address")
}
model Author {
  id Int @id
  home Address @label("Home")
  work Address
  books Book[] @label("Published books")
}
model Book {
  id Int @id
  author_id Int
  author Author @relation(fields: [author_id], references: [id]) @label("Written by")
}
"#;
    let schema = Arc::new(dsl::check(common::compile(source, common::PG).unwrap()).unwrap().1);
    let conn = database().await;
    for use_overrides in [false, true] {
        let mut config = json!({"resources": [
            {"model": "Author", "inlines": [{"model": "Book"}]},
            {"model": "Book"},
        ]});
        if use_overrides {
            config["resources"][0]["list"] = json!({"labels": {"books": "Works", "home_city": "Hometown"}});
            config["resources"][1]["list"] = json!({"labels": {"author_id": "Writer"}});
        }
        let site = Arc::new(Site::build(schema.clone(), &config.to_string()).unwrap());
        let m = meta(&site, &conn).await;
        let titles = |r: &Value, key: &str, field: &str| {
            r[key].as_array().unwrap().iter().find(|c| c["label"] == field).unwrap()["title"].clone()
        };
        let author = resource(&m, "Author");
        let book = resource(&m, "Book");
        assert_eq!(m["nav"][0]["title"], "Publishing");
        let expected = if use_overrides { "Hometown" } else { "Home › City" };
        assert_eq!(titles(author, "columns", "home_city"), expected);
        assert_eq!(titles(author, "fields", "home_city"), expected);
        assert_eq!(titles(author, "fields", "work_city"), "Address › City");
        assert_eq!(titles(author, "fields", "home_zip"), "Home zip");
        assert_eq!(titles(book, "columns", "author_id"), if use_overrides { "Writer" } else { "Written by" });
        assert_eq!(author["inlines"][0]["label"], if use_overrides { "Works" } else { "Published books" });
    }
}
