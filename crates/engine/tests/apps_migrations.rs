//! Per-app migration histories run against real databases: the graph order, `migrate <app>`,
//! a rollback that a dependency refuses, and the upgrade of a database that holds bare record names.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use monorm_core::migrate::{files::MakeOptions, histories::{self, Layout}, logical::Lowering};
use monorm_core::{dsl, migrate as ddl, settings::{self, Settings}};
use monorm_engine::{db::{self, Driver}, migrate};

fn runtime() -> tokio::runtime::Runtime { tokio::runtime::Runtime::new().unwrap() }

/// The PostgreSQL tests share one set of tables.
static POSTGRES: Mutex<()> = Mutex::new(());

fn pg_url() -> String {
    std::env::var("ORM_RUST_TEST_POSTGRES_URL").unwrap_or_else(|_| "postgres://postgres:postgres@localhost/orm_test".into())
}

struct Project {
    dir: PathBuf,
}

impl Drop for Project {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.dir); }
}

impl Project {
    fn new(label: &str, provider: &str, apps: &str, files: &[(&str, &str)]) -> Project {
        static NEXT: Mutex<u32> = Mutex::new(0);
        let n = { let mut n = NEXT.lock().unwrap(); *n += 1; *n };
        let dir = std::env::temp_dir().join(format!("monorm-apps-migrations-{}-{label}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("monorm.toml"), format!("[database]\nprovider = \"{provider}\"\n[apps]\n{apps}")).unwrap();
        for (path, content) in files {
            std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(dir.join(path), content).unwrap();
        }
        Project { dir }
    }

    fn compile(&self) -> (Layout, ddl::logical::Project) {
        let settings = Settings::load(&self.dir).unwrap();
        let mut installed = dsl::Installed::new();
        installed.database = settings.database().unwrap();
        installed.project = settings.apps().unwrap();
        installed.settings_dir = Some(self.dir.clone());
        let anchor = settings::anchor(&installed.project).unwrap().to_path_buf();
        let compiled = ddl::dialects::compile(&anchor, &installed).unwrap();
        let layout = Layout::of_state(&compiled.compiled.apps, &compiled.project.state, &self.dir, "migrations").unwrap();
        (layout, compiled.project)
    }

    /// Writes the migration files of the project, and gives the layout and the lowering.
    fn make(&self) -> (Layout, Lowering) {
        let (layout, project) = self.compile();
        histories::make_in(&layout, &project, &MakeOptions::default()).unwrap();
        (layout, project.lowering)
    }

    /// The number of files that one more `make` writes.
    fn written_again(&self) -> usize {
        let (layout, project) = self.compile();
        histories::make_in(&layout, &project, &MakeOptions::default()).unwrap().len()
    }

    /// Replaces the `[apps]` table and the schema files of the project.
    fn change(&self, provider: &str, apps: &str, files: &[(&str, &str)]) {
        std::fs::write(self.dir.join("monorm.toml"), format!("[database]\nprovider = \"{provider}\"\n[apps]\n{apps}")).unwrap();
        for (path, content) in files {
            std::fs::create_dir_all(self.dir.join(path).parent().unwrap()).unwrap();
            std::fs::write(self.dir.join(path), content).unwrap();
        }
    }

    fn files_in(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.join(dir)).map(|d| d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        names.sort();
        names
    }
}

async fn connect(provider: &str) -> (Arc<dyn Driver>, Option<std::sync::MutexGuard<'static, ()>>) {
    let sqlite = provider == "sqlite";
    let lock = (!sqlite).then(|| POSTGRES.lock().unwrap_or_else(|e| e.into_inner()));
    let db = db::connect(&if sqlite { "sqlite://:memory:".to_string() } else { pg_url() }, 2).await.unwrap();
    clean(&*db).await;
    (db, lock)
}

/// The other PostgreSQL tests drop `shop` alone, so these tests leave no table behind.
async fn clean(db: &dyn Driver) {
    db.batch("DROP TABLE IF EXISTS invoice; DROP TABLE IF EXISTS \"order\"; DROP TABLE IF EXISTS shop; DROP TABLE IF EXISTS monorm_migrations; DROP TABLE IF EXISTS monorm_migration_state".into()).await.unwrap();
    // PostgreSQL only: the SQLite syntax refuses these, and that is fine
    let _ = db.batch("DROP TABLE IF EXISTS log CASCADE".into()).await;
    let _ = db.batch("DROP TYPE IF EXISTS level".into()).await;
}

const PROVIDERS: [&str; 2] = ["postgresql", "sqlite"];
const APPS: &str = "common = \"apps/common/common.prisma\"\norders = \"apps/orders/orders.prisma\"\n";
const COMMON: &str = "model Shop {\n  id   Int    @id\n  name String\n}\n";
const ORDERS: &str = "model Order {\n  id     Int  @id\n  shop   Shop @relation(fields: [shopId], references: [id])\n  shopId Int\n}\n";
const COMMON_FILE: &str = "common/0001_initial";
const ORDERS_FILE: &str = "orders/0001_initial";

fn names(done: &[migrate::Migration]) -> Vec<&str> { done.iter().map(|m| m.name.as_str()).collect() }

#[test]
fn migrate_applies_the_graph_in_order_and_migrate_an_app_applies_what_it_needs() {
    runtime().block_on(async {
        for provider in PROVIDERS {
            let project = Project::new("graph", provider, APPS, &[("apps/common/common.prisma", COMMON), ("apps/orders/orders.prisma", ORDERS)]);
            let (layout, lowering) = project.make();
            let (db, _lock) = connect(provider).await;
            // the project history has no file, so the order is the dependency order
            let done = migrate::upgrade(&*db, &lowering, &layout, None, None, true).await.unwrap();
            assert_eq!(names(&done), [COMMON_FILE, ORDERS_FILE], "{provider}");
            assert_eq!(migrate::applied_names(&*db).await.unwrap(), [COMMON_FILE, ORDERS_FILE], "{provider}");
            db.batch("INSERT INTO shop (id, name) VALUES (1, 'a'), (2, 'b'); INSERT INTO \"order\" (id, \"shopId\") VALUES (1, 1), (2, 2)".into()).await.unwrap();

            // a rollback of the app that another history needs is refused, and names the migration
            let refused = migrate::downgrade(&*db, &lowering, layout.scoped("common").unwrap(), migrate::Down::Steps(1), None, false, true).await.unwrap_err();
            assert!(refused.to_string().contains(&format!("{ORDERS_FILE} needs {COMMON_FILE}")), "{provider}: {refused}");
            let done = migrate::downgrade(&*db, &lowering, layout.scoped("orders").unwrap(), migrate::Down::Steps(1), None, false, true).await.unwrap();
            assert_eq!(names(&done), [ORDERS_FILE], "{provider}");
            let done = migrate::downgrade(&*db, &lowering, layout.scoped("common").unwrap(), migrate::Down::Steps(1), None, false, true).await.unwrap();
            assert_eq!(names(&done), [COMMON_FILE], "{provider}");
            assert!(migrate::applied_names(&*db).await.unwrap().is_empty());

            // one app with what it needs, and no other
            let done = migrate::upgrade(&*db, &lowering, layout.scoped("common").unwrap(), None, None, true).await.unwrap();
            assert_eq!(names(&done), [COMMON_FILE], "{provider}");
            let done = migrate::upgrade(&*db, &lowering, layout.scoped("orders").unwrap(), None, None, true).await.unwrap();
            assert_eq!(names(&done), [ORDERS_FILE], "{provider}");
            clean(&*db).await;
            db.close().await;
        }
    });
}

#[test]
fn a_database_with_bare_record_names_needs_one_update_to_use_apps() {
    runtime().block_on(async {
        for provider in PROVIDERS {
            // a project without [apps]: one folder, bare record names
            let project = Project::new("bare", provider, "main = \"schema.prisma\"\n", &[("schema.prisma", COMMON)]);
            let (layout, lowering) = project.make();
            let (db, _lock) = connect(provider).await;
            let bare = Layout::single(&project.dir.join("migrations"));
            migrate::upgrade(&*db, &lowering, &bare, None, None, true).await.unwrap();
            assert_eq!(migrate::applied_names(&*db).await.unwrap(), ["0001_initial"], "{provider}");

            // the same folder as the history of an app: the bare name is not a record of it
            let error = migrate::status(&*db, &layout).await.unwrap_err().to_string();
            assert!(error.contains("0001_initial"), "{provider}: {error}");
            db.batch("UPDATE monorm_migrations SET name = 'main/' || name".into()).await.unwrap();
            let status = migrate::status(&*db, &layout).await.unwrap();
            assert!(status.iter().all(|s| s.applied) && status.len() == 1, "{provider}");
            assert!(migrate::upgrade(&*db, &lowering, &layout, None, None, true).await.unwrap().is_empty(), "{provider}");
            clean(&*db).await;
            db.close().await;
        }
    });
}


const LEVEL_PG: &str = "enum Level {\n  low\n  high\n}\n";
const LEVEL_SQLITE: &str = "enum Level {\n  low\n  high\n  @@storage(text)\n}\n";
const SHOP_LAST: &str = "model Shop {\n  id          Int    @id\n  lastOrderId Int?\n  lastOrder   Order? @relation(fields: [lastOrderId], references: [id])\n}\n";
const ORDER_LEVEL: &str = "model Order {\n  id     Int  @id\n  level  Level\n  shop   Shop @relation(fields: [shopId], references: [id])\n  shopId Int\n}\n";

#[test]
fn a_cycle_split_creates_the_enum_and_the_model_before_the_added_relation() {
    runtime().block_on(async {
        for provider in PROVIDERS {
            let level = if provider == "sqlite" { LEVEL_SQLITE } else { LEVEL_PG };
            // the enum is in the app of the split model's table, or in the other app
            let shop_level = "model Shop {\n  id          Int    @id\n  level       Level\n  lastOrderId Int?\n  lastOrder   Order? @relation(fields: [lastOrderId], references: [id])\n}\n";
            let order_plain = "model Order {\n  id     Int  @id\n  shop   Shop @relation(fields: [shopId], references: [id])\n  shopId Int\n}\n";
            let cases = [
                (format!("{level}{SHOP_LAST}"), ORDER_LEVEL.to_owned(), "INSERT INTO shop (id) VALUES (1); INSERT INTO \"order\" (id, level, \"shopId\") VALUES (1, 'high', 1)"),
                (shop_level.to_owned(), format!("{level}{order_plain}"), "INSERT INTO shop (id, level) VALUES (1, 'low'); INSERT INTO \"order\" (id, \"shopId\") VALUES (1, 1)"),
            ];
            for (n, (common, orders, rows)) in cases.iter().enumerate() {
                let project = Project::new("cycle", provider, APPS, &[("apps/common/common.prisma", common), ("apps/orders/orders.prisma", orders)]);
                let (layout, lowering) = project.make();
                assert_eq!(layout.graph().unwrap().nodes.len(), 3, "{provider} {n}");
                assert_eq!(project.written_again(), 0, "{provider} {n}");
                let (db, _lock) = connect(provider).await;
                let done = migrate::upgrade(&*db, &lowering, &layout, None, None, true).await.unwrap();
                assert_eq!(done.len(), 3, "{provider} {n}");
                db.batch(rows.to_string()).await.unwrap();
                db.batch("UPDATE shop SET \"lastOrderId\" = 1".into()).await.unwrap();
                db.batch("UPDATE shop SET \"lastOrderId\" = NULL; DELETE FROM \"order\"; DELETE FROM shop".into()).await.unwrap();
                // the whole history goes back in the opposite order
                let back = migrate::downgrade(&*db, &lowering, layout.clone(), migrate::Down::Steps(3), None, false, true).await.unwrap();
                assert_eq!(back.len(), 3, "{provider} {n}");
                clean(&*db).await;
                db.close().await;
            }
        }
    });
}

#[test]
fn moving_a_model_to_another_app_changes_the_history_and_keeps_the_table_and_its_rows() {
    runtime().block_on(async {
        for provider in PROVIDERS {
            let two = format!("{ORDERS}model Invoice {{\n  id      Int   @id\n  orderId Int\n  order   Order @relation(fields: [orderId], references: [id])\n}}\n");
            let project = Project::new("move", provider, APPS, &[("apps/common/common.prisma", COMMON), ("apps/orders/orders.prisma", &two)]);
            let (layout, lowering) = project.make();
            let (db, _lock) = connect(provider).await;
            migrate::upgrade(&*db, &lowering, &layout, None, None, true).await.unwrap();
            db.batch("INSERT INTO shop (id, name) VALUES (1, 'a'); INSERT INTO \"order\" (id, \"shopId\") VALUES (1, 1); INSERT INTO invoice (id, \"orderId\") VALUES (1, 1)".into()).await.unwrap();

            let billing = "model Invoice {\n  id      Int   @id\n  orderId Int\n  order   Order @relation(fields: [orderId], references: [id])\n}\n";
            project.change(provider, &format!("billing = \"apps/billing/billing.prisma\"\n{APPS}"), &[("apps/billing/billing.prisma", billing), ("apps/orders/orders.prisma", ORDERS)]);
            let (layout, lowering) = project.make();
            assert_eq!(project.files_in("apps/billing/migrations"), ["0001_initial.json"], "{provider}");
            assert_eq!(project.files_in("apps/orders/migrations"), ["0001_initial.json"], "{provider}: the old history gets no new file");
            let done = migrate::upgrade(&*db, &lowering, &layout, None, None, true).await.unwrap();
            assert_eq!(names(&done), ["billing/0001_initial"], "{provider}");
            // the table was not touched
            db.batch("INSERT INTO invoice (id, \"orderId\") VALUES (2, 1)".into()).await.unwrap();
            assert_eq!(project.written_again(), 0, "{provider}");
            clean(&*db).await;
            db.close().await;
        }
    });
}

#[test]
fn the_partitions_of_a_model_go_to_the_history_of_that_model() {
    runtime().block_on(async {
        let log = "model Log {\n  id   Int\n  kind String\n  @@id([id, kind])\n  @@partition(hash: [kind])\n}\npartition log_h0 { of = \"common.Log\" modulus = 2 remainder = 0 }\npartition log_h1 { of = \"common.Log\" modulus = 2 remainder = 1 }\n";
        let project = Project::new("partitions", "postgresql", APPS, &[("apps/common/common.prisma", log), ("apps/orders/orders.prisma", "model Order {\n  id Int @id\n}\n")]);
        let (layout, lowering) = project.make();
        // the project history, which no app owns, gets no file
        assert!(project.files_in("migrations/project").is_empty());
        let file = std::fs::read_to_string(project.dir.join("apps/common/migrations/0001_initial.json")).unwrap();
        assert!(file.contains("partitions:common.Log"), "{file}");
        assert!(!std::fs::read_to_string(project.dir.join("apps/orders/migrations/0001_initial.json")).unwrap().contains("partitions"));
        assert_eq!(project.written_again(), 0);
        let (db, _lock) = connect("postgresql").await;
        migrate::upgrade(&*db, &lowering, &layout, None, None, true).await.unwrap();
        db.batch("INSERT INTO log (id, kind) VALUES (1, 'a'), (2, 'b'), (3, 'c')".into()).await.unwrap();
        let rows = db.query_text("SELECT ((SELECT count(*) FROM log_h0) + (SELECT count(*) FROM log_h1))::text".into()).await.unwrap();
        assert_eq!(rows[0][0].as_deref(), Some("3"));
        clean(&*db).await;
        db.close().await;
    });
}
