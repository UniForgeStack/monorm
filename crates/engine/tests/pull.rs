//! `pull`, baseline and drift against a live PostgreSQL database. The tests run in a database of their own
//! (`<test database>_pull`) and drop and recreate its `public` schema.
#![cfg(feature = "postgres")]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use monorm_core::{dsl, migrate as ddl};
use monorm_engine::{db::{self, Driver}, introspect, migrate};

const LOSSY: &str = r#"
DROP SCHEMA IF EXISTS other CASCADE; CREATE SCHEMA other;
CREATE TABLE other.users (id uuid PRIMARY KEY);
CREATE TABLE users (id bigint PRIMARY KEY);
CREATE TABLE profiles (id bigint PRIMARY KEY, user_id uuid REFERENCES other.users, owner_id bigint REFERENCES users);
ALTER TABLE profiles ENABLE ROW LEVEL SECURITY;
CREATE TABLE booking (id bigint PRIMARY KEY, a int, b int, CONSTRAINT booking_a_uniq UNIQUE (a) INCLUDE (b));
CREATE UNLOGGED TABLE cache (id bigint PRIMARY KEY) WITH (fillfactor = 80);
CREATE TABLE a (id bigint PRIMARY KEY, n int CONSTRAINT positive CHECK (n > 0), p bigint CONSTRAINT fk_p REFERENCES users);
CREATE TABLE b (id bigint PRIMARY KEY, n int CONSTRAINT positive CHECK (n > 0), p bigint CONSTRAINT fk_p REFERENCES users);
CREATE TABLE t (id bigint PRIMARY KEY, c int CONSTRAINT t_c_key UNIQUE, d int CONSTRAINT t_d_key UNIQUE, "class" int,
    price numeric(10, 2) NOT NULL DEFAULT 0.00);
ALTER TABLE t ADD CONSTRAINT uq2 UNIQUE NULLS NOT DISTINCT (c);
CREATE INDEX t_d_idx ON t (d);
CREATE FUNCTION g() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN -- """
RETURN NEW; END $$;
CREATE TRIGGER t_g BEFORE INSERT ON t FOR EACH ROW EXECUTE FUNCTION g();
"#;

/// The tests share one database.
static POSTGRES: Mutex<()> = Mutex::new(());

struct Dir(PathBuf);

impl Dir {
    fn new(label: &str) -> Dir {
        let path = std::env::temp_dir().join(format!("monorm-pull-{}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }
    fn join(&self, name: &str) -> PathBuf { self.0.join(name) }
}

impl Drop for Dir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// The URL of the database the tests recreate, and the URL of the server's maintenance database.
fn urls() -> Option<(String, String, String)> {
    let url = std::env::var("ORM_RUST_TEST_POSTGRES_URL").ok()?;
    let (base, tail) = url.rsplit_once('/')?;
    let (name, query) = tail.split_once('?').map_or((tail, String::new()), |(n, q)| (n, format!("?{q}")));
    let pull = format!("{name}_pull");
    Some((format!("{base}/{pull}{query}"), format!("{base}/postgres{query}"), pull))
}

/// Runs `body` on a fresh `public` schema holding `sql`; skips when no PostgreSQL URL is set.
fn with_database<F, Fut>(sql: &str, body: F)
where
    F: FnOnce(Arc<dyn Driver>, String, String) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let Some((url, admin_url, name)) = urls() else { return };
    let _lock = POSTGRES.lock().unwrap_or_else(|e| e.into_inner());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let admin = db::connect(&admin_url, 1).await.unwrap();
        if admin.query_text(format!("SELECT 1 FROM pg_database WHERE datname = '{name}'")).await.unwrap().is_empty() {
            admin.batch(format!("CREATE DATABASE \"{name}\"")).await.unwrap();
        }
        admin.batch(format!("ALTER DATABASE \"{name}\" RESET standard_conforming_strings")).await.unwrap();
        let conn = db::connect(&url, 2).await.unwrap();
        conn.batch(format!("DROP SCHEMA public CASCADE; CREATE SCHEMA public;{sql}")).await.unwrap();
        body(conn, url, name).await;
    });
}

fn project(source: &str) -> ddl::logical::Project { project_with(source, "provider = \"postgresql\"") }

fn project_with(source: &str, database: &str) -> ddl::logical::Project {
    let compiled = dsl::compile_project_with(source, None, &dsl::Installed::new().with_database(database).unwrap()).unwrap();
    ddl::logical::Project::of(&compiled.logical.clone().unwrap(), &compiled.ir, &[]).unwrap()
}

/// The lowering of a PostgreSQL project: the migrations of these tests all target PostgreSQL.
fn lowering() -> ddl::logical::Lowering { project("").lowering }

/// Writes the pulled schema to a file and makes the first migration from it.
fn make(dir: &Dir, schema: &str) -> PathBuf { make_with(dir, schema, "provider = \"postgresql\"") }

fn make_with(dir: &Dir, schema: &str, database: &str) -> PathBuf {
    let file = dir.join("schema.prisma");
    std::fs::write(&file, schema).unwrap();
    let migrations = dir.join("migrations");
    ddl::files::make(&migrations, &project_with(schema, database), &Default::default()).unwrap();
    migrations
}

async fn pull(conn: &dyn Driver) -> introspect::Pull { introspect::pull(conn, &dsl::Installed::new()).await.unwrap() }

#[test]
fn a_database_made_by_the_orm_pulls_back_without_differences() {
    with_database("", |conn, _, _| async move {
        let dir = Dir::new("blog");
        let blog = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blog/schema.prisma")).unwrap();
        let migrations = dir.join("blog");
        ddl::files::make(&migrations, &project(&blog), &Default::default()).unwrap();
        assert!(!migrate::upgrade(&*conn, &lowering(), &migrations, None, None, true).await.unwrap().is_empty());
        let drift = introspect::drift(&*conn, &lowering(), &migrations).await.unwrap();
        assert!(drift.steps.is_empty(), "{:?}", drift.steps);
        let pulled = pull(&*conn).await;
        assert!(pulled.steps.is_empty(), "{:?}", pulled.steps);
        assert!(pulled.gaps.is_empty(), "{:?}", pulled.gaps);
        assert!(pulled.schema.contains("@@check(") && !pulled.schema.contains("datasource"));
        assert!(pulled.database.to_toml().contains("extensions = [\"pg_trgm\"]"), "{}", pulled.database.to_toml());
    });
}

#[test]
fn an_enum_with_the_name_of_a_postgres_type_is_left_out_of_the_schema() {
    with_database(
        "CREATE TYPE public.date AS ENUM ('a'); CREATE TABLE t_shadow (id bigint PRIMARY KEY, born date, kind public.date, kinds public.date[])",
        |conn, _, _| async move {
            let pulled = pull(&*conn).await;
            assert!(pulled.schema.contains("born Date?") && !pulled.schema.contains("\nenum "), "{}", pulled.schema);
            for gap in ["enum date has the name of a type of PostgreSQL", "column t_shadow.kind has type", "column t_shadow.kinds has type"] {
                assert!(pulled.gaps.iter().any(|g| g.contains(gap)), "{gap}: {:?}", pulled.gaps);
            }
            project(&pulled.schema);
        },
    );
}

#[test]
fn add_identity_refuses_a_column_that_owns_a_sequence_but_defaults_to_another() {
    with_database(
        "CREATE SEQUENCE other_seq; CREATE TABLE t_owns (id serial PRIMARY KEY); ALTER TABLE t_owns ALTER COLUMN id SET DEFAULT nextval('other_seq')",
        |conn, _, _| async move {
            let dir = Dir::new("identity");
            let pulled = pull(&*conn).await;
            let default = "@default(dbgenerated(\"nextval('other_seq'::regclass)\"))";
            assert!(pulled.schema.contains(default), "{}", pulled.schema);
            let migrations = make(&dir, &pulled.schema.replace(default, "@default(autoincrement())"));
            migrate::baseline(&*conn, &migrations).await.unwrap();
            let err = introspect::drift(&*conn, &lowering(), &migrations).await.err().unwrap().to_string();
            assert!(err.contains("t_owns.id: the column takes its values from a sequence it does not own"), "{err}");
        },
    );
}

#[test]
fn an_older_migrations_table_gets_the_baseline_column() {
    with_database(
        "CREATE TABLE monorm_migrations (name text PRIMARY KEY, checksum text NOT NULL, applied_at timestamptz NOT NULL DEFAULT now()); CREATE TABLE keep (id bigint PRIMARY KEY)",
        |conn, _, _| async move {
            let dir = Dir::new("older");
            let migrations = make(&dir, &pull(&*conn).await.schema);
            migrate::baseline(&*conn, &migrations).await.unwrap();
            assert_eq!(conn.query_text("SELECT baseline FROM monorm_migrations".into()).await.unwrap(), vec![vec![Some("t".to_string())]]);
        },
    );
}

#[test]
fn comments_cannot_escape_the_shadow() {
    with_database("CREATE TABLE victim (id bigint PRIMARY KEY); CREATE TABLE t (id bigint PRIMARY KEY);", |conn, url, name| async move {
        conn.batch(format!("ALTER DATABASE \"{name}\" SET standard_conforming_strings = off")).await.unwrap();
        conn.batch("SET standard_conforming_strings = on; COMMENT ON TABLE t IS 'x\\''; COMMIT; DROP TABLE victim; --'".into()).await.unwrap();
        let legacy = db::connect(&url, 1).await.unwrap();
        let pulled = pull(&*legacy).await;
        conn.batch(format!("ALTER DATABASE \"{name}\" RESET standard_conforming_strings")).await.unwrap();
        let exists = conn.query_text("SELECT to_regclass('victim') IS NOT NULL".into()).await.unwrap();
        assert_eq!(exists, vec![vec![Some("t".to_string())]]);
        let shadows = conn.query_text("SELECT count(*) FROM pg_namespace WHERE nspname LIKE 'monorm_shadow%'".into()).await.unwrap();
        assert_eq!(shadows, vec![vec![Some("0".to_string())]]);
        assert!(pulled.steps.is_empty(), "{:?}", pulled.steps);
    });
}

#[test]
fn drift_after_an_enum_value_recreates_the_columns() {
    with_database(
        "CREATE TYPE order_state AS ENUM ('new', 'paid'); CREATE TABLE orders (id bigint PRIMARY KEY, state order_state);",
        |conn, _, _| async move {
            let dir = Dir::new("enum");
            let migrations = make(&dir, &pull(&*conn).await.schema);
            migrate::baseline(&*conn, &migrations).await.unwrap();
            conn.batch("ALTER TYPE order_state ADD VALUE 'refunded'".into()).await.unwrap();
            let drift = introspect::drift(&*conn, &lowering(), &migrations).await.unwrap();
            let sql: Vec<_> = drift.steps.iter().map(|s| s.sql.clone()).collect();
            assert!(sql.join("\n").contains("ALTER COLUMN \"state\" TYPE"), "{sql:?}");
        },
    );
}

#[test]
fn drift_after_pulling_an_interval_with_a_precision_is_a_step_not_a_refusal() {
    with_database("CREATE TABLE jobs (id bigint PRIMARY KEY, timeout interval(3))", |conn, _, _| async move {
        let dir = Dir::new("interval");
        let pulled = pull(&*conn).await;
        assert!(pulled.schema.contains("Duration"), "{}", pulled.schema);
        let migrations = make(&dir, &pulled.schema);
        migrate::baseline(&*conn, &migrations).await.unwrap();
        let drift = introspect::drift(&*conn, &lowering(), &migrations).await.unwrap();
        let sql: Vec<_> = drift.steps.iter().map(|s| s.sql.clone()).collect();
        assert!(sql.join("\n").contains("ALTER COLUMN \"timeout\" TYPE"), "{sql:?}");
    });
}

#[test]
fn pull_reports_what_it_cannot_write() {
    with_database(LOSSY, |conn, _, _| async move {
        let dir = Dir::new("lossy");
        let pulled = pull(&*conn).await;
        let (text, gaps) = (&pulled.schema, pulled.gaps.join("\n"));
        assert!(gaps.contains("references other.users, outside the schema; it is left out"), "{gaps}");
        assert!(!text.contains("fields: [user_id]"));
        assert!(gaps.contains("table profiles has row-level security"), "{gaps}");
        assert!(gaps.contains("booking.booking_a_uniq has INCLUDE columns"), "{gaps}");
        assert!(gaps.contains("table cache is UNLOGGED") && gaps.contains("table cache has storage options (fillfactor=80)"), "{gaps}");
        assert!(text.matches("name: \"positive\")").count() == 2 && text.matches("map: \"fk_p\")").count() == 2, "{text}");
        assert!(text.contains("map: \"uq2\", nulls_not_distinct: true"), "{text}");
        assert!(text.contains("@@index([d], name: \"t_d_idx\")"), "{text}");
        assert!(text.contains("class_ Int? @map(\"class\")"), "{text}");
        assert!(text.contains("@default(dbgenerated(\"0.00\"))"), "{text}");
        assert!(!text.contains("@@trigger(t_g") && gaps.contains("trigger t.t_g calls g, which is not pulled"), "{gaps}");
        let steps: Vec<_> = pulled.steps.iter().map(|s| s.summary.as_str()).collect();
        assert_eq!(steps, ["drop trigger t_g on t", "drop function g()"]);

        let migrations = make(&dir, text);
        let other = db::connect(&urls().unwrap().0, 1).await.unwrap();
        other.batch("DROP SCHEMA public CASCADE; CREATE SCHEMA public".into()).await.unwrap();
        migrate::upgrade(&*other, &lowering(), &migrations, None, None, true).await.unwrap();
    });
}

const TRIGGERS_DATABASE: &str = "provider = \"postgresql\"\nbypass_roles = [\"monorm_trigger_bypass\"]";
const TRIGGERS: &str = r#"
model Item {
  id BigInt @id
  title String
  updated_at DateTime
  @@map("items")
  @@trigger(touch, when: before, operation: [update], condition: [any_change(title)], skippable: true, func: "BEGIN RETURN NEW; END;")
  @@trigger(seen, referencing(new: n), when: after, operation: [insert], level: statement, func: "BEGIN RETURN NULL; END;")
  @@trigger(settled, when: after, operation: [insert], deferrable: deferred, func: "BEGIN RETURN NULL; END;")
  @@trigger(plain, when: after, operation: [delete], func: "BEGIN RETURN NULL; END;")
}
"#;

async fn trigger_states(conn: &dyn Driver, target: &monorm_core::migrate::model::DbSchema) -> Vec<(String, String)> {
    introspect::audit_triggers(conn, target).await.unwrap().into_iter().map(|t| (t.name, t.state.label().to_owned())).collect()
}

fn states(list: &[(&str, &str)]) -> Vec<(String, String)> { list.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect() }

#[test]
fn audit_reports_each_state_of_a_trigger_and_pull_reads_the_forms_back() {
    let setup = "DO $$ BEGIN IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'monorm_trigger_bypass') THEN CREATE ROLE monorm_trigger_bypass; END IF; END $$;";
    with_database(setup, |conn, _, _| async move {
        let dir = Dir::new("triggers");
        let migrations = make_with(&dir, TRIGGERS, TRIGGERS_DATABASE);
        migrate::upgrade(&*conn, &lowering(), &migrations, None, None, true).await.unwrap();
        let target = ddl::snapshot(&lowering().schema(&ddl::files::latest_state(&migrations).unwrap()).unwrap()).unwrap();
        let all_installed = states(&[("plain", "installed"), ("seen", "installed"), ("settled", "installed"), ("touch", "installed")]);
        assert_eq!(trigger_states(&*conn, &target).await, all_installed);

        let pulled = pull(&*conn).await;
        let text = &pulled.schema;
        assert!(text.contains("referencing(new: n)") && text.contains("deferrable: deferred") && text.contains("level: statement"), "{text}");
        assert!(pulled.steps.is_empty(), "{:?}", pulled.steps);

        conn.batch(
            "ALTER TABLE items DISABLE TRIGGER plain;
             DO $$ DECLARE f regproc; BEGIN
               SELECT tgfoid INTO f FROM pg_trigger WHERE tgname = 'settled';
               DROP TRIGGER settled ON items;
               EXECUTE format('CREATE TRIGGER settled AFTER INSERT ON items FOR EACH ROW EXECUTE FUNCTION %s()', f);
               DROP TRIGGER seen ON items;
               EXECUTE format('CREATE TRIGGER extra AFTER INSERT ON items FOR EACH ROW EXECUTE FUNCTION %s()', f);
             END $$"
                .into(),
        )
        .await
        .unwrap();
        let found = trigger_states(&*conn, &target).await;
        assert_eq!(found, states(&[("extra", "unknown"), ("plain", "disabled"), ("seen", "missing"), ("settled", "outdated"), ("touch", "installed")]));
    });
}

#[test]
fn postgres_pull_unmanaged_baselines_without_owning_the_tables() {
    with_database(
        "CREATE UNLOGGED TABLE accounts (id bigint PRIMARY KEY); CREATE UNLOGGED TABLE jobs (id bigint PRIMARY KEY REFERENCES accounts); INSERT INTO accounts VALUES (1)",
        |conn, _, _| async move {
            let pulled = introspect::pull_with(&*conn, &dsl::Installed::new(), true).await.unwrap();
            assert_eq!(pulled.schema.matches("@@managed(false)").count(), 2, "{}", pulled.schema);
            let dir = Dir::new("unmanaged");
            let migrations = make(&dir, &pulled.schema);
            let first = ddl::files::list(&migrations).unwrap().remove(0);
            let file = std::fs::read_to_string(&first.path).unwrap();
            // An unmanaged table is state only: every model is `managed: false` and the migration renders no table.
            let doc: serde_json::Value = serde_json::from_str(&file).unwrap();
            let models: Vec<_> = doc["operations"].as_array().unwrap().iter().filter_map(|op| op.get("create_model")).collect();
            assert_eq!(models.len(), 2, "{file}");
            assert!(models.iter().all(|m| m["model"]["managed"] == false), "{file}");
            let sql = ddl::render_migration(&lowering(), &migrations, &first.name, ddl::render::Direction::Up).unwrap();
            assert!(!sql.contains("CREATE TABLE"), "{sql}");
            migrate::baseline(&*conn, &migrations).await.unwrap();
            conn.batch("ALTER TABLE accounts ADD COLUMN outside_monorm text".into()).await.unwrap();
            let drift = introspect::drift(&*conn, &lowering(), &migrations).await.unwrap();
            assert!(drift.steps.is_empty() && drift.gaps.is_empty(), "{drift:?}");
            assert_eq!(conn.query_text("SELECT id FROM accounts".into()).await.unwrap(), vec![vec![Some("1".into())]]);
        },
    );
}

const DJANGO_PG: &str = "CREATE TABLE blog_author (id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY);
CREATE TABLE blog_post (
  id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
  author_id bigint NOT NULL CONSTRAINT blog_post_author_id_9f3a_fk_blog_author_id REFERENCES blog_author (id) DEFERRABLE INITIALLY DEFERRED,
  status varchar(20) NOT NULL CONSTRAINT blog_post_status_check CHECK (status IN ('draft', 'in review')),
  rank bigint NOT NULL CONSTRAINT blog_post_rank_in CHECK (rank IN (1, 10, -1)),
  score integer NOT NULL CONSTRAINT blog_post_score_range CHECK (score >= 0 AND score <= 5),
  title varchar(20) NOT NULL,
  note varchar(40) NOT NULL,
  CONSTRAINT blog_post_title_0a2b_uniq UNIQUE (title)
);
CREATE INDEX blog_post_note_5e_like ON blog_post (note varchar_pattern_ops);
CREATE INDEX blog_post_author_id_7c1d ON blog_post (author_id)";

const DJANGO_SQLITE: &str = "CREATE TABLE blog_author (id integer NOT NULL PRIMARY KEY AUTOINCREMENT);
CREATE TABLE blog_post (
  id integer NOT NULL PRIMARY KEY AUTOINCREMENT,
  author_id bigint NOT NULL REFERENCES blog_author (id) DEFERRABLE INITIALLY DEFERRED,
  status varchar(20) NOT NULL CHECK (status IN ('draft', 'in review')),
  rank integer NOT NULL CHECK (rank IN (1, 10, -1)),
  score integer NOT NULL CHECK (score >= 0 AND score <= 5),
  title varchar(20) NOT NULL UNIQUE,
  note varchar(40) NOT NULL
);
CREATE INDEX blog_post_author_id_7c1d ON blog_post (author_id)";

/// `pull --unmanaged` of a Django-made database, then `drift --unmanaged --strict` of the pulled schema.
async fn pull_django(conn: &dyn Driver, database: &str) -> String {
    let pulled = introspect::pull_with(conn, &dsl::Installed::new(), true).await.unwrap().schema;
    for wanted in [
        "enum BlogPostStatus {",
        "in_review @map(\"in review\")",
        "@@storage(text)",
        "enum BlogPostRank {",
        "V10 @value(10)",
        "VMinus1 @value(-1)",
        "@@storage(int)",
        "@check(((",
        "note String",
    ] {
        assert!(pulled.contains(wanted), "{wanted}\n{pulled}");
    }
    for gone in ["map:", "deferrable", "blog_post_status_check", "_uniq", "_fk_", "@@check"] {
        assert!(!pulled.contains(gone), "{gone}\n{pulled}");
    }
    let compiled = dsl::compile_project_with(&pulled, None, &dsl::Installed::new().with_database(database).unwrap()).unwrap();
    let (_, schema) = dsl::check(compiled.ir).unwrap();
    let target = ddl::snapshot(&schema).unwrap();
    let found = introspect::unmanaged_differences(conn, &target).await.unwrap();
    assert!(found.is_empty(), "{found:?}\n{pulled}");
    pulled
}

#[test]
fn postgres_pull_unmanaged_of_a_django_database_has_no_ddl_arguments_and_no_drift() {
    with_database(DJANGO_PG, |conn, _, _| async move {
        let pulled = pull_django(&*conn, "provider = \"postgresql\"").await;
        assert!(pulled.contains("status BlogPostStatus @db.VarChar(20)"), "{pulled}");
        assert!(pulled.contains("rank BlogPostRank @db.BigInt"), "{pulled}");
        assert!(pulled.contains("title String @unique @db.VarChar(20)"), "{pulled}");
        assert!(pulled.contains("@@index([note(ops: raw(\"varchar_pattern_ops\"))])"), "{pulled}");
    });
}

#[test]
fn sqlite_pull_unmanaged_of_a_django_database_has_no_ddl_arguments_and_no_drift() {
    let file = std::env::temp_dir().join(format!("monorm-pull-django-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let conn = db::connect(&format!("sqlite://{}", file.display()), 1).await.unwrap();
        conn.batch(DJANGO_SQLITE.into()).await.unwrap();
        let pulled = pull_django(&*conn, "provider = \"sqlite\"").await;
        assert!(!pulled.contains("@db."), "{pulled}");
        conn.close().await;
    });
    let _ = std::fs::remove_file(&file);
}
