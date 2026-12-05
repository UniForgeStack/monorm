//! Nested inlines: the page of an inline holds inlines, so a record shows a tree of rows. Build refusals, metadata, detail read and permissions, on SQLite in memory.
mod common;
use std::sync::Arc;

use monorm_admin::{call_body, Site};
use monorm_core::{dsl, migrate, schema::Schema};
use monorm_engine::db::{self, Executor};
use serde_json::{json, Value};

const MODELS: &str = r#"
model Offer {
  id    Int    @id @default(autoincrement())
  name  String
  tiers Tier[]
  notes Note[]
  slots Slot[]
}

model Tier {
  id      Int      @id @default(autoincrement())
  offer_id Int
  name    String
  offer   Offer    @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  rewards Reward[]
  clauses Clause[]
  notes   Note[]
}

model Reward {
  id      Int    @id @default(autoincrement())
  tier_id Int
  label   String
  tier    Tier   @relation(fields: [tier_id], references: [id], onDelete: Cascade)
}

model Clause {
  id         Int         @id @default(autoincrement())
  tier_id    Int
  name       String
  tier       Tier        @relation(fields: [tier_id], references: [id], onDelete: Cascade)
  conditions Condition[]
}

model Condition {
  id        Int      @id @default(autoincrement())
  clause_id Int
  text      String
  clause    Clause   @relation(fields: [clause_id], references: [id], onDelete: Cascade)
  remarks   Remark[]
}

model Remark {
  id           Int       @id @default(autoincrement())
  condition_id Int
  text         String
  condition    Condition @relation(fields: [condition_id], references: [id], onDelete: Cascade)
}

model Note {
  id       Int    @id @default(autoincrement())
  offer_id Int?
  tier_id  Int?
  body     String
  offer    Offer? @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  tier     Tier?  @relation(fields: [tier_id], references: [id], onDelete: Cascade)
}

model Slot {
  id       Int    @id @default(autoincrement())
  offer_id Int
  code     Int    @unique @generated(id * 2)
  offer    Offer  @relation(fields: [offer_id], references: [id], onDelete: Cascade)
  bays     Bay[]
}

model Bay {
  id        Int  @id @default(autoincrement())
  slot_code Int
  slot      Slot @relation(fields: [slot_code], references: [code])
}

model Category {
  id        Int        @id @default(autoincrement())
  parent_id Int?
  name      String
  parent    Category?  @relation("tree", fields: [parent_id], references: [id])
  children  Category[] @relation("tree")
}
"#;

fn schema() -> Arc<Schema> {
    let source = format!("{MODELS}\n{}", common::ADMIN_AUTH);
    Arc::new(dsl::check(common::compile(&source, common::SQLITE).unwrap()).unwrap().1)
}

fn build(config: Value) -> Result<Site, String> {
    Site::build(schema(), &config.to_string()).map_err(|e| e.to_string())
}

fn refused(config: Value, needle: &str) {
    let e = build(config.clone()).err().unwrap_or_else(|| panic!("the build fails: {config}"));
    assert!(e.contains(needle), "{e}");
}

fn inline(model: &str, page: Value) -> Value {
    json!({"model": model, "style": "stacked", "page": page})
}

/// Offer → tiers → (rewards, clauses → conditions).
fn offer_tree() -> Value {
    let clauses = inline("Clause", json!({"inlines": [{"model": "Condition"}]}));
    json!({"resources": [{"model": "Offer", "inlines": [inline("Tier", json!({"inlines": [{"model": "Reward"}, clauses]}))]}]})
}

#[test]
fn a_tree_of_three_levels_builds() {
    assert!(build(offer_tree()).is_ok());
}

#[test]
fn a_tree_deeper_than_three_levels_is_refused() {
    let remarks = json!({"model": "Remark"});
    let condition = inline("Condition", json!({"inlines": [remarks]}));
    let clause = inline("Clause", json!({"inlines": [condition]}));
    let tier = inline("Tier", json!({"inlines": [clause]}));
    refused(json!({"resources": [{"model": "Offer", "inlines": [tier]}]}), "Offer: inline Tier > inline Clause > inline Condition > inline Remark: nests 4 levels; at most 3");
}

#[test]
fn a_model_twice_on_one_path_is_refused() {
    let again = inline("Category", json!({"inlines": [{"model": "Category", "via": "children"}]}));
    refused(json!({"resources": [{"model": "Category", "inlines": [{"model": "Category", "via": "children", "style": "stacked", "page": again["page"]}]}]}), "Category is already on this path");
}

#[test]
fn an_inline_of_the_page_may_be_a_self_relation() {
    // Below the first level a model twice on a path is refused (the test above); an inline of the page that points at the page's own model builds, as before nesting.
    assert!(build(json!({"resources": [{"model": "Category", "inlines": [{"model": "Category", "via": "children"}]}]})).is_ok());
}

#[test]
fn a_nested_inline_whose_writer_has_no_service_is_refused_when_its_page_has_one() {
    let tier = inline("Tier", json!({"inlines": [{"model": "Reward"}]}));
    let reward = json!({"model": "Reward", "service": {"create": {}}});
    refused(json!({"resources": [{"model": "Offer", "inlines": [tier.clone()]}, reward.clone()]}), "Offer: inline Tier > inline Reward: the page of Reward has a service or host behavior");
    let writer = json!({"model": "Offer", "service": {"create": {}, "update": {}}, "inlines": [tier]});
    assert!(build(json!({"resources": [writer, reward]})).is_ok());
}

#[test]
fn the_page_of_a_node_must_show_the_field_that_its_child_inline_needs() {
    // `Slot.code` is a generated column, so the detail of the page has no field for it; `Bay` points at it.
    refused(json!({"resources": [{"model": "Slot", "inlines": [{"model": "Bay"}]}]}), "Slot: inline Bay: the page of Slot shows no field code for inline Bay");
    let slot = inline("Slot", json!({"inlines": [{"model": "Bay"}]}));
    refused(json!({"resources": [{"model": "Offer", "inlines": [slot]}]}), "Offer: inline Slot > inline Bay: the page of Slot shows no field code for inline Bay");
}

#[test]
fn a_row_save_below_the_first_level_is_refused() {
    let tier = inline("Tier", json!({"inlines": [{"model": "Reward", "save": "row"}]}));
    refused(json!({"resources": [{"model": "Offer", "inlines": [tier]}]}), "Offer: inline Tier > inline Reward: save \"row\" is for an inline of the page");
}

#[test]
fn an_inline_with_inlines_is_stacked() {
    let tier = json!({"model": "Tier", "style": "table", "page": {"inlines": [{"model": "Reward"}]}});
    refused(json!({"resources": [{"model": "Offer", "inlines": [tier]}]}), "has nested inlines, so its style is \"stacked\"");
}

#[tokio::test]
async fn an_inline_with_inlines_and_no_style_is_stacked_and_a_leaf_is_a_table() {
    let tier = json!({"model": "Tier", "page": {"inlines": [{"model": "Reward"}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let tier = &w.site.resource("Offer").unwrap().inlines[0];
    assert_eq!((tier.style.as_str(), tier.resource.inlines[0].style.as_str()), ("stacked", "table"));
    let meta = w.resources(json!({"key": 1, "is_superuser": true})).await;
    let offer = meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Offer").unwrap();
    assert_eq!((offer["inlines"][0]["style"].as_str(), offer["inlines"][0]["inlines"][0]["style"].as_str()), (Some("stacked"), Some("table")));
}

#[test]
fn the_rows_of_one_path_stay_in_the_tree_budget() {
    let tier = json!({"model": "Tier", "max": 100, "style": "stacked", "page": {"inlines": [{"model": "Reward", "max": 30}]}});
    refused(json!({"resources": [{"model": "Offer", "inlines": [tier]}]}), "100 \u{d7} 30 = 3000 rows; at most 2000");
    let fits = json!({"model": "Tier", "max": 100, "style": "stacked", "page": {"inlines": [{"model": "Reward", "max": 20}]}});
    assert!(build(json!({"resources": [{"model": "Offer", "inlines": [fits]}]})).is_ok());
}

#[test]
fn the_default_max_is_20_at_the_first_level_and_10_below() {
    let site = build(offer_tree()).unwrap();
    let offer = site.resource("Offer").unwrap();
    let tier = &offer.inlines[0];
    assert_eq!((tier.max, tier.resource.inlines[0].max), (20, 10));
}

#[tokio::test]
async fn the_metadata_carries_the_tree() {
    let w = world(offer_tree()).await;
    let meta = w.resources(json!({"key": 1, "is_superuser": true})).await;
    let offer = meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Offer").unwrap();
    let tier = &offer["inlines"][0];
    assert_eq!((tier["model"].as_str(), tier["depth"].as_u64()), (Some("Tier"), Some(1)));
    let names: Vec<_> = tier["inlines"].as_array().unwrap().iter().map(|i| (i["name"].as_str().unwrap(), i["depth"].as_u64().unwrap())).collect();
    assert_eq!(names, [("rewards", 2), ("clauses", 2)]);
    let condition = &tier["inlines"][1]["inlines"][0];
    assert_eq!((condition["name"].as_str(), condition["depth"].as_u64(), condition["inlines"].as_array().map(Vec::len)), (Some("conditions"), Some(3), Some(0)));
}

async fn database(schema: &Schema) -> Arc<dyn Executor> {
    let conn = db::connect("sqlite://:memory:", 1).await.unwrap();
    for step in migrate::plan(schema, &Default::default()).unwrap().up {
        conn.batch(step.sql).await.unwrap();
    }
    let seed = "INSERT INTO \"Offer\" (id, name) VALUES (1, 'Spring'), (2, 'Other');
        INSERT INTO \"Tier\" (id, offer_id, name) VALUES (1, 1, 'Bronze'), (2, 1, 'Silver'), (3, 2, 'Gold');
        INSERT INTO \"Reward\" (id, tier_id, label) VALUES (1, 1, 'r1'), (2, 1, 'r2'), (3, 1, 'r3'), (4, 2, 'r4'), (5, 3, 'r5');
        INSERT INTO \"Clause\" (id, tier_id, name) VALUES (1, 1, 'c1'), (2, 2, 'c2');
        INSERT INTO \"Condition\" (id, clause_id, text) VALUES (1, 1, 'x1'), (2, 1, 'x2'), (3, 2, 'x3');
        INSERT INTO \"Note\" (id, offer_id, tier_id, body) VALUES (1, 1, NULL, 'on-offer'), (2, NULL, 1, 't1a'), (3, NULL, 1, 't1b'), (4, NULL, 2, 't2a');
        INSERT INTO \"auth_user\" (id, username) VALUES (1, 'ann'), (2, 'bob');
        INSERT INTO \"auth_permission\" (id, label, codename, name) VALUES (1, 'admin', 'access', 'a'), (2, 'admin', 'read_offer', 'b'), (3, 'admin', 'view_offer', 'c'), (4, 'admin', 'view_tier', 'd'), (5, 'admin', 'view_reward', 'e');
        INSERT INTO \"auth_userpermission\" (user_id, permission_id) VALUES (1, 1), (1, 2), (2, 1), (2, 3), (2, 4);";
    conn.batch(seed.into()).await.unwrap();
    conn
}

struct World {
    site: Arc<Site>,
    conn: Arc<dyn Executor>,
}

async fn world(config: Value) -> World {
    let schema = schema();
    let conn = database(&schema).await;
    let site = Arc::new(Site::build(schema, &config.to_string()).unwrap());
    World { site, conn }
}

impl World {
    async fn resources(&self, user: Value) -> Value {
        let (_, body) = call_body(self.site.clone(), self.conn.clone(), "GET", "/admin/api/resources", Some(user), None, None).await;
        serde_json::from_str(&body).unwrap()
    }

    async fn detail(&self, user: Value) -> (u16, Value) {
        let (status, body) = call_body(self.site.clone(), self.conn.clone(), "GET", "/admin/api/resources/Offer/1", Some(user), None, None).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }
}

fn keys(node: &Value) -> Vec<&str> {
    node["rows"].as_array().unwrap().iter().map(|r| r["key"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn the_detail_carries_the_rows_of_each_node_under_their_parent_row() {
    let w = world(offer_tree()).await;
    let (status, body) = w.detail(json!({"key": 1, "is_superuser": true})).await;
    assert_eq!(status, 200, "{body}");
    let tiers = &body["inlines"]["tiers"];
    assert_eq!(keys(tiers), ["1", "2"]);
    let (bronze, silver) = (&tiers["rows"][0]["inlines"], &tiers["rows"][1]["inlines"]);
    assert_eq!((keys(&bronze["rewards"]), keys(&silver["rewards"])), (vec!["1", "2", "3"], vec!["4"]));
    assert_eq!(keys(&bronze["clauses"]), ["1"]);
    assert_eq!(keys(&bronze["clauses"]["rows"][0]["inlines"]["conditions"]), ["1", "2"]);
    assert_eq!(keys(&silver["clauses"]["rows"][0]["inlines"]["conditions"]), ["3"]);
    assert_eq!(bronze["rewards"]["rows"][0]["values"][2], "r1");
}

#[tokio::test]
async fn a_nested_node_truncates_at_its_own_max() {
    let tier = json!({"model": "Tier", "style": "stacked", "page": {"inlines": [{"model": "Reward", "max": 2}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let (_, body) = w.detail(json!({"key": 1, "is_superuser": true})).await;
    let rows = &body["inlines"]["tiers"];
    assert_eq!(rows["truncated"], false);
    let rewards = &rows["rows"][0]["inlines"]["rewards"];
    assert_eq!((keys(rewards), rewards["truncated"].clone()), (vec!["1", "2"], json!(true)));
    assert_eq!(rows["rows"][1]["inlines"]["rewards"]["truncated"], false);
}

#[tokio::test]
async fn a_node_the_user_cannot_read_leaves_the_body_and_the_metadata() {
    // The model strategy: each node asks for the view names of its own model. `bob` may view offers and tiers, not rewards or clauses.
    let mut config = offer_tree();
    config["permissions"] = json!("model");
    let w = world(config).await;
    let (status, body) = w.detail(json!({"key": 2})).await;
    assert_eq!(status, 200, "{body}");
    let tiers = &body["inlines"]["tiers"];
    assert_eq!(keys(tiers), ["1", "2"]);
    assert_eq!(tiers["rows"][0]["inlines"], json!({}));
    let list = w.resources(json!({"key": 2})).await;
    let offer = list["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Offer").unwrap();
    assert_eq!(offer["inlines"][0]["inlines"], json!([]));
}

#[tokio::test]
async fn the_page_strategy_shows_every_node_to_a_reader_of_the_page() {
    let mut config = offer_tree();
    config["permissions"] = json!("page");
    let w = world(config).await;
    let (status, body) = w.detail(json!({"key": 1})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(keys(&body["inlines"]["tiers"]["rows"][0]["inlines"]["rewards"]), ["1", "2", "3"]);
}

#[tokio::test]
async fn the_page_strategy_hides_a_node_whose_page_does_not_allow_read() {
    // Under the page strategy a node follows the page for the read permission, so only `allow` of the node page can hide it.
    let reward = json!({"model": "Reward", "page": {"allow": ["create"]}});
    let tier = json!({"model": "Tier", "style": "stacked", "page": {"inlines": [reward, {"model": "Clause"}]}});
    let w = world(json!({"permissions": "page", "resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let (status, body) = w.detail(json!({"key": 1})).await;
    assert_eq!(status, 200, "{body}");
    let below = &body["inlines"]["tiers"]["rows"][0]["inlines"];
    assert_eq!((below.get("rewards"), below["clauses"]["rows"].as_array().map(Vec::len)), (None, Some(1)));
    let list = w.resources(json!({"key": 1})).await;
    let offer = list["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Offer").unwrap();
    let names: Vec<_> = offer["inlines"][0]["inlines"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["clauses"]);
}

#[tokio::test]
async fn a_model_is_an_inline_of_two_parents_in_one_tree() {
    let tier = inline("Tier", json!({"inlines": [{"model": "Note"}]}));
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [{"model": "Note"}, tier]}]})).await;
    let (status, body) = w.detail(json!({"key": 1, "is_superuser": true})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(keys(&body["inlines"]["notes"]), ["1"]);
    let (bronze, silver) = (&body["inlines"]["tiers"]["rows"][0]["inlines"]["notes"], &body["inlines"]["tiers"]["rows"][1]["inlines"]["notes"]);
    assert_eq!((keys(bronze), keys(silver)), (vec!["2", "3"], vec!["4"]));
}

#[tokio::test]
async fn a_nested_change_set_is_refused_until_it_saves() {
    let w = world(offer_tree()).await;
    let patch = json!({"set": {"name": "x"}, "loaded": {"name": "Spring"}, "inlines": {"tiers": {"update": [{"key": "1", "set": {"name": "B"}, "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}}});
    let (status, _) = call_body(w.site.clone(), w.conn.clone(), "PATCH", "/admin/api/resources/Offer/1", Some(json!({"key": 1, "is_superuser": true})), None, Some(&patch.to_string())).await;
    assert_eq!(status, 400);
}
