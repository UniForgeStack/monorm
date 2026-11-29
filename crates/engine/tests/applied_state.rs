//! The applied state: the physical state that the bookkeeping stores, the refresh that `migrate` runs when
//! the lowering of the applied migrations changes, and the refusal of `rollback` until then.
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use monorm_core::{dsl, migrate as ddl};
use monorm_engine::{db::{self, Driver}, migrate};

fn runtime() -> tokio::runtime::Runtime { tokio::runtime::Runtime::new().unwrap() }

/// The PostgreSQL tests share one set of tables.
static POSTGRES: Mutex<()> = Mutex::new(());

struct Dir(PathBuf);

impl Dir {
    fn new(label: &str) -> Dir {
        static NEXT: Mutex<u32> = Mutex::new(0);
        let n = { let mut n = NEXT.lock().unwrap(); *n += 1; *n };
        let path = std::env::temp_dir().join(format!("monorm-applied-state-{}-{label}-{n}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Dir(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

struct Live {
    db: Arc<dyn Driver>,
    dir: Dir,
    postgres: bool,
    _lock: Option<MutexGuard<'static, ()>>,
}

fn pg_url() -> String {
    std::env::var("ORM_RUST_TEST_POSTGRES_URL").or_else(|_| std::env::var("ORM_TEST_DATABASE_URL")).unwrap_or_else(|_| "postgres://postgres:postgres@localhost/orm_test".into())
}

async fn live(dialect: &str, label: &str) -> Live {
    let postgres = dialect == "postgresql";
    let lock = postgres.then(|| POSTGRES.lock().unwrap_or_else(|e| e.into_inner()));
    let db = db::connect(&if postgres { pg_url() } else { "sqlite://:memory:".to_string() }, 2).await.unwrap();
    db.batch("DROP TABLE IF EXISTS item; DROP TABLE IF EXISTS p_item; DROP TABLE IF EXISTS gadget; DROP TABLE IF EXISTS monorm_migrations; DROP TABLE IF EXISTS monorm_migration_state".into()).await.unwrap();
    if postgres { db.batch("DROP FUNCTION IF EXISTS f(); DROP FUNCTION IF EXISTS item_guarded()".into()).await.unwrap(); }
    Live { db, dir: Dir::new(label), postgres, _lock: lock }
}

/// A model with a trigger that bypass roles skip: the `bypass_roles` setting shows in the trigger.
fn trigger_source(roles: &str) -> String {
    format!(
        "// db: provider = \"postgresql\" | bypass_roles = [{roles}]\nfunction f {{\nreturns = trigger\nlanguage = plpgsql\nbody = \"\"\"\nBEGIN RETURN NULL; END;\n\"\"\"\n}}\n\
         model Item {{\n  id BigInt @id\n  stock Int\n  @@trigger(guarded, when: before, operation: [insert], condition: \"NEW.stock > 0\", skippable: true, func: \"BEGIN RETURN NEW; END;\")\n}}\n"
    )
}

const SQLITE_ITEM: &str = "// db: provider = \"sqlite\"\nmodel Item {\n  id Int @id\n  stock Int\n}\n";
const SQLITE_ITEM_GADGET: &str = "// db: provider = \"sqlite\"\nmodel Item {\n  id Int @id\n  stock Int\n}\nmodel Gadget {\n  id Int @id\n}\n";

/// A test source names its `[database]` keys in a first line `// db: key = value | key = value`.
fn database_of(source: &str) -> dsl::Installed {
    let keys = source.lines().next().and_then(|line| line.strip_prefix("// db: ")).expect("a `// db:` first line").replace(" | ", "\n");
    dsl::Installed::new().with_database(&keys).unwrap()
}

fn project(source: &str) -> ddl::logical::Project {
    let compiled = dsl::compile_project_with(source, None, &database_of(source)).unwrap();
    ddl::logical::Project::of(&compiled.logical.clone().unwrap(), &compiled.ir, &[]).unwrap()
}

impl Live {
    /// Make the migration that leads to `source` and apply it.
    async fn migrate(&self, source: &str) -> ddl::logical::Lowering {
        let project = project(source);
        assert!(ddl::files::make(&self.dir.0, &project, &Default::default()).unwrap().is_some(), "no change to migrate");
        migrate::upgrade(&*self.db, &project.lowering, &self.dir.0, None, None, false).await.unwrap();
        project.lowering
    }

    async fn stored(&self) -> Vec<String> {
        self.db.query_text("SELECT state FROM monorm_migration_state".into()).await.unwrap().into_iter().map(|r| r[0].clone().unwrap()).collect()
    }

    /// The stored state is the lowering of the first `n` migrations under `lowering`.
    async fn assert_state(&self, lowering: &ddl::logical::Lowering, n: usize) {
        let list = ddl::files::list(&self.dir.0).unwrap();
        let mut state = ddl::logical::State::default();
        for m in &list[..n] {
            state = ddl::logical::replay_operations(state, &ddl::files::read(m).unwrap().operations);
        }
        let want: serde_json::Value = serde_json::from_str(&ddl::stored_state_json(&ddl::render::lowered(&lowering.with_dialect(self.db.dialect()), &state).unwrap()).unwrap()).unwrap();
        let stored = self.stored().await;
        assert_eq!(stored.len(), 1, "one state row");
        assert_eq!(serde_json::from_str::<serde_json::Value>(&stored[0]).unwrap(), want);
    }

    async fn trigger(&self) -> String {
        self.db.query_text("SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE tgname = 'guarded'".into()).await.unwrap()[0][0].clone().unwrap()
    }

    /// Leave the shared database as the other tests expect it: without these tables and functions.
    async fn close(self) {
        self.db.batch("DROP TABLE IF EXISTS item; DROP TABLE IF EXISTS p_item; DROP TABLE IF EXISTS gadget; DROP TABLE IF EXISTS monorm_migrations; DROP TABLE IF EXISTS monorm_migration_state".into()).await.unwrap();
        if self.postgres { self.db.batch("DROP FUNCTION IF EXISTS f(); DROP FUNCTION IF EXISTS item_guarded()".into()).await.unwrap(); }
        self.db.close().await;
    }
}

#[test]
fn the_first_migrate_stores_the_lowering_and_runs_no_refresh() {
    runtime().block_on(async {
        let live = live("postgresql", "first").await;
        let a = live.migrate(&trigger_source("\"ops\"")).await;
        live.assert_state(&a, 1).await;
        assert!(migrate::pending_refresh(&*live.db, &a, &live.dir.0).await.unwrap().is_none());
        // a database that older code migrated has no state: the next run stores the lowering and runs no refresh
        live.db.batch("DROP TABLE monorm_migration_state".into()).await.unwrap();
        let b = project(&trigger_source("\"ops\", \"admin\"")).lowering;
        assert!(migrate::pending_refresh(&*live.db, &b, &live.dir.0).await.unwrap().is_none());
        assert!(migrate::upgrade(&*live.db, &b, &live.dir.0, None, None, false).await.unwrap().is_empty());
        live.assert_state(&b, 1).await;
        assert!(!live.trigger().await.contains("admin"), "no refresh ran: {}", live.trigger().await);
        live.close().await;
    });
}

#[test]
fn a_changed_setting_is_a_refresh_that_migrate_runs_and_stores() {
    runtime().block_on(async {
        let live = live("postgresql", "setting").await;
        live.migrate(&trigger_source("\"ops\"")).await;
        assert!(live.trigger().await.contains("'ops'") && !live.trigger().await.contains("'admin'"));
        let b = project(&trigger_source("\"ops\", \"admin\"")).lowering;
        let pending = migrate::pending_refresh(&*live.db, &b, &live.dir.0).await.unwrap().expect("a refresh is pending");
        assert!(!pending.is_empty());
        assert!(migrate::upgrade(&*live.db, &b, &live.dir.0, None, None, false).await.unwrap().is_empty(), "no migration was pending");
        assert!(live.trigger().await.contains("'admin'"), "{}", live.trigger().await);
        live.assert_state(&b, 1).await;
        assert!(migrate::pending_refresh(&*live.db, &b, &live.dir.0).await.unwrap().is_none());
        live.close().await;
    });
}

/// A changed app prefix renames the tables of the app: the rows stay.
async fn a_changed_prefix(dialect: &str, source: &str) {
    let live = live(dialect, "prefix").await;
    let a = live.migrate(source).await;
    live.db.batch("INSERT INTO item (id, stock) VALUES (7, 3)".into()).await.unwrap();
    let mut b = a.clone();
    let app = project(source).state.models.iter().map(|m| m["name"].as_str().unwrap().split_once('.').map_or("", |(app, _)| app).to_owned()).next().unwrap();
    b.prefixes.insert(app, "p_".into());
    assert!(!migrate::pending_refresh(&*live.db, &b, &live.dir.0).await.unwrap().expect("a refresh is pending").is_empty());
    assert!(migrate::upgrade(&*live.db, &b, &live.dir.0, None, None, false).await.unwrap().is_empty(), "no migration was pending");
    assert_eq!(live.db.query_text("SELECT id FROM p_item".into()).await.unwrap()[0][0].as_deref(), Some("7"));
    assert!(live.db.query_text("SELECT id FROM item".into()).await.is_err(), "the unprefixed table is gone");
    live.assert_state(&b, 1).await;
    assert!(migrate::pending_refresh(&*live.db, &b, &live.dir.0).await.unwrap().is_none());
    live.close().await;
}

#[test]
fn a_changed_app_prefix_is_a_refresh_that_migrate_runs_and_stores() {
    runtime().block_on(async {
        a_changed_prefix("postgresql", "// db: provider = \"postgresql\"\nmodel Item {\n  id BigInt @id\n  stock Int\n}\n").await;
        a_changed_prefix("sqlite", SQLITE_ITEM).await;
    });
}

#[test]
fn a_rollback_on_a_database_with_no_stored_state_stores_the_remaining_lowering() {
    runtime().block_on(async {
        let live = live("postgresql", "unstored").await;
        live.migrate(&trigger_source("\"ops\"")).await;
        let a = live.migrate(&format!("{}{GADGET}", trigger_source("\"ops\""))).await;
        live.db.batch("DROP TABLE monorm_migration_state".into()).await.unwrap();
        migrate::downgrade(&*live.db, &a, &live.dir.0, migrate::Down::Steps(1), None, false, true).await.unwrap();
        live.assert_state(&a, 1).await;
        live.close().await;
    });
}

const GADGET: &str = "model Gadget {\n  id BigInt @id\n}\n";

#[test]
fn the_refresh_runs_before_the_pending_migrations() {
    runtime().block_on(async {
        let live = live("postgresql", "before").await;
        live.migrate(&trigger_source("\"ops\"")).await;
        // one run: the new setting reaches the trigger and the new migration creates its table
        let b = live.migrate(&format!("{}{GADGET}", trigger_source("\"ops\", \"admin\""))).await;
        assert!(live.trigger().await.contains("'admin'"));
        live.assert_state(&b, 2).await;
        live.close().await;
    });
}

#[test]
fn rollback_refuses_while_a_refresh_is_pending_and_leaves_the_remaining_lowering() {
    runtime().block_on(async {
        let live = live("postgresql", "rollback").await;
        live.migrate(&trigger_source("\"ops\"")).await;
        live.migrate(&format!("{}{GADGET}", trigger_source("\"ops\", \"admin\""))).await;
        // the setting changes again: the stored state no longer matches the lowering of the replay
        let c = project(&trigger_source("\"ops\", \"admin\", \"audit\"")).lowering;
        let refused = migrate::downgrade(&*live.db, &c, &live.dir.0, migrate::Down::Steps(1), None, false, true).await.unwrap_err().to_string();
        assert!(refused.contains("refresh") && refused.contains("`migrate`"), "{refused}");
        assert_eq!(migrate::applied_names(&*live.db).await.unwrap().len(), 2, "nothing was reverted");
        // after `migrate` the rollback runs, and the state is the lowering of the remaining replay
        migrate::upgrade(&*live.db, &c, &live.dir.0, None, None, false).await.unwrap();
        migrate::downgrade(&*live.db, &c, &live.dir.0, migrate::Down::Steps(1), None, false, true).await.unwrap();
        live.assert_state(&c, 1).await;
        assert!(live.trigger().await.contains("'audit'"));
        live.close().await;
    });
}

#[test]
fn a_refresh_that_drops_data_waits_for_the_destructive_flag() {
    runtime().block_on(async {
        for dialect in ["postgresql", "sqlite"] {
            let live = live(dialect, "gate").await;
            let source = |s: &str| if live.postgres { s.replace("sqlite", "postgresql") } else { s.to_string() };
            let lowering = live.migrate(&source(SQLITE_ITEM)).await;
            // the stored state of a database that older code migrated had one more table: the lowering no longer has it
            let wider = project(&source(SQLITE_ITEM_GADGET));
            let old = ddl::render::lowered(&wider.lowering.with_dialect(live.db.dialect()), &wider.state).unwrap();
            live.db.batch(format!("CREATE TABLE gadget (id bigint PRIMARY KEY); INSERT INTO gadget (id) VALUES (1); INSERT INTO monorm_migration_state (id, state) VALUES (1, '{}') ON CONFLICT (id) DO UPDATE SET state = excluded.state", serde_json::to_string(&old).unwrap().replace('\'', "''"))).await.unwrap();
            let pending = migrate::pending_refresh(&*live.db, &lowering, &live.dir.0).await.unwrap().expect("a refresh is pending");
            assert!(pending.iter().any(|s| !s.destructive.is_empty()), "{dialect}: {:?}", pending);
            let refused = migrate::upgrade(&*live.db, &lowering, &live.dir.0, None, None, false).await.unwrap_err().to_string();
            assert!(refused.contains("the refresh") && refused.contains("--allow-destructive"), "{dialect}: {refused}");
            assert_eq!(live.db.query_text("SELECT count(*) FROM gadget".into()).await.unwrap()[0][0].as_deref(), Some("1"), "{dialect}: the row stays");
            migrate::upgrade(&*live.db, &lowering, &live.dir.0, None, None, true).await.unwrap();
            assert!(live.db.query_text("SELECT 1 FROM gadget".into()).await.is_err(), "{dialect}: the refresh dropped the table");
            live.assert_state(&lowering, 1).await;
            live.close().await;
        }
    });
}

const SQLITE_ITEM_NULLABLE: &str = "// db: provider = \"sqlite\"\nmodel Item {\n  id Int @id\n  stock Int?\n}\n";
const SQLITE_TWO_TABLES: &str = "// db: provider = \"sqlite\"\nmodel Item {\n  id Int @id\n  stock Int\n}\nmodel Gadget {\n  id Int @id\n}\nmodel Widget {\n  id Int @id\n}\n";

#[test]
fn a_refresh_rebuilds_a_sqlite_table_and_stores_the_new_state() {
    runtime().block_on(async {
        let live = live("sqlite", "sqlite-refresh").await;
        let lowering = live.migrate(SQLITE_ITEM).await;
        // the stored state says `stock` is nullable, the lowering says it is not: SQLite rebuilds the table
        let older = project(SQLITE_ITEM_NULLABLE);
        let old = ddl::render::lowered(&older.lowering.with_dialect(live.db.dialect()), &older.state).unwrap();
        live.db.batch(format!("UPDATE monorm_migration_state SET state = '{}'", serde_json::to_string(&old).unwrap().replace('\'', "''"))).await.unwrap();
        live.db.batch("INSERT INTO item (id, stock) VALUES (1, 5)".into()).await.unwrap();
        let pending = migrate::pending_refresh(&*live.db, &lowering, &live.dir.0).await.unwrap().expect("a refresh is pending");
        assert!(!pending.is_empty());
        assert!(migrate::upgrade(&*live.db, &lowering, &live.dir.0, None, None, false).await.unwrap().is_empty());
        live.assert_state(&lowering, 1).await;
        assert!(migrate::pending_refresh(&*live.db, &lowering, &live.dir.0).await.unwrap().is_none());
        assert_eq!(live.db.query_text("SELECT stock FROM item".into()).await.unwrap()[0][0].as_deref(), Some("5"), "the row stays");
        live.close().await;
    });
}

#[test]
fn a_rollback_to_zero_stores_an_empty_snapshot_and_the_next_migrate_replaces_it() {
    runtime().block_on(async {
        for dialect in ["sqlite", "postgresql"] {
            let live = live(dialect, "zero").await;
            let lowering = live.migrate(&if live.postgres { SQLITE_ITEM.replace("sqlite", "postgresql") } else { SQLITE_ITEM.to_string() }).await;
            migrate::downgrade(&*live.db, &lowering, &live.dir.0, migrate::Down::Steps(1), None, false, true).await.unwrap();
            assert!(migrate::applied_names(&*live.db).await.unwrap().is_empty());
            live.assert_state(&lowering, 0).await;
            // nothing is applied: the next run drops the empty snapshot, applies the migration and stores its state
            assert_eq!(migrate::upgrade(&*live.db, &lowering, &live.dir.0, None, None, false).await.unwrap().len(), 1, "{dialect}");
            live.assert_state(&lowering, 1).await;
            live.close().await;
        }
    });
}

#[test]
fn a_partial_migration_stores_the_state_of_the_operations_that_ran() {
    runtime().block_on(async {
        let live = live("sqlite", "partial").await;
        let lowering = live.migrate(SQLITE_ITEM).await;
        let project = project(SQLITE_TWO_TABLES);
        assert!(ddl::files::make(&live.dir.0, &project, &Default::default()).unwrap().is_some());
        let list = ddl::files::list(&live.dir.0).unwrap();
        let ops = ddl::files::read(&list[1]).unwrap().operations;
        assert!(ops.len() >= 2, "{ops:?}");
        migrate::upgrade(&*live.db, &lowering, &live.dir.0, Some(&list[1].name), Some(migrate::parse_slice("1-1").unwrap()), false).await.unwrap();
        let mut state = ddl::logical::replay_operations(Default::default(), &ddl::files::read(&list[0]).unwrap().operations);
        state = ddl::logical::replay_operations(state, &ops[..1]);
        let want: serde_json::Value = serde_json::from_str(&ddl::stored_state_json(&ddl::render::lowered(&lowering.with_dialect(live.db.dialect()), &state).unwrap()).unwrap()).unwrap();
        let stored = live.stored().await;
        assert_eq!(serde_json::from_str::<serde_json::Value>(&stored[0]).unwrap(), want, "the state of the first operation only");
        live.close().await;
    });
}

#[test]
fn a_failing_pending_migration_leaves_the_database_and_the_stored_state_as_they_were() {
    runtime().block_on(async {
        let live = live("postgresql", "failing").await;
        let a = live.migrate(&trigger_source("\"ops\"")).await;
        // the setting changes and a migration is pending, but the slice is out of range: plan_up fails before any write
        let next = format!("{}{GADGET}", trigger_source("\"ops\", \"admin\""));
        let b = project(&next);
        assert!(ddl::files::make(&live.dir.0, &b, &Default::default()).unwrap().is_some());
        let name = ddl::files::list(&live.dir.0).unwrap()[1].name.clone();
        let err = migrate::upgrade(&*live.db, &b.lowering, &live.dir.0, Some(&name), Some(migrate::parse_slice("9-9").unwrap()), false).await.unwrap_err().to_string();
        assert!(err.contains("out of range"), "{err}");
        assert!(!live.trigger().await.contains("admin"), "the refresh did not run: {}", live.trigger().await);
        live.assert_state(&a, 1).await;
        assert_eq!(migrate::applied_names(&*live.db).await.unwrap().len(), 1);
        live.close().await;
    });
}
