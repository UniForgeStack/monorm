//! Per-app migration histories through the standalone `monorm` binary, on SQLite.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn monorm(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_monorm")).args(args).current_dir(dir).env_remove("MONORM_DATABASE_URL").output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("monorm-apps-mig-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, content) in files {
        std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        std::fs::write(dir.join(path), content).unwrap();
    }
    dir
}

const SETTINGS: &str = "[database]\nprovider = \"sqlite\"\n[apps]\ncommon = \"apps/common/common.prisma\"\norders = \"apps/orders/orders.prisma\"\n";
const COMMON: &str = "model Shop {\n  id   Int    @id\n  name String\n}\n";
const ORDERS: &str = "model Order {\n  id     Int  @id\n  shop   Shop @relation(fields: [shopId], references: [id])\n  shopId Int\n}\n";

fn shop(name: &str) -> PathBuf {
    project(name, &[("monorm.toml", SETTINGS), ("apps/common/common.prisma", COMMON), ("apps/orders/orders.prisma", ORDERS)])
}

fn ok(out: &Output) -> String {
    assert!(out.status.success(), "stdout: {}\nstderr: {}", text(&out.stdout), text(&out.stderr));
    text(&out.stdout)
}

fn url(dir: &Path) -> String {
    format!("sqlite://{}", dir.join("live.db").display())
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

#[test]
fn each_app_gets_a_history_with_a_dependency_and_migrate_and_rollback_follow_the_graph() {
    let dir = shop("shop");
    let url = url(&dir);
    let made = ok(&monorm(&dir, &["makemigrations"]));
    assert!(made.contains("Created ./apps/common/migrations/0001_initial.json") && made.contains("Created ./apps/orders/migrations/0001_initial.json"), "{made}");
    assert!(!read(&dir, "apps/common/migrations/0001_initial.json").contains("dependencies"));
    assert!(read(&dir, "apps/orders/migrations/0001_initial.json").contains("\"common/0001_initial\""));
    // a second run writes nothing
    assert!(ok(&monorm(&dir, &["makemigrations"])).contains("No changes."));
    assert_eq!(monorm(&dir, &["makemigrations", "--check"]).status.code(), Some(0));

    let shown = ok(&monorm(&dir, &["--url", &url, "showmigrations"]));
    assert!(shown.contains("common\n [ ] 0001_initial\norders\n [ ] 0001_initial"), "{shown}");
    // the one app and what it needs
    assert!(ok(&monorm(&dir, &["--url", &url, "migrate", "common"])).contains("Applied common/0001_initial"));
    let shown = ok(&monorm(&dir, &["--url", &url, "showmigrations", "orders"]));
    assert!(shown.contains("[ ] 0001_initial") && !shown.contains("common"), "{shown}");
    let applied = ok(&monorm(&dir, &["--url", &url, "migrate", "orders"]));
    assert!(applied.contains("Applied orders/0001_initial") && !applied.contains("common"), "{applied}");

    // a history cannot lose a migration that another history needs
    let refused = monorm(&dir, &["--url", &url, "rollback", "common", "--steps", "1"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stderr).contains("orders/0001_initial needs common/0001_initial"), "{}", text(&refused.stderr));
    ok(&monorm(&dir, &["--url", &url, "rollback", "orders", "--steps", "1"]));
    ok(&monorm(&dir, &["--url", &url, "rollback", "common", "--steps", "1"]));
    let shown = ok(&monorm(&dir, &["--url", &url, "showmigrations"]));
    assert!(!shown.contains("[x]"), "{shown}");
    // migrate with no label applies everything in graph order
    let all = ok(&monorm(&dir, &["--url", &url, "migrate"]));
    assert!(all.find("common/0001_initial").unwrap() < all.find("orders/0001_initial").unwrap(), "{all}");
    assert!(ok(&monorm(&dir, &["--url", &url, "drift"])).contains("No drift"));
    let sql = ok(&monorm(&dir, &["sqlmigrate", "orders/0001_initial"]));
    assert!(sql.contains("CREATE TABLE") && sql.contains("REFERENCES"), "{sql}");
    let unknown = monorm(&dir, &["--url", &url, "migrate", "nowhere"]);
    assert!(!unknown.status.success() && text(&unknown.stderr).contains("nowhere"), "{}", text(&unknown.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_apps_that_need_each_other_get_a_second_file_and_a_second_run_writes_nothing() {
    let dir = project("cycle", &[
        ("monorm.toml", SETTINGS),
        ("apps/common/common.prisma", "model Shop {\n  id          Int    @id\n  lastOrderId Int?\n  lastOrder   Order? @relation(fields: [lastOrderId], references: [id])\n}\n"),
        ("apps/orders/orders.prisma", ORDERS),
    ]);
    let url = url(&dir);
    let made = ok(&monorm(&dir, &["makemigrations"]));
    assert!(made.contains("apps/orders/migrations/0001_initial.json") && made.contains("apps/common/migrations/0001_initial.json"), "{made}");
    // one of the two files needs the other, and the closing relation is added in a later file
    let files = ["apps/common/migrations", "apps/orders/migrations"].map(|d| {
        let mut names: Vec<_> = std::fs::read_dir(dir.join(d)).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    });
    assert_eq!(files.iter().map(Vec::len).sum::<usize>(), 3, "{files:?}");
    assert!(ok(&monorm(&dir, &["makemigrations"])).contains("No changes."));
    assert_eq!(monorm(&dir, &["makemigrations", "--check"]).status.code(), Some(0));
    let applied = ok(&monorm(&dir, &["--url", &url, "migrate"]));
    assert_eq!(applied.matches("Applied ").count(), 3, "{applied}");
    assert!(ok(&monorm(&dir, &["--url", &url, "drift"])).contains("No drift"));
    let _ = std::fs::remove_dir_all(&dir);
}

const AUTH: &str = "app settings {\n  label = \"auth\"\n}\nmodel User {\n  id   Int    @id\n  name String\n}\n";
const SHOP_ORDER: &str = "model Order {\n  id     Int  @id\n  user   User @relation(fields: [userId], references: [id])\n  userId Int\n}\n";

#[test]
fn an_installed_app_ships_its_history_and_the_project_never_writes_into_it() {
    // the package author builds the shipped history of the app
    let dir = project("installed", &[("monorm.toml", "[database]\nprovider = \"sqlite\"\n[apps]\nauth = \"auth/schema.prisma\"\n"), ("auth/schema.prisma", AUTH)]);
    ok(&monorm(&dir, &["makemigrations"]));
    assert!(dir.join("auth/migrations/0001_initial.json").exists());
    // the project installs it and adds an app with a relation to it
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n[apps]\nauth = \"app:monorm-auth\"\nshop = \"shop.prisma\"\n").unwrap();
    std::fs::write(dir.join("shop.prisma"), SHOP_ORDER).unwrap();
    let installed = ["--app", "monorm-auth=auth/schema.prisma"];
    let url = url(&dir);
    let made = ok(&monorm(&dir, &[&installed[..], &["makemigrations"]].concat()));
    assert!(made.contains("Created ./migrations/0001_initial.json") && !made.contains("auth/migrations"), "{made}");
    assert!(read(&dir, "migrations/0001_initial.json").contains("\"auth/0001_initial\""));
    assert_eq!(std::fs::read_dir(dir.join("auth/migrations")).unwrap().count(), 1);
    let shown = ok(&monorm(&dir, &[&installed[..], &["--url", &url, "showmigrations"]].concat()));
    assert!(shown.contains("auth (shipped by the package)\n [ ] 0001_initial"), "{shown}");
    let applied = ok(&monorm(&dir, &[&installed[..], &["--url", &url, "migrate"]].concat()));
    assert!(applied.find("Applied auth/0001_initial").unwrap() < applied.find("Applied shop/0001_initial").unwrap(), "{applied}");
    assert!(ok(&monorm(&dir, &[&installed[..], &["--url", &url, "drift"]].concat())).contains("No drift"));

    // a change to the installed app writes into the shipped folder, and warns first
    std::fs::write(dir.join("auth/schema.prisma"), AUTH.replace("name String", "name String\n  email String @default(\"\")")).unwrap();
    let out = monorm(&dir, &[&installed[..], &["makemigrations"]].concat());
    let err = text(&out.stderr);
    assert!(out.status.success() && err.contains("warning: auth/0002") && err.contains("ships"), "{err}");
    assert_eq!(std::fs::read_dir(dir.join("auth/migrations")).unwrap().count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn splitting_an_app_writes_a_state_only_move_that_needs_no_table_change() {
    let two = "model Order {\n  id     Int  @id\n  shop   Shop @relation(fields: [shopId], references: [id])\n  shopId Int\n}\nmodel Invoice {\n  id      Int   @id\n  orderId Int\n  order   Order @relation(fields: [orderId], references: [id])\n}\n";
    let dir = project("split", &[("monorm.toml", SETTINGS), ("apps/common/common.prisma", COMMON), ("apps/orders/orders.prisma", two)]);
    let url = url(&dir);
    ok(&monorm(&dir, &["makemigrations"]));
    ok(&monorm(&dir, &["--url", &url, "migrate"]));

    let billing = "model Invoice {\n  id      Int   @id\n  orderId Int\n  order   Order @relation(fields: [orderId], references: [id])\n}\n";
    std::fs::create_dir_all(dir.join("apps/billing")).unwrap();
    std::fs::write(dir.join("apps/billing/billing.prisma"), billing).unwrap();
    std::fs::write(dir.join("apps/orders/orders.prisma"), ORDERS).unwrap();
    std::fs::write(dir.join("monorm.toml"), SETTINGS.replace("common =", "billing = \"apps/billing/billing.prisma\"\ncommon =")).unwrap();
    let made = ok(&monorm(&dir, &["makemigrations"]));
    assert!(made.contains("move model orders.Invoice to billing.Invoice") && !made.contains("Created ./apps/orders"), "{made}");
    let file = read(&dir, "apps/billing/migrations/0001_initial.json");
    assert!(file.contains("\"orders/0001_initial\"") && file.contains("move_model"), "{file}");
    // the table stays: no SQL
    let sql = ok(&monorm(&dir, &["--url", &url, "sqlmigrate", "billing/0001_initial"]));
    assert!(!sql.contains("CREATE TABLE") && !sql.contains("DROP TABLE"), "{sql}");
    ok(&monorm(&dir, &["--url", &url, "migrate"]));
    assert!(ok(&monorm(&dir, &["--url", &url, "drift"])).contains("No drift"));
    assert!(ok(&monorm(&dir, &["makemigrations"])).contains("No changes."));
}

#[test]
fn an_empty_migration_goes_into_the_history_of_the_app_that_the_label_names() {
    let dir = shop("empty");
    ok(&monorm(&dir, &["makemigrations"]));
    let made = ok(&monorm(&dir, &["makemigrations", "orders", "--empty", "--name", "backfill"]));
    assert!(made.contains("Created ./apps/orders/migrations/0002_backfill.json"), "{made}");
    // a file follows the file before it in its own history: no dependency key
    assert!(!read(&dir, "apps/orders/migrations/0002_backfill.json").contains("dependencies"));
    assert!(!dir.join("apps/common/migrations/0002_backfill.json").exists());
    // with no label the file goes to the project history
    let made = ok(&monorm(&dir, &["makemigrations", "--empty", "--name", "loose"]));
    assert!(made.contains("0001_loose.json") && made.contains("project"), "{made}");
    let unknown = monorm(&dir, &["makemigrations", "nowhere", "--empty"]);
    assert!(!unknown.status.success() && text(&unknown.stderr).contains("nowhere"), "{}", text(&unknown.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rename_of_an_identity_needs_no_identity_file() {
    let dir = project("rename", &[("monorm.toml", SETTINGS), ("apps/common/common.prisma", COMMON), ("apps/orders/orders.prisma", &ORDERS.replace("Order", "Purchase"))]);
    let out = monorm(&dir, &["identities", "--rename", "orders.Order=orders.Purchase"]);
    let printed = ok(&out);
    assert!(printed.contains("wrote "), "{printed}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pull_is_refused_in_a_project_with_apps() {
    let dir = shop("pull");
    let out = monorm(&dir, &["--url", &url(&dir), "pull", "--force"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("[apps]"), "{}", text(&out.stderr));
    // the schema files stay as they were
    assert_eq!(read(&dir, "apps/common/common.prisma"), COMMON);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_split_model_comes_after_the_enum_it_needs_and_before_the_added_relation() {
    let settings = "[database]\nprovider = \"sqlite\"\n[apps]\ncommon = \"apps/common/common.prisma\"\norders = \"apps/orders/orders.prisma\"\n";
    let common = "enum Level {\n  low\n  high\n  @@storage(text)\n}\nmodel Shop {\n  id          Int    @id\n  lastOrderId Int?\n  lastOrder   Order? @relation(fields: [lastOrderId], references: [id])\n}\n";
    let orders = "model Order {\n  id     Int    @id\n  level  Level\n  shop   Shop   @relation(fields: [shopId], references: [id])\n  shopId Int\n}\n";
    let dir = project("enum-cycle", &[("monorm.toml", settings), ("apps/common/common.prisma", common), ("apps/orders/orders.prisma", orders)]);
    let url = url(&dir);
    ok(&monorm(&dir, &["makemigrations"]));
    // every file lists its operations in an order that a database can run
    let applied = ok(&monorm(&dir, &["--url", &url, "migrate"]));
    assert!(applied.matches("Applied ").count() >= 3, "{applied}");
    assert!(ok(&monorm(&dir, &["--url", &url, "drift"])).contains("No drift"));
    assert!(ok(&monorm(&dir, &["makemigrations"])).contains("No changes."));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_history_name_of_a_shared_folder_stays_when_the_apps_change() {
    let settings = |apps: &str| format!("[database]\nprovider = \"sqlite\"\n[apps]\n{apps}");
    let two = settings("billing = { path = \"apps/billing/billing.prisma\", migrations = \"shared\" }\npeople = { path = \"apps/people/people.prisma\", migrations = \"shared\" }\n");
    let dir = project("shared", &[
        ("monorm.toml", &two),
        ("apps/billing/billing.prisma", "model Invoice {\n  id Int @id\n}\n"),
        ("apps/people/people.prisma", "model Person {\n  id Int @id\n}\n"),
    ]);
    ok(&monorm(&dir, &["makemigrations"]));
    let first = std::fs::read_dir(dir.join("shared")).unwrap().map(|e| e.unwrap().path()).next().unwrap();
    let text_of = std::fs::read_to_string(&first).unwrap();
    assert!(text_of.contains("\"history\": \"billing\""), "{text_of}");
    // an app that sorts first joins the folder: the name stays and nothing is new
    std::fs::create_dir_all(dir.join("apps/accounts")).unwrap();
    std::fs::write(dir.join("apps/accounts/accounts.prisma"), "model Account {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("monorm.toml"), settings(&format!("accounts = {{ path = \"apps/accounts/accounts.prisma\", migrations = \"shared\" }}\n{}", &two[two.find("billing =").unwrap()..]))).unwrap();
    let made = ok(&monorm(&dir, &["makemigrations"]));
    assert!(made.contains("shared/"), "{made}");
    let shown = ok(&monorm(&dir, &["--url", &url(&dir), "showmigrations"]));
    assert!(shown.contains("billing\n") && !shown.contains("accounts\n [ ]"), "{shown}");
    let _ = std::fs::remove_dir_all(&dir);
}
