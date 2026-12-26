use serde_json::{json, Value};

use super::*;
use crate::ir::SchemaIr;

fn schema(ir: Value) -> Schema {
    let ir: SchemaIr = serde_json::from_value(ir).unwrap();
    Schema::from_ir(ir).unwrap()
}

fn id() -> Value {
    json!({"name": "id", "column": "id", "type": "big_int", "primary_key": true, "auto_increment": true})
}

fn field(name: &str, ty: &str) -> Value {
    json!({"name": name, "column": name, "type": ty})
}

fn blog(extra_post_fields: Vec<Value>, post: Value) -> Value {
    let mut post_fields = vec![id(), field("author_id", "big_int"), field("title", "text")];
    post_fields.extend(extra_post_fields);
    let mut p = json!({
        "name": "Post", "table": "posts", "fields": post_fields,
        "relations": [{"name": "author", "kind": "one", "target": "User", "from": "author_id", "to": "id",
                       "foreign_key": true, "on_delete": "cascade"}],
    });
    if let (Value::Object(p), Value::Object(extra)) = (&mut p, post) {
        p.extend(extra);
    }
    json!({"models": [
        {"name": "User", "table": "users", "fields": [id(), {"name": "email", "column": "email", "type": "string",
                                                             "max_length": 254, "unique": true}]},
        p,
    ]})
}

fn sql(steps: &[Step]) -> Vec<&str> {
    steps.iter().map(|s| s.sql.as_str()).collect()
}

/// Applying `up` and generating again must give an empty migration.
fn settled(s: &Schema, plan: &MigrationPlan) {
    let again = super::plan(s, &plan.snapshot).unwrap();
    assert!(again.up.is_empty(), "{:?}", sql(&again.up));
}

#[test]
fn initial_migration_creates_everything_in_dependency_order() {
    let s = schema(blog(vec![], json!({})));
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert_eq!(up.len(), 2);
    assert!(up[0].starts_with("CREATE TABLE \"users\""));
    assert!(up[1].contains("CONSTRAINT \"posts_author_id_fkey\" FOREIGN KEY (\"author_id\") REFERENCES \"users\" (\"id\") ON DELETE CASCADE"));
    assert_eq!(sql(&plan.down), vec!["ALTER TABLE \"posts\" DROP CONSTRAINT \"posts_author_id_fkey\"", "DROP TABLE \"users\"", "DROP TABLE \"posts\""]);
    settled(&s, &plan);
}

#[test]
fn indexes_constraints_and_triggers() {
    let s = schema(blog(
        vec![field("views", "int"), json!({"name": "tags", "column": "tags", "type": "json", "nullable": true})],
        json!({
            "indexes": [
                {"columns": [{"field": "author_id"}, {"field": "views", "desc": true, "nulls": "last"}],
                 "where": "views > 0", "include": ["title"]},
                {"name": "posts_title_trgm", "columns": [{"field": "title", "opclass": "gin_trgm_ops"}], "method": "gin"},
                {"columns": [{"expr": "lower(title)"}], "unique": true},
            ],
            "constraints": [
                {"kind": "check", "name": "views_positive", "expr": "views >= 0"},
                {"kind": "unique", "fields": ["author_id", "title"], "nulls_not_distinct": true},
            ],
            "triggers": [{"name": "touch", "timing": "before", "events": ["update", "insert"],
                          "update_of": ["title"], "body": "BEGIN NEW.views := 0; RETURN NEW; END;"}],
        }),
    ));
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert_eq!(up[0], "CREATE EXTENSION IF NOT EXISTS \"pg_trgm\"");
    assert!(up[1].starts_with("CREATE OR REPLACE FUNCTION \"posts_touch\"() RETURNS trigger LANGUAGE plpgsql AS $orm$"));
    let post = up.iter().find(|s| s.starts_with("CREATE TABLE \"posts\"")).unwrap();
    assert!(post.contains("CONSTRAINT \"views_positive\" CHECK (views >= 0)"));
    assert!(post.contains("CONSTRAINT \"posts_author_id_title_key\" UNIQUE NULLS NOT DISTINCT (\"author_id\", \"title\")"));
    assert!(post.contains("\"tags\" jsonb,"));
    assert!(up.contains(&"CREATE INDEX \"posts_author_id_views_idx\" ON \"posts\" (\"author_id\", \"views\" DESC NULLS LAST) INCLUDE (\"title\") WHERE views > 0"));
    assert!(up.contains(&"CREATE INDEX \"posts_title_trgm\" ON \"posts\" USING gin (\"title\" gin_trgm_ops)"));
    assert!(up.iter().any(|s| s.starts_with("CREATE UNIQUE INDEX \"posts_expr") && s.ends_with("((lower(title)))")));
    assert_eq!(
        *up.last().unwrap(),
        "CREATE TRIGGER \"touch\" BEFORE INSERT OR UPDATE OF \"title\" ON \"posts\" FOR EACH ROW EXECUTE FUNCTION \"posts_touch\"()"
    );
    // down: everything goes away, the extension last
    assert_eq!(*sql(&plan.down).last().unwrap(), "DROP EXTENSION IF EXISTS \"pg_trgm\"");
    assert!(plan.down.last().unwrap().warning.is_some());
    settled(&s, &plan);
}

#[test]
fn changes_are_altered_in_place() {
    let v1 = schema(blog(vec![field("views", "int")], json!({})));
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = schema(blog(
        vec![
            json!({"name": "views", "column": "views", "type": "big_int", "default": 0, "check": "views >= 0"}),
            json!({"name": "slug", "column": "slug", "type": "string", "nullable": true, "index": true}),
        ],
        json!({"triggers": [{"name": "t", "timing": "after", "events": ["delete"], "for_each": "statement",
                             "function": "audit", "args": ["posts"]}]}),
    ));
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(
        sql(&p2.up),
        vec![
            "ALTER TABLE \"posts\" ADD COLUMN \"slug\" varchar",
            "ALTER TABLE \"posts\" ALTER COLUMN \"views\" TYPE bigint USING \"views\"::bigint",
            "ALTER TABLE \"posts\" ALTER COLUMN \"views\" SET DEFAULT 0",
            "ALTER TABLE \"posts\" ADD CONSTRAINT \"posts_views_check\" CHECK (views >= 0)",
            "CREATE INDEX \"posts_slug_idx\" ON \"posts\" (\"slug\")",
            "CREATE TRIGGER \"t\" AFTER DELETE ON \"posts\" FOR EACH STATEMENT EXECUTE FUNCTION \"audit\"('posts')",
        ]
    );
    assert!(p2.up[1].warning.is_some());
    assert_eq!(
        sql(&p2.down),
        vec![
            "DROP TRIGGER \"t\" ON \"posts\"",
            "ALTER TABLE \"posts\" DROP CONSTRAINT \"posts_views_check\"",
            "DROP INDEX \"posts_slug_idx\"",
            "ALTER TABLE \"posts\" ALTER COLUMN \"views\" DROP DEFAULT",
            "ALTER TABLE \"posts\" ALTER COLUMN \"views\" TYPE integer USING \"views\"::integer",
            "ALTER TABLE \"posts\" DROP COLUMN \"slug\"",
        ]
    );
    settled(&v2, &p2);
}

#[test]
fn renames_keep_data_and_rename_generated_names() {
    let v1 = schema(blog(vec![], json!({})));
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let mut ir = blog(vec![], json!({}));
    ir["models"][0]["table"] = json!("members");
    ir["models"][0]["renamed_from"] = json!("users");
    ir["models"][0]["fields"][1]["column"] = json!("mail");
    ir["models"][0]["fields"][1]["renamed_from"] = json!("email");
    let v2 = schema(ir);
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(
        sql(&p2.up),
        vec![
            "ALTER TABLE \"users\" RENAME TO \"members\"",
            "ALTER TABLE \"members\" RENAME COLUMN \"email\" TO \"mail\"",
            "ALTER TABLE \"members\" RENAME CONSTRAINT \"users_pkey\" TO \"members_pkey\"",
            "ALTER TABLE \"members\" RENAME CONSTRAINT \"users_email_key\" TO \"members_mail_key\"",
        ]
    );
    assert_eq!(
        sql(&p2.down),
        vec![
            "ALTER TABLE \"members\" RENAME TO \"users\"",
            "ALTER TABLE \"users\" RENAME COLUMN \"mail\" TO \"email\"",
            "ALTER TABLE \"users\" RENAME CONSTRAINT \"members_pkey\" TO \"users_pkey\"",
            "ALTER TABLE \"users\" RENAME CONSTRAINT \"members_mail_key\" TO \"users_email_key\"",
        ]
    );
    settled(&v2, &p2);
}

/// The rename of `renames_keep_data_and_rename_generated_names`, then a later column with both hints kept.
fn kept_rename_hints(dialect: &str) -> (MigrationPlan, MigrationPlan) {
    let renamed = |extra: Vec<Value>| {
        let mut ir = blog(extra, json!({}));
        ir["dialect"] = json!(dialect);
        ir["models"][0]["table"] = json!("members");
        ir["models"][0]["renamed_from"] = json!("users");
        ir["models"][0]["fields"][1]["column"] = json!("mail");
        ir["models"][0]["fields"][1]["renamed_from"] = json!("email");
        schema(ir)
    };
    let mut v1 = blog(vec![], json!({}));
    v1["dialect"] = json!(dialect);
    let p1 = super::plan(&schema(v1), &DbSchema::default()).unwrap();
    let p2 = super::plan(&renamed(vec![]), &p1.snapshot).unwrap();
    let v3 = renamed(vec![json!({"name": "views", "column": "views", "type": "int", "default": 42})]);
    let p3 = super::plan(&v3, &p2.snapshot).unwrap();
    settled(&v3, &p3);
    (p2, p3)
}

#[test]
fn kept_rename_hints_do_nothing_after_the_rename() {
    let (_, p3) = kept_rename_hints("postgres");
    assert_eq!(sql(&p3.up), vec!["ALTER TABLE \"posts\" ADD COLUMN \"views\" integer DEFAULT 42 NOT NULL"]);
    assert_eq!(sql(&p3.down), vec!["ALTER TABLE \"posts\" DROP COLUMN \"views\""]);
}

#[test]
fn sqlite_rebuild_copies_from_the_current_name_when_the_hint_is_kept() {
    let (p2, p3) = kept_rename_hints("sqlite");
    let rename = &p2.up[0].sql;
    assert!(rename.contains("INSERT INTO \"__orm_new_members\" (\"id\", \"mail\") SELECT \"users\".\"id\", \"users\".\"email\" FROM \"users\""), "{rename}");
    assert!(rename.contains("WHERE name = 'users'), 0)) WHERE name = 'members'"), "{rename}");
    for later in [&p3.up[0].sql, &p3.down[0].sql] {
        assert!(later.contains("__orm_new_posts") && !later.contains("__orm_new_members") && !later.contains("DROP TABLE \"members\""), "only the changed table is built again: {later}");
    }
    let mut ir = blog(vec![], json!({}));
    ir["dialect"] = json!("sqlite");
    ir["models"][0]["table"] = json!("members");
    ir["models"][0]["renamed_from"] = json!("users");
    ir["models"][0]["fields"][1]["column"] = json!("mail");
    ir["models"][0]["fields"][1]["renamed_from"] = json!("email");
    ir["models"][0]["fields"][1]["nullable"] = json!(true);
    let changed = super::plan(&schema(ir), &p2.snapshot).unwrap();
    for later in [&changed.up[0].sql, &changed.down[0].sql] {
        assert!(later.contains("INSERT INTO \"__orm_new_members\" (\"id\", \"mail\") SELECT \"members\".\"id\", \"members\".\"mail\" FROM \"members\""), "{later}");
        assert!(later.contains("WHERE name = 'members'), 0)) WHERE name = 'members'"), "{later}");
    }
    let undo = &p2.down[0].sql;
    assert!(undo.contains("INSERT INTO \"__orm_new_users\" (\"id\", \"email\") SELECT \"members\".\"id\", \"members\".\"mail\" FROM \"members\""), "{undo}");
}

/// `kept_rename_hints`, then a new column and a new table hinted from names that still exist.
#[test]
fn a_hint_whose_name_still_exists_copies_nothing() {
    for dialect in ["postgres", "sqlite"] {
        let (p2, _) = kept_rename_hints(dialect);
        let mut ir = blog(vec![json!({"name": "title2", "column": "title2", "type": "text", "nullable": true, "renamed_from": "title"})], json!({}));
        ir["dialect"] = json!(dialect);
        ir["models"][0]["table"] = json!("members");
        ir["models"][0]["renamed_from"] = json!("users");
        ir["models"][0]["fields"][1]["column"] = json!("mail");
        ir["models"][0]["fields"][1]["renamed_from"] = json!("email");
        ir["models"].as_array_mut().unwrap().push(json!({"name": "Archive", "table": "archive", "renamed_from": "members", "fields": [id()]}));
        let v3 = schema(ir);
        let p3 = super::plan(&v3, &p2.snapshot).unwrap();
        let up = sql(&p3.up).join("\n");
        if dialect == "postgres" {
            assert!(!up.contains("RENAME"), "{up}");
        } else {
            assert!(up.contains("INSERT INTO \"__orm_new_posts\" (\"id\", \"author_id\", \"title\", \"title2\") SELECT \"posts\".\"id\", \"posts\".\"author_id\", \"posts\".\"title\", NULL FROM \"posts\""), "{up}");
            assert!(!up.contains("INSERT INTO \"__orm_new_archive\""), "{up}");
        }
    }
}

#[test]
fn two_hints_for_one_old_name_are_an_error() {
    let mut ir = blog(vec![json!({"name": "t2", "column": "t2", "type": "string", "nullable": true, "renamed_from": "title"})], json!({}));
    ir["models"][1]["fields"][1]["renamed_from"] = json!("title");
    ir["models"][1]["fields"][1]["column"] = json!("t1");
    let error = super::plan(&schema(ir), &DbSchema::default()).unwrap_err();
    assert!(error.contains("posts: columns \"t1\" and \"t2\" both have the rename hint \"title\"") || error.contains("posts: columns \"t2\" and \"t1\""), "{error}");
    let mut ir = blog(vec![], json!({}));
    ir["models"][0]["renamed_from"] = json!("old");
    ir["models"][1]["renamed_from"] = json!("old");
    assert!(super::plan(&schema(ir), &DbSchema::default()).unwrap_err().contains("both have the rename hint \"old\""));
    // One old column name in two tables is two renames.
    let mut ir = blog(vec![json!({"name": "contact", "column": "contact", "type": "string", "renamed_from": "email"})], json!({}));
    ir["models"][0]["fields"][1]["renamed_from"] = json!("email");
    ir["models"][0]["fields"][1]["column"] = json!("mail");
    assert!(super::plan(&schema(ir), &DbSchema::default()).is_ok());
}

#[test]
fn sqlite_rebuild_creates_triggers_after_every_table_has_its_name() {
    let s = schema(json!({"dialect": "sqlite", "models": [
        {"name": "A", "table": "a", "fields": [id()], "triggers": [{"name": "touch", "timing": "after", "events": ["update"], "body": "UPDATE b SET id = id"}]},
        {"name": "B", "table": "b", "fields": [id()]},
    ]}));
    let rebuild = &super::plan(&s, &DbSchema::default()).unwrap().up[0].sql;
    let (renamed, trigger) = (rebuild.rfind("ALTER TABLE \"__orm_new_b\" RENAME TO \"b\"").unwrap(), rebuild.find("CREATE TRIGGER").unwrap());
    assert!(renamed < trigger, "{rebuild}");
}

#[test]
fn a_sqlite_fill_does_not_run_the_triggers_of_a_table_that_stays() {
    let source = |zip: &str, more: &str| json_source("sqlite", &format!(
        "type A {{\n  city String\n{zip}}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n  @@trigger(touch, when: after, operation: update, func: \"SELECT 1\")\n  @@map(\"s\")\n}}\n\nmodel T {{\n  id Int @id\n{more}  @@map(\"others\")\n}}\n"));
    let first = super::plan(&source("", ""), &DbSchema::default()).unwrap();
    let up = sql(&super::plan(&source("  zip String @default(\"-\")\n", "  n Int?\n"), &first.snapshot).unwrap().up).join("\n");
    assert!(!up.contains("__orm_new_s\""), "{up}");
    let at = |text: &str| up.find(text).unwrap_or_else(|| panic!("{text}: {up}"));
    let (drop, fill, create) = (at("DROP TRIGGER IF EXISTS \"s_touch_trigger\""), at("UPDATE \"s\""), at("CREATE TRIGGER \"s_touch_trigger\""));
    assert!(drop < fill && fill < create, "{up}");
}

#[test]
fn foreign_key_cycles_are_added_after_both_tables() {
    let s = schema(json!({"models": [
        {"name": "A", "table": "a", "fields": [id(), field("b_id", "big_int")],
         "relations": [{"name": "b", "kind": "one", "target": "B", "from": "b_id", "to": "id", "foreign_key": true}]},
        {"name": "B", "table": "b", "fields": [id(), field("a_id", "big_int")],
         "relations": [{"name": "a", "kind": "one", "target": "A", "from": "a_id", "to": "id", "foreign_key": true}]},
    ]}));
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert_eq!(up.len(), 3);
    assert!(up[2].starts_with("ALTER TABLE") && up[2].contains("FOREIGN KEY"));
    settled(&s, &plan);
}

#[test]
fn extension_types_and_functions_pull_in_their_extension() {
    let s = schema(json!({
        "models": [{"name": "Doc", "table": "docs", "fields": [
            {"name": "id", "column": "id", "type": "uuid", "primary_key": true, "default_sql": "uuid_generate_v4()"},
            {"name": "email", "column": "email", "type": "text", "db_type": "citext"},
            {"name": "embedding", "column": "embedding", "type": "json", "db_type": "vector(3)"},
        ], "indexes": [{"columns": [{"field": "embedding", "opclass": "vector_cosine_ops"}], "method": "hnsw",
                        "with": [["m", "16"]]}],
           "constraints": [{"kind": "exclude", "elements": [{"field": "email", "operator": "="}], "requires": ["btree_gist"]}]}],
        "extensions": [{"name": "citext", "schema": "public"}],
    }));
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert_eq!(
        &up[..4],
        &[
            "CREATE EXTENSION IF NOT EXISTS \"btree_gist\"",
            "CREATE EXTENSION IF NOT EXISTS \"citext\" SCHEMA \"public\"",
            "CREATE EXTENSION IF NOT EXISTS \"uuid-ossp\"",
            "CREATE EXTENSION IF NOT EXISTS \"vector\"",
        ]
    );
    assert!(up[4].contains("\"id\" uuid DEFAULT uuid_generate_v4() NOT NULL"));
    assert!(up[4].contains("CONSTRAINT \"docs_email_excl\" EXCLUDE USING gist (\"email\" WITH =)"));
    assert_eq!(up[5], "CREATE INDEX \"docs_embedding_idx\" ON \"docs\" USING hnsw (\"embedding\" vector_cosine_ops) WITH (m = 16)");
}

#[test]
fn trigger_body_change_replaces_the_function_only() {
    let trig = |body: &str| {
        json!({"triggers": [{"name": "touch", "timing": "before", "events": ["update"], "body": body}]})
    };
    let v1 = schema(blog(vec![], trig("BEGIN RETURN NEW; END;")));
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = schema(blog(vec![], trig("BEGIN NEW.title := upper(NEW.title); RETURN NEW; END;")));
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(p2.up.len(), 1);
    assert!(p2.up[0].sql.starts_with("CREATE OR REPLACE FUNCTION \"posts_touch\"()"));
    assert!(p2.down[0].sql.contains("BEGIN RETURN NEW; END;"));
}

fn secured(policies: Value, rls: Value) -> Value {
    blog(vec![], json!({"rls": rls, "policies": policies}))
}

fn tenant_policy(using: &str) -> Value {
    json!({"name": "tenant", "command": "all", "using": using, "with_check": using})
}

#[test]
fn row_level_security_is_created_after_the_table_and_dropped_with_it() {
    let s = schema(secured(json!([
        tenant_policy("author_id = 1"),
        {"name": "exempt_reader", "command": "select", "roles": ["reader"], "using": "true", "if_roles_exist": true},
    ]), json!({"enabled": true, "forced": true})));
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    let table = up.iter().position(|s| s.starts_with("CREATE TABLE \"posts\"")).unwrap();
    let policy = up.iter().position(|s| s.starts_with("CREATE POLICY \"tenant\"")).unwrap();
    let flags = up.iter().position(|s| s.starts_with("ALTER TABLE \"posts\" ENABLE ROW LEVEL SECURITY")).unwrap();
    assert!(table < policy && policy < flags, "{up:?}");
    assert_eq!(up[policy], "CREATE POLICY \"tenant\" ON \"posts\" AS PERMISSIVE FOR ALL USING (author_id = 1) WITH CHECK (author_id = 1)");
    assert_eq!(up[flags], "ALTER TABLE \"posts\" ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY");
    let exempt = up.iter().find(|s| s.contains("exempt_reader")).unwrap();
    assert!(exempt.starts_with("DO $") && exempt.contains("pg_roles") && exempt.contains("FOR SELECT TO \"reader\" USING (true)"), "{exempt}");
    settled(&s, &plan);
}

#[test]
fn a_changed_policy_is_dropped_and_created_and_a_removed_one_is_dropped() {
    let on = json!({"enabled": true, "forced": true});
    let v1 = schema(secured(json!([tenant_policy("author_id = 1")]), on.clone()));
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = schema(secured(json!([tenant_policy("author_id = 2")]), on.clone()));
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(sql(&p2.up), vec![
        "DROP POLICY \"tenant\" ON \"posts\"",
        "CREATE POLICY \"tenant\" ON \"posts\" AS PERMISSIVE FOR ALL USING (author_id = 2) WITH CHECK (author_id = 2)",
    ]);
    let v3 = schema(secured(json!([]), json!({"enabled": true, "forced": false})));
    let p3 = super::plan(&v3, &p2.snapshot).unwrap();
    assert_eq!(sql(&p3.up), vec!["DROP POLICY \"tenant\" ON \"posts\"", "ALTER TABLE \"posts\" ENABLE ROW LEVEL SECURITY, NO FORCE ROW LEVEL SECURITY"]);
    assert_eq!(sql(&p3.down).last().unwrap(), &"ALTER TABLE \"posts\" ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY");
    let same = super::plan(&v3, &p3.snapshot).unwrap();
    assert!(same.up.is_empty());
}

#[test]
fn a_policy_names_a_command_and_needs_a_test() {
    let bad = |policy: Value| {
        let ir: SchemaIr = serde_json::from_value(secured(json!([policy]), json!({"enabled": true}))).unwrap();
        super::plan(&Schema::from_ir(ir).unwrap(), &DbSchema::default()).unwrap_err()
    };
    assert!(bad(json!({"name": "p", "command": "all"})).contains("give USING, WITH CHECK or both"));
    let twice = json!({"name": "p", "command": "all", "using": "true"});
    let ir: SchemaIr = serde_json::from_value(secured(json!([twice, twice]), json!({}))).unwrap_or_else(|e| panic!("{e}"));
    assert!(super::plan(&Schema::from_ir(ir).unwrap(), &DbSchema::default()).is_err());
}

#[test]
fn sqlite_has_no_row_level_security() {
    let mut ir: Value = secured(json!([tenant_policy("true")]), json!({"enabled": true}));
    ir["dialect"] = json!("sqlite");
    let ir: SchemaIr = serde_json::from_value(ir).unwrap();
    let err = Schema::from_ir(ir).and_then(|s| super::plan(&s, &DbSchema::default())).unwrap_err();
    assert!(err.contains("row-level security needs PostgreSQL"), "{err}");
}

#[test]
fn invalid_references_are_reported() {
    let ir: SchemaIr = serde_json::from_value(blog(vec![], json!({"indexes": [{"columns": [{"field": "nope"}]}]}))).unwrap();
    let s = Schema::from_ir(ir).unwrap();
    let err = super::plan(&s, &DbSchema::default()).unwrap_err();
    assert!(err.contains("nope"), "{err}");
}

#[test]
fn snapshots_round_trip() {
    let s = schema(blog(vec![], json!({"constraints": [{"kind": "check", "expr": "id > 0"}]})));
    let snap = snapshot(&s).unwrap();
    let json = serde_json::to_string(&snap).unwrap();
    assert_eq!(parse_snapshot(&json).unwrap(), snap);
    assert!(parse_snapshot(r#"{"version": 99}"#).is_err());
}

fn with_enum(values: &[&str]) -> Schema {
    let vals: Vec<Value> = values.iter().map(|v| json!({"name": v, "value": v})).collect();
    schema(json!({
        "enums": [{"name": "Status", "db_name": "status", "values": vals}],
        "models": [{"name": "Post", "table": "posts", "fields": [
            id(),
            {"name": "status", "column": "status", "type": "string", "enum": "Status", "db_type": "\"status\"",
             "default": values[0]},
            {"name": "history", "column": "history", "type": "string", "enum": "Status", "db_type": "\"status\"",
             "array": true, "nullable": true},
        ]}],
    }))
}

#[test]
fn enum_types_are_created_altered_and_dropped() {
    let v1 = with_enum(&["draft", "published"]);
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let up = sql(&p1.up);
    assert_eq!(up[0], "CREATE TYPE \"status\" AS ENUM ('draft', 'published')");
    assert!(up[1].contains("\"status\" \"status\" DEFAULT 'draft' NOT NULL"), "{}", up[1]);
    assert!(up[1].contains("\"history\" \"status\"[]"), "{}", up[1]);
    assert_eq!(sql(&p1.down), vec!["DROP TABLE \"posts\"", "DROP TYPE \"status\""]);
    settled(&v1, &p1);

    // added values keep their place
    let v2 = with_enum(&["draft", "review", "published", "archived"]);
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(
        sql(&p2.up),
        vec![
            "ALTER TYPE \"status\" ADD VALUE 'review' BEFORE 'published'",
            "ALTER TYPE \"status\" ADD VALUE 'archived'",
        ]
    );
    assert!(p2.up[0].warning.as_deref().unwrap().contains("same transaction"));
    settled(&v2, &p2);

    // a removed value recreates the type and converts its columns
    let p3 = super::plan(&v1, &p2.snapshot).unwrap();
    assert_eq!(
        sql(&p3.up),
        vec![
            "ALTER TYPE \"status\" RENAME TO \"status_old\";\n\
             CREATE TYPE \"status\" AS ENUM ('draft', 'published');\n\
             ALTER TABLE \"posts\" ALTER COLUMN \"status\" DROP DEFAULT;\n\
             ALTER TABLE \"posts\" ALTER COLUMN \"status\" TYPE \"status\" USING \"status\"::text::\"status\";\n\
             ALTER TABLE \"posts\" ALTER COLUMN \"status\" SET DEFAULT 'draft';\n\
             ALTER TABLE \"posts\" ALTER COLUMN \"history\" TYPE \"status\"[] USING \"history\"::text[]::\"status\"[];\n\
             DROP TYPE \"status_old\""
        ]
    );
    assert!(p3.up[0].warning.as_deref().unwrap().contains("removes review, archived"));
    settled(&v1, &p3);

    // idempotent DDL wraps CREATE TYPE, drop_all drops it
    let all = create_all(&v1).unwrap();
    assert!(all[0].starts_with("DO $orm$\nBEGIN\n    CREATE TYPE \"status\""), "{}", all[0]);
    assert_eq!(drop_all(&v1).unwrap().last().unwrap(), "DROP TYPE IF EXISTS \"status\" CASCADE");
}

#[test]
fn relation_map_names_the_foreign_key() {
    let source = "model User {\n  id BigInt @id\n  posts Post[]\n}\n\nmodel Post {\n  id BigInt @id\n  author_id BigInt\n  author User @relation(fields: [author_id], references: [id], map: \"post_author_fk\")\n}\n";
    let (_, s) = crate::dsl::compile(source, None).and_then(crate::dsl::check).unwrap();
    let snap = snapshot(&s).unwrap();
    let post = snap.tables.iter().find(|t| t.name == "post").unwrap();
    assert_eq!(post.foreign_keys[0].name, "post_author_fk");
    let pulled = pull::pull(&snap, &[]);
    assert!(pulled.schema.contains("map: \"post_author_fk\""), "{}", pulled.schema);
    let (_, again) = crate::dsl::compile(&pulled.schema, None).and_then(crate::dsl::check).unwrap();
    assert_eq!(snapshot(&again).unwrap(), snap);
}

#[test]
fn a_defaulted_leaf_added_under_a_nullable_group_fills_only_present_rows() {
    let model = |dialect: &str, zip: &str| {
        let src = format!("type A {{\n  city String\n{zip}}}\n\nmodel S {{\n  id Int @id\n  a A?\n}}\n");
        crate::dsl::check(crate::dsl::test_support::compile(&src, &crate::dsl::test_support::provider(dialect)).unwrap()).unwrap().1
    };
    let zip = "  zip String @default(\"0\")\n";
    for dialect in ["postgresql", "sqlite"] {
        let p1 = super::plan(&model(dialect, ""), &DbSchema::default()).unwrap();
        let v2 = model(dialect, zip);
        let p2 = super::plan(&v2, &p1.snapshot).unwrap();
        settled(&v2, &p2);
        let all = sql(&p2.up).join("\n");
        assert!(!all.contains("DEFAULT"), "{dialect}: {all}");
        if dialect == "sqlite" {
            assert!(all.contains("CASE WHEN \"s\".\"a_city\" IS NOT NULL THEN '0' END"), "{all}");
        } else {
            assert!(all.contains("UPDATE \"s\" SET \"a_zip\" = '0' WHERE \"a_city\" IS NOT NULL"), "{all}");
        }
    }
}

#[test]
fn a_json_link_is_stored_in_the_snapshot_but_never_compared() {
    let old: model::Column = serde_json::from_value(json!({"name": "address", "type": "jsonb"})).unwrap();
    assert!(old.nested.0.is_none(), "a snapshot without a link still loads");
    assert!(!serde_json::to_string(&old).unwrap().contains("nested"));
    let linked: model::Column = serde_json::from_value(json!({
        "name": "address", "type": "jsonb",
        "nested": {"field": "address", "shape": [{"path": ["city"]}, {"path": ["geo"], "group": true, "nullable": true}]}
    })).unwrap();
    assert_eq!(linked.nested.0.as_ref().unwrap().shape.len(), 2);
    assert_eq!(old, linked);
    assert_eq!(serde_json::from_str::<model::Column>(&serde_json::to_string(&linked).unwrap()).unwrap().nested.0.unwrap().shape[1].path, ["geo"]);
}

fn json_source(dialect: &str, types: &str) -> Schema {
    let src = format!("{types}");
    crate::dsl::check(crate::dsl::test_support::compile(&src, &crate::dsl::test_support::provider(dialect)).unwrap()).unwrap().1
}

fn stored(snapshot: &DbSchema) -> DbSchema {
    parse_snapshot(&serde_json::to_string(snapshot).unwrap()).unwrap()
}

const DIALECTS: [&str; 2] = ["postgresql", "sqlite"];

#[test]
fn a_json_fill_covers_a_key_that_holds_a_json_null() {
    let types = |zip: &str| format!("type A {{\n  city String\n  zip {zip}\n}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n}}\n");
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("String?")), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &types("String @default(\"z\")")), &p1.snapshot).unwrap();
        let all = sql(&p2.up).join("\n");
        let guard = if dialect == "sqlite" { "COALESCE(json_type(\"a\", '$.\"zip\"'), 'null') = 'null'" } else { "COALESCE(jsonb_typeof((\"a\") -> 'zip'), 'null') = 'null'" };
        assert!(all.contains(guard), "{dialect}: {all}");
    }
}

#[test]
fn a_snapshot_without_a_shape_fills_defaults_and_demands_none() {
    let types = |extra: &str| format!("type A {{\n  city String\n{extra}}}\n\nmodel S {{\n  id Int @id\n  a A{} @storage(json)\n}}\n", if extra.contains("[]") { "[]" } else { "" });
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("")), &DbSchema::default()).unwrap();
        let mut old = stored(&p1.snapshot);
        for c in old.tables.iter_mut().flat_map(|t| t.columns.iter_mut()) {
            c.nested = Default::default();
        }
        let extra = "  zip String @default(\"z\")\n  note String\n";
        let all = sql(&super::plan(&json_source(dialect, &types(extra)), &old).unwrap().up).join("\n");
        assert!(all.contains("zip") && !all.contains("note"), "{dialect}: {all}");
        // a list of the type: nothing can prove the key new, so no error
        let list = sql(&super::plan(&json_source(dialect, &types("  zip String @default(\"z\")\n  note String\n  more String[]\n")), &old).unwrap().up).join("\n");
        assert!(list.contains("zip"), "{dialect}: {list}");
    }
}

#[test]
fn a_subfield_under_a_group_the_snapshot_lacks_is_still_filled() {
    let types = |g: &str| format!("type G {{\n  lat Float\n{g}}}\n\ntype A {{\n  city String\n  g G?\n}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n}}\n");
    let without_g = |dialect| json_source(dialect, "type G {\n  lat Float\n}\n\ntype A {\n  city String\n}\n\nmodel S {\n  id Int @id\n  a A @storage(json)\n}\n");
    for dialect in DIALECTS {
        // `g` was added without a migration (a nullable key changes no database object), so the snapshot lacks it
        let stale = super::plan(&without_g(dialect), &DbSchema::default()).unwrap().snapshot;
        let all = sql(&super::plan(&json_source(dialect, &types("  alt Float @default(0)\n")), &stale).unwrap().up).join("\n");
        assert!(all.contains("alt"), "{dialect}: {all}");
    }
}

#[test]
fn a_required_subfield_of_a_top_level_list_is_filled() {
    let types = |extra: &str| format!("type A {{\n  city String\n{extra}}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n}}\n");
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("")), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &types("  tags String[] @default([])\n")), &p1.snapshot).unwrap();
        let all = sql(&p2.up).join("\n");
        assert!(all.contains("tags") && all.contains("'[]'"), "{dialect}: {all}");
    }
}

#[test]
fn a_json_fill_stores_a_default_the_way_the_writers_do() {
    let src = "type A {\n  city String\n  price Decimal @default(1.5)\n  big BigInt @default(9007199254740993)\n  at DateTime @default(\"2026-01-02T03:04:05Z\")\n  n Int @default(3)\n  exact Decimal @default(1.50)\n  neg Decimal @default(-2.50)\n  many Decimal[] @default([1.50, 2])\n}\n\nmodel S {\n  id Int @id\n  a A @storage(json)\n}\n";
    let snap = super::plan(&json_source("postgresql", src), &DbSchema::default()).unwrap().snapshot;
    let shape = &snap.tables[0].column("a").unwrap().nested.0.as_ref().unwrap().shape;
    let default = |name: &str| shape.iter().find(|e| e.path == [name]).unwrap().default.clone().unwrap();
    assert_eq!(default("price"), json!("1.5"));
    assert_eq!(default("big"), json!("9007199254740993"));
    assert_eq!(default("at"), json!("2026-01-02T03:04:05.000000Z"));
    assert_eq!(default("n"), json!(3));
    // a Decimal keeps the digits as written, so the trailing zero stays
    assert_eq!(default("exact"), json!("1.50"));
    assert_eq!(default("neg"), json!("-2.50"));
    assert_eq!(default("many"), json!(["1.50", "2"]));
}

#[test]
fn a_stored_snapshot_keeps_the_fill_a_downgrade_needs() {
    let types = |zip: &str| format!("type A {{\n  city String\n{zip}}}\n\nmodel S {{\n  id Int @id\n  a A?\n}}\n");
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("  zip String @default(\"z\")\n")), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &types("")), &stored(&p1.snapshot)).unwrap();
        let down = sql(&p2.down).join("\n");
        let fill = if dialect == "sqlite" { "CASE WHEN \"s\".\"a_city\" IS NOT NULL THEN 'z' END" } else { "UPDATE \"s\" SET \"a_zip\" = 'z' WHERE \"a_city\" IS NOT NULL" };
        assert!(down.contains(fill), "{dialect}: {down}");
    }
}

fn storage_types(root: &str, storage: &str) -> String {
    format!("type G {{\n  lat Float\n  lng Float?\n}}\n\ntype A {{\n  city String\n  n BigInt\n  at DateTime?\n  g G?\n}}\n\nmodel S {{\n  id Int @id\n  a A{root} {storage}\n}}\n")
}

/// The migration of a nested type from `columns` to `json` storage, and the one back.
fn storage_change(dialect: &str, root: &str) -> (MigrationPlan, MigrationPlan) {
    let cols = super::plan(&json_source(dialect, &storage_types(root, "")), &DbSchema::default()).unwrap();
    let json = super::plan(&json_source(dialect, &storage_types(root, "@storage(json)")), &stored(&cols.snapshot)).unwrap();
    (cols, json)
}

#[test]
fn a_columns_to_json_change_copies_the_columns_into_the_json_value() {
    let (_, pg) = storage_change("postgresql", "?");
    let up = sql(&pg.up);
    let copy = up.iter().position(|s| s.starts_with("UPDATE \"s\" SET \"a\" = CASE WHEN \"a_city\" IS NOT NULL THEN jsonb_build_object(")).expect(&up.join("\n"));
    let drop = up.iter().position(|s| s.contains("DROP COLUMN \"a_city\"")).unwrap();
    assert!(up.iter().position(|s| s.contains("ADD COLUMN \"a\" jsonb")).unwrap() < copy && copy < drop);
    for encoded in ["\"a_n\"::text", "to_char(\"a_at\" AT TIME ZONE 'UTC'", "CASE WHEN \"a_g_lat\" IS NOT NULL THEN jsonb_build_object('lat', \"a_g_lat\", 'lng', \"a_g_lng\") ELSE 'null'::jsonb END"] {
        assert!(up[copy].contains(encoded), "{encoded}: {}", up[copy]);
    }
    let (_, lite) = storage_change("sqlite", "?");
    let rebuild = sql(&lite.up).join(";\n").split(";\n").find(|s| s.starts_with("INSERT INTO \"__orm_new_s\"")).unwrap().to_owned();
    for encoded in ["json_object('city', \"s\".\"a_city\"", "CAST(\"s\".\"a_n\" AS TEXT)", "replace(substr(\"s\".\"a_at\", 1, 19), ' ', 'T')", "json(CASE WHEN \"s\".\"a_g_lat\" IS NOT NULL THEN json_object('lat'"] {
        assert!(rebuild.contains(encoded), "{encoded}: {rebuild}");
    }
}

#[test]
fn a_required_json_column_is_added_nullable_and_set_not_null_after_the_copy() {
    let (_, pg) = storage_change("postgresql", "");
    let up = sql(&pg.up);
    let at = |needle: &str| up.iter().position(|s| s.contains(needle)).unwrap_or_else(|| panic!("{needle}: {up:?}"));
    assert!(!up[at("ADD COLUMN \"a\"")].contains("NOT NULL"));
    assert!(at("ADD COLUMN \"a\"") < at("SET \"a\" = jsonb_build_object(") && at("SET \"a\" = jsonb_build_object(") < at("ALTER COLUMN \"a\" SET NOT NULL"));
    let down = sql(&pg.down);
    let at = |needle: &str| down.iter().position(|s| s.contains(needle)).unwrap_or_else(|| panic!("{needle}: {down:?}"));
    assert!(at("ADD COLUMN \"a_city\"") < at("SET \"a_city\" = (\"a\" #>> ARRAY['city'])::varchar") && at("SET \"a_city\"") < at("ALTER COLUMN \"a_city\" SET NOT NULL"));
    assert!(at("SET \"a_city\"") < at("DROP COLUMN \"a\""));
}

#[test]
fn a_json_to_columns_change_reads_each_leaf_back_with_its_cast() {
    let (_, pg) = storage_change("postgresql", "?");
    let down = sql(&pg.down).join("\n");
    for read in ["(\"a\" #>> ARRAY['n'])::bigint", "(\"a\" #>> ARRAY['at'])::timestamp with time zone", "(\"a\" #>> ARRAY['g', 'lat'])::double precision"] {
        assert!(down.contains(read), "{read}: {down}");
    }
    let (_, lite) = storage_change("sqlite", "?");
    let down = sql(&lite.down).join("\n");
    for read in ["CAST(json_extract(\"s\".\"a\", '$.\"n\"') AS INTEGER)", "replace(rtrim(json_extract(\"s\".\"a\", '$.\"at\"'), 'Z'), 'T', ' ')", "CAST(json_extract(\"s\".\"a\", '$.\"g\".\"lat\"') AS REAL)"] {
        assert!(down.contains(read), "{read}: {down}");
    }
}

#[test]
fn a_snapshot_without_the_leaf_links_copies_by_the_default_joined_names() {
    for dialect in DIALECTS {
        let (cols, json) = storage_change(dialect, "?");
        let mut old = stored(&cols.snapshot);
        for c in old.tables.iter_mut().flat_map(|t| t.columns.iter_mut()) {
            c.nested = Default::default();
        }
        let again = super::plan(&json_source(dialect, &storage_types("?", "@storage(json)")), &old).unwrap();
        assert_eq!(sql(&again.up), sql(&json.up), "{dialect}");
    }
}

#[test]
fn a_columns_leaf_link_is_stored_and_a_json_link_keeps_its_old_form() {
    let (cols, json) = storage_change("postgresql", "?");
    let leaf = cols.snapshot.tables[0].column("a_g_lat").unwrap().clone();
    let stored_leaf = serde_json::to_value(&leaf).unwrap();
    assert_eq!(stored_leaf["nested"]["field"], "a");
    assert_eq!(stored_leaf["nested"]["path"], json!(["g", "lat"]));
    assert_eq!(stored_leaf["nested"]["storage"], "columns");
    assert_eq!(serde_json::from_value::<model::Column>(stored_leaf).unwrap().nested.0.unwrap().path, ["g", "lat"]);
    let root = serde_json::to_value(json.snapshot.tables[0].column("a").unwrap()).unwrap();
    assert!(root["nested"].get("storage").is_none(), "{root}");
}

#[test]
fn a_second_plan_after_a_storage_change_is_empty() {
    for dialect in DIALECTS {
        for root in ["?", ""] {
            let (_, json) = storage_change(dialect, root);
            let back = super::plan(&json_source(dialect, &storage_types(root, "")), &stored(&json.snapshot)).unwrap();
            for (source, previous) in [(storage_types(root, "@storage(json)"), &json.snapshot), (storage_types(root, ""), &back.snapshot)] {
                let again = super::plan(&json_source(dialect, &source), &stored(previous)).unwrap();
                assert!(again.up.is_empty() && again.down.is_empty(), "{dialect} {root}: {:?}", sql(&again.up));
            }
        }
    }
}

#[test]
fn an_array_subfield_has_no_storage_change_to_copy() {
    let types = |storage: &str| format!("type A {{\n  city String\n  tags String[]\n}}\n\nmodel S {{\n  id Int @id\n  a A {storage}\n}}\n");
    let cols = super::plan(&json_source("postgresql", &types("")), &DbSchema::default()).unwrap();
    let err = super::plan(&json_source("postgresql", &types("@storage(json)")), &stored(&cols.snapshot)).unwrap_err();
    assert!(err.contains("array"), "{err}");
}

#[test]
fn a_list_of_a_type_has_no_storage_change_to_copy() {
    let types = |field: &str| format!("type A {{\n  city String\n}}\n\nmodel S {{\n  id Int @id\n  {field}\n}}\n");
    for dialect in DIALECTS {
        let cols = super::plan(&json_source(dialect, &types("a A")), &DbSchema::default()).unwrap();
        let err = super::plan(&json_source(dialect, &types("a A[] @storage(json)")), &stored(&cols.snapshot)).unwrap_err();
        assert!(err.contains("list"), "{dialect}: {err}");
    }
}

fn storage_types_with(a: &str, root: &str, storage: &str) -> String {
    format!("type A {{\n{a}}}\n\nmodel S {{\n  id Int @id\n  a A{root} {storage}\n}}\n")
}

fn linkless(snapshot: &DbSchema) -> DbSchema {
    let mut old = stored(snapshot);
    for c in old.tables.iter_mut().flat_map(|t| t.columns.iter_mut()) {
        c.nested = Default::default();
    }
    old
}

#[test]
fn a_snapshot_without_the_leaf_links_copies_down_by_the_default_joined_names() {
    for dialect in DIALECTS {
        let (cols, json) = storage_change(dialect, "?");
        let again = super::plan(&json_source(dialect, &storage_types("?", "@storage(json)")), &linkless(&cols.snapshot)).unwrap();
        assert_eq!(sql(&again.down), sql(&json.down), "{dialect}");
        let read = if dialect == "sqlite" { "json_extract(\"s\".\"a\", '$.\"n\"')" } else { "(\"a\" #>> ARRAY['n'])::bigint" };
        assert!(sql(&again.down).join("\n").contains(read), "{dialect}");
    }
}

#[test]
fn a_new_required_leaf_before_the_old_ones_keeps_a_null_group_null() {
    let types = |a: &str, storage: &str| storage_types_with(a, "?", storage);
    let before = "  city String\n";
    let after = "  code String @default(\"z\")\n  city String\n";
    for dialect in DIALECTS {
        let cols = super::plan(&json_source(dialect, &types(before, "")), &DbSchema::default()).unwrap();
        let json = super::plan(&json_source(dialect, &types(after, "@storage(json)")), &stored(&cols.snapshot)).unwrap();
        let copy = sql(&json.up).join(";\n");
        let present = if dialect == "sqlite" { "CASE WHEN \"s\".\"a_city\" IS NOT NULL THEN json" } else { "CASE WHEN \"a_city\" IS NOT NULL THEN json" };
        assert!(copy.contains(present), "{dialect}: {copy}");
    }
}

/// The old snapshot column links removed, as a snapshot from before the links.
fn first_table(db: &DbSchema) -> &model::Table { &db.tables[0] }

#[test]
fn a_json_snapshot_without_a_shape_copies_up_by_the_field_name_and_refuses_down() {
    for dialect in DIALECTS {
        let (cols, json) = storage_change(dialect, "?");
        let shapeless = linkless(&json.snapshot);
        let d = cols.snapshot.dialect;
        let up = super::nested_copy::copies(first_table(&shapeless), first_table(&cols.snapshot), d).unwrap();
        let names = up.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>();
        assert_eq!(names, ["a_city", "a_n", "a_at", "a_g_lat", "a_g_lng"], "{dialect}");
        assert!(up.iter().all(|(_, e)| e.contains("\"a\"")), "{dialect}: {up:?}");
        let err = super::nested_copy::copies(first_table(&cols.snapshot), first_table(&shapeless), d).unwrap_err();
        assert!(err.contains("too old"), "{dialect}: {err}");
        // a json link that holds an empty shape is as old
        let mut empty = stored(&json.snapshot);
        for l in empty.tables.iter_mut().flat_map(|t| t.columns.iter_mut()).filter_map(|c| c.nested.0.as_mut()) { l.shape.clear(); }
        let err = super::nested_copy::copies(first_table(&cols.snapshot), first_table(&empty), d).unwrap_err();
        assert!(err.contains("too old"), "{dialect}: {err}");
        let err = super::plan(&json_source(dialect, &storage_types("?", "")), &shapeless).unwrap_err();
        assert!(err.contains("too old"), "{dialect}: {err}");
        let err = diff::diff(&cols.snapshot, &shapeless, &Default::default()).unwrap_err();
        assert!(err.contains("too old"), "{dialect}: {err}");
    }
}

#[test]
fn a_required_leaf_with_no_old_column_and_no_default_is_an_error() {
    for dialect in DIALECTS {
        let (cols, _) = storage_change(dialect, "?");
        let mut old = linkless(&cols.snapshot);
        old.tables[0].columns.retain(|c| c.name != "a_n");
        let err = super::plan(&json_source(dialect, &storage_types("?", "@storage(json)")), &old).unwrap_err();
        assert!(err.contains("too old") && err.contains("s.a"), "{dialect}: {err}");
    }
}

#[test]
fn a_new_subfield_with_a_default_is_filled_when_json_becomes_columns() {
    let a = "  city String\n";
    let b = "  code String @default(\"z\")\n  city String\n";
    let fills = [
        ("postgresql", "\"a_code\" = CASE WHEN jsonb_typeof(\"a\") = 'object' THEN ('z')::varchar END"),
        ("sqlite", "CASE WHEN json_type(\"s\".\"a\", '$') = 'object' THEN 'z' END"),
    ];
    for (dialect, fill) in fills {
        let json = super::plan(&json_source(dialect, &storage_types_with(a, "?", "@storage(json)")), &DbSchema::default()).unwrap();
        let cols = super::plan(&json_source(dialect, &storage_types_with(b, "?", "")), &stored(&json.snapshot)).unwrap();
        let up = sql(&cols.up).join(";\n");
        assert!(up.contains(fill), "{dialect}: {up}");
        // a required root: the same
        let json = super::plan(&json_source(dialect, &storage_types_with(a, "", "@storage(json)")), &DbSchema::default()).unwrap();
        let cols = super::plan(&json_source(dialect, &storage_types_with(b, "", "")), &stored(&json.snapshot)).unwrap();
        assert!(sql(&cols.up).join(";\n").contains(fill), "{dialect}");
    }
}

#[test]
fn the_sqlite_copy_of_a_datetime_and_a_json_leaf_matches_the_writers() {
    let a = "  city String\n  at DateTime?\n  extra Json?\n";
    let json = super::plan(&json_source("sqlite", &storage_types_with(a, "?", "@storage(json)")), &DbSchema::default()).unwrap();
    let cols = super::plan(&json_source("sqlite", &storage_types_with(a, "?", "")), &stored(&json.snapshot)).unwrap();
    let up = sql(&cols.up).join(";\n");
    // chrono `%.f`: no fraction, three, six or nine digits
    for part in ["'000000000'", "= '000000'", "= '000'"] {
        assert!(up.contains(part), "{part}: {up}");
    }
    assert!(!up.contains("000000Z") && !up.contains("'.000000'"), "{up}");
    // a JSON scalar is kept as JSON text
    assert!(up.contains("json_type(\"s\".\"a\", '$.\"extra\"')") && up.contains("\"s\".\"a\" -> '$.\"extra\"'"), "{up}");
    assert!(!up.contains("json_quote(json_extract(\"s\".\"a\", '$.\"extra\"'))"), "{up}");
}

#[test]
fn the_copy_encodes_a_leaf_with_its_new_type() {
    let types = |ty: &str, storage: &str| storage_types_with(&format!("  city String\n  n {ty}\n"), "?", storage);
    let encoded = [("postgresql", "\"a_n\"::text"), ("sqlite", "CAST(\"s\".\"a_n\" AS TEXT)")];
    for (dialect, text) in encoded {
        let cols = super::plan(&json_source(dialect, &types("Int", "")), &DbSchema::default()).unwrap();
        let json = super::plan(&json_source(dialect, &types("BigInt", "@storage(json)")), &stored(&cols.snapshot)).unwrap();
        let up = sql(&json.up).join(";\n");
        assert!(up.contains(text), "{dialect}: {up}");
    }
}

#[test]
fn a_diff_reports_a_copy_it_cannot_make_instead_of_dropping_it() {
    let (cols, json) = storage_change("postgresql", "?");
    let list = |field: &str| format!("type A {{\n  city String\n}}\n\nmodel S {{\n  id Int @id\n  {field}\n}}\n");
    let one = super::plan(&json_source("postgresql", &list("a A")), &DbSchema::default()).unwrap().snapshot;
    let many = super::plan(&json_source("postgresql", &list("a A[] @storage(json)")), &DbSchema::default()).unwrap().snapshot;
    let err = diff::diff(&one, &many, &Default::default()).unwrap_err();
    assert!(err.contains("list"), "{err}");
    assert!(diff::diff(&cols.snapshot, &json.snapshot, &Default::default()).is_ok());
}

fn expression_schema(dialect: &str, attrs: &str, extra: &str) -> Schema {
    let text = format!("model Item {{\n id Int @id\n qty Int @map(\"Qty\")\n label String @db.Text\n {extra}\n {attrs}\n}}\n");
    Schema::from_ir(crate::dsl::test_support::compile(&text, &crate::dsl::test_support::provider(dialect)).unwrap()).unwrap()
}

#[test]
fn native_adoption_preserves_snapshot_sql_and_generated_names() {
    for dialect in ["postgresql", "sqlite"] {
        let old = expression_schema(dialect, "@@check(\"((\\\"Qty\\\" > 0))\")\n @@index([sql(\"abs(\\\"Qty\\\")\")], where: raw(\"(\\\"Qty\\\" > 0)\"))", "");
        let native = "@@check(qty > 0)\n @@index([abs(qty)], where: qty > 0)";
        let next = expression_schema(dialect, native, "");
        let previous = snapshot(&old).unwrap();
        let plan = plan(&next, &previous).unwrap();
        assert!(plan.up.is_empty(), "{dialect}: {:?}", plan.up);
        assert!(plan.down.is_empty());
        assert_eq!(plan.snapshot, previous);
        let reloaded = parse_snapshot(&serde_json::to_string(&plan.snapshot).unwrap()).unwrap();
        assert!(super::plan(&next, &reloaded).unwrap().up.is_empty());
        let unrelated = expression_schema(dialect, native, "note String?");
        let changed = super::plan(&unrelated, &reloaded).unwrap();
        assert!(!changed.up.is_empty());
        assert_eq!(changed.snapshot.tables[0].checks, previous.tables[0].checks);
        assert_eq!(changed.snapshot.tables[0].indexes, previous.tables[0].indexes);
        settled(&unrelated, &changed);
        let real = expression_schema(dialect, "@@check(qty > 1)\n @@index([abs(qty)], where: qty > 1)", "note String?");
        let real = super::plan(&real, &changed.snapshot).unwrap();
        assert!(!real.up.is_empty());
        assert!(!real.down.is_empty());
    }
}

#[test]
fn adoption_requires_native_intent_unique_identity_and_equal_options() {
    for dialect in ["postgresql", "sqlite"] {
        let old = snapshot(&expression_schema(dialect, "@@check(\"(\\\"Qty\\\" > 0)\", name: \"positive\")\n @@index([sql(\"abs( \\\"Qty\\\" )\")], where: raw(\"(\\\"Qty\\\" > 0)\"))", "")).unwrap();
        let native = expression_schema(dialect, "@@check(qty > 0, name: \"positive\")\n @@index([abs(qty)], where: qty > 0)", "");
        let compatible = plan(&native, &old).unwrap();
        assert!(compatible.up.is_empty(), "{:?}", compatible.up);
        assert_eq!(compatible.snapshot, old);
        for attrs in [
            "@@check(qty > 0, name: \"renamed\")\n @@index([abs(qty)], where: qty > 0)",
            "@@check(qty >= 0, name: \"positive\")\n @@index([abs(qty)], where: qty > 0)",
            "@@check(qty > 0, name: \"positive\")\n @@index([abs(qty)], unique: true, where: qty > 0)",
            "@@check(qty > 0, name: \"positive\")\n @@index([sql(\"abs(\\\"Qty\\\")\", sort: Desc)], where: qty > 0)",
            "@@check(raw(\"\\\"Qty\\\" > 0\"), name: \"positive\")\n @@index([abs(qty)], where: qty > 0)",
        ] {
            let changed = plan(&expression_schema(dialect, attrs, ""), &old).unwrap();
            assert!(!changed.up.is_empty(), "{attrs}");
            assert!(!changed.down.is_empty(), "{attrs}");
        }
        let mut duplicate = old.clone();
        duplicate.tables[0].checks[0].name = "first".into();
        let mut second = duplicate.tables[0].checks[0].clone(); second.name = "second".into();
        duplicate.tables[0].checks.push(second);
        let next = expression_schema(dialect, "@@check(qty > 0)", "");
        assert!(!plan(&next, &duplicate).unwrap().up.is_empty());
    }
}

#[test]
fn conversion_never_collapses_literal_whitespace_or_discards_sql_syntax() {
    for dialect in ["postgresql", "sqlite"] {
        let old = expression_schema(dialect, "@@check(raw(\"label <> 'a  b'\"), name: \"label_rule\")", "");
        let old = snapshot(&old).unwrap();
        assert_eq!(old.tables[0].checks[0].expr, "label <> 'a  b'");
        let next = expression_schema(dialect, "@@check(label != \"a b\", name: \"label_rule\")", "");
        assert!(!plan(&next, &old).unwrap().up.is_empty());
        for sql in ["CAST(\"Qty\" AS INTEGER) > 0", "\"Qty\"::int > 0", "label COLLATE custom <> 'x'", "\"Qty\" = (NULL)", "mystery(\"Qty\") > 0", "\"Qty\" > 0 -- id"] {
            let ir = crate::dsl::test_support::compile("model Item {\n id Int @id\n qty Int @map(\"Qty\")\n label String @db.Text\n}", &crate::dsl::test_support::provider(dialect)).unwrap();
            assert!(crate::dsl::sql_expr::translate(&ir, "Item", crate::dsl::expr::Context::Check, sql).is_err(), "{sql}");
        }
    }
}

#[test]
fn pull_emits_checked_native_expressions_and_lossless_escapes() {
    for dialect in ["postgresql", "sqlite"] {
        let original = expression_schema(dialect, "@@check(raw(\"(\\\"Qty\\\" BETWEEN 1 AND 10) AND (label IS NOT NULL OR NOT (\\\"Qty\\\" IN (2, 3)))\"), name: \"range_rule\")\n @@check(raw(\"mystery(label) = 'it''s  odd'\"), name: \"escape_rule\")\n @@index([sql(\"abs( \\\"Qty\\\" )\")], where: raw(\"\\\"Qty\\\" > 0\"))\n @@index([sql(\"lower(label)\", sort: Desc)], name: \"sorted_label\")", "");
        let before = snapshot(&original).unwrap();
        let pulled = pull::pull(&before, &[]);
        let installed = crate::dsl::Installed { database: Some(pulled.database.clone()), ..Default::default() };
        let compiled = crate::dsl::compile_project_with(&pulled.schema, None, &installed).unwrap();
        assert!(compiled.warnings.iter().all(|w| !w.message.contains("not checked")), "{:?}", compiled.warnings);
        assert!(pulled.schema.contains(".between(1, 10)"), "{}", pulled.schema);
        assert!(pulled.schema.contains("abs(Qty)"), "{}", pulled.schema);
        assert!(pulled.schema.contains("sql(\"lower(label)\", sort: Desc)"));
        assert!(pulled.schema.contains("raw(\"mystery(label) = 'it''s  odd'\")"));
        let restored = Schema::from_ir(compiled.ir).unwrap();
        let reconciled = plan(&restored, &before).unwrap();
        assert!(reconciled.up.is_empty(), "{:?}", reconciled.up);
        assert!(reconciled.down.is_empty());
    }
}

#[test]
fn every_predicate_destination_retains_sql_across_snapshot_round_trips() {
    let cases = [
        ("@check(raw(\"(\\\"Qty\\\" >= 0)\"))", "@check(qty >= 0)", true, false),
        ("@@check(raw(\"(\\\"Qty\\\" >= 0)\"), name: \"named_check\")", "@@check(qty >= 0, name: \"named_check\")", false, false),
        ("@@index([qty], unique: true, where: raw(\"(\\\"Qty\\\" >= 0)\"))", "@@index([qty], unique: true, where: qty >= 0)", false, false),
        ("@@exclude([qty(op: \"=\")], name: \"exclusive_qty\", where: raw(\"(\\\"Qty\\\" >= 0)\"))", "@@exclude([qty(op: \"=\")], name: \"exclusive_qty\", where: qty >= 0)", false, true),
    ];
    for dialect in ["postgresql", "sqlite"] {
        for (old, new, field_check, pg_only) in cases {
            if pg_only && dialect == "sqlite" { continue; }
            let build = |attrs: &str, extra: &str| {
                if field_check {
                    let text = format!("model Item {{\n id Int @id\n qty Int @map(\"Qty\") {attrs}\n {extra}\n}}");
                    Schema::from_ir(crate::dsl::test_support::compile(&text, &crate::dsl::test_support::provider(dialect)).unwrap()).unwrap()
                } else { expression_schema(dialect, attrs, extra) }
            };
            let previous = snapshot(&build(old, "")).unwrap();
            let current = build(new, "");
            let converted = plan(&current, &previous).unwrap();
            assert!(converted.up.is_empty(), "{dialect}: {new}: {:?}", converted.up);
            assert!(converted.down.is_empty());
            assert_eq!(converted.snapshot, previous);
            let loaded = parse_snapshot(&serde_json::to_string(&converted.snapshot).unwrap()).unwrap();
            assert!(plan(&current, &loaded).unwrap().up.is_empty());
            let next = build(new, " added Int?");
            let unrelated = plan(&next, &loaded).unwrap();
            assert!(!unrelated.up.is_empty());
            assert_eq!(unrelated.snapshot.tables[0].checks, previous.tables[0].checks);
            assert_eq!(unrelated.snapshot.tables[0].indexes, previous.tables[0].indexes);
            assert_eq!(unrelated.snapshot.tables[0].exclusions, previous.tables[0].exclusions);
            settled(&next, &unrelated);
        }
    }
}

#[test]
fn sqlite_boolean_rendering_is_recognized_as_a_typed_literal() {
    let build = |check: &str| {
        let text = format!("model Flag {{\n id Int @id\n active Boolean?\n @@check({check}, name: \"flag_check\")\n}}");
        Schema::from_ir(crate::dsl::test_support::compile(&text, crate::dsl::test_support::LITE).unwrap()).unwrap()
    };
    let old = snapshot(&build("raw(\"(active = TRUE)\")")).unwrap();
    let next = plan(&build("active == true"), &old).unwrap();
    assert!(next.up.is_empty(), "{:?}", next.up);
    assert!(next.down.is_empty());
    assert_eq!(next.snapshot, old);
    assert!(!plan(&build("active == false"), &old).unwrap().up.is_empty());
}

#[test]
fn a_sql_column_key_can_adopt_a_checked_field_without_renaming_the_index() {
    for dialect in ["postgresql", "sqlite"] {
        let old = snapshot(&expression_schema(dialect, "@@index([sql(\"(\\\"Qty\\\")\")])", "")).unwrap();
        let native = expression_schema(dialect, "@@index([qty])", "");
        let converted = plan(&native, &old).unwrap();
        assert!(converted.up.is_empty(), "{:?}", converted.up);
        assert!(converted.down.is_empty());
        assert_eq!(converted.snapshot, old);
        settled(&native, &converted);
    }
}

#[test]
fn legacy_sql_layout_does_not_create_a_migration() {
    for dialect in ["postgresql", "sqlite"] {
        let source = expression_schema(dialect,
            "@@check(raw(\"\\\"Qty\\\"   >\\n 0\"))\n @@index([sql(\"abs(  \\\"Qty\\\" )\")], where: raw(\"\\\"Qty\\\"  >  0\"))", "");
        let mut legacy = snapshot(&source).unwrap();
        for table in &mut legacy.tables {
            for check in &mut table.checks { check.expr = model::normalize_ws(&check.expr); }
            for index in &mut table.indexes {
                for key in &mut index.keys { key.expr = key.expr.as_deref().map(model::normalize_ws); }
                index.where_ = index.where_.as_deref().map(model::normalize_ws);
            }
        }
        let legacy = parse_snapshot(&serde_json::to_string(&legacy).unwrap()).unwrap();
        let result = plan(&source, &legacy).unwrap();
        assert!(result.up.is_empty(), "{dialect}: {:?}", result.up);
        assert!(result.down.is_empty());
        assert_eq!(result.snapshot, legacy);
    }
}

#[test]
fn adoption_respects_dialect_predicate_precedence() {
    for (dialect, raw, native) in [
        ("postgresql", "TRUE = 1 IN (1)", "true == (1).in_([1])"),
        ("postgresql", "TRUE = 1 BETWEEN 0 AND 2", "true == (1).between(0, 2)"),
        ("postgresql", "TRUE = FALSE IS NULL", "(true == false) == null"),
    ] {
        let old = snapshot(&expression_schema(dialect, &format!("@@check(raw({}), name: \"rule\")", serde_json::to_string(raw).unwrap()), "")).unwrap();
        let next = expression_schema(dialect, &format!("@@check({native}, name: \"rule\")"), "");
        let result = plan(&next, &old).unwrap();
        assert!(result.up.is_empty(), "{dialect}: {raw}: {:?}", result.up);
        assert_eq!(result.snapshot, old);
    }
}

#[test]
fn ambiguous_generated_candidates_cannot_adopt_a_native_check() {
    for dialect in ["postgresql", "sqlite"] {
        let before = expression_schema(dialect, "@@check(raw(\"(\\\"Qty\\\" > 0)\"))\n @@check(raw(\"((\\\"Qty\\\" > 0))\"))", "");
        let old = snapshot(&before).unwrap();
        let native = expression_schema(dialect, "@@check(qty > 0)", "");
        let result = plan(&native, &old).unwrap();
        assert!(!result.up.is_empty());
        assert_ne!(result.snapshot.tables[0].checks[0].name, old.tables[0].checks[0].name);
        assert_ne!(result.snapshot.tables[0].checks[0].name, old.tables[0].checks[1].name);
    }
}

#[test]
fn unsupported_sql_and_different_mapped_columns_keep_real_migrations() {
    for dialect in ["postgresql", "sqlite"] {
        for raw in ["CAST(\"Qty\" AS INTEGER) > 0", "mystery(\"Qty\") > 0", "id > 0"] {
            let before = expression_schema(dialect, &format!("@@check(raw({}), name: \"rule\")", serde_json::to_string(raw).unwrap()), "");
            let old = snapshot(&before).unwrap();
            let native = expression_schema(dialect, "@@check(qty > 0, name: \"rule\")", "");
            let result = plan(&native, &old).unwrap();
            assert!(!result.up.is_empty(), "{raw}");
            assert!(!result.down.is_empty());
        }
    }
}

#[test]
fn pull_retains_cast_operator_and_predicate_fallbacks() {
    let source = expression_schema("postgresql", r#"
 @@check(raw("CAST(\"Qty\" AS INTEGER) > 0"), name: "cast_rule")
 @@check(raw("label ~~ 'x%'"), name: "operator_rule")
 @@index([qty], where: raw("mystery(\"Qty\") > 0"))
 @@exclude([sql("abs(\"Qty\")", op: "=")], name: "exclusive")
 "#, "");
    let old = snapshot(&source).unwrap();
    let result = pull::pull(&old, &[]);
    assert!(result.schema.contains("raw(\"CAST("), "{}", result.schema);
    assert!(result.schema.contains("raw(\"label ~~ 'x%'\")"), "{}", result.schema);
    assert!(result.schema.contains("where: raw("), "{}", result.schema);
    assert!(result.schema.contains("sql(\"abs("), "{}", result.schema);
    assert!(result.schema.contains("op: \"=\""), "{}", result.schema);
    let schema = Schema::from_ir(crate::dsl::compile(&result.schema, None).unwrap()).unwrap();
    assert!(plan(&schema, &old).unwrap().up.is_empty());
}

fn destructive(kind: DestructiveKind, table: &str, column: Option<&str>) -> Destructive {
    Destructive { kind, table: table.into(), column: column.map(String::from) }
}

#[test]
fn only_data_losing_ops_are_destructive() {
    let (t, c) = ("post".to_string(), "body".to_string());
    let alter = |from: &str, to: &str| Op::AlterColumnType { table: t.clone(), column: c.clone(), from: from.into(), to: to.into() };
    assert_eq!(Op::DropTable { table: t.clone() }.destructive(), Some(destructive(DestructiveKind::DropTable, "post", None)));
    assert_eq!(Op::DropColumn { table: t.clone(), column: c.clone(), generated: false }.destructive(), Some(destructive(DestructiveKind::DropColumn, "post", Some("body"))));
    assert_eq!(alter("text", "integer").destructive(), Some(destructive(DestructiveKind::AlterType, "post", Some("body"))));
    assert_eq!(alter("integer", "bigint").destructive(), None);
    let quiet = [
        Op::RenameTable { from: t.clone(), to: "article".into() },
        Op::RenameColumn { table: t.clone(), from: c.clone(), to: "text".into() },
        Op::SetNotNull { table: t.clone(), column: c.clone() },
        Op::DropNotNull { table: t.clone(), column: c.clone() },
        Op::SetDefault { table: t.clone(), column: c.clone(), default: "1".into() },
        Op::DropDefault { table: t.clone(), column: c.clone() },
        Op::DropConstraint { table: t.clone(), name: "k".into() },
        Op::DropIndex { name: "i".into() },
        Op::DropTrigger { table: t.clone(), name: "g".into() },
        Op::CopyColumns { table: t.clone(), sets: vec![] },
        Op::DropExtension(crate::migrate::model::Extension { name: "x".into(), schema: None, version: None }),
        Op::CommentOnTable { table: t, comment: None },
    ];
    for op in quiet {
        assert_eq!(op.destructive(), None, "{op:?}");
    }
}

#[test]
fn widening_type_changes_are_not_destructive() {
    for (from, to) in [
        ("integer", "bigint"),
        ("int", "bigint"),
        ("int4", "int8"),
        ("int4", "bigint"),
        ("integer", "int8"),
        ("varchar(10)", "text"),
        ("character varying(10)", "varchar"),
        ("character varying(10)", "character varying(20)"),
        ("varchar(10)", "varchar(11)"),
        ("varchar(10)", "VARCHAR( 255 )"),
        ("numeric(8,2)", "numeric(10,2)"),
        ("decimal(8)", "numeric(9)"),
    ] {
        assert!(diff::widens(from, to), "{from} -> {to}");
    }
    for (from, to) in [
        ("bigint", "integer"),
        ("text", "varchar(10)"),
        ("text", "varchar"),
        ("varchar", "text"),
        ("varchar(10)", "varchar(10)"),
        ("varchar(10)", "varchar(9)"),
        ("numeric(10,2)", "numeric(8,2)"),
        ("numeric(8,2)", "numeric(10,3)"),
        ("numeric(8,2)", "numeric"),
        ("numeric", "numeric(10,2)"),
        ("integer", "text"),
        ("integer[]", "bigint[]"),
        ("varchar(x)", "text"),
        ("mystery", "bigint"),
    ] {
        assert!(!diff::widens(from, to), "{from} -> {to}");
    }
}

fn generated_schema(dialect: &str, fields: &str) -> Schema {
    let text = format!("model Line {{\n id Int @id\n quantity Int\n price Int\n {fields}\n}}\n");
    Schema::from_ir(crate::dsl::test_support::compile(&text, &crate::dsl::test_support::provider(dialect)).unwrap()).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn a_generated_column_is_stored_or_virtual_in_the_create_table_ddl() {
    for (dialect, quote) in [("postgresql", "\"total\" integer GENERATED ALWAYS AS (quantity * price) STORED NOT NULL"), ("sqlite", "\"total\" INTEGER NOT NULL GENERATED ALWAYS AS (quantity * price) STORED")] {
        let s = generated_schema(dialect, "total Int @generated(quantity * price)");
        let plan = super::plan(&s, &DbSchema::default()).unwrap();
        let ddl = &plan.up[0].sql;
        assert!(ddl.contains(quote), "{dialect}: {ddl}");
        assert!(!ddl.contains("DEFAULT"), "{dialect}: {ddl}");
        settled(&s, &plan);
    }
    let s = generated_schema("sqlite", "total Int @generated(quantity * price, stored: false)");
    let ddl = &super::plan(&s, &DbSchema::default()).unwrap().up[0].sql;
    assert!(ddl.contains("GENERATED ALWAYS AS (quantity * price) VIRTUAL"), "{ddl}");
}

#[test]
fn a_changed_generated_expression_drops_and_adds_the_column_on_postgres() {
    let v1 = generated_schema("postgresql", "total Int @generated(quantity * price)");
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = generated_schema("postgresql", "total Int @generated(quantity + price)");
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(
        sql(&p2.up),
        vec![
            "ALTER TABLE \"line\" DROP COLUMN \"total\"",
            "ALTER TABLE \"line\" ADD COLUMN \"total\" integer GENERATED ALWAYS AS (quantity + price) STORED NOT NULL",
        ]
    );
    assert_eq!(
        sql(&p2.down),
        vec![
            "ALTER TABLE \"line\" DROP COLUMN \"total\"",
            "ALTER TABLE \"line\" ADD COLUMN \"total\" integer GENERATED ALWAYS AS (quantity * price) STORED NOT NULL",
        ]
    );
    settled(&v2, &p2);
}

#[test]
fn a_new_generated_column_is_added_after_a_type_change_it_reads() {
    let v1 = generated_schema("postgresql", "");
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = generated_schema("postgresql", "total Int @generated(quantity * price)");
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    assert_eq!(sql(&p2.up), vec!["ALTER TABLE \"line\" ADD COLUMN \"total\" integer GENERATED ALWAYS AS (quantity * price) STORED NOT NULL"]);
    assert_eq!(sql(&p2.down), vec!["ALTER TABLE \"line\" DROP COLUMN \"total\""]);
    // a type change under an unchanged generated column drops it first and adds it last
    let base = |ty: &str| format!("note String?\n total Int @generated(quantity * price)\n extra {ty}");
    let a = generated_schema("postgresql", &base("Int"));
    let pa = super::plan(&a, &DbSchema::default()).unwrap();
    let b = generated_schema("postgresql", &base("BigInt"));
    let pb = super::plan(&b, &pa.snapshot).unwrap();
    let up = sql(&pb.up);
    assert_eq!(up.first(), Some(&"ALTER TABLE \"line\" DROP COLUMN \"total\""), "{up:?}");
    assert!(up.last().unwrap().contains("ADD COLUMN \"total\""), "{up:?}");
    settled(&b, &pb);
}

#[test]
fn a_recreated_generated_column_gets_its_unique_and_index_back_on_postgres() {
    let body = |expr: &str| format!("total Int @generated({expr}) @unique\n @@index([total, price])");
    let v1 = generated_schema("postgresql", &body("quantity * price"));
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = generated_schema("postgresql", &body("quantity + price"));
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    let up = sql(&p2.up);
    let pos = |needle: &str| up.iter().position(|s| s.contains(needle)).unwrap_or_else(|| panic!("{needle}: {up:?}"));
    // the unique and the index go before the column, and come back after it
    assert!(pos("DROP CONSTRAINT") < pos("DROP COLUMN"), "{up:?}");
    assert!(pos("DROP INDEX") < pos("DROP COLUMN"), "{up:?}");
    assert!(pos("ADD COLUMN") < pos("ADD CONSTRAINT"), "{up:?}");
    assert!(pos("ADD COLUMN") < pos("CREATE INDEX"), "{up:?}");
    settled(&v2, &p2);
    // the same holds for the down plan
    let down = sql(&p2.down);
    assert!(down.iter().any(|s| s.contains("ADD CONSTRAINT")) && down.iter().any(|s| s.contains("CREATE INDEX")), "{down:?}");
}

#[test]
fn a_recreated_generated_column_gets_its_unique_and_index_back_after_a_type_change() {
    let body = |ty: &str| format!("total Int @generated(quantity * price) @unique\n extra {ty}\n @@index([total, price])");
    let a = generated_schema("postgresql", &body("Int"));
    let pa = super::plan(&a, &DbSchema::default()).unwrap();
    let b = generated_schema("postgresql", &body("BigInt"));
    let pb = super::plan(&b, &pa.snapshot).unwrap();
    let up = sql(&pb.up);
    assert!(up.iter().any(|s| s.contains("DROP INDEX")) && up.iter().any(|s| s.contains("CREATE INDEX")), "{up:?}");
    assert!(up.iter().any(|s| s.contains("DROP CONSTRAINT")) && up.iter().any(|s| s.contains("ADD CONSTRAINT")), "{up:?}");
    settled(&b, &pb);
}

#[test]
fn sqlite_keeps_the_unique_and_index_of_a_rebuilt_generated_column() {
    let body = |expr: &str| format!("total Int @generated({expr}) @unique\n @@index([total, price])");
    let v1 = generated_schema("sqlite", &body("quantity * price"));
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = generated_schema("sqlite", &body("quantity + price"));
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    let all = sql(&p2.up).join("\n");
    assert!(all.contains("CREATE UNIQUE INDEX") || all.contains("UNIQUE"), "{all}");
    assert!(all.contains("CREATE INDEX"), "{all}");
    settled(&v2, &p2);
}

#[test]
fn dropping_a_generated_column_is_not_destructive_but_dropping_a_plain_one_is() {
    for dialect in ["postgresql", "sqlite"] {
        let g = |expr: &str| generated_schema(dialect, &format!("total Int @generated({expr})"));
        let p1 = super::plan(&g("quantity * price"), &DbSchema::default()).unwrap();
        // a changed expression, and a removed generated column
        let p2 = super::plan(&g("quantity + price"), &p1.snapshot).unwrap();
        assert!(p2.up.iter().all(|s| s.destructive.is_empty()), "{dialect}: {:?}", p2.up);
        let none = generated_schema(dialect, "");
        let p3 = super::plan(&none, &p1.snapshot).unwrap();
        assert!(p3.up.iter().all(|s| s.destructive.is_empty()), "{dialect}: {:?}", p3.up);
        // a plain column that stops existing still loses data
        let plain = generated_schema(dialect, "total Int");
        let q1 = super::plan(&plain, &DbSchema::default()).unwrap();
        let q2 = super::plan(&none, &q1.snapshot).unwrap();
        assert!(q2.up.iter().any(|s| !s.destructive.is_empty()), "{dialect}: {:?}", q2.up);
        // a plain column that becomes generated is rebuilt, and its values are lost
        let q3 = super::plan(&g("quantity * price"), &q1.snapshot).unwrap();
        if dialect == "postgresql" {
            assert!(q3.up.iter().any(|s| !s.destructive.is_empty()), "{:?}", q3.up);
        }
    }
}

#[test]
fn postgres_refuses_to_turn_a_generated_column_into_a_plain_one() {
    let v1 = generated_schema("postgresql", "total Int @generated(quantity * price)");
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = generated_schema("postgresql", "total Int");
    let err = super::plan(&v2, &p1.snapshot).unwrap_err().to_string();
    assert!(err.contains("generated column into a plain one"), "{err}");
    // SQLite rebuilds the table and keeps the values
    let s1 = generated_schema("sqlite", "total Int @generated(quantity * price)");
    let ps1 = super::plan(&s1, &DbSchema::default()).unwrap();
    let s2 = generated_schema("sqlite", "total Int");
    super::plan(&s2, &ps1.snapshot).unwrap();
}

#[test]
fn sqlite_rebuilds_for_a_generated_column_and_copies_only_plain_columns() {
    let v1 = generated_schema("sqlite", "total Int @generated(quantity * price)");
    let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
    let v2 = generated_schema("sqlite", "total Int @generated(quantity + price)\n note String?");
    let p2 = super::plan(&v2, &p1.snapshot).unwrap();
    let all = p2.up.iter().map(|s| s.sql.as_str()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("CREATE TABLE \"__orm_new_line\""), "{all}");
    assert!(all.contains("GENERATED ALWAYS AS (quantity + price) STORED"), "{all}");
    assert!(all.contains("INSERT INTO \"__orm_new_line\" (\"id\", \"quantity\", \"price\", \"note\") SELECT \"line\".\"id\", \"line\".\"quantity\", \"line\".\"price\", NULL FROM \"line\""), "{all}");
    assert!(!all.contains("(\"id\", \"quantity\", \"price\", \"total\""), "{all}");
    settled(&v2, &p2);
    // a plain column that becomes generated is rebuilt too, and is not copied
    let v3 = generated_schema("sqlite", "total Int");
    let p3 = super::plan(&v3, &DbSchema::default()).unwrap();
    let v4 = generated_schema("sqlite", "total Int @generated(quantity * price)");
    let p4 = super::plan(&v4, &p3.snapshot).unwrap();
    let all = p4.up.iter().map(|s| s.sql.as_str()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("INSERT INTO \"__orm_new_line\" (\"id\", \"quantity\", \"price\") SELECT"), "{all}");
}

// -- online (concurrent) generation -------------------------------------------------------

use super::logical::{self, LOp, State};

fn state(ir: Value) -> State {
    logical::normalize(&serde_json::from_value::<SchemaIr>(ir).unwrap()).unwrap()
}

fn labels(ops: &[ops::Operation]) -> Vec<String> {
    ops.iter()
        .map(|o| {
            let label = match &o.kind {
                ops::OpKind::Logical(LOp::AddIndex { index, .. }) => format!("create {}", index["name"].as_str().unwrap_or("?")),
                ops::OpKind::Logical(LOp::RemoveIndex { index, .. }) => format!("drop {}", index["name"].as_str().unwrap_or("?")),
                ops::OpKind::Logical(LOp::AddConstraint { constraint, .. }) => format!("add {}", constraint["name"].as_str().unwrap_or("?")),
                _ => "op".to_owned(),
            };
            if o.atomic { label } else { format!("{label} (outside)") }
        })
        .collect()
}

fn views() -> Value {
    field("views", "int")
}

fn title_index(name: &str) -> Value {
    json!({"name": name, "columns": [{"field": "title"}]})
}

fn posts_v1() -> State {
    state(blog(vec![], json!({})))
}

fn plain(previous: &State, next: &State) -> Vec<ops::Operation> {
    logical::diff(previous, next, &Default::default()).into_iter().map(ops::Operation::logical).collect()
}

fn online(previous: &State, next: &State) -> Vec<ops::Operation> {
    online::online_operations(previous, logical::diff(previous, next, &Default::default()))
}

/// The operations replayed on `previous` reach `next`.
fn reaches(previous: &State, next: &State, operations: &[ops::Operation]) {
    let reached = logical::replay_operations(previous.clone(), operations);
    assert_eq!(logical::canonical(&reached), logical::canonical(next));
}

#[test]
fn online_moves_a_new_index_of_an_existing_table_outside_the_transaction() {
    let v1 = posts_v1();
    let v2 = state(blog(vec![views()], json!({"indexes": [title_index("posts_title_idx")]})));
    let operations = online(&v1, &v2);
    assert_eq!(labels(&operations), ["op", "create posts_title_idx (outside)"]);
    reaches(&v1, &v2, &operations);
}

#[test]
fn online_moves_a_dropped_index_before_the_main_operations() {
    let v1 = state(blog(vec![], json!({"indexes": [title_index("posts_title_idx")]})));
    let v2 = state(blog(vec![views()], json!({})));
    let operations = online(&v1, &v2);
    assert_eq!(labels(&operations), ["drop posts_title_idx (outside)", "op"]);
    reaches(&v1, &v2, &operations);
}

#[test]
fn online_changes_an_index_definition_as_drop_then_create() {
    let v1 = state(blog(vec![], json!({"indexes": [title_index("p_title")]})));
    let v2 = state(blog(vec![], json!({"indexes": [{"name": "p_title", "columns": [{"field": "title"}, {"field": "id"}]}]})));
    let operations = online(&v1, &v2);
    assert_eq!(labels(&operations), ["drop p_title (outside)", "create p_title (outside)"]);
    reaches(&v1, &v2, &operations);
}

#[test]
fn online_adds_a_check_constraint_in_the_main_group() {
    let v1 = state(blog(vec![views()], json!({})));
    let v2 = state(blog(vec![views()], json!({"constraints": [{"kind": "check", "name": "views_positive", "expr": "views >= 0"}]})));
    let operations = online(&v1, &v2);
    assert_eq!(operations, plain(&v1, &v2));
    assert!(operations.iter().all(|o| o.atomic), "{:?}", labels(&operations));
    reaches(&v1, &v2, &operations);
}

#[test]
fn online_leaves_a_new_model_and_a_unique_index_alone() {
    let new_model = state(blog(vec![], json!({"indexes": [title_index("posts_title_idx")]})));
    assert_eq!(online(&State::default(), &new_model), plain(&State::default(), &new_model));

    let v1 = posts_v1();
    let unique = state(blog(vec![], json!({"indexes": [{"name": "posts_title_key", "columns": [{"field": "title"}], "unique": true}]})));
    assert_eq!(online(&v1, &unique), plain(&v1, &unique));
}

fn partitioned_posts(post: Value) -> State {
    let mut ir = blog(vec![], post);
    ir["models"][1]["partition"] = json!({"strategy": "range", "keys": [{"field": "id"}]});
    state(ir)
}

#[test]
fn online_keeps_an_index_of_a_partitioned_model_in_the_transaction() {
    let v1 = partitioned_posts(json!({}));
    let indexed = partitioned_posts(json!({"indexes": [title_index("posts_title_idx")]}));
    let operations = online(&v1, &indexed);
    assert_eq!(labels(&operations), ["create posts_title_idx"]);
    let operations = online(&indexed, &v1);
    assert_eq!(labels(&operations), ["drop posts_title_idx"]);
}

#[test]
fn online_follows_a_renamed_model_to_the_model_it_was() {
    let v1 = partitioned_posts(json!({}));
    let operations = online::online_operations(
        &v1,
        vec![LOp::RenameModel { from: "Post".into(), to: "Entry".into() }, LOp::AddIndex { model: "Entry".into(), index: title_index("posts_title_idx") }],
    );
    assert!(operations.iter().all(|o| o.atomic), "a partitioned model keeps its index in the transaction");
}

#[test]
fn online_gives_the_plain_operations_when_nothing_moves() {
    let v1 = posts_v1();
    let v2 = state(blog(vec![views()], json!({})));
    assert_eq!(online(&v1, &v2), plain(&v1, &v2));
    assert!(online(&v2, &v2).is_empty(), "no change, no operation");
}

#[test]
fn online_orders_the_drops_the_main_operations_and_the_builds() {
    let v1 = state(blog(vec![], json!({"indexes": [title_index("old_idx")]})));
    let v2 = state(blog(
        vec![views()],
        json!({"indexes": [{"name": "a_idx", "columns": [{"field": "views"}]}, {"name": "b_idx", "columns": [{"field": "title"}, {"field": "views"}]}],
               "constraints": [{"kind": "check", "name": "views_positive", "expr": "views >= 0"}]}),
    ));
    let operations = online(&v1, &v2);
    assert_eq!(
        labels(&operations),
        ["drop old_idx (outside)", "op", "add views_positive", "create a_idx (outside)", "create b_idx (outside)"]
    );
    reaches(&v1, &v2, &operations);
}

fn view(name: &str, body: &str, extra: Value) -> Value {
    let mut v = json!({"name": name, "table": name.to_lowercase(), "fields": [id(), field("title", "text")],
        "sql_view": {"body": body, "depends_on": []}});
    if let (Value::Object(v), Value::Object(extra)) = (&mut v, extra) {
        for (k, e) in extra {
            if k == "sql_view" {
                v.get_mut("sql_view").unwrap().as_object_mut().unwrap().extend(e.as_object().unwrap().clone());
            } else {
                v.insert(k, e);
            }
        }
    }
    v
}

fn with_views(dialect: &str, title_ty: &str, views: Vec<Value>) -> Schema {
    let mut models = vec![json!({"name": "Post", "table": "posts", "fields": [id(), field("title", title_ty)]})];
    models.extend(views);
    schema(json!({"dialect": dialect, "models": models}))
}

fn plan_between(a: &Schema, b: &Schema) -> MigrationPlan {
    super::plan(b, &snapshot(a).unwrap()).unwrap()
}

const BODY: &str = "SELECT id, title FROM posts";

#[test]
fn a_new_view_is_created_last_and_dropped_first() {
    let s = with_views("postgres", "text", vec![view("Titles", BODY, json!({}))]);
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert!(up[0].starts_with("CREATE TABLE \"posts\""));
    assert_eq!(up[1], format!("CREATE VIEW \"titles\" AS\n{BODY}"));
    assert_eq!(up.len(), 2, "a view has no table");
    assert_eq!(sql(&plan.down), vec!["DROP VIEW \"titles\"", "DROP TABLE \"posts\""]);
    assert_eq!(plan.snapshot.version, 5);
    settled(&s, &plan);
    let parsed = parse_snapshot(&serde_json::to_string(&plan.snapshot).unwrap()).unwrap();
    assert!(parsed.views.iter().all(|v| v.columns.is_empty()), "a snapshot does not keep view columns");
    let mut kept = plan.snapshot.clone();
    kept.views.iter_mut().for_each(|v| v.columns.clear());
    assert_eq!(parsed, kept);
}

#[test]
fn a_changed_body_drops_and_creates_without_or_replace() {
    let a = with_views("postgres", "text", vec![view("Titles", BODY, json!({}))]);
    let b = with_views("postgres", "text", vec![view("Titles", "SELECT id, title::int AS title FROM posts", json!({}))]);
    let plan = plan_between(&a, &b);
    let up = sql(&plan.up);
    assert_eq!(up[0], "DROP VIEW \"titles\"");
    assert!(up[1].starts_with("CREATE VIEW \"titles\" AS") && !up[1].contains("OR REPLACE"));
    assert_eq!(up.len(), 2);
    assert_eq!(sql(&plan.down)[0], "DROP VIEW \"titles\"");
    assert!(sql(&plan.down)[1].ends_with(BODY));
}

#[test]
fn a_table_change_drops_a_plain_view_before_it_and_creates_it_after() {
    let a = with_views("postgres", "text", vec![view("Titles", BODY, json!({}))]);
    let b = with_views("postgres", "int", vec![view("Titles", BODY, json!({}))]);
    let up = plan_between(&a, &b).up;
    let up = sql(&up);
    assert_eq!(up.len(), 3, "{up:?}");
    assert_eq!(up[0], "DROP VIEW \"titles\"");
    assert!(up[1].starts_with("ALTER TABLE \"posts\" ALTER COLUMN \"title\" TYPE"));
    assert!(up[2].starts_with("CREATE VIEW \"titles\""));
}

#[test]
fn an_unchanged_view_stays_when_no_table_changes() {
    let a = with_views("postgres", "text", vec![view("Titles", BODY, json!({}))]);
    let b = with_views("postgres", "text", vec![view("Titles", BODY, json!({})), view("Other", "SELECT id, title FROM posts WHERE id > 1", json!({}))]);
    let up = plan_between(&a, &b).up;
    assert_eq!(up.len(), 1);
    assert!(up[0].sql.starts_with("CREATE VIEW \"other\""));
}

#[test]
fn depends_on_orders_creates_and_reverses_drops() {
    let s = with_views("postgres", "text", vec![
        view("B", "SELECT id, title FROM a", json!({"sql_view": {"depends_on": ["A"]}})),
        view("A", BODY, json!({})),
    ]);
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert!(up[1].starts_with("CREATE VIEW \"a\"") && up[2].starts_with("CREATE VIEW \"b\""), "{up:?}");
    assert_eq!(&sql(&plan.down)[..2], ["DROP VIEW \"b\"", "DROP VIEW \"a\""]);
    // A body change of A drops B first and brings it back after A.
    let changed = with_views("postgres", "text", vec![
        view("B", "SELECT id, title FROM a", json!({"sql_view": {"depends_on": ["A"]}})),
        view("A", "SELECT id, title FROM posts WHERE id > 0", json!({})),
    ]);
    let up = plan_between(&s, &changed).up;
    let up = sql(&up);
    assert_eq!(up.len(), 4, "{up:?}");
    assert_eq!((up[0], up[1]), ("DROP VIEW \"b\"", "DROP VIEW \"a\""));
    assert!(up[2].starts_with("CREATE VIEW \"a\"") && up[3].starts_with("CREATE VIEW \"b\""));
}

fn matview(name: &str, body: &str, extra: Value) -> Value {
    let mut extra = extra;
    extra.as_object_mut().unwrap().entry("sql_view").or_insert(json!({})).as_object_mut().unwrap().insert("materialized".into(), json!(true));
    view(name, body, extra)
}

fn indexed_again() -> Value {
    json!({"indexes": [{"name": "totals_title_idx", "columns": [{"field": "title"}]}]})
}

#[test]
fn a_materialized_view_gets_its_indexes_and_stays_on_a_table_change() {
    let indexed = json!({"indexes": [{"name": "totals_title_idx", "columns": [{"field": "title"}]}]});
    let a = with_views("postgres", "text", vec![matview("Totals", BODY, indexed.clone())]);
    let plan = super::plan(&a, &DbSchema::default()).unwrap();
    let up = sql(&plan.up);
    assert_eq!(up[1], format!("CREATE MATERIALIZED VIEW \"totals\" AS\n{BODY}"));
    assert!(up[2].starts_with("CREATE INDEX \"totals_title_idx\" ON \"totals\""), "{up:?}");
    assert!(plan.up[1].warning.as_deref().unwrap().contains("materialized view totals is filled"));
    assert_eq!(sql(&plan.down)[0], "DROP MATERIALIZED VIEW \"totals\"");
    settled(&a, &plan);
    // A table change leaves the materialized view alone: PostgreSQL refuses a step that it blocks.
    let b = with_views("postgres", "text", vec![matview("Totals", BODY, indexed)]);
    let c = schema(json!({"models": [
        {"name": "Post", "table": "posts", "fields": [id(), field("title", "text"), field("extra", "text")]},
        matview("Totals", BODY, indexed_again()),
    ]}));
    let up = plan_between(&b, &c).up;
    assert!(up.iter().all(|s| !s.sql.contains("totals")), "{:?}", sql(&up));
    // A new index on a kept materialized view is only an index step.
    let d = with_views("postgres", "text", vec![matview("Totals", BODY, json!({"indexes": [{"name": "totals_id_idx", "columns": [{"field": "id"}]}]}))]);
    let up = plan_between(&b, &d).up;
    assert_eq!(sql(&up).len(), 2, "{:?}", sql(&up));
    assert!(up[0].sql.starts_with("DROP INDEX \"totals_title_idx\"") && up[1].sql.starts_with("CREATE INDEX \"totals_id_idx\""));
}

#[test]
fn a_view_that_a_materialized_view_reads_drops_after_its_dependant() {
    let mk = |ty: &str| with_views("postgres", ty, vec![
        view("Plain", BODY, json!({})),
        matview("Totals", "SELECT id, title FROM plain", json!({"sql_view": {"depends_on": ["Plain"]}})),
    ]);
    let up = plan_between(&mk("text"), &mk("int")).up;
    let up = sql(&up);
    assert_eq!((up[0], up[1]), ("DROP MATERIALIZED VIEW \"totals\"", "DROP VIEW \"plain\""), "{up:?}");
    assert!(up[3].starts_with("CREATE VIEW \"plain\"") && up[4].starts_with("CREATE MATERIALIZED VIEW \"totals\""), "{up:?}");
}

#[test]
fn create_all_and_drop_all_cover_views() {
    let s = with_views("postgres", "text", vec![view("Titles", BODY, json!({})), matview("Totals", BODY, json!({}))]);
    let all = create_all(&s).unwrap();
    assert!(all[1].starts_with("CREATE OR REPLACE VIEW \"titles\"") && all[2].starts_with("CREATE MATERIALIZED VIEW IF NOT EXISTS \"totals\""), "{all:?}");
    let drops = drop_all(&s).unwrap();
    assert_eq!(&drops[..2], ["DROP MATERIALIZED VIEW IF EXISTS \"totals\" CASCADE", "DROP VIEW IF EXISTS \"titles\" CASCADE"]);
    let lite = with_views("sqlite", "text", vec![view("Titles", BODY, json!({}))]);
    assert!(create_all(&lite).unwrap().last().unwrap().starts_with("CREATE VIEW IF NOT EXISTS \"titles\""));
    assert_eq!(drop_all(&lite).unwrap(), ["DROP VIEW IF EXISTS \"titles\"", "DROP TABLE IF EXISTS \"posts\""]);
}

#[test]
fn a_sqlite_rebuild_drops_the_views_first_and_creates_them_last() {
    let a = with_views("sqlite", "text", vec![view("Titles", BODY, json!({}))]);
    let b = with_views("sqlite", "int", vec![view("Titles", BODY, json!({}))]);
    let plan = plan_between(&a, &b);
    assert_eq!(plan.up.len(), 1);
    let up = plan.up[0].sql.split(";\n").collect::<Vec<_>>();
    let at = |needle: &str| up.iter().position(|s| s.starts_with(needle)).unwrap_or_else(|| panic!("{needle} in {up:?}"));
    assert!(at("DROP VIEW \"titles\"") < at("CREATE TABLE \"__orm_new_posts\""));
    assert!(at("DROP VIEW \"titles\"") < at("DROP TABLE \"posts\""));
    assert!(at("ALTER TABLE \"__orm_new_posts\" RENAME TO") < at("CREATE VIEW \"titles\""));
    assert!(plan.up[0].sql.contains("monorm_unmanaged_view") && plan.up[0].sql.contains("name NOT IN ('titles')"));
    // Only the view changed: no rebuild.
    let c = with_views("sqlite", "int", vec![view("Titles", "SELECT id FROM posts", json!({}))]);
    let up = plan_between(&b, &c).up;
    assert_eq!(sql(&up), vec!["DROP VIEW \"titles\"", "CREATE VIEW \"titles\" AS\nSELECT id FROM posts"]);
}


#[test]
fn pull_writes_a_view_block_and_a_sidecar_that_compile_back_to_the_snapshot() {
    use std::{collections::BTreeMap, path::PathBuf};
    let source = "model Item {\n  id Int @id\n  qty Int\n}\n\nview Stocked {\n  id Int @id\n  qty Int\n}\n\nview Summary {\n  id Int @id\n  @@materialized\n  @@depends_on([Stocked])\n  @@index([id], unique: true)\n}\n";
    let bodies = BTreeMap::from([
        (PathBuf::from("views/public/Stocked.sql"), "SELECT id, qty FROM item WHERE qty > 0".to_owned()),
        (PathBuf::from("views/public/Summary.sql"), "SELECT id FROM stocked".to_owned()),
    ]);
    let (_, s) = crate::dsl::compile_with_overrides(source, None, &bodies).and_then(crate::dsl::check).unwrap();
    let snap = snapshot(&s).unwrap();
    let pulled = pull::pull(&snap, &[]);
    assert!(pulled.schema.contains("view Summary {") && pulled.schema.contains("@@depends_on([Stocked])"), "{}", pulled.schema);
    assert_eq!(pulled.views.keys().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(), ["views/public/Stocked.sql", "views/public/Summary.sql"]);
    assert_eq!(pulled.views[&PathBuf::from("views/public/Stocked.sql")].trim(), "SELECT id, qty FROM item WHERE qty > 0");
    let (_, again) = crate::dsl::compile_with_overrides(&pulled.schema, None, &pulled.views).and_then(crate::dsl::check).unwrap();
    assert_eq!(snapshot(&again).unwrap().views, snap.views);
}

#[test]
fn refresh_renders_only_for_a_materialized_view_on_postgres() {
    let pg = with_views("postgres", "text", vec![matview("Totals", BODY, json!({})), view("Titles", BODY, json!({}))]);
    assert_eq!(super::refresh_statement(&pg, "Totals", false).unwrap(), "REFRESH MATERIALIZED VIEW \"totals\"");
    assert_eq!(super::refresh_statement(&pg, "Totals", true).unwrap(), "REFRESH MATERIALIZED VIEW CONCURRENTLY \"totals\"");
    assert!(super::refresh_statement(&pg, "Titles", false).unwrap_err().contains("plain view"));
    assert!(super::refresh_statement(&pg, "Post", false).unwrap_err().contains("not a view"));
    let lite = with_views("sqlite", "text", vec![view("Titles", BODY, json!({}))]);
    assert!(super::refresh_statement(&lite, "Titles", false).unwrap_err().contains("SQLite"));
}

fn replacing_rule() -> Schema {
    schema(blog(vec![], json!({
        "triggers": [{"name": "soft_delete", "timing": "before", "events": ["delete"], "body": "BEGIN RETURN OLD; END;", "replaces_rule": "posts_soft_delete"}],
    })))
}

#[test]
fn the_baseline_form_holds_the_rule_and_leaves_its_replacement_out() {
    let baseline = baseline_snapshot(&replacing_rule()).unwrap();
    let posts = baseline.tables.iter().find(|t| t.name == "posts").unwrap();
    assert_eq!(posts.rules, vec!["posts_soft_delete".to_owned()]);
    assert!(posts.triggers.is_empty());
}

#[test]
fn the_first_migration_after_the_baseline_drops_the_rule_before_the_trigger() {
    let s = replacing_rule();
    let baseline = baseline_snapshot(&s).unwrap();
    let plan = super::plan(&s, &baseline).unwrap();
    let up = sql(&plan.up);
    let drop = up.iter().position(|q| *q == "DROP RULE IF EXISTS \"posts_soft_delete\" ON \"posts\"").expect("the rule is dropped");
    let create = up.iter().position(|q| q.starts_with("CREATE TRIGGER \"soft_delete\"")).expect("the trigger is created");
    assert!(drop < create, "{up:?}");
    // the down does not recreate the rule; it says so
    let down = plan.down.iter().find(|s| s.sql.contains("posts_soft_delete")).expect("a down step names the rule");
    assert!(down.sql.contains("RAISE WARNING") && down.warning.is_some());
    settled(&s, &plan);
}

fn project_of(ir: Value) -> logical::Project {
    let ir: SchemaIr = serde_json::from_value(ir).unwrap();
    logical::Project::of(&ir, &ir, &[]).unwrap()
}

#[test]
fn baseline_writes_a_run_sql_that_drops_the_rule_and_creates_the_trigger() {
    let dir = std::env::temp_dir().join(format!("monorm-baseline-rules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rule = project_of(blog(vec![], json!({
        "triggers": [{"name": "soft_delete", "timing": "before", "events": ["delete"], "body": "BEGIN RETURN OLD; END;", "replaces_rule": "posts_soft_delete"}],
    })));
    let template = files::NameTemplate::default();
    let (entry, file) = files::make_baseline_rules(&dir, &rule, &template).unwrap().expect("a rule is replaced");
    assert!(entry.name.ends_with("replace_rules_with_triggers"), "{}", entry.name);
    let [ops::Operation { kind: ops::OpKind::RunSql(run), .. }] = &file.operations[..] else { panic!("one run_sql: {:?}", file.operations) };
    let Some(ops::Form::PerDialect(forward)) = &run.sql else { panic!("an object keyed by dialect: {:?}", run.sql) };
    assert_eq!(forward["sqlite"], "noop");
    let text = forward["postgres"].as_str();
    let (drop, create) = (text.find("DROP RULE IF EXISTS \"posts_soft_delete\" ON \"posts\"").expect("the rule is dropped"), text.find("CREATE TRIGGER \"soft_delete\"").expect("the trigger is created"));
    assert!(drop < create, "{text}");
    assert!(text.contains("DROP TRIGGER IF EXISTS \"soft_delete\" ON \"posts\";\nCREATE TRIGGER \"soft_delete\""), "{text}");
    let Some(ops::Form::PerDialect(reverse)) = &run.reverse_sql else { panic!("an object keyed by dialect: {:?}", run.reverse_sql) };
    let down = reverse["postgres"].as_str();
    assert!(down.contains("DROP TRIGGER") && down.contains("RAISE WARNING"), "{down}");
    assert_eq!(files::list(&dir).unwrap().len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();

    let plain = project_of(blog(vec![], json!({})));
    assert!(files::make_baseline_rules(&dir, &plain, &template).unwrap().is_none());
}

#[test]
fn a_schema_made_without_a_baseline_drops_no_rule() {
    let plan = super::plan(&replacing_rule(), &DbSchema::default()).unwrap();
    assert!(!sql(&plan.up).iter().any(|q| q.starts_with("DROP RULE")));
    assert!(sql(&plan.up).iter().any(|q| q.starts_with("CREATE TRIGGER \"soft_delete\"")));
}

#[test]
fn truncate_all_empties_every_table_and_restarts_identities() {
    let pg = with_views("postgres", "text", vec![view("Titles", BODY, json!({}))]);
    assert_eq!(truncate_all(&pg).unwrap(), ["TRUNCATE \"posts\" RESTART IDENTITY CASCADE"]);
    let lite = with_views("sqlite", "text", vec![]);
    assert_eq!(truncate_all(&lite).unwrap(), ["DELETE FROM \"posts\"", "DELETE FROM sqlite_sequence"]);
}

fn rename_types(old: bool) -> String {
    let (key, group) = if old { ("y", "geo") } else { ("lat", "pos") };
    let hint = |h: &str| if old { String::new() } else { format!(" @renamed_from(\"{h}\")") };
    format!(
        "type G {{\n  {key} Float{}\n}}\n\ntype A {{\n  city String\n  {group} G{}\n}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n}}\n",
        hint("y"), hint("geo")
    )
}

#[test]
fn a_json_subfield_rename_hint_renames_the_key_outer_first() {
    for dialect in DIALECTS {
        let q = |k: &str| if dialect == "sqlite" { format!("\"{k}\"") } else { format!("'{k}'") };
        let p1 = super::plan(&json_source(dialect, &rename_types(true)), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &rename_types(false)), &stored(&p1.snapshot)).unwrap();
        let up = sql(&p2.up).join("\n");
        let (outer, inner) = (up.find(&q("geo")).expect(&up), up.find(&q("y")).expect(&up));
        assert!(outer < inner && up.contains(&q("pos")) && up.contains(&q("lat")), "{dialect}: {up}");
        // the inner rename runs under the new parent key
        let inner_sql = up.lines().find(|l| l.contains(&q("y"))).unwrap();
        assert!(inner_sql.contains(&q("pos")) && !inner_sql.contains(&q("geo")), "{dialect}: {inner_sql}");
        let down = sql(&p2.down).join("\n");
        let (outer, inner) = (down.find(&q("pos")).expect(&down), down.find(&q("lat")).expect(&down));
        assert!(outer < inner && down.contains(&q("geo")) && down.contains(&q("y")), "{dialect}: {down}");
        let inner_down = down.lines().find(|l| l.contains(&q("lat"))).unwrap();
        assert!(inner_down.contains(&q("geo")) && !inner_down.contains(&q("pos")), "{dialect}: {inner_down}");
        // a stored snapshot already holds the new keys: the hint stays and renames nothing
        let p3 = super::plan(&json_source(dialect, &rename_types(false)), &stored(&p2.snapshot)).unwrap();
        assert!(p3.up.is_empty(), "{dialect}: {:?}", sql(&p3.up));
    }
}

#[test]
fn a_json_key_rename_runs_for_every_element_of_a_list() {
    let types = |old: bool| {
        let (k, h) = if old { ("y", "") } else { ("lat", " @renamed_from(\"y\")") };
        format!("type G {{\n  {k} Float{h}\n}}\n\ntype A {{\n  city String\n  gs G[]\n}}\n\nmodel S {{\n  id Int @id\n  a A[] @storage(json)\n}}\n")
    };
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types(true)), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &types(false)), &stored(&p1.snapshot)).unwrap();
        let up = sql(&p2.up).join("\n");
        let (each, ordered) = if dialect == "sqlite" { ("json_each", "ORDER BY key") } else { ("jsonb_array_elements", "ORDER BY o") };
        assert!(up.matches(each).count() >= 2 && up.contains(ordered), "{dialect}: {up}");
        // only a row that the rename changes is written
        let guard = if dialect == "sqlite" { " IS NOT json(" } else { " IS DISTINCT FROM " };
        assert!(up.contains(guard), "{dialect}: {up}");
    }
}

#[test]
fn a_json_key_rename_hint_without_the_old_shape_is_refused() {
    for dialect in DIALECTS {
        let mut old = super::plan(&json_source(dialect, &rename_types(true)), &DbSchema::default()).unwrap().snapshot;
        for t in &mut old.tables {
            for c in &mut t.columns {
                c.nested = Default::default();
            }
        }
        let e = super::plan(&json_source(dialect, &rename_types(false)), &stored(&old)).unwrap_err();
        // the outer key is named first: the old snapshot cannot tell it from a new one
        assert!(e.contains("s.a: `@renamed_from(\"geo\")` on `pos` needs the shape of the json column"), "{dialect}: {e}");
        assert!(e.contains("Rename the key in the rows by hand"), "{dialect}: {e}");
        // no hint, no refusal: the guarded fill of a snapshot without a shape stays as it is
        let types = rename_types(true);
        assert!(super::plan(&json_source(dialect, &types), &stored(&old)).is_ok(), "{dialect}");
    }
}

#[test]
fn two_json_subfields_claiming_one_old_key_are_refused() {
    let src = "type A {\n  p String @renamed_from(\"x\")\n  q String @renamed_from(\"x\")\n}\n\nmodel S {\n  id Int @id\n  a A @storage(json)\n}\n";
    let err = crate::dsl::test_support::compile(src, crate::dsl::test_support::PG).and_then(crate::dsl::check).err().expect("refused");
    assert!(err.contains("both have the rename hint"), "{err}");
}

#[test]
fn a_required_list_group_added_to_a_json_field_is_filled_with_an_empty_list() {
    let types = |extra: &str| format!("type T {{\n  label String @default(\"x\")\n}}\n\ntype A {{\n  city String\n{extra}}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n}}\n");
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("")), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &types("  ts T[]\n")), &stored(&p1.snapshot)).unwrap();
        let all = sql(&p2.up).join("\n");
        let first = all.lines().next().unwrap();
        assert!(first.contains("ts") && first.contains("[]") && !first.contains("label"), "{dialect}: {all}");
        // a single group still gets an object holding the defaults of its subfields
        let p3 = super::plan(&json_source(dialect, &types("  t T\n")), &stored(&p1.snapshot)).unwrap();
        assert!(sql(&p3.up).join("\n").contains("label"), "{dialect}");
    }
}

#[test]
fn a_required_subfield_of_a_list_is_filled_for_every_element() {
    let types = |extra: &str| format!("type A {{\n  city String\n{extra}}}\n\nmodel S {{\n  id Int @id\n  a A[] @storage(json)\n}}\n");
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("")), &DbSchema::default()).unwrap();
        let p2 = super::plan(&json_source(dialect, &types("  zip String @default(\"z\")\n")), &stored(&p1.snapshot)).unwrap();
        let all = sql(&p2.up).join("\n");
        let (each, ordered) = if dialect == "sqlite" { ("json_each", "ORDER BY key") } else { ("jsonb_array_elements", "ORDER BY o0") };
        assert!(all.contains(each) && all.contains(ordered) && all.contains("zip"), "{dialect}: {all}");
        // a second plan on the stored snapshot has nothing left to fill
        let p3 = super::plan(&json_source(dialect, &types("  zip String @default(\"z\")\n")), &stored(&p2.snapshot)).unwrap();
        assert!(p3.up.is_empty(), "{dialect}");
    }
}

#[test]
fn a_change_of_the_shape_of_a_json_field_alone_gives_a_plan_that_records_it() {
    let types = |zip: &str| format!("type A {{\n  city String\n  zip {zip}\n}}\n\nmodel S {{\n  id Int @id\n  a A @storage(json)\n}}\n");
    for dialect in DIALECTS {
        let p1 = super::plan(&json_source(dialect, &types("String @default(\"z\")")), &DbSchema::default()).unwrap();
        let same = super::plan(&json_source(dialect, &types("String @default(\"z\")")), &stored(&p1.snapshot)).unwrap();
        assert!(same.up.is_empty() && same.down.is_empty(), "{dialect}: an unchanged shape has no step");
        let p2 = super::plan(&json_source(dialect, &types("String?")), &stored(&p1.snapshot)).unwrap();
        assert_eq!(sql(&p2.up), vec!["-- The shape of a json column is recorded in the migration state"], "{dialect}");
        assert_eq!(p2.down.len(), 1, "{dialect}");
        let p3 = super::plan(&json_source(dialect, &types("String?")), &stored(&p2.snapshot)).unwrap();
        assert!(p3.up.is_empty(), "{dialect}: the stored shape is the new one");
    }
}

#[test]
fn a_snapshot_without_a_shape_is_not_rewritten_for_it() {
    let types = "type A {\n  city String\n}\n\nmodel S {\n  id Int @id\n  a A @storage(json)\n}\n";
    for dialect in DIALECTS {
        let mut old = super::plan(&json_source(dialect, types), &DbSchema::default()).unwrap().snapshot;
        for t in &mut old.tables {
            for c in &mut t.columns {
                c.nested = Default::default();
            }
        }
        let p = super::plan(&json_source(dialect, types), &stored(&old)).unwrap();
        assert!(p.up.is_empty(), "{dialect}");
    }
}

#[test]
fn identity_and_a_sequence_the_column_does_not_own_are_not_swapped_in_either_direction() {
    let src = |field: &str| format!("model S {{\n  id Int @id\n  n  Int {field}\n}}\n");
    let shared = json_source("postgresql", &src("@default(dbgenerated(\"nextval('s_seq'::regclass)\"))"));
    let owned = json_source("postgresql", &src("@default(autoincrement())"));
    let shared_snapshot = super::plan(&shared, &DbSchema::default()).unwrap().snapshot;
    let owned_snapshot = super::plan(&owned, &DbSchema::default()).unwrap().snapshot;
    // the sequence to identity: the old sequence still feeds other writers, the identity is a second counter
    let e = super::plan(&owned, &stored(&shared_snapshot)).unwrap_err();
    assert!(e.contains("s.n: the column takes its values from a sequence it does not own"), "{e}");
    assert!(e.contains("second counter") && e.contains("Keep the raw `@default(dbgenerated("), "{e}");
    // identity to the sequence: the identity stays; keeping the raw default is no fix here
    let e = super::plan(&shared, &stored(&owned_snapshot)).unwrap_err();
    assert!(e.contains("s.n: the schema sets the default of an identity column to a sequence it does not own"), "{e}");
    assert!(e.contains("Keep `@default(autoincrement())`") && !e.contains("raw"), "{e}");
    // the same column kept as it is, and a plain default, still plan
    assert!(super::plan(&shared, &stored(&shared_snapshot)).unwrap().up.is_empty());
    assert!(super::plan(&json_source("postgresql", &src("@default(7)")), &stored(&shared_snapshot)).is_ok());
}

const NESTED_V1: &str = "type Geo {\n  lat Float\n  lng Float?\n}\n\ntype Address {\n  city String\n  geo   Geo\n}\n\nmodel Shop {\n  id      Int      @id\n  address Address?\n}\n";

const NESTED_CHECK: &str = "CHECK ((\"address_city\" IS NULL AND \"address_geo_lat\" IS NULL AND \"address_geo_lng\" IS NULL) OR (\"address_city\" IS NOT NULL AND \"address_geo_lat\" IS NOT NULL))";

/// The plan from the stored snapshot of `from` to `to`, as a stored file would give it.
fn nested_step(dialect: &str, from: &str, to: &str) -> MigrationPlan {
    let first = super::plan(&json_source(dialect, from), &DbSchema::default()).unwrap();
    super::plan(&json_source(dialect, to), &stored(&first.snapshot)).unwrap()
}

#[test]
fn a_first_nested_plan_creates_the_leaf_columns_and_the_null_check() {
    let s = json_source("postgresql", NESTED_V1);
    let first = super::plan(&s, &DbSchema::default()).unwrap();
    let all = sql(&first.up).join("\n");
    for column in ["\"address_city\" varchar", "\"address_geo_lat\" double precision", "\"address_geo_lng\" double precision"] {
        assert!(all.contains(column), "{column}: {all}");
    }
    assert!(all.contains(NESTED_CHECK), "{all}");
    assert!(!all.contains("\"address_city\" varchar NOT NULL"), "a null field leaves every column null: {all}");
    settled(&s, &first);
}

#[test]
fn adding_a_nested_subfield_adds_a_column_and_extends_the_check() {
    let up = nested_step("postgresql", NESTED_V1, &NESTED_V1.replace("  city String\n", "  city String\n  zip  String\n")).up;
    let up = sql(&up);
    assert!(up.contains(&"ALTER TABLE \"shop\" ADD COLUMN \"address_zip\" varchar"), "{up:?}");
    assert!(up.iter().any(|s| s.contains("DROP CONSTRAINT")), "{up:?}");
    assert!(up.iter().any(|s| s.contains("ADD CONSTRAINT") && s.contains("\"address_zip\" IS NOT NULL")), "{up:?}");
    assert!(!up.iter().any(|s| s.contains("\"address_zip\" varchar NOT NULL")), "old null rows have no value: {up:?}");
}

#[test]
fn removing_a_nested_subfield_drops_its_column() {
    let plan = nested_step("postgresql", NESTED_V1, &NESTED_V1.replace("  lng Float?\n", ""));
    assert!(sql(&plan.up).contains(&"ALTER TABLE \"shop\" DROP COLUMN \"address_geo_lng\""), "{:?}", sql(&plan.up));
}

#[test]
fn nested_rename_hints_rename_the_leaf_columns() {
    let rename = |old: &str, new: &str| format!("ALTER TABLE \"shop\" RENAME COLUMN \"{old}\" TO \"{new}\"");
    // a subfield hint
    let up = nested_step("postgresql", NESTED_V1, &NESTED_V1.replace("  lng Float?", "  longitude Float? @renamed_from(\"lng\")")).up;
    assert!(sql(&up).contains(&rename("address_geo_lng", "address_geo_longitude").as_str()), "{:?}", sql(&up));
    assert!(!sql(&up).iter().any(|s| s.contains("DROP COLUMN")), "{:?}", sql(&up));
    // the field and a parent subfield
    let both = NESTED_V1.replace("  geo   Geo", "  place Geo @renamed_from(\"geo\")").replace("  address Address?", "  where   Address? @renamed_from(\"address\")");
    let up = nested_step("postgresql", NESTED_V1, &both).up;
    for (old, new) in [("address_city", "where_city"), ("address_geo_lat", "where_place_lat"), ("address_geo_lng", "where_place_lng")] {
        assert!(sql(&up).contains(&rename(old, new).as_str()), "{old}: {:?}", sql(&up));
    }
    assert!(!sql(&up).iter().any(|s| s.contains("DROP COLUMN") || s.contains("ADD COLUMN")), "{:?}", sql(&up));
    // a new prefix: no hint is a drop and an add, a hint renames the default-named columns
    let prefixed = NESTED_V1.replace("  address Address?", "  address Address? @storage(columns, prefix: \"a_\")");
    let up = nested_step("postgresql", NESTED_V1, &prefixed).up;
    assert!(!sql(&up).contains(&rename("address_city", "a_city").as_str()), "{:?}", sql(&up));
    let hinted = NESTED_V1.replace("  address Address?", "  addr Address? @storage(columns, prefix: \"a_\") @renamed_from(\"address\")");
    let up = nested_step("postgresql", NESTED_V1, &hinted).up;
    for (old, new) in [("address_city", "a_city"), ("address_geo_lat", "a_geo_lat")] {
        assert!(sql(&up).contains(&rename(old, new).as_str()), "{old}: {:?}", sql(&up));
    }
}

#[test]
fn nested_column_changes_settle_on_a_stored_snapshot() {
    let changes = [
        ("a nested change", NESTED_V1.replace("  city String\n", "  city String\n  zip  String\n")),
        ("a removed subfield", NESTED_V1.replace("  lng Float?\n", "")),
        ("a check change", NESTED_V1.replace("  lat Float\n", "  lat Float?\n")),
    ];
    for dialect in DIALECTS {
        for (what, changed) in &changes {
            let plan = nested_step(dialect, NESTED_V1, changed);
            assert!(!plan.up.is_empty(), "{dialect} {what}");
            let again = super::plan(&json_source(dialect, changed), &stored(&plan.snapshot)).unwrap();
            assert!(again.up.is_empty(), "{dialect} {what}: {:?}", sql(&again.up));
        }
        let first = super::plan(&json_source(dialect, NESTED_V1), &DbSchema::default()).unwrap();
        assert!(!first.up.is_empty());
        let again = super::plan(&json_source(dialect, NESTED_V1), &stored(&first.snapshot)).unwrap();
        assert!(again.up.is_empty(), "{dialect}: {:?}", sql(&again.up));
    }
}

#[test]
fn a_snapshot_holds_no_root_required_and_settles() {
    let source = NESTED_V1.replace("  address Address?\n", "  address Address\n");
    let s = json_source("postgresql", &source);
    let first = super::plan(&s, &DbSchema::default()).unwrap();
    assert!(!serde_json::to_string(&first.snapshot).unwrap().contains("root_required"), "the snapshot holds database tables only");
    assert!(super::plan(&s, &stored(&first.snapshot)).unwrap().up.is_empty());
}

const NESTED_JSON_V1: &str = "type Geo {\n  lat Float\n}\n\ntype Address {\n  city String\n  geo  Geo\n}\n\nmodel Shop {\n  id      Int     @id\n  address Address @storage(json)\n}\n";

fn nested_json_v2() -> String {
    NESTED_JSON_V1.replace("  lat Float\n", "  lat Float\n  alt Float @default(0)\n").replace("  city String\n", "  city String\n  zip  String @default(\"0\")\n")
}

#[test]
fn a_new_required_json_subfield_with_a_default_fills_the_rows_that_lack_it() {
    let up = nested_step("postgresql", NESTED_JSON_V1, &nested_json_v2()).up;
    let up = sql(&up);
    assert!(!up.iter().any(|s| s.contains("ADD COLUMN")), "the column is the same; only its rows change: {up:?}");
    let fills: Vec<_> = up.iter().filter(|s| s.starts_with("UPDATE \"shop\"")).collect();
    assert_eq!(fills.len(), 2, "{up:?}");
    let zip = fills.iter().find(|s| s.contains("'zip'")).unwrap();
    assert!(zip.contains("jsonb_set(\"address\", ARRAY['zip'], '\"0\"'::jsonb)"), "{zip}");
    assert!(zip.contains("jsonb_typeof(\"address\") = 'object' AND COALESCE(jsonb_typeof((\"address\") -> 'zip'), 'null') = 'null'"), "{zip}");
    let alt = fills.iter().find(|s| s.contains("'alt'")).unwrap();
    assert!(alt.contains("ARRAY['geo', 'alt']") && alt.contains("\"address\" #> ARRAY['geo']"), "{alt}");
}

#[test]
fn a_new_required_json_subfield_fills_on_sqlite() {
    let up = nested_step("sqlite", NESTED_JSON_V1, &nested_json_v2()).up;
    assert_eq!(up.len(), 1, "{:?}", sql(&up));
    let s = &up[0].sql;
    assert!(s.contains("json_set(\"address\", '$.\"geo\".\"alt\"', json('0'))"), "{s}");
    assert!(s.contains("json_type(\"address\", '$.\"geo\"') = 'object' AND COALESCE(json_type(\"address\", '$.\"geo\".\"alt\"'), 'null') = 'null'"), "{s}");
}

#[test]
fn a_new_required_json_subfield_without_a_default_is_an_error() {
    let first = super::plan(&json_source("postgresql", NESTED_JSON_V1), &DbSchema::default()).unwrap();
    let to = json_source("postgresql", &NESTED_JSON_V1.replace("  city String\n", "  city String\n  zip  String\n"));
    let err = super::plan(&to, &stored(&first.snapshot)).unwrap_err().to_string();
    assert!(err.contains("shop.address.zip: a required subfield added to a json field needs a @default"), "{err}");
}

#[test]
fn a_new_nullable_json_subfield_changes_no_rows() {
    let up = nested_step("postgresql", NESTED_JSON_V1, &NESTED_JSON_V1.replace("  city String\n", "  city String\n  zip  String?\n")).up;
    assert_eq!(sql(&up), ["-- The shape of a json column is recorded in the migration state"]);
}

#[test]
fn a_second_plan_after_a_json_backfill_is_empty() {
    let v2 = nested_json_v2();
    for dialect in DIALECTS {
        let plan = nested_step(dialect, NESTED_JSON_V1, &v2);
        assert!(!plan.up.is_empty(), "{dialect}");
        let again = super::plan(&json_source(dialect, &v2), &stored(&plan.snapshot)).unwrap();
        assert!(again.up.is_empty(), "{dialect}: {:?}", sql(&again.up));
        assert!(serde_json::to_string(&plan.snapshot).unwrap().contains("\"alt\""), "the shape records the new key");
    }
}

#[test]
fn a_duration_column_is_an_interval_on_postgres_and_an_integer_on_sqlite() {
    let ir = || blog(vec![field("timeout", "duration")], json!({}));
    let pg = super::plan(&schema(ir()), &DbSchema::default()).unwrap();
    assert!(sql(&pg.up).iter().any(|s| s.contains("\"timeout\" interval")), "{:?}", sql(&pg.up));
    settled(&schema(ir()), &pg);
    let mut lite = ir();
    lite["dialect"] = json!("sqlite");
    let lite = super::plan(&schema(lite), &DbSchema::default()).unwrap();
    assert!(sql(&lite.up).iter().any(|s| s.contains("\"timeout\" INTEGER")), "{:?}", sql(&lite.up));
}

#[test]
fn a_change_between_duration_and_a_number_asks_for_a_manual_migration() {
    for (from, to) in [("duration", "big_int"), ("big_int", "duration"), ("duration", "int")] {
        let v1 = schema(blog(vec![field("timeout", from)], json!({})));
        let p1 = super::plan(&v1, &DbSchema::default()).unwrap();
        let v2 = schema(blog(vec![field("timeout", to)], json!({})));
        let e = super::plan(&v2, &p1.snapshot).unwrap_err();
        assert!(e.to_string().contains("manual migration"), "{from} to {to}: {e}");
    }
}

#[test]
fn an_interval_precision_change_alters_the_type_and_is_not_a_duration_refusal() {
    use super::diff::{diff, is_interval};
    assert!(["interval", "INTERVAL", "interval(3)", "interval day to second"].into_iter().all(is_interval));
    assert!(!["intervals", "int", "bigint"].into_iter().any(is_interval));
    let v1 = super::plan(&schema(blog(vec![field("timeout", "duration")], json!({}))), &DbSchema::default()).unwrap();
    let mut live = v1.snapshot.clone();
    for t in live.tables.iter_mut() {
        for c in t.columns.iter_mut().filter(|c| c.ty == "interval") { c.ty = "interval(3)".into(); }
    }
    let ops = diff(&live, &v1.snapshot, &Default::default()).unwrap();
    assert!(ops.iter().any(|o| matches!(o, Op::AlterColumnType { from, to, .. } if from == "interval(3)" && to == "interval")), "{ops:?}");
}

fn owning(dialect: &str, extra: Vec<Value>) -> Value {
    let mut models = vec![
        json!({"name": "Spec", "table": "specs", "fields": [id(), field("body", "text")]}),
        json!({"name": "Guitar", "table": "guitars", "fields": [id(), field("spec_id", "big_int", )],
               "relations": [{"name": "spec", "kind": "one", "target": "Spec", "from": "spec_id", "to": "id",
                              "foreign_key": true, "on_delete": "no_action", "owns": true}]}),
    ];
    models.extend(extra);
    json!({"dialect": dialect, "models": models})
}

fn owning_up(ir: Value) -> Vec<String> {
    let s = schema(ir);
    let plan = super::plan(&s, &DbSchema::default()).unwrap();
    settled(&s, &plan);
    plan.up.iter().map(|s| s.sql.clone()).collect()
}

#[test]
fn an_owning_relation_gets_an_index_and_a_delete_trigger_on_postgresql() {
    let up = owning_up(owning("postgres", vec![])).join("\n");
    assert!(up.contains("CREATE INDEX \"guitars_spec_id_idx\" ON \"guitars\" (\"spec_id\")"), "{up}");
    assert!(up.contains("CREATE OR REPLACE FUNCTION \"guitars_A_owns\"() RETURNS trigger LANGUAGE plpgsql"), "{up}");
    assert!(up.contains("DELETE FROM \"specs\" WHERE \"specs\".\"id\" = OLD.\"spec_id\" AND NOT EXISTS (SELECT 1 FROM \"guitars\" AS x WHERE x.\"spec_id\" = \"specs\".\"id\");"), "{up}");
    assert!(up.contains("RETURN NULL;"), "{up}");
    assert!(up.contains("CREATE TRIGGER \"A_owns\" AFTER DELETE ON \"guitars\" FOR EACH ROW EXECUTE FUNCTION \"guitars_A_owns\"()"), "{up}");
}

#[test]
fn an_owning_relation_gets_the_same_trigger_on_sqlite() {
    let up = owning_up(owning("sqlite", vec![])).join("\n");
    assert!(up.contains("CREATE INDEX \"guitars_spec_id_idx\" ON \"guitars\" (\"spec_id\")"), "{up}");
    assert!(up.contains("CREATE TRIGGER \"guitars_A_owns_trigger\" AFTER DELETE ON \"guitars\" FOR EACH ROW BEGIN\nDELETE FROM \"specs\" WHERE \"specs\".\"id\" = OLD.\"spec_id\" AND NOT EXISTS (SELECT 1 FROM \"guitars\" AS x WHERE x.\"spec_id\" = \"specs\".\"id\");\nEND"), "{up}");
}

#[test]
fn an_owned_row_stays_while_another_foreign_key_still_names_it() {
    let extra = json!({"name": "Photo", "table": "photos", "fields": [id(), field("spec_id", "big_int")],
        "relations": [{"name": "spec", "kind": "one", "target": "Spec", "from": "spec_id", "to": "id", "foreign_key": true}]});
    let up = owning_up(owning("postgres", vec![extra])).join("\n");
    assert!(up.contains("AND NOT EXISTS (SELECT 1 FROM \"photos\" AS x WHERE x.\"spec_id\" = \"specs\".\"id\")"), "{up}");
    assert!(!up.contains("\"photos_A_owns\""), "{up}");
}

#[test]
fn a_new_foreign_key_into_the_owned_table_replaces_the_trigger_function() {
    let before = schema(owning("postgres", vec![]));
    let snapshot = super::plan(&before, &DbSchema::default()).unwrap().snapshot;
    let extra = json!({"name": "Photo", "table": "photos", "fields": [id(), field("spec_id", "big_int")],
        "relations": [{"name": "spec", "kind": "one", "target": "Spec", "from": "spec_id", "to": "id", "foreign_key": true}]});
    let plan = super::plan(&schema(owning("postgres", vec![extra])), &snapshot).unwrap();
    let up = sql(&plan.up).join("\n");
    assert!(up.contains("CREATE OR REPLACE FUNCTION \"guitars_A_owns\"()") && up.contains("\"photos\" AS x"), "{up}");
    assert!(!up.contains("CREATE TRIGGER"), "{up}");
}

#[test]
fn a_new_foreign_key_into_the_owned_table_recreates_the_sqlite_trigger() {
    let before = schema(owning("sqlite", vec![]));
    let snapshot = super::plan(&before, &DbSchema::default()).unwrap().snapshot;
    let extra = json!({"name": "Photo", "table": "photos", "fields": [id(), field("spec_id", "big_int")],
        "relations": [{"name": "spec", "kind": "one", "target": "Spec", "from": "spec_id", "to": "id", "foreign_key": true}]});
    let plan = super::plan(&schema(owning("sqlite", vec![extra])), &snapshot).unwrap();
    let up = sql(&plan.up).join("\n");
    // The owner table is rebuilt, which drops the old trigger; the new one is created after the rebuild.
    let rebuilt = up.find("DROP TABLE \"guitars\"").unwrap_or_else(|| panic!("{up}"));
    let create = up.find("CREATE TRIGGER \"guitars_A_owns_trigger\"").unwrap_or_else(|| panic!("{up}"));
    assert!(rebuilt < create && up.contains("\"photos\" AS x"), "{up}");
}

#[test]
fn an_existing_index_that_starts_with_the_owning_column_is_enough() {
    let mut ir = owning("postgres", vec![]);
    ir["models"][1]["fields"] = json!([id(), field("spec_id", "big_int"), field("kind", "text")]);
    ir["models"][1]["indexes"] = json!([{"columns": [{"field": "spec_id"}, {"field": "kind"}]}]);
    let up = owning_up(ir).join("\n");
    assert!(!up.contains("guitars_spec_id_idx"), "{up}");
    assert_eq!(up.matches("CREATE INDEX").count(), 1, "{up}");
    let mut ir = owning("postgres", vec![]);
    ir["models"][1]["fields"] = json!([id(), field("kind", "text"), field("spec_id", "big_int")]);
    ir["models"][1]["indexes"] = json!([{"columns": [{"field": "kind"}, {"field": "spec_id"}]}]);
    let up = owning_up(ir).join("\n");
    assert!(up.contains("guitars_spec_id_idx"), "{up}");
    let mut ir = owning("postgres", vec![]);
    ir["models"][1]["indexes"] = json!([{"columns": [{"field": "spec_id"}], "where": "spec_id > 0"}]);
    assert!(owning_up(ir).join("\n").contains("guitars_spec_id_owns_idx"));
    let mut ir = owning("postgres", vec![]);
    ir["models"][1]["fields"][1]["unique"] = json!(true);
    ir["models"][1]["relations"][0]["unique"] = json!(true);
    assert!(!owning_up(ir).join("\n").contains("guitars_spec_id_idx"));
}

#[test]
fn an_owning_cycle_has_one_trigger_for_each_table() {
    let ir = json!({"models": [
        {"name": "A", "table": "a", "fields": [id(), field("b_id", "big_int")],
         "relations": [{"name": "b", "kind": "one", "target": "B", "from": "b_id", "to": "id", "foreign_key": true, "owns": true}]},
        {"name": "B", "table": "b", "fields": [id(), field("a_id", "big_int")],
         "relations": [{"name": "a", "kind": "one", "target": "A", "from": "a_id", "to": "id", "foreign_key": true, "owns": true}]},
    ]});
    let up = owning_up(ir).join("\n");
    assert!(up.contains("\"a_A_owns\"") && up.contains("\"b_A_owns\""), "{up}");
    assert!(up.contains("DELETE FROM \"b\" WHERE \"b\".\"id\" = OLD.\"b_id\" AND NOT EXISTS (SELECT 1 FROM \"a\" AS x WHERE x.\"b_id\" = \"b\".\"id\")"), "{up}");
}

#[test]
fn the_postgres_trigger_locks_the_target_before_the_guard() {
    let up = owning_up(owning("postgres", vec![])).join("\n");
    let lock = up.find("PERFORM 1 FROM \"specs\" WHERE \"specs\".\"id\" = OLD.\"spec_id\" FOR NO KEY UPDATE").unwrap_or_else(|| panic!("{up}"));
    assert!(lock < up.find("DELETE FROM \"specs\"").unwrap(), "{up}");
    let sqlite = owning_up(owning("sqlite", vec![])).join("\n");
    assert!(!sqlite.contains("PERFORM"), "{sqlite}");
}

#[test]
fn a_table_with_two_owning_relations_has_one_trigger_with_two_deletes() {
    let mut ir = owning("postgres", vec![json!({"name": "Finish", "table": "finishes", "fields": [id()]})]);
    ir["models"][1]["fields"] = json!([id(), field("spec_id", "big_int"), field("finish_id", "big_int")]);
    ir["models"][1]["relations"].as_array_mut().unwrap().push(json!({"name": "finish", "kind": "one", "target": "Finish",
        "from": "finish_id", "to": "id", "foreign_key": true, "owns": true}));
    let up = owning_up(ir).join("\n");
    assert_eq!(up.matches("CREATE TRIGGER").count(), 1, "{up}");
    assert!(up.contains("DELETE FROM \"specs\"") && up.contains("DELETE FROM \"finishes\""), "{up}");
}

#[test]
fn an_owned_composed_model_is_deleted_at_its_root() {
    let id = json!({"name": "id", "column": "id", "type": "int", "primary_key": true});
    let rev = json!({"name": "rev", "column": "rev", "type": "int"});
    let link = json!({"name": "parent", "kind": "one", "target": "Parent", "from": "id", "to": "id", "foreign_key": true, "on_delete": "cascade"});
    let owner_fields = json!([id, {"name": "item_id", "column": "item_id", "type": "int"}]);
    let owning = |target: &str| json!([{"name": "item", "kind": "one", "target": target, "from": "item_id", "to": "id", "foreign_key": true, "owns": true}]);
    let physical = json!([
        {"name": "Parent", "table": "parents", "fields": [id, rev]},
        {"name": "Child", "table": "children", "fields": [id], "relations": [link]},
        {"name": "Owner", "table": "owners", "fields": owner_fields, "relations": owning("Parent")},
        {"name": "Note", "table": "notes", "fields": [id, {"name": "item_id", "column": "item_id", "type": "int"}],
         "relations": [{"name": "item", "kind": "one", "target": "Child", "from": "item_id", "to": "id", "foreign_key": true}]},
    ]);
    let mut logical = physical.clone();
    logical[1]["fields"].as_array_mut().unwrap().push(rev.clone());
    logical[2]["relations"] = owning("Child");
    let behavior = json!({"schema_contract": 5, "schema_contract_minor": 6, "storage": {"models": physical},
        "field_storage": [{"model": "Child", "field": "rev", "owner": "Parent", "column": "rev"}],
        "owner_links": [{"child": "Child", "parent": "Parent", "child_key": "id", "parent_key": "id"}]});
    let s = Schema::from_ir(serde_json::from_value(json!({"models": logical, "behavior": behavior})).unwrap()).unwrap();
    let db = snapshot(&s).unwrap();
    let f = db.functions.iter().find(|f| f.name == "owners_A_owns").expect("the owner table has the trigger");
    assert!(f.body.contains("DELETE FROM \"parents\" WHERE \"parents\".\"id\" = OLD.\"item_id\""), "{}", f.body);
    // The level key is no guard; a key into a level table is a guard through the shared key.
    assert!(!f.body.contains("FROM \"children\" AS x WHERE x.\"id\""), "{}", f.body);
    assert!(f.body.contains("FROM \"notes\" AS x JOIN \"children\" AS m ON x.\"item_id\" = m.\"id\" WHERE m.\"id\" = \"parents\".\"id\""), "{}", f.body);
}

fn blog_without_constraint() -> Value {
    let mut ir = blog(vec![], json!({}));
    let relation = &mut ir["models"][1]["relations"][0];
    relation["constraint"] = json!(false);
    relation.as_object_mut().unwrap().remove("on_delete");
    ir
}

#[test]
fn a_relation_without_a_constraint_makes_no_foreign_key_and_the_diff_follows_the_flag() {
    let with = schema(blog(vec![], json!({})));
    let without = schema(blog_without_constraint());
    let created = super::plan(&without, &DbSchema::default()).unwrap();
    assert!(sql(&created.up).iter().all(|s| !s.contains("FOREIGN KEY")), "{:?}", sql(&created.up));
    settled(&without, &created);
    let first = super::plan(&with, &DbSchema::default()).unwrap();
    let dropped = super::plan(&without, &first.snapshot).unwrap();
    assert_eq!(sql(&dropped.up), vec!["ALTER TABLE \"posts\" DROP CONSTRAINT \"posts_author_id_fkey\""]);
    assert!(sql(&dropped.down).iter().any(|s| s.contains("ADD CONSTRAINT \"posts_author_id_fkey\"")), "{:?}", sql(&dropped.down));
    let added = super::plan(&with, &created.snapshot).unwrap();
    assert!(sql(&added.up).iter().any(|s| s.contains("ADD CONSTRAINT \"posts_author_id_fkey\" FOREIGN KEY")), "{:?}", sql(&added.up));
}

#[test]
fn unmanaged_migration_tracks_current_shape_and_switches_ownership_without_sql() {
    let managed = r#"model External {
 id Int @id
 value String @unique
 @@index([value])
 @@trigger(touch, when: before, operation: [insert], func: "BEGIN RETURN NEW; END;")
}"#;
    let external = managed.replace("@@index", "@@managed(false)\n @@index");
    let checked = |src: &str| crate::dsl::check(crate::dsl::compile(src, None).unwrap()).unwrap().1;
    let owned = super::plan(&checked(managed), &DbSchema::default()).unwrap();
    let initial = super::plan(&checked(&external), &DbSchema::default()).unwrap();
    let handed_off = super::plan(&checked(&external), &owned.snapshot).unwrap();
    let new_shape = external.replace("value String @unique", "value String @unique\n note String?\n @@check(raw(\"id > 0\"))");
    let updated = super::plan(&checked(&new_shape), &handed_off.snapshot).unwrap();
    let reclaimed = super::plan(&checked(&new_shape.replace("@@managed(false)", "")), &updated.snapshot).unwrap();

    for plan in [&initial, &handed_off, &updated, &reclaimed] {
        for steps in [&plan.up, &plan.down] {
            assert_eq!(sql(steps), ["-- Unmanaged models are recorded in the migration state"]);
        }
    }
    let changed = new_shape.replace("@@managed(false)", "").replace("note String?", "note String?\n extra String?");
    let next = super::plan(&checked(&changed), &reclaimed.snapshot).unwrap();
    assert_eq!(sql(&next.up), ["ALTER TABLE \"external\" ADD COLUMN \"extra\" varchar"]);
}

#[test]
fn managed_foreign_key_references_an_unmanaged_table() {
    let mut ir = blog(vec![], json!({}));
    ir["models"][0]["managed"] = json!(false);
    let plan = super::plan(&schema(ir), &DbSchema::default()).unwrap();
    assert_eq!(plan.up.len(), 1);
    assert!(plan.up[0].sql.contains("CREATE TABLE \"posts\""));
    assert!(plan.up[0].sql.contains("REFERENCES \"users\""));
    assert!(!plan.down.iter().any(|step| step.sql.contains("DROP TABLE \"users\"")));
}

#[test]
fn database_write_rules_on_unmanaged_models_name_the_extension_and_model() {
    let mut ir = blog(vec![], json!({}));
    ir["models"][0]["managed"] = json!(false);
    ir["behavior"]["schema_contract"] = json!(monorm::extension::SCHEMA_CONTRACT);
    ir["behavior"]["write_rules"] = json!([{
        "source": "acme.guard", "model": "User", "name": "protect",
        "operations": ["delete"], "layer": "db"
    }]);
    let error = Schema::from_ir(serde_json::from_value(ir.clone()).unwrap()).err().unwrap();
    assert!(error.contains("acme.guard") && error.contains("unmanaged model User"), "{error}");
    ir["behavior"]["write_rules"][0]["layer"] = json!("app");
    Schema::from_ir(serde_json::from_value(ir).unwrap()).unwrap();
}

// -- the logical differ and the renames of a run ---------------------------------------------

fn summaries(ops: &[LOp]) -> Vec<String> {
    ops.iter().map(LOp::summary).collect()
}

fn renamed_post(field_hint: Option<&str>, table: &str) -> Value {
    let mut headline = field("headline", "text");
    if let Some(old) = field_hint { headline["renamed_from"] = json!(old); }
    json!({"models": [
        {"name": "Post", "table": table, "fields": [id(), headline]},
    ]})
}

fn post_with(fields: Vec<Value>, extra: Value) -> Value {
    let mut model = json!({"name": "Post", "table": "posts", "fields": fields});
    model.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    json!({"models": [model]})
}

fn hints_of(ir: Value) -> logical::Hints {
    logical::Hints::of(&serde_json::from_value::<SchemaIr>(ir).unwrap())
}

#[test]
fn the_differ_follows_a_field_rename_hint_and_a_model_rename_hint() {
    let old = state(post_with(vec![id(), field("title", "text")], json!({})));
    let new_ir = renamed_post(Some("title"), "posts");
    let ops = logical::diff(&old, &state(new_ir.clone()), &hints_of(new_ir.clone()));
    assert_eq!(summaries(&ops)[0], "rename field Post.title to headline");
    assert!(ops.iter().all(|o| !matches!(o, LOp::RemoveField { .. } | LOp::AddField { .. })), "{:?}", summaries(&ops));
    reaches(&old, &state(new_ir.clone()), &ops.into_iter().map(ops::Operation::logical).collect::<Vec<_>>());

    let without = logical::diff(&old, &state(new_ir), &Default::default());
    assert!(without.iter().any(|o| matches!(o, LOp::RemoveField { .. })) && without.iter().any(|o| matches!(o, LOp::AddField { .. })), "{:?}", summaries(&without));

    let mut renamed = post_with(vec![id(), field("title", "text")], json!({}));
    renamed["models"][0]["name"] = json!("Article");
    renamed["models"][0]["renamed_from"] = json!("Post");
    let ops = logical::diff(&old, &state(renamed.clone()), &hints_of(renamed));
    assert_eq!(summaries(&ops), ["rename model Post to Article"]);
}

#[test]
fn the_differ_writes_a_one_column_index_as_add_index_and_remove_index() {
    let plain = state(post_with(vec![id(), field("title", "text")], json!({})));
    let indexed = state(post_with(vec![id(), field("title", "text")], json!({"indexes": [title_index("posts_title_idx")]})));
    let added = logical::diff(&plain, &indexed, &Default::default());
    assert_eq!(summaries(&added), ["add index on Post"]);
    let removed = logical::diff(&indexed, &plain, &Default::default());
    assert_eq!(summaries(&removed), ["remove index on Post"]);
    for (from, to, ops) in [(&plain, &indexed, added), (&indexed, &plain, removed)] {
        reaches(from, to, &ops.into_iter().map(ops::Operation::logical).collect::<Vec<_>>());
    }
}

#[test]
fn the_differ_changes_a_type_with_alter_field_and_flags_it_as_destructive() {
    let old = state(post_with(vec![id(), field("views", "int")], json!({})));
    let new = state(post_with(vec![id(), field("views", "text")], json!({})));
    let ops = logical::diff(&old, &new, &Default::default());
    assert_eq!(ops.len(), 1, "{:?}", summaries(&ops));
    assert!(matches!(&ops[0], LOp::AlterField { name, .. } if name == "views"));
    assert!(ops[0].destructive() && ops[0].warning().is_some_and(|w| w.contains("changes its type")));
    assert!(logical::diff(&new, &new, &Default::default()).is_empty());

    let dropped = logical::diff(&old, &state(post_with(vec![id()], json!({}))), &Default::default());
    assert!(dropped.iter().all(LOp::destructive) && !dropped.is_empty());
}

#[test]
fn a_run_names_the_table_and_column_that_a_rename_started_from_even_when_a_later_operation_alters_them() {
    let old = state(post_with(vec![id(), field("title", "text")], json!({})));
    let ops = vec![
        LOp::RenameModel { from: "Post".into(), to: "Article".into() },
        LOp::AlterModel { name: "Article".into(), set: serde_json::from_value(json!({"table": "articles"})).unwrap() },
        LOp::RenameField { model: "Article".into(), from: "title".into(), to: "headline".into() },
        LOp::AlterField { model: "Article".into(), name: "headline".into(), set: serde_json::from_value(json!({"column": "headline"})).unwrap() },
    ];
    let renames = logical::run_renames(&old, &ops, &Default::default());
    assert_eq!(renames.tables.get("articles").map(String::as_str), Some("posts"));
    assert_eq!(renames.columns.get(&("articles".to_owned(), "headline".to_owned())).map(String::as_str), Some("title"));
    assert!(logical::run_renames(&old, &[], &Default::default()).tables.is_empty());
}

/// The physical change from `before` to `after` for PostgreSQL, with no operation hints: only the tags can name a rename.
fn tagged_change(before: Value, after: Value) -> (model::Renames, Vec<String>) {
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(before.clone()).unwrap(), &[]).unwrap();
    let (before, after) = (state(before), state(after));
    let previous = snapshot(&lowering.schema(&before).unwrap()).unwrap();
    let prepared = prepare_with(&lowering.schema(&after).unwrap(), &previous, false, Some(&model::Renames::default())).unwrap();
    let (up, _) = pg_ops(&previous, &prepared).unwrap();
    let steps = up.iter().map(|op| format!("{op:?}")).collect();
    (prepared.renames, steps)
}

#[test]
fn a_new_table_name_of_a_model_is_a_table_rename_by_its_tag() {
    let old = post_with(vec![id(), field("title", "text")], json!({}));
    let new = post_with(vec![id(), field("title", "text")], json!({"table": "articles"}));
    let (renames, ops) = tagged_change(old, new);
    assert_eq!(renames.tables.get("articles").map(String::as_str), Some("posts"));
    assert!(ops.iter().all(|o| !o.contains("DropTable") && !o.contains("CreateTable")), "{ops:?}");
}

#[test]
fn a_new_column_name_of_a_field_is_a_column_rename_by_its_tag() {
    let old = post_with(vec![id(), field("title", "text")], json!({}));
    let new = post_with(vec![id(), json!({"name": "title", "column": "heading", "type": "text"})], json!({}));
    let (renames, ops) = tagged_change(old, new);
    assert_eq!(renames.columns.get(&("posts".to_owned(), "heading".to_owned())).map(String::as_str), Some("title"));
    assert!(ops.iter().all(|o| !o.contains("DropColumn") && !o.contains("AddColumn")), "{ops:?}");
}

#[test]
fn a_table_that_two_tags_would_claim_is_not_matched_twice() {
    let old = json!({"models": [
        {"name": "Post", "table": "a", "fields": [id()]},
        {"name": "Page", "table": "b", "fields": [id()]},
    ]});
    let new = json!({"models": [
        {"name": "Post", "table": "c", "fields": [id()]},
        {"name": "Page", "table": "d", "fields": [id()]},
    ]});
    let (renames, _) = tagged_change(old, new);
    assert_eq!(renames.tables.get("c").map(String::as_str), Some("a"));
    assert_eq!(renames.tables.get("d").map(String::as_str), Some("b"));
}

#[test]
fn a_hint_of_the_run_wins_over_a_tag() {
    let old = post_with(vec![id(), field("title", "text")], json!({}));
    let new = post_with(vec![id(), field("title", "text")], json!({"table": "articles"}));
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(old.clone()).unwrap(), &[]).unwrap();
    let previous = snapshot(&lowering.schema(&state(old)).unwrap()).unwrap();
    let mut hints = model::Renames::default();
    hints.tables.insert("articles".into(), "elsewhere".into());
    let prepared = prepare_with(&lowering.schema(&state(new)).unwrap(), &previous, false, Some(&hints)).unwrap();
    assert_eq!(prepared.renames.tables.get("articles").map(String::as_str), Some("elsewhere"));
}

#[test]
fn move_model_keeps_the_table_and_gives_no_sql() {
    let old = state(post_with(vec![id(), field("title", "text")], json!({"table": "posts"})));
    let mut moved = old.clone();
    logical::apply(&mut moved, &LOp::MoveModel { from: "Post".into(), to: "blog.Post".into() });
    let model = &moved.models[0];
    assert_eq!(model["name"], "blog.Post");
    assert_eq!(model["table"], "posts");
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(post_with(vec![id()], json!({}))).unwrap(), &[]).unwrap();
    let previous = snapshot(&lowering.schema(&old).unwrap()).unwrap();
    let prepared = prepare_with(&lowering.schema(&moved).unwrap(), &previous, false, Some(&logical::run_renames(&old, &[LOp::MoveModel { from: "Post".into(), to: "blog.Post".into() }], &Default::default()))).unwrap();
    assert!(pg_ops(&previous, &prepared).unwrap().0.is_empty());
}

#[test]
fn a_move_that_reorders_the_models_gives_no_sqlite_steps() {
    let mut ir = post_with(vec![id(), field("title", "text")], json!({"table": "posts"}));
    ir["models"].as_array_mut().unwrap().push(json!({"name": "Tag", "table": "tags", "fields": [id()]}));
    let old = state(ir);
    let op = LOp::MoveModel { from: "Post".into(), to: "zz.Post".into() };
    let mut moved = old.clone();
    logical::apply(&mut moved, &op);
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(post_with(vec![id()], json!({}))).unwrap(), &[]).unwrap();
    let previous = snapshot(&lowering.schema(&old).unwrap()).unwrap();
    let prepared = prepare_with(&lowering.schema(&moved).unwrap(), &previous, false, Some(&logical::run_renames(&old, &[op], &Default::default()))).unwrap();
    let steps = sqlite::steps_with(&previous, &prepared.current, &prepared.renames, &prepared.fills).unwrap();
    assert!(steps.is_empty(), "{:?}", steps.iter().map(|s| s.summary.clone()).collect::<Vec<_>>());
}

fn apps_ir(models: Value, prefixes: Value) -> Value {
    json!({"models": models, "app_prefixes": prefixes})
}

fn invoice(app: &str, table: &str) -> Value {
    json!({"name": "Invoice", "app": app, "table": table, "fields": [id(), field("total", "int")]})
}

#[test]
fn a_state_names_models_by_identity_and_holds_no_table_prefix() {
    let ir = apps_ir(json!([invoice("orders", "ord_invoice"), invoice("billing", "invoice")]), json!({"orders": "ord_"}));
    let st = state(ir.clone());
    let names: Vec<_> = st.models.iter().map(|m| m["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["billing.Invoice", "orders.Invoice"]);
    assert!(st.models.iter().all(|m| m.get("table").is_none() && m.get("app").is_none() && m.get("unprefixed").is_none()), "{:?}", st.models);
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(ir).unwrap(), &[]).unwrap();
    let back = lowering.ir(&st).unwrap();
    let tables: Vec<_> = back.models.iter().map(|m| (m.identity(), m.table.clone())).collect();
    assert_eq!(tables, [("billing.Invoice".to_owned(), "invoice".to_owned()), ("orders.Invoice".to_owned(), "ord_invoice".to_owned())]);
    assert_eq!(back.app_prefixes.get("orders").map(String::as_str), Some("ord_"));
}

#[test]
fn a_table_outside_the_prefix_of_its_app_survives_the_round_trip() {
    let ir = apps_ir(json!([invoice("orders", "legacy_invoice")]), json!({"orders": "ord_"}));
    let st = state(ir.clone());
    assert_eq!(st.models[0]["table"], "legacy_invoice");
    assert_eq!(st.models[0]["unprefixed"], true);
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(ir).unwrap(), &[]).unwrap();
    assert_eq!(lowering.ir(&st).unwrap().models[0].table, "legacy_invoice");
}

#[test]
fn makemigrations_writes_a_move_when_a_model_changes_app_and_keeps_its_table() {
    // apps-guide.md, "Split one app into two": `Invoice` leaves `orders` for `billing`; no prefix on either app.
    let old = state(apps_ir(json!([invoice("orders", "invoice")]), json!({})));
    let new_ir = apps_ir(json!([invoice("billing", "invoice")]), json!({}));
    let new = state(new_ir.clone());
    let hints = logical::Hints::of(&serde_json::from_value::<SchemaIr>(new_ir.clone()).unwrap());
    let ops = logical::diff(&old, &new, &hints);
    assert_eq!(ops, vec![LOp::MoveModel { from: "orders.Invoice".into(), to: "billing.Invoice".into() }]);
    let mut replayed = old.clone();
    for op in &ops { logical::apply(&mut replayed, op); }
    assert_eq!(replayed, new);
    let lowering = logical::Lowering::of(&serde_json::from_value::<SchemaIr>(new_ir).unwrap(), &[]).unwrap();
    let previous = snapshot(&lowering.schema(&old).unwrap()).unwrap();
    let prepared = prepare_with(&lowering.schema(&new).unwrap(), &previous, false, Some(&logical::run_renames(&old, &ops, &lowering.prefixes))).unwrap();
    assert!(pg_ops(&previous, &prepared).unwrap().0.is_empty());
}

#[test]
fn a_move_between_prefixed_apps_keeps_the_table_of_the_database() {
    // `orders` has the prefix `ord_`, `billing` has `bill_`; the new model maps back to the old table.
    let prefixes = json!({"orders": "ord_", "billing": "bill_"});
    let old = state(apps_ir(json!([invoice("orders", "ord_invoice")]), prefixes.clone()));
    let new_ir = apps_ir(json!([{"name": "Invoice", "app": "billing", "table": "bill_ord_invoice", "mapped": true, "fields": [id(), field("total", "int")]}]), prefixes);
    // The prefix of `billing` would give `bill_ord_invoice`: this is a different table, so there is no move.
    let hints = logical::Hints::of(&serde_json::from_value::<SchemaIr>(new_ir.clone()).unwrap());
    let ops = logical::diff(&old, &state(new_ir), &hints);
    assert!(ops.iter().all(|op| !matches!(op, LOp::MoveModel { .. })), "{ops:?}");
    // A model that keeps its database table through an unprefixed marker moves, and an alter sets the new state.
    let new_ir = apps_ir(json!([{"name": "Invoice", "app": "billing", "table": "ord_invoice", "fields": [id(), field("total", "int")]}]), json!({"orders": "ord_", "billing": "bill_"}));
    let new = state(new_ir.clone());
    let hints = logical::Hints::of(&serde_json::from_value::<SchemaIr>(new_ir).unwrap());
    let ops = logical::diff(&old, &new, &hints);
    assert!(matches!(ops.first(), Some(LOp::MoveModel { .. })), "{ops:?}");
    let mut replayed = old.clone();
    for op in &ops { logical::apply(&mut replayed, op); }
    assert_eq!(replayed, new);
}

#[test]
fn an_explicit_map_equal_to_the_default_table_stays_in_the_state() {
    let plain = state(json!({"models": [{"name": "Book", "table": "book", "fields": [id()]}]}));
    assert!(plain.models[0].get("table").is_none());
    let mapped = state(json!({"models": [{"name": "Book", "table": "book", "mapped": true, "fields": [id()]}]}));
    assert_eq!(mapped.models[0]["table"], "book");
    assert_eq!(logical::denormalize(&mapped, &Default::default())["models"][0]["table"], "book");
}

// ---- run_sql: dialect forms and placeholders ----

fn run_sql_file(body: &str) -> ops::MigrationFile {
    ops::MigrationFile::parse(&format!(r#"{{"version": 2, "operations": [{{"run_sql": {body}}}]}}"#)).unwrap()
}

/// The SQL text that the file runs for `dialect`, or the error of the render.
fn run_sql_text(project: &logical::Project, file: &ops::MigrationFile, dialect: crate::dialect::Dialect, direction: render::Direction) -> std::result::Result<Vec<String>, String> {
    run_sql_text_of(project, "", file, dialect, direction)
}

/// [`run_sql_text`] for a file of the history of the app `app`.
fn run_sql_text_of(project: &logical::Project, app: &str, file: &ops::MigrationFile, dialect: crate::dialect::Dialect, direction: render::Direction) -> std::result::Result<Vec<String>, String> {
    let lowering = project.lowering.with_dialect(dialect);
    let rendered = render::render(&lowering, app, "0002_x", std::path::Path::new("."), file, &project.state, direction, None)?;
    Ok(rendered.groups.iter().flat_map(|g| &g.items).flat_map(|i| match &i.body {
        render::Body::Sql(steps) => steps.iter().map(|s| s.sql.clone()).collect(),
        render::Body::Code(_) => vec![],
    }).collect())
}

#[test]
fn run_sql_takes_the_entry_of_the_dialect_and_noop_runs_nothing() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    use render::Direction::{Down, Up};
    let project = project_of(blog(vec![], json!({})));
    let file = run_sql_file(r#"{"sql": {"postgres": "SELECT 'pg'", "sqlite": "SELECT 'lite'"}, "reverse_sql": {"postgres": "noop", "sqlite": "SELECT 'back'"}}"#);
    assert_eq!(run_sql_text(&project, &file, Postgres, Up).unwrap(), ["SELECT 'pg'"]);
    assert_eq!(run_sql_text(&project, &file, Sqlite, Up).unwrap(), ["SELECT 'lite'"]);
    assert!(run_sql_text(&project, &file, Postgres, Down).unwrap().is_empty());
    assert_eq!(run_sql_text(&project, &file, Sqlite, Down).unwrap(), ["SELECT 'back'"]);
    let one = run_sql_file(r#"{"sql": {"postgres": "SELECT 1", "sqlite": "noop"}, "reverse_sql": "noop"}"#);
    assert!(run_sql_text(&project, &one, Sqlite, Up).unwrap().is_empty());
    let portable = run_sql_file(r#"{"sql": "SELECT 2", "portable": true, "reverse_sql": "SELECT 3", "elidable": true}"#);
    assert_eq!(run_sql_text(&project, &portable, Sqlite, Up).unwrap(), ["SELECT 2"]);
    assert_eq!(run_sql_text(&project, &portable, Postgres, Down).unwrap(), ["SELECT 3"]);
}

#[test]
fn a_bare_string_without_portable_and_a_foreign_dialect_are_read_errors() {
    let read = |body: &str| ops::MigrationFile::parse(&format!(r#"{{"version": 2, "operations": [{{"run_sql": {body}}}]}}"#)).unwrap_err();
    let e = read(r#"{"sql": "SELECT 1"}"#);
    assert!(e.contains("\"sql\" is one string") && e.contains("\"portable\": true"), "{e}");
    assert!(read(r#"{"sql": {"postgres": "SELECT 1", "sqlite": "SELECT 1"}, "reverse_sql": "DROP TABLE x"}"#).contains("\"reverse_sql\" is one string"));
    assert!(read(r#"{"file": "a.sql"}"#).contains("\"file\" is one string"));
    assert!(read(r#"{"sql": {"mysql": "SELECT 1"}}"#).contains("names the dialect \"mysql\""));
    assert!(read(r#"{"sql": {}}"#).contains("empty object"));
    assert!(read(r#"{"sql": {"postgres": "SELECT 1", "sqlite": "SELECT 1"}, "portable": true}"#).contains("does not apply"));
}

#[test]
fn a_missing_dialect_entry_fails_before_anything_runs_and_names_the_dialect() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    use render::Direction::{Down, Up};
    let project = project_of(blog(vec![], json!({})));
    let file = run_sql_file(r#"{"sql": {"postgres": "SELECT 1"}, "reverse_sql": {"sqlite": "noop"}}"#);
    let e = run_sql_text(&project, &file, Sqlite, Up).unwrap_err();
    assert!(e.contains("0002_x: operation 1") && e.contains("no \"sql\" entry for sqlite"), "{e}");
    let e = run_sql_text(&project, &file, Postgres, Down).unwrap_err();
    assert!(e.contains("no \"reverse_sql\" entry for postgres"), "{e}");
    assert!(run_sql_text(&project, &file, Postgres, Up).is_ok());
}

#[test]
fn placeholders_give_the_final_table_and_column_names() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    use render::Direction::{Down, Up};
    let project = project_of(blog(vec![], json!({})));
    let file = run_sql_file(r#"{"sql": "UPDATE {{Post}} SET {{Post.title}} = '{{ not }}' FROM {{User}} -- {{User.email}}\n$f$ {{Post}} $f$", "portable": true, "reverse_sql": "DELETE FROM {{Post}}"}"#);
    for dialect in [Postgres, Sqlite] {
        let up = run_sql_text(&project, &file, dialect, Up).unwrap();
        assert_eq!(up, ["UPDATE \"posts\" SET \"title\" = '{{ not }}' FROM \"users\" -- \"email\"\n$f$ \"posts\" $f$"]);
        assert_eq!(run_sql_text(&project, &file, dialect, Down).unwrap(), ["DELETE FROM \"posts\""]);
    }
}

#[test]
fn a_plain_placeholder_in_a_file_of_an_app_finds_a_model_of_that_app_first() {
    use crate::dialect::Dialect::Postgres;
    use render::Direction::Up;
    let model = |app: &str, table: &str| json!({"name": "Invoice", "app": app, "table": table, "fields": [id()]});
    let project = project_of(json!({"models": [model("orders", "ord_invoice"), model("billing", "invoice")]}));
    let file = run_sql_file(r#"{"sql": "SELECT * FROM {{Invoice}}, {{billing.Invoice}}", "portable": true, "reverse_sql": "noop"}"#);
    assert_eq!(run_sql_text_of(&project, "orders", &file, Postgres, Up).unwrap(), ["SELECT * FROM \"ord_invoice\", \"invoice\""]);
    assert_eq!(run_sql_text_of(&project, "billing", &file, Postgres, Up).unwrap(), ["SELECT * FROM \"invoice\", \"invoice\""]);
    // a file that no one app owns cannot choose between the two
    let e = run_sql_text_of(&project, "", &file, Postgres, Up).unwrap_err();
    assert!(e.contains("ambiguous") && e.contains("orders.Invoice"), "{e}");
}

#[test]
fn an_unknown_placeholder_is_an_error_that_names_it() {
    use crate::dialect::Dialect::Postgres;
    use render::Direction::Up;
    let project = project_of(blog(vec![], json!({})));
    let model = run_sql_text(&project, &run_sql_file(r#"{"sql": "SELECT * FROM {{Nope}}", "portable": true, "reverse_sql": "noop"}"#), Postgres, Up).unwrap_err();
    assert!(model.contains("{{Nope}}: unknown model Nope"), "{model}");
    let field = run_sql_text(&project, &run_sql_file(r#"{"sql": "SELECT {{Post.nope}}", "portable": true, "reverse_sql": "noop"}"#), Postgres, Up).unwrap_err();
    assert!(field.contains("model Post has no field nope"), "{field}");
}

#[test]
fn a_placeholder_uses_the_state_at_its_operation_so_a_deleted_model_still_resolves() {
    use crate::dialect::Dialect::Postgres;
    use render::Direction::Up;
    let project = project_of(blog(vec![], json!({})));
    let file = ops::MigrationFile::parse(r#"{"version": 2, "operations": [
        {"run_sql": {"sql": "INSERT INTO {{Post}} (title) VALUES ('x')", "portable": true, "reverse_sql": "noop"}},
        {"delete_model": {"name": "Post"}},
        {"run_sql": {"sql": "SELECT {{Post}}", "portable": true, "reverse_sql": "noop"}}
    ]}"#).unwrap();
    let e = run_sql_text(&project, &file, Postgres, Up).unwrap_err();
    assert!(e.contains("operation 3") && e.contains("{{Post}}: unknown model Post"), "{e}");
    let first = ops::MigrationFile::parse(r#"{"version": 2, "operations": [
        {"run_sql": {"sql": "INSERT INTO {{Post}} (title) VALUES ('x')", "portable": true, "reverse_sql": "noop"}},
        {"delete_model": {"name": "Post"}}
    ]}"#).unwrap();
    let text = run_sql_text(&project, &first, Postgres, Up).unwrap();
    assert_eq!(text[0], "INSERT INTO \"posts\" (title) VALUES ('x')");
}

#[test]
fn makemigrations_refuses_an_unknown_placeholder_in_any_existing_file() {
    let project = project_of(blog(vec![], json!({})));
    let dir = std::env::temp_dir().join(format!("monorm-placeholder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let opts = files::MakeOptions::default();
    files::make(&dir, &project, &opts).unwrap().unwrap();
    // a later migration, written by hand, names a model that does not exist
    std::fs::write(dir.join("0002_seed.json"), r#"{"version": 2, "operations": [{"run_sql": {"sql": {"postgres": "SELECT 1", "sqlite": "SELECT * FROM {{Nope}}"}, "reverse_sql": {"postgres": "noop", "sqlite": "noop"}}}]}"#).unwrap();
    let before = std::fs::read_dir(&dir).unwrap().count();
    let e = files::make(&dir, &project, &files::MakeOptions { empty: true, ..files::MakeOptions::default() }).unwrap_err();
    assert!(e.contains("0002_seed: operation 1") && e.contains("{{Nope}}: unknown model Nope"), "{e}");
    assert!(files::next(&dir, &project, &opts).is_err(), "--check goes through `next`");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before, "no file is written");
    std::fs::remove_dir_all(&dir).unwrap();
}

const RAW_SCHEMA: &str = r#"
model Post {
  id    Int    @id
  title String @map("post_title")
  views Int
  @@map("blog_post")
  @@check(raw("views >= 0"), name: "views_ok")
  @@check(views < 1000000, name: "views_native")
  @@index([title], where: raw("{{Post.title}} <> ''"), name: "post_title_idx")
  @@trigger(touch, when: after, operation: [insert], func: "UPDATE {{Post}} SET views = 0 WHERE id = NEW.id")
}
"#;

fn compile_for(source: &str, dialect: crate::dialect::Dialect) -> std::result::Result<(crate::dsl::CompiledProject, logical::Project), String> {
    let installed = crate::dsl::Installed { dialect: Some(dialect), ..Default::default() };
    let compiled = crate::dsl::compile_project_with(source, None, &installed)?;
    let project = logical::Project::of(compiled.logical.as_ref().unwrap(), &compiled.ir, &[])?;
    Ok((compiled, project))
}

#[test]
fn placeholders_in_schema_raw_sql_become_final_names_and_the_logical_state_keeps_them() {
    use crate::dialect::Dialect::Sqlite;
    let (compiled, project) = compile_for(RAW_SCHEMA, Sqlite).unwrap();
    let post = compiled.ir.models.iter().find(|m| m.name == "Post").unwrap();
    assert_eq!(post.indexes[0].where_.as_deref(), Some("\"post_title\" <> ''"));
    assert_eq!(post.triggers[0].body.as_deref(), Some("UPDATE \"blog_post\" SET views = 0 WHERE id = NEW.id"));
    let logical_post = &project.state.models[0];
    assert_eq!(logical_post["indexes"][0]["where"], "{{Post.title}} <> ''");
    // The lowering for a migration resolves them again.
    let lowered = project.lowering.ir(&project.state).unwrap();
    assert_eq!(lowered.models[0].indexes[0].where_.as_deref(), Some("\"post_title\" <> ''"));
}

#[test]
fn an_unknown_placeholder_in_schema_raw_sql_names_the_model_and_the_attribute() {
    use crate::dialect::Dialect::Sqlite;
    let source = RAW_SCHEMA.replace("{{Post}}", "{{Nope}}");
    let err = compile_for(&source, Sqlite).err().unwrap();
    assert!(err.contains("model Post, trigger touch body") && err.contains("unknown model Nope"), "{err}");
}

#[test]
fn a_placeholder_in_a_function_body_resolves() {
    let ir = json!({
        "dialect": "postgres",
        "models": [{"name": "Post", "table": "blog_post", "fields": [{"name": "id", "column": "id", "type": "int", "primary_key": true}]}],
        "functions": [{"name": "f", "returns": "trigger", "body": "BEGIN DELETE FROM {{Post}}; RETURN NEW; END"}],
    });
    let mut ir: SchemaIr = serde_json::from_value(ir).unwrap();
    crate::placeholder::resolve_ir(&mut ir).unwrap();
    assert_eq!(ir.functions[0].body, "BEGIN DELETE FROM \"blog_post\"; RETURN NEW; END");
}

#[test]
fn raw_sql_carries_the_dialect_of_the_compile_and_native_text_carries_none() {
    use crate::dialect::Dialect::Postgres;
    let (_, project) = compile_for(RAW_SCHEMA, Postgres).unwrap();
    let post = &project.state.models[0];
    let tagged = |key: &str, name: &str| post[key].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap().get("dialect").cloned();
    assert_eq!(tagged("indexes", "post_title_idx"), Some(json!("postgres")));
    assert_eq!(tagged("triggers", "touch"), Some(json!("postgres")));
    assert_eq!(tagged("constraints", "views_ok"), Some(json!("postgres")));
    assert_eq!(tagged("constraints", "views_native"), None);
    assert!(post["fields"].as_array().unwrap().iter().all(|f| f.get("dialect").is_none()));
}

#[test]
fn a_fragment_of_another_dialect_fails_the_lowering_with_the_model_and_the_attribute() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    let (_, project) = compile_for(RAW_SCHEMA, Postgres).unwrap();
    let err = project.lowering.with_dialect(Sqlite).ir(&project.state).err().unwrap();
    assert!(err.contains("model Post, index post_title_idx, where holds") && err.contains("written for postgres") && err.contains("cannot lower for sqlite"), "{err}");
    project.lowering.with_dialect(Postgres).ir(&project.state).unwrap();
}

#[test]
fn the_dialect_tag_is_no_difference_between_two_states() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    let (_, pg) = compile_for(RAW_SCHEMA, Postgres).unwrap();
    let (_, lite) = compile_for(RAW_SCHEMA, Sqlite).unwrap();
    assert_ne!(pg.state, lite.state);
    assert_eq!(logical::untagged(&pg.state), logical::untagged(&lite.state));
    assert!(logical::diff(&pg.state, &lite.state, &logical::Hints::default()).is_empty());
}

#[test]
fn a_native_enum_and_an_author_type_differ_in_the_tag() {
    use crate::dialect::Dialect::Postgres;
    let source = "enum Role {\n  member\n  admin\n}\nmodel User {\n  id Int @id\n  role Role\n  name String @db.Citext\n}\n";
    let (_, project) = compile_for(source, Postgres).unwrap();
    let fields = project.state.models[0]["fields"].as_array().unwrap().clone();
    assert!(fields.iter().find(|f| f["name"] == "role").unwrap().get("dialect").is_none());
    assert_eq!(fields.iter().find(|f| f["name"] == "name").unwrap()["dialect"], "postgres");
}

#[test]
fn the_summary_of_an_alter_field_leaves_out_the_dialect_tag() {
    use crate::dialect::Dialect::Postgres;
    let (_, a) = compile_for("model User {\n  id Int @id\n  name String\n}\n", Postgres).unwrap();
    let (_, b) = compile_for("model User {\n  id Int @id\n  name String @db.Citext\n}\n", Postgres).unwrap();
    let ops = logical::diff(&a.state, &b.state, &logical::Hints::default());
    let alter = ops.iter().find(|o| matches!(o, logical::LOp::AlterField { set, .. } if set.contains_key("dialect"))).expect("the tag travels in the operation");
    assert!(!alter.summary().contains("dialect"), "{}", alter.summary());
}

#[test]
fn an_enum_of_text_or_int_storage_creates_the_column_of_its_db_type() {
    let src = format!("enum Tier {{\n  free\n  paid\n  @@storage(text)\n}}\n\nenum Level {{\n  low @value(1)\n  high @value(10)\n  @@storage(int)\n}}\n\nmodel S {{\n  id Int @id\n  tier Tier @db.VarChar(16)\n  level Level @db.SmallInt\n  rank Level @db.BigInt\n  plain Level\n}}\n");
    for dialect in DIALECTS {
        let plan = super::plan(&json_source(dialect, &src), &DbSchema::default()).unwrap();
        let up = sql(&plan.up).join("\n").to_lowercase();
        let wants: [&str; 4] = if dialect == "sqlite" { ["\"tier\" text", "\"level\" integer", "\"rank\" integer", "in ('free', 'paid')"] } else { ["\"tier\" varchar(16)", "\"level\" smallint", "\"rank\" bigint", "in ('free', 'paid')"] };
        for want in wants {
            assert!(up.contains(want), "{dialect}: {want} in {up}");
        }
    }
}

#[test]
fn a_label_is_no_difference_between_two_states() {
    use crate::dialect::Dialect::Postgres;
    let (_, a) = compile_for("model User {\n  id Int @id\n  name String\n}\n", Postgres).unwrap();
    let (_, b) = compile_for("model User {\n  id Int @id\n  name String @label(\"Full name\")\n  @@label(\"Member\")\n}\n", Postgres).unwrap();
    assert!(logical::diff(&a.state, &b.state, &logical::Hints::default()).is_empty());
    assert_eq!(a.state, b.state);
}

#[test]
fn an_enum_label_is_no_difference_between_two_states() {
    use crate::dialect::Dialect::Postgres;
    let schema = |labels: &str, member: &str, note: &str| format!("enum Status {{\n  open{member}\n  closed{note}\n  {labels}\n}}\nmodel Order {{\n  id Int @id\n  status Status\n}}\n");
    let (_, a) = compile_for(&schema("", "", ""), Postgres).unwrap();
    let (_, b) = compile_for(&schema("@@label(\"Order status\")", " @label(\"Open now\")", " @comment(\"Done\")"), Postgres).unwrap();
    let (_, c) = compile_for(&schema("@@label(\"Other\")", " @label(\"Changed\")", " @comment(\"Other note\")"), Postgres).unwrap();
    assert!(logical::diff(&a.state, &b.state, &logical::Hints::default()).is_empty());
    assert!(logical::diff(&b.state, &c.state, &logical::Hints::default()).is_empty());
    assert_eq!(a.state, b.state);
}

#[test]
fn nested_relation_and_app_titles_change_no_migration_state() {
    use crate::dialect::Dialect::Postgres;
    let source = r#"
type Address {
  city String @label("City")
  @@label("Address")
}
model Author {
  id Int @id
  home Address @label("Home")
  books Book[] @label("Books")
}
model Book {
  id Int @id
  author_id Int
  author Author @relation(fields: [author_id], references: [id]) @label("Writer")
}
"#;
    let plain = source.lines().filter(|line| !line.contains("@@label")).map(|line| line.split(" @label").next().unwrap()).collect::<Vec<_>>().join("\n");
    let titled = format!("app settings {{\n title = \"Publishing\"\n}}\n{source}");
    let (plain, a) = compile_for(&plain, Postgres).unwrap();
    let (titled, b) = compile_for(&titled, Postgres).unwrap();
    assert!(logical::diff(&a.state, &b.state, &logical::Hints::default()).is_empty());
    assert_eq!(a.state, b.state);
    let snapshot = |ir| super::snapshot(&crate::dsl::check(ir).unwrap().1).unwrap();
    assert_eq!(snapshot(plain.ir), snapshot(titled.ir));
}

/// Every place that names a member of an enum: each of them needs the stored value when the state has no members.
fn unchecked(members: &str, storage: &str, top: &str) -> String {
    format!("{top}enum Status {{\n{members}  @@storage({storage}, check: false)\n}}\nmodel Task {{\n  id Int @id\n  status Status @default(OPEN)\n  hidden Status @client_default(DONE)\n  own Status @check(own != DONE)\n  closed Boolean @generated(status == DONE)\n  @@check(status != DONE | id > 0, name: \"done_ok\")\n  @@index([id], where: status == OPEN, name: \"open_idx\")\n}}\n")
}

const TEXT_MEMBERS: &str = "  OPEN @map(\"open_v\")\n  DONE\n";

fn lowered_tables(project: &logical::Project) -> DbSchema {
    super::snapshot(&crate::dsl::check(project.lowering.ir(&project.state).unwrap()).unwrap().1).unwrap()
}

#[test]
fn an_enum_with_no_check_leaves_its_members_out_of_the_state_and_lowers_the_same() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    for dialect in [Sqlite, Postgres] {
        for (members, storage, open, done) in [(TEXT_MEMBERS, "text", "'open_v'", "'DONE'"), ("  OPEN @value(10)\n  DONE @value(20)\n", "int", "10", "20")] {
            let (compiled, project) = compile_for(&unchecked(members, storage, ""), dialect).unwrap();
            let e = &project.state.enums[0];
            assert_eq!((&e["check"], &e["values"]), (&json!(false), &json!([])));
            let real = super::snapshot(&crate::dsl::check(compiled.ir).unwrap().1).unwrap();
            assert_eq!(real, lowered_tables(&project));
            let table = &real.tables[0];
            assert!(table.checks.iter().all(|c| !c.name.contains("enum_check")), "{:?}", table.checks);
            assert!(table.checks.iter().any(|c| c.name == "done_ok" && c.expr.contains(done)), "{:?}", table.checks);
            assert!(format!("{:?}", table.indexes).contains(open), "{:?}", table.indexes);
        }
    }
}

#[test]
fn a_member_of_an_enum_with_no_check_changes_the_state_only_where_the_schema_names_it() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    let changes = |a: &str, b: &str, dialect| {
        let (a, b) = (compile_for(a, dialect).unwrap().1, compile_for(b, dialect).unwrap().1);
        logical::diff(&a.state, &b.state, &logical::Hints::default())
    };
    for dialect in [Sqlite, Postgres] {
        // The enum stands above the model, so a new member also moves every expression by one line.
        let source = |extra: &str| unchecked(&format!("{TEXT_MEMBERS}{extra}"), "text", "");
        assert!(changes(&source(""), &source("  LATE\n"), dialect).is_empty());
        assert!(changes(&source("  LATE\n"), &source(""), dialect).is_empty());
        let moved = unchecked("  DONE\n  OPEN @map(\"open_v\")\n", "text", "\n");
        assert!(changes(&source(""), &moved, dialect).is_empty());
        let stored = unchecked("  OPEN @map(\"open_w\")\n  DONE\n", "text", "");
        assert!(!changes(&source(""), &stored, dialect).is_empty());
    }
}

#[test]
fn the_enum_check_flag_adds_and_drops_the_check() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    let source = |flag: &str| format!("enum Status {{\n  OPEN\n  DONE\n  @@storage(text{flag})\n}}\nmodel Task {{\n  id Int @id\n  status Status\n}}\n");
    for dialect in [Sqlite, Postgres] {
        let tables = |flag: &str| lowered_tables(&compile_for(&source(flag), dialect).unwrap().1);
        let (on, off) = (tables(""), tables(", check: false"));
        assert_eq!(on, tables(", check: true"));
        assert_eq!((on.tables[0].checks.len(), off.tables[0].checks.len()), (1, 0));
        let warnings: Vec<String> = diff::diff(&off, &on, &Default::default()).unwrap().iter().filter_map(Op::warning).collect();
        assert!(warnings.iter().any(|w| w.contains("task_status_enum_check fails if existing rows violate it")), "{warnings:?}");
        let state = |flag: &str| compile_for(&source(flag), dialect).unwrap().1.state;
        let ops = |a: &str, b: &str| logical::diff(&state(a), &state(b), &logical::Hints::default());
        let on = ops(", check: false", "");
        assert!(on[0].warning().is_some_and(|w| w.contains("not a member")), "{on:?}");
        let mut replayed = state(", check: false");
        on.iter().for_each(|op| logical::apply(&mut replayed, op));
        assert_eq!(replayed, state(""));
        assert_eq!(ops("", ", check: false")[0].warning(), None);
    }
}

#[test]
fn a_flip_of_the_enum_check_flag_changes_the_enum_alone_and_keeps_every_named_item() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    for dialect in [Sqlite, Postgres] {
        let off = unchecked(TEXT_MEMBERS, "text", "");
        let (on, off) = (compile_for(&off.replace(", check: false", ""), dialect).unwrap().1, compile_for(&off, dialect).unwrap().1);
        for (from, to) in [(&on, &off), (&off, &on)] {
            let ops = logical::diff(&from.state, &to.state, &logical::Hints::default());
            assert!(matches!(ops.as_slice(), [logical::LOp::AlterEnum { .. }]), "{ops:?}");
            let replayed = logical::replay(from.state.clone(), &ops);
            assert_eq!(replayed, to.state);
            assert_eq!(lowered_tables(&logical::Project { state: replayed, ..to.clone() }), lowered_tables(to));
        }
    }
}

#[test]
fn an_edit_of_a_named_check_or_index_replays_to_the_new_item() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    let source = |n: u8| format!("model Task {{\n  id Int @id\n  @@check(id > {n}, name: \"id_ok\")\n  @@index([id], where: id > {n}, name: \"id_idx\")\n}}\n");
    for dialect in [Sqlite, Postgres] {
        let (a, b) = (compile_for(&source(1), dialect).unwrap().1, compile_for(&source(2), dialect).unwrap().1);
        let ops = logical::diff(&a.state, &b.state, &logical::Hints::default());
        assert_eq!(logical::replay(a.state, &ops), b.state, "{ops:?}");
    }
}

#[test]
fn an_edit_of_one_of_two_equal_attributes_replays_to_that_one() {
    let filter = |name: &str, n: u8| json!({"model": "Task", "field": null, "attribute": "x.filter", "positional": [name, n]});
    let state = |b: u8| logical::State { attributes: vec![filter("a", 1), filter("b", b)], ..Default::default() };
    let (old, new) = (state(1), state(2));
    let ops = logical::diff(&old, &new, &logical::Hints::default());
    assert_eq!(logical::replay(old, &ops), new, "{ops:?}");
}

#[test]
fn a_moved_expression_outside_the_models_changes_no_state() {
    let state = |line: u8| {
        let expression = json!({"model": "Task", "context": "Check", "pos": {"line": line, "col": 1, "len": 1}, "value": {"Num": "1"}});
        logical::State { residue: [("behavior.storage".to_owned(), json!({"Task": {"check": format!("\u{2}{expression}")}}))].into(), ..Default::default() }
    };
    assert!(logical::diff(&state(1), &state(2), &logical::Hints::default()).is_empty());
}

#[test]
fn an_enum_leaf_of_a_nested_type_follows_the_check_flag() {
    use crate::dialect::Dialect::{Postgres, Sqlite};
    let source = |flag: &str| format!("enum Status {{\n  OPEN\n  DONE\n  @@storage(text{flag})\n}}\ntype Info {{\n  status Status\n}}\nmodel Task {{\n  id Int @id\n  info Info @storage(columns)\n}}\n");
    for dialect in [Sqlite, Postgres] {
        let checks = |flag: &str| lowered_tables(&compile_for(&source(flag), dialect).unwrap().1).tables[0].checks.len();
        assert_eq!((checks(""), checks(", check: false")), (1, 0));
    }
}

#[test]
fn a_partition_bound_keeps_the_stored_value_of_a_member_with_no_check() {
    use crate::dialect::Dialect::Postgres;
    let source = "enum Status {\n  OPEN @map(\"open_v\")\n  DONE\n  @@storage(text, check: false)\n}\nmodel Task {\n  id Int\n  status Status\n  @@id([id, status])\n  @@partition(list: [status])\n}\npartition task_open {\n  of = Task\n  values = [OPEN]\n}\npartition task_rest {\n  of = Task\n  default = true\n}\n";
    let (compiled, project) = compile_for(source, Postgres).unwrap();
    assert_eq!(super::snapshot(&crate::dsl::check(compiled.ir).unwrap().1).unwrap(), lowered_tables(&project));
}

#[test]
fn no_statement_on_an_enum_type_names_a_type_of_postgres() {
    use super::diff::Op;
    let e = |values: &[&str]| super::model::EnumType { name: "date".into(), values: values.iter().map(|v| v.to_string()).collect(), comment: None };
    let render = |op: &Op| super::pg::render(op, false);
    let run = |sql: &str| format!("DO $orm$\nBEGIN\n    EXECUTE format({sql});\nEND\n$orm$");
    let at = "%I.%I%s', current_schema(), 'date', ";
    assert_eq!(render(&Op::DropEnum(e(&["a"]))), run(&format!("'DROP TYPE {at}''")));
    assert_eq!(render(&Op::CommentOnType { name: "date".into(), comment: Some("it's 5%".into()) }), run(&format!("'COMMENT ON TYPE {at}' IS ''it''''s 5%'''")));
    assert_eq!(render(&Op::CommentOnType { name: "date".into(), comment: None }), run(&format!("'COMMENT ON TYPE {at}' IS NULL'")));
    assert_eq!(render(&Op::AddEnumValue { name: "date".into(), value: "c".into(), before: Some("b".into()) }), run(&format!("'ALTER TYPE {at}' ADD VALUE ''c'' BEFORE ''b'''")));
    let recreate = render(&Op::RecreateEnum { from: e(&["a", "b"]), to: e(&["a"]), columns: vec![] });
    assert!(recreate.starts_with(&run(&format!("'ALTER TYPE {at}' RENAME TO \"date_old\"'"))), "{recreate}");
}
