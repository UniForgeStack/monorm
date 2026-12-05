//! Nested inlines: the page of an inline holds inlines, so a record shows a tree of rows. Build refusals, metadata, detail read and permissions, on SQLite in memory.
mod common;
use std::sync::{Arc, Mutex};

use monorm_admin::{call_body, call_full, AuthConfig, BoxFuture, BridgeError, CallContext, HostBridge, Security, SecurityOptions, Site};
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
  tier    Tier   @relation(fields: [tier_id], references: [id], onDelete: Restrict)
}

model Clause {
  id         Int         @id @default(autoincrement())
  tier_id    Int
  name       String
  tier       Tier        @relation(fields: [tier_id], references: [id], onDelete: Restrict)
  conditions Condition[]
}

model Condition {
  id        Int      @id @default(autoincrement())
  clause_id Int
  text      String
  clause    Clause   @relation(fields: [clause_id], references: [id], onDelete: Restrict)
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
    async fn send(&self, method: &str, uri: &str, body: Value) -> (u16, Value) {
        let (status, out) = call_body(self.site.clone(), self.conn.clone(), method, &format!("/admin/api{uri}"), Some(json!({"key": 1, "is_superuser": true})), None, Some(&body.to_string())).await;
        (status, serde_json::from_str(&out).unwrap_or(Value::Null))
    }

    async fn rows(&self, sql: &str) -> Vec<String> {
        self.conn.query_text(sql.to_string()).await.unwrap().into_iter().map(|r| r.into_iter().map(|c| c.unwrap_or_default()).collect::<Vec<_>>().join(":")).collect()
    }

    /// The audit rows in order: `action resource inline-path`.
    async fn audit(&self) -> Vec<String> {
        let rows = self.conn.query_text("SELECT action, resource, record_key, changes FROM admin_adminlogentry ORDER BY id".into()).await.unwrap();
        rows.into_iter().map(|r| {
            let extra: Value = serde_json::from_str(r[3].as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
            format!("{} {} {}", r[0].as_deref().unwrap_or_default(), r[2].as_deref().unwrap_or_default(), extra["inline"].as_str().unwrap_or("-"))
        }).collect()
    }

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

/// An unchanged page row: the save only carries the inlines.
fn offer(inlines: Value) -> Value {
    json!({"set": {"name": "Spring"}, "loaded": {"name": "Spring"}, "inlines": inlines})
}

const REWARDS: &str = "SELECT id, tier_id, label FROM \"Reward\" ORDER BY id";
const SEED_REWARDS: [&str; 5] = ["1:1:r1", "2:1:r2", "3:1:r3", "4:2:r4", "5:3:r5"];

#[tokio::test]
async fn a_new_tier_with_rewards_and_a_clause_saves_in_one_request_with_one_audit_row_each() {
    let w = world(offer_tree()).await;
    let body = offer(json!({"tiers": {"create": [{"set": {"name": "Gold"}, "inlines": {
        "rewards": {"create": [{"set": {"label": "a"}}, {"set": {"label": "b"}}]},
        "clauses": {"create": [{"set": {"name": "k"}, "inlines": {"conditions": {"create": [{"set": {"text": "t"}}]}}}]}
    }}]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", body).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(w.rows("SELECT id, offer_id, name FROM \"Tier\" WHERE id > 3").await, ["4:1:Gold"]);
    assert_eq!(w.rows("SELECT id, tier_id, label FROM \"Reward\" WHERE id > 5").await, ["6:4:a", "7:4:b"]);
    assert_eq!(w.rows("SELECT id, tier_id, name FROM \"Clause\" WHERE id > 2").await, ["3:4:k"]);
    assert_eq!(w.rows("SELECT id, clause_id, text FROM \"Condition\" WHERE id > 3").await, ["4:3:t"]);
    let audit = w.audit().await;
    for want in ["create 4 Offer.tiers", "create 6 Offer.tiers.rewards", "create 3 Offer.tiers.clauses", "create 4 Offer.tiers.clauses.conditions"] {
        assert!(audit.contains(&want.to_owned()), "{want} in {audit:?}");
    }
    assert_eq!(audit.len(), 5, "one row per new row, none for the unchanged offer: {audit:?}");
}

#[tokio::test]
async fn a_new_tier_works_on_a_new_offer_too() {
    let w = world(offer_tree()).await;
    let body = json!({"set": {"name": "Fresh"}, "inlines": {"tiers": {"create": [{"set": {"name": "T"}, "inlines": {"rewards": {"create": [{"set": {"label": "x"}}]}}}]}}});
    let (status, out) = w.send("POST", "/resources/Offer", body).await;
    assert_eq!(status, 201, "{out}");
    assert_eq!(w.rows("SELECT t.offer_id, r.tier_id, r.label FROM \"Reward\" r JOIN \"Tier\" t ON t.id = r.tier_id WHERE r.id > 5").await, ["3:4:x"]);
}

#[tokio::test]
async fn a_children_only_entry_writes_no_row_and_no_audit_row_for_the_tier() {
    let w = world(offer_tree()).await;
    let body = offer(json!({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}], "update": [{"key": "2", "set": {"label": "R2"}, "loaded": {"label": "r2"}}]}}}]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", body).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(w.rows(REWARDS).await, ["1:1:r1", "2:1:R2", "3:1:r3", "4:2:r4", "5:3:r5", "6:1:n"]);
    assert_eq!(w.audit().await, ["update 2 Offer.tiers.rewards", "create 6 Offer.tiers.rewards"]);
}

#[tokio::test]
async fn a_reward_key_under_another_tier_is_a_404_and_writes_nothing() {
    let w = world(offer_tree()).await;
    // Reward 5 belongs to tier 3 of the other offer; reward 4 to tier 2 of this offer.
    for key in ["5", "4"] {
        let body = offer(json!({"tiers": {"update": [{"key": "1", "set": {"name": "B2"}, "loaded": {"name": "Bronze"}, "inlines": {"rewards": {"update": [{"key": key, "set": {"label": "forged"}, "loaded": {"label": "x"}}]}}}]}}));
        let (status, out) = w.send("PATCH", "/resources/Offer/1", body).await;
        assert_eq!(status, 404, "{out}");
    }
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    assert_eq!(w.rows("SELECT name FROM \"Tier\" WHERE id = 1").await, ["Bronze"]);
    assert!(w.audit().await.is_empty());
}

#[tokio::test]
async fn a_tier_of_another_offer_is_a_404_for_the_page_level_too() {
    let w = world(offer_tree()).await;
    let body = offer(json!({"tiers": {"update": [{"key": "3", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}}));
    assert_eq!(w.send("PATCH", "/resources/Offer/1", body).await.0, 404);
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
}

#[tokio::test]
async fn a_stale_value_at_level_three_is_a_409_that_names_the_path() {
    let w = world(offer_tree()).await;
    let body = offer(json!({"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "inlines": {"conditions": {"update": [{"key": "2", "set": {"text": "new"}, "loaded": {"text": "old"}}]}}}]}}}]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", body).await;
    assert_eq!(status, 409, "{out}");
    assert_eq!(out["conflicts"]["tiers[1].clauses[1].conditions[2].text"], json!({"loaded": "old", "current": "x2"}));
    assert_eq!(w.rows("SELECT text FROM \"Condition\" WHERE id = 2").await, ["x2"]);
    assert!(w.audit().await.is_empty());
}

#[tokio::test]
async fn a_problem_at_level_two_is_a_422_with_the_path_and_writes_nothing() {
    let w = world(offer_tree()).await;
    let body = offer(json!({"tiers": {"create": [{"set": {"name": "ok"}, "inlines": {"rewards": {"create": [{"set": {"label": "fine"}}, {"set": {}}]}}}, {"set": {}}]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", body).await;
    assert_eq!(status, 422, "{out}");
    assert_eq!(out["fields"]["tiers[+0].rewards[+1].label"], json!(["This field is required."]));
    assert_eq!(out["fields"]["tiers[+1].name"], json!(["This field is required."]));
    assert!(out.get("rows").is_none(), "no row-level message: {out}");
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    assert!(w.audit().await.is_empty());
}

fn capped(max: u64) -> Value {
    let tier = json!({"model": "Tier", "max": 10, "style": "stacked", "page": {"inlines": [{"model": "Reward", "max": max}]}});
    json!({"resources": [{"model": "Offer", "inlines": [tier]}]})
}

#[tokio::test]
async fn the_row_cap_counts_the_rows_under_each_parent_row_and_nets_out_deletes() {
    let w = world(capped(3)).await;
    // Tier 1 holds three rewards already: one more is over, one more with one delete is not. Tier 2 holds one.
    let over = offer(json!({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", over).await;
    assert_eq!(status, 422, "{out}");
    assert_eq!(out["form"], json!(["Rewards holds at most 3 rows."]));
    assert_eq!(out["rows"]["tiers[1]"], json!(["Rewards holds at most 3 rows."]), "the full parent row is named");
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    let net = offer(json!({"tiers": {"update": [
        {"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}], "delete": ["3"]}}},
        {"key": "2", "inlines": {"rewards": {"create": [{"set": {"label": "m"}}, {"set": {"label": "o"}}]}}}
    ]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", net).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(w.rows(REWARDS).await, ["1:1:r1", "2:1:r2", "4:2:r4", "5:3:r5", "6:1:n", "7:2:m", "8:2:o"]);
}

#[tokio::test]
async fn a_change_set_over_the_request_cap_is_a_400() {
    let w = world(capped(200)).await;
    let rewards: Vec<Value> = (0..200).map(|i| json!({"set": {"label": format!("r{i}")}})).collect();
    let tiers: Vec<Value> = (0..10).map(|i| json!({"set": {"name": format!("t{i}")}, "inlines": {"rewards": {"create": rewards}}})).collect();
    let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(json!({"tiers": {"create": tiers}}))).await;
    assert_eq!(status, 400, "{out}");
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
}

#[tokio::test]
async fn a_key_in_another_spelling_is_the_same_row_and_the_path_has_the_encoded_key() {
    let w = world(offer_tree()).await;
    // "01" and "1" are the key 1: an update and a delete of it in one change set is a row twice.
    let twice = offer(json!({"tiers": {"update": [{"key": "01", "inlines": {}}], "delete": ["1"]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", twice).await;
    assert_eq!(status, 400, "{out}");
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
    // A conflict names the row by its encoded key, not by the text that the client sent.
    let stale = offer(json!({"tiers": {"update": [{"key": "01", "set": {"name": "New"}, "loaded": {"name": "Old"}}]}}));
    let (status, out) = w.send("PATCH", "/resources/Offer/1", stale).await;
    assert_eq!(status, 409, "{out}");
    assert_eq!(out["conflicts"]["tiers[1].name"], json!({"loaded": "Old", "current": "Bronze"}));
    assert!(w.audit().await.is_empty());
}

#[tokio::test]
async fn the_structural_refusals_are_400() {
    let w = world(offer_tree()).await;
    let cases = [
        ("inlines under a delete entry", json!({"tiers": {"delete": [{"key": "2", "inlines": {"rewards": {}}}]}})),
        ("a name that is not a child", json!({"tiers": {"update": [{"key": "1", "inlines": {"nope": {}}}]}})),
        ("an update under a new row", json!({"tiers": {"create": [{"set": {"name": "n"}, "inlines": {"rewards": {"update": [{"key": "1", "set": {"label": "x"}, "loaded": {"label": "r1"}}]}}}]}})),
        ("a delete under a new row", json!({"tiers": {"create": [{"set": {"name": "n"}, "inlines": {"rewards": {"delete": ["1"]}}}]}})),
        ("a list over 200", json!({"tiers": {"create": (0..201).map(|_| json!({"set": {"name": "n"}})).collect::<Vec<_>>()}})),
        ("a key twice", json!({"tiers": {"update": [{"key": "1", "inlines": {}}, {"key": "1", "inlines": {}}]}})),
        ("an update with no set and no inlines", json!({"tiers": {"update": [{"key": "1"}]}})),
    ];
    for (what, inlines) in cases {
        let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(inlines)).await;
        assert_eq!(status, 400, "{what}: {out}");
    }
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
    assert!(w.audit().await.is_empty());
}

#[tokio::test]
async fn new_rewards_under_a_tier_that_the_same_save_deletes_are_a_400_and_write_nothing() {
    let w = world(offer_tree()).await;
    let create = json!({"rewards": {"create": [{"set": {"label": "n"}}]}});
    let cases = [
        ("a delete entry that carries new rewards", json!({"tiers": {"delete": [{"key": "2", "inlines": create}]}})),
        ("the same tier updated with new rewards and deleted", json!({"tiers": {"update": [{"key": "2", "inlines": create}], "delete": ["2"]}})),
    ];
    for (what, inlines) in cases {
        let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(inlines)).await;
        assert_eq!(status, 400, "{what}: {out}");
    }
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    assert!(w.audit().await.is_empty());
}

fn locked_tiers() -> Value {
    let rule = json!({"change": {"t": "cmp", "op": "ne", "l": {"t": "col", "path": [], "name": "name"}, "r": {"t": "text", "value": "Bronze"}}});
    let clauses = inline("Clause", json!({"inlines": [{"model": "Condition"}]}));
    let tier = json!({"model": "Tier", "style": "stacked", "page": {"can": rule, "inlines": [{"model": "Reward"}, clauses]}});
    json!({"resources": [{"model": "Offer", "inlines": [tier]}]})
}

#[tokio::test]
async fn a_row_that_cannot_change_closes_its_whole_subtree_even_for_a_children_only_entry() {
    let w = world(locked_tiers()).await;
    // Tier 1 (Bronze) is locked. Its rewards and clauses cannot change; the server refuses the entry with a 403.
    for inlines in [
        json!({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}}),
        json!({"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "inlines": {"conditions": {"create": [{"set": {"text": "n"}}]}}}]}}}]}}),
    ] {
        let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(inlines)).await;
        assert_eq!(status, 403, "{out}");
    }
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    assert_eq!(w.rows("SELECT id, text FROM \"Condition\" ORDER BY id").await, ["1:x1", "2:x2", "3:x3"]);
    // A refusal leaves one denial row for each request and no write row.
    assert_eq!(w.audit().await, ["permission_denied  -", "permission_denied  -"]);
    // Tier 2 (Silver) is open.
    let open = offer(json!({"tiers": {"update": [{"key": "2", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}}));
    assert_eq!(w.send("PATCH", "/resources/Offer/1", open).await.0, 200);
}

#[tokio::test]
async fn deleting_a_tier_deletes_its_rows_bottom_up_with_one_audit_row_each() {
    // The foreign keys restrict: the tier goes only after its rewards, clauses and conditions.
    let w = world(offer_tree()).await;
    let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(json!({"tiers": {"delete": ["1"]}}))).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(w.rows("SELECT id FROM \"Tier\" ORDER BY id").await, ["2", "3"]);
    assert_eq!(w.rows(REWARDS).await, ["4:2:r4", "5:3:r5"]);
    assert_eq!(w.rows("SELECT id FROM \"Clause\"").await, ["2"]);
    assert_eq!(w.rows("SELECT id FROM \"Condition\"").await, ["3"]);
    assert_eq!(w.audit().await, [
        "delete 1 Offer.tiers.rewards", "delete 2 Offer.tiers.rewards", "delete 3 Offer.tiers.rewards",
        "delete 1 Offer.tiers.clauses.conditions", "delete 2 Offer.tiers.clauses.conditions", "delete 1 Offer.tiers.clauses", "delete 1 Offer.tiers",
    ]);
}

#[tokio::test]
async fn a_subtree_delete_is_refused_when_a_node_below_does_not_allow_delete() {
    let tier = json!({"model": "Tier", "style": "stacked", "page": {"inlines": [{"model": "Reward", "delete": false}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(json!({"tiers": {"delete": ["1"]}}))).await;
    assert_eq!(status, 403, "{out}");
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    assert!(w.audit().await.is_empty());
}

#[tokio::test]
async fn a_subtree_over_the_node_max_is_a_422_at_the_row() {
    let tier = json!({"model": "Tier", "style": "stacked", "page": {"inlines": [{"model": "Reward", "max": 2}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let (status, out) = w.send("PATCH", "/resources/Offer/1", offer(json!({"tiers": {"delete": ["1"]}}))).await;
    assert_eq!(status, 422, "{out}");
    assert_eq!(out["rows"]["tiers[1]"], json!(["holds more than 2 Rewards: delete them on their page first"]));
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
}

#[tokio::test]
async fn a_row_inline_takes_with_parent_children_in_its_own_save() {
    let tier = json!({"model": "Tier", "save": "row", "style": "stacked", "page": {"inlines": [{"model": "Reward"}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let create = json!({"set": {"name": "Row"}, "inlines": {"rewards": {"create": [{"set": {"label": "a"}}, {"set": {"label": "b"}}]}}});
    let (status, out) = w.send("POST", "/resources/Offer/1/inlines/tiers", create).await;
    assert_eq!(status, 201, "{out}");
    assert_eq!(w.rows("SELECT tier_id, label FROM \"Reward\" WHERE id > 5").await, ["4:a", "4:b"]);
    let update = json!({"set": {"name": "Row2"}, "loaded": {"name": "Row"}, "inlines": {"rewards": {"update": [{"key": "6", "set": {"label": "A"}, "loaded": {"label": "a"}}], "delete": ["7"]}}});
    let (status, out) = w.send("PATCH", "/resources/Offer/1/inlines/tiers/4", update).await;
    assert_eq!(status, 200, "{out}");
    assert_eq!(w.rows("SELECT tier_id, label FROM \"Reward\" WHERE id > 5").await, ["4:A"]);
    let audit = w.audit().await;
    assert!(audit.contains(&"update 6 Offer.tiers.rewards".to_owned()) && audit.contains(&"delete 7 Offer.tiers.rewards".to_owned()), "{audit:?}");
    // A reward of another tier is not reachable through this one.
    let forged = json!({"set": {"name": "Row3"}, "loaded": {"name": "Row2"}, "inlines": {"rewards": {"update": [{"key": "5", "set": {"label": "x"}, "loaded": {"label": "r5"}}]}}});
    assert_eq!(w.send("PATCH", "/resources/Offer/1/inlines/tiers/4", forged).await.0, 404);
}

#[tokio::test]
async fn a_node_that_cannot_update_or_create_closes_the_ops_of_its_subtree_and_the_server_agrees() {
    let tier = json!({"model": "Tier", "style": "stacked", "page": {"allow": ["read", "delete"], "inlines": [{"model": "Reward"}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let meta = w.resources(json!({"key": 1, "is_superuser": true})).await;
    let page = meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Offer").unwrap();
    let ops = |node: &Value| node["ops"].clone();
    let node = &page["inlines"][0];
    assert_eq!((ops(node), ops(&node["inlines"][0])), (json!(["delete"]), json!([])));
    let body = offer(json!({"tiers": {"update": [{"key": "1", "inlines": {"rewards": {"create": [{"set": {"label": "n"}}]}}}]}}));
    assert_eq!(w.send("PATCH", "/resources/Offer/1", body).await.0, 403);
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
}

#[tokio::test]
async fn the_children_of_a_row_node_need_the_page_of_that_node_to_take_an_update() {
    let tier = json!({"model": "Tier", "save": "row", "style": "stacked", "page": {"allow": ["read", "create"], "inlines": [{"model": "Reward"}]}});
    let w = world(json!({"resources": [{"model": "Offer", "inlines": [tier]}]})).await;
    let create = json!({"set": {"name": "Row"}, "inlines": {"rewards": {"create": [{"set": {"label": "a"}}]}}});
    let (status, out) = w.send("POST", "/resources/Offer/1/inlines/tiers", create).await;
    assert_eq!(status, 403, "{out}");
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"]);
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
    let meta = w.resources(json!({"key": 1, "is_superuser": true})).await;
    let page = meta["resources"].as_array().unwrap().iter().find(|r| r["name"] == "Offer").unwrap();
    assert_eq!(page["inlines"][0]["inlines"][0]["ops"], json!([]));
}

// -- the bridge: a page with a service gets the nested change set ---------------------------------------------------------

/// The host records each call and answers a canned envelope.
struct Host {
    seen: Mutex<Vec<(String, Value)>>,
    answer: Mutex<Value>,
}

impl HostBridge for Host {
    fn call(&self, name: &str, payload: Value, _ctx: CallContext) -> BoxFuture<Result<Value, BridgeError>> {
        self.seen.lock().unwrap().push((name.to_owned(), payload));
        let answer = self.answer.lock().unwrap().clone();
        Box::pin(async move { Ok(answer) })
    }
}

fn service_offer() -> Value {
    let clauses = inline("Clause", json!({"inlines": [{"model": "Condition"}]}));
    let tier = inline("Tier", json!({"inlines": [{"model": "Reward"}, clauses]}));
    json!({"resources": [{"model": "Offer", "service": {"create": {}, "update": {}}, "inlines": [tier]}]})
}

impl World {
    /// A write through the host bridge: the answer of the host, then the status and body of the admin.
    async fn serve(&self, host: &Arc<Host>, method: &str, uri: &str, body: Value) -> (u16, Value) {
        let auth = AuthConfig { security: Security::new(&[7u8; 32], SecurityOptions::default()).unwrap(), bridge: host.clone() };
        let (status, _, out) = call_full(self.site.clone(), self.conn.clone(), method, &format!("/admin/api{uri}"), Some(json!({"key": 1, "is_superuser": true})), Some(auth), Some(("application/json", body.to_string().into_bytes()))).await;
        (status, serde_json::from_slice(&out).unwrap_or(Value::Null))
    }
}

fn host(answer: Value) -> Arc<Host> {
    Arc::new(Host { seen: Mutex::new(Vec::new()), answer: Mutex::new(answer) })
}

fn tree_body() -> Value {
    offer(json!({"tiers": {
        "create": [{"set": {"name": "Gold"}, "inlines": {"rewards": {"create": [{"set": {"label": "a"}}]}, "clauses": {"create": [{"set": {"name": "k"}, "inlines": {"conditions": {"create": [{"set": {"text": "t"}}]}}}]}}}],
        "update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "inlines": {"conditions": {"update": [{"key": "2", "set": {"text": "new"}, "loaded": {"text": "x2"}}]}}}]}}}],
        "delete": ["2"]
    }}))
}

#[tokio::test]
async fn a_page_service_gets_the_nested_change_set_with_paths_and_null_pins_and_the_admin_writes_no_row() {
    let w = world(service_offer()).await;
    let h = host(json!({"ok": true}));
    let (status, out) = w.serve(&h, "PATCH", "/resources/Offer/1", tree_body()).await;
    assert_eq!(status, 200, "{out}");
    let seen = h.seen.lock().unwrap().clone();
    assert_eq!(seen.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["service.Offer.update"]);
    let tiers = &seen[0].1["inlines"]["tiers"];
    assert_eq!(tiers["pin"], json!([{"child": "offer_id", "parent": "id", "value": 1}]));
    let created = &tiers["create"][0];
    assert_eq!((created["path"].as_str(), &created["set"]["name"]), (Some("tiers[+0]"), &json!("Gold")));
    let rewards = &created["inlines"]["rewards"];
    assert_eq!(rewards["pin"], json!([{"child": "tier_id", "parent": "id", "value": null}]), "no id below a created row");
    assert_eq!(rewards["create"][0]["path"], "tiers[+0].rewards[+0]");
    let condition = &created["inlines"]["clauses"]["create"][0]["inlines"]["conditions"];
    assert_eq!((condition["create"][0]["path"].as_str(), &condition["pin"][0]["value"]), (Some("tiers[+0].clauses[+0].conditions[+0]"), &Value::Null));
    let stored = &tiers["update"][0];
    assert_eq!((stored["path"].as_str(), &stored["inlines"]["rewards"], &stored["inlines"]["clauses"]["pin"][0]["value"]), (Some("tiers[1]"), &Value::Null, &json!(1)));
    let level3 = &stored["inlines"]["clauses"]["update"][0]["inlines"]["conditions"]["update"][0];
    assert_eq!((level3["path"].as_str(), &level3["key"], &level3["set"], &level3["inlines"]), (Some("tiers[1].clauses[1].conditions[2]"), &json!({"id": 2}), &json!({"text": "new"}), &json!({})));
    let gone = &tiers["delete"][0];
    assert_eq!((gone["path"].as_str(), &gone["key"]), (Some("tiers[2]"), &json!({"id": 2})));
    assert_eq!(gone["inlines"]["rewards"]["delete"][0]["path"], "tiers[2].rewards[4]", "the stored rows below a deleted row");
    assert_eq!(gone["inlines"]["clauses"]["delete"][0]["inlines"]["conditions"]["delete"][0]["path"], "tiers[2].clauses[2].conditions[3]");
    assert_eq!(w.rows("SELECT count(*) FROM \"Tier\"").await, ["3"], "the admin applies no row of a service tree");
    assert_eq!(w.rows(REWARDS).await, SEED_REWARDS);
}

#[tokio::test]
async fn a_service_error_at_a_row_path_shows_at_that_key_and_any_other_key_is_a_form_message() {
    let w = world(service_offer()).await;
    let level3 = "tiers[1].clauses[1].conditions[2].text";
    let created = "tiers[+0].rewards[+0].label";
    let h = host(json!({"ok": false, "kind": "invalid", "fields": {level3: ["Too old."], created: ["Taken."], "tiers[+7].name": ["Nobody."], "tiers[1": ["Broken."], "name": ["Plain."]}, "form": []}));
    let (status, out) = w.serve(&h, "PATCH", "/resources/Offer/1", tree_body()).await;
    assert_eq!(status, 422, "{out}");
    assert_eq!(out["fields"][level3], json!(["Too old."]));
    assert_eq!(out["fields"][created], json!(["Taken."]));
    assert_eq!(out["fields"]["name"], json!(["Plain."]));
    for stray in ["tiers[+7].name", "tiers[1"] {
        assert!(out["fields"].get(stray).is_none(), "{stray} is no row of this change set: {out}");
    }
    let form = out["form"].to_string();
    assert!(form.contains("tiers[+7].name: Nobody.") && form.contains("tiers[1: Broken."), "{form}");
}

#[tokio::test]
async fn a_service_error_that_names_a_whole_row_shows_at_the_row() {
    let w = world(service_offer()).await;
    let h = host(json!({"ok": false, "kind": "invalid", "fields": {"tiers[1].clauses[1]": ["Closed."]}, "form": []}));
    let body = offer(json!({"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "set": {"name": "c9"}, "loaded": {"name": "c1"}}]}}}]}}));
    let (status, out) = w.serve(&h, "PATCH", "/resources/Offer/1", body).await;
    assert_eq!(status, 422, "{out}");
    assert_eq!(out["rows"]["tiers[1].clauses[1]"], json!(["Closed."]));
    assert!(out["form"].to_string().contains("Closed."), "{out}");
}

#[tokio::test]
async fn the_form_messages_of_the_host_stay_beside_the_messages_that_a_path_key_adds() {
    let w = world(service_offer()).await;
    let h = host(json!({"ok": false, "kind": "invalid", "fields": {"tiers[1].clauses[1]": ["Closed."], "tiers[+7].name": ["Nobody."]}, "form": ["Host says no."]}));
    let body = offer(json!({"tiers": {"update": [{"key": "1", "inlines": {"clauses": {"update": [{"key": "1", "set": {"name": "c9"}, "loaded": {"name": "c1"}}]}}}]}}));
    let (status, out) = w.serve(&h, "PATCH", "/resources/Offer/1", body).await;
    assert_eq!(status, 422, "{out}");
    let form = out["form"].to_string();
    for text in ["Host says no.", "Closed.", "tiers[+7].name: Nobody."] {
        assert!(form.contains(text), "{text} is missing from the form messages: {out}");
    }
    assert_eq!(out["rows"]["tiers[1].clauses[1]"], json!(["Closed."]));
}
