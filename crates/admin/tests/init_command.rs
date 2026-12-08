//! `admin init` and the other `admin` commands through the command line with the admin registered (`admin-cli`).

use std::path::Path;
use std::process::{Command, Output};

const SCHEMA: &str = "model Book {\n  id    BigInt @id @default(autoincrement())\n  title String\n}\n";

fn monorm(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_admin-cli")).args(args).current_dir(dir).env_remove("MONORM_DATABASE_URL").output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn project(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("monorm-admin-init-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, content) in files {
        std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        std::fs::write(dir.join(path), content).unwrap();
    }
    dir
}

#[test]
fn bare_admin_without_a_host_says_to_use_python_or_node() {
    let dir = project("admin-bare", &[("schema.prisma", SCHEMA)]);
    let out = monorm(&dir, &["admin"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("python -m monorm admin"), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("npx monorm admin"));
}

#[test]
fn admin_sync_permissions_without_a_host_says_to_use_python_or_node() {
    let dir = project("admin-sync", &[("schema.prisma", SCHEMA)]);
    let out = monorm(&dir, &["admin", "sync-permissions"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("python -m monorm admin"), "{}", text(&out.stderr));
}

const AUTH_APP: &str = "app settings {\n  label = \"auth\"\n}\n\nmodel User {\n  id       BigInt @id @default(autoincrement())\n  password String\n\n  @@map(\"auth_user\")\n}\n\nmodel Role {\n  id   BigInt @id @default(autoincrement())\n  name String\n\n  @@map(\"auth_role\")\n}\n";
const AUTH_SNIPPET: &str = r#"{"label": "auth", "user_model": "auth.User",
  "identity": {"python": {"import": "from monorm_auth.identity import IDENTITY", "name": "IDENTITY"},
               "typescript": {"import": "import { IDENTITY } from \"monorm/auth\";", "name": "IDENTITY"}},
  "register": {"User": {"set_password": true, "field_roles": {"password": "password"}}}}"#;
const ADMIN_APP: &str = "app settings {\n  label = \"admin\"\n}\n\nmodel Preference {\n  id BigInt @id @default(autoincrement())\n\n  @@map(\"admin_preference\")\n}\n";

#[test]
fn admin_init_without_apps_writes_the_table_and_registers_the_installed_apps() {
    let files = [("schema.prisma", SCHEMA), ("auth/schema.prisma", AUTH_APP), ("auth/admin-init.json", AUTH_SNIPPET), ("admin/schema.prisma", ADMIN_APP)];
    let dir = project("admin-init-py", &files);
    assert_eq!(monorm(&dir, &["admin", "init"]).status.code(), Some(2), "the binary needs --lang");
    let apps = ["--app", "monorm-auth=auth/schema.prisma", "--app", "monorm-admin=admin/schema.prisma"];
    let out = monorm(&dir, &[&["admin", "init", "--lang", "python"], &apps[..]].concat());
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        std::fs::read_to_string(dir.join("monorm.toml")).unwrap(),
        "user_model = \"auth.User\"\n\n[apps]\nmain = \"schema.prisma\"\nauth = \"app:monorm-auth\"\nadmin = \"app:monorm-admin\"\n\n[admin]\napp = \"admin:admin\"\n"
    );
    let module = std::fs::read_to_string(dir.join("admin.py")).unwrap();
    assert!(module.contains("from schema import Book\n") && module.contains("from monorm_apps.auth import User\n"), "{module}");
    assert!(module.contains("from monorm_auth.identity import IDENTITY\n") && module.contains("admin = Admin(identity=IDENTITY)"), "{module}");
    assert!(module.contains("admin.register(User, {\"field_roles\": {\"password\": \"password\"}, \"set_password\": True})") && module.contains("admin.register(Book)\n"), "{module}");
    // Role is built in, and the admin app's own tables are no page.
    assert!(!module.contains("Role") && !module.contains("Preference"), "{module}");
    assert_eq!(std::fs::read_to_string(dir.join("schema.prisma")).unwrap(), SCHEMA);

    // package.json with no apps: the `userModel`, `apps` and `admin` members are added.
    let package = project("admin-init-no-apps-package", &[&files[..], &[("package.json", "{\n  \"monorm\": {\n    \"url_env\": \"X\"\n  }\n}\n")][..]].concat());
    let apps = ["--app", "auth=auth/schema.prisma", "--app", "admin=admin/schema.prisma"];
    let out = monorm(&package, &[&["admin", "init", "--lang", "typescript"], &apps[..]].concat());
    assert!(out.status.success(), "{}", text(&out.stderr));
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(package.join("package.json")).unwrap()).unwrap();
    assert_eq!(value["monorm"]["apps"], serde_json::json!({"main": "schema.prisma", "auth": "app:auth", "admin": "app:admin"}));
    assert_eq!(value["monorm"]["userModel"], "auth.User");
    let module = std::fs::read_to_string(package.join("admin.ts")).unwrap();
    assert!(module.contains("import { IDENTITY } from \"monorm/auth\";\n") && module.contains("new Admin(undefined, { identity: IDENTITY })"), "{module}");
    assert!(module.contains("admin.register(models.Book);") && module.contains("admin.register(models[\"auth.User\"], { fieldRoles: { password: \"password\" }, setPassword: true });"), "{module}");
}

#[test]
fn admin_init_adds_the_installed_identity_app_to_an_existing_apps_table() {
    let files = [("schema.prisma", SCHEMA), ("monorm.toml", "[apps]\nmain = \"schema.prisma\"\n"), ("auth/schema.prisma", AUTH_APP), ("auth/admin-init.json", AUTH_SNIPPET), ("admin/schema.prisma", ADMIN_APP)];
    let dir = project("admin-init-apps-adds-identity", &files);
    let apps = ["--app", "monorm-auth=auth/schema.prisma", "--app", "monorm-admin=admin/schema.prisma"];
    let out = monorm(&dir, &[&["admin", "init", "--lang", "python"], &apps[..]].concat());
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("added `auth = \"app:monorm-auth\"` to `[apps]`"), "{}", text(&out.stdout));
    let settings = std::fs::read_to_string(dir.join("monorm.toml")).unwrap();
    assert!(settings.contains("auth = \"app:monorm-auth\"\n") && settings.contains("admin = \"app:monorm-admin\"\n") && settings.contains("user_model = \"auth.User\""), "{settings}");
    let module = std::fs::read_to_string(dir.join("admin.py")).unwrap();
    assert!(module.contains("admin = Admin(identity=IDENTITY)") && module.contains("admin.register(User,"), "{module}");

    // A label of `[apps]` that another source holds is an error: nothing is written.
    let taken = project("admin-init-apps-label-taken", &[&files[..1], &[("monorm.toml", "[apps]\nmain = \"schema.prisma\"\nauth = \"other.prisma\"\n")][..], &files[2..]].concat());
    let out = monorm(&taken, &[&["admin", "init", "--lang", "python"], &apps[..]].concat());
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("`auth` entry") && !taken.join("admin.py").exists());
}

#[test]
fn admin_init_in_typescript_keys_a_model_that_two_apps_share_by_label() {
    let own = "model User {\n  id Int @id\n}\n";
    let dir = project("admin-init-shared-name", &[("schema.prisma", own), ("auth/schema.prisma", AUTH_APP), ("auth/admin-init.json", AUTH_SNIPPET), ("admin/schema.prisma", ADMIN_APP)]);
    let apps = ["--app", "auth=auth/schema.prisma", "--app", "admin=admin/schema.prisma"];
    let out = monorm(&dir, &[&["admin", "init", "--lang", "typescript"], &apps[..]].concat());
    assert!(out.status.success(), "{}", text(&out.stderr));
    let module = std::fs::read_to_string(dir.join("admin.ts")).unwrap();
    assert!(module.contains("admin.register(models[\"main.User\"]);") && module.contains("admin.register(models[\"auth.User\"], {"), "{module}");
    assert!(!module.contains("models.User"), "{module}");
}

#[test]
fn admin_init_without_a_snippet_writes_no_identity_and_says_so() {
    let dir = project("admin-init-no-snippet", &[("schema.prisma", SCHEMA), ("auth/schema.prisma", AUTH_APP), ("admin/schema.prisma", ADMIN_APP)]);
    let apps = ["--app", "monorm-auth=auth/schema.prisma", "--app", "monorm-admin=admin/schema.prisma"];
    let out = monorm(&dir, &[&["admin", "init", "--lang", "python"], &apps[..]].concat());
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("note: no installed app ships `admin-init.json`"), "{}", text(&out.stdout));
    let module = std::fs::read_to_string(dir.join("admin.py")).unwrap();
    assert!(module.contains("admin = Admin()") && !module.contains("identity"), "{module}");
    assert!(!std::fs::read_to_string(dir.join("monorm.toml")).unwrap().contains("user_model"));
}

#[test]
fn admin_init_refuses_two_apps_that_ship_a_snippet() {
    let other = r#"{"label": "other", "user_model": "other.Thing"}"#;
    let files = [("schema.prisma", SCHEMA), ("auth/schema.prisma", AUTH_APP), ("auth/admin-init.json", AUTH_SNIPPET), ("other/schema.prisma", AUTH_APP), ("other/admin-init.json", other), ("admin/schema.prisma", ADMIN_APP)];
    let dir = project("admin-init-two-snippets", &files);
    let apps = ["--app", "monorm-auth=auth/schema.prisma", "--app", "other-app=other/schema.prisma", "--app", "monorm-admin=admin/schema.prisma"];
    let out = monorm(&dir, &[&["admin", "init", "--lang", "python"], &apps[..]].concat());
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let err = text(&out.stderr);
    assert!(err.contains("more than one installed app ships `admin-init.json`") && err.contains("monorm-auth") && err.contains("other-app"), "{err}");
    assert!(!dir.join("admin.py").exists() && !dir.join("monorm.toml").exists());
}

#[test]
fn admin_init_without_apps_names_the_package_it_cannot_find() {
    let dir = project("admin-init-missing", &[("schema.prisma", SCHEMA)]);
    let out = monorm(&dir, &["admin", "init", "--lang", "python"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stderr).contains("monorm-admin"), "{}", text(&out.stderr));
    assert!(!dir.join("admin.py").exists() && !dir.join("monorm.toml").exists());
}

#[test]
fn admin_init_without_apps_refuses_a_project_with_a_history() {
    for (name, files, extra) in [
        ("migrations", vec![("migrations/0001_init/migration.json", "{}")], vec![]),
        ("models", vec![("models.py", "")], vec!["--lang", "python"]),
        ("named", vec![("books.py", "")], vec!["--lang", "python", "--models", "books"]),
    ] {
        let dir = project(&format!("admin-init-history-{name}"), &[&[("schema.prisma", SCHEMA)][..], &files[..]].concat());
        let out = monorm(&dir, &[&["admin", "init", "--lang", "python"][..], &extra[..]].concat());
        assert_eq!(out.status.code(), Some(2), "{name}: {}", text(&out.stderr));
        assert!(text(&out.stderr).contains("Upgrade from 0.1.x") && text(&out.stderr).contains("docs/guides/apps.md"), "{name}: {}", text(&out.stderr));
        assert!(!dir.join("admin.py").exists() && !dir.join("monorm.toml").exists(), "{name}");
    }
    // An empty migrations folder is no history.
    let empty = project("admin-init-history-empty", &[("schema.prisma", SCHEMA), ("auth.prisma", AUTH_APP), ("admin.prisma", ADMIN_APP)]);
    std::fs::create_dir_all(empty.join("migrations")).unwrap();
    let apps = ["--app", "monorm-auth=auth.prisma", "--app", "monorm-admin=admin.prisma"];
    assert!(monorm(&empty, &[&["admin", "init", "--lang", "python"], &apps[..]].concat()).status.success());
}

#[test]
fn admin_init_installs_the_admin_app_in_apps_and_leaves_the_schema() {
    let toml = project("admin-init-apps-toml", &[("schema.prisma", SCHEMA), ("monorm.toml", "[apps]\nmain = \"schema.prisma\"\n")]);
    assert!(monorm(&toml, &["admin", "init", "--lang", "python"]).status.success());
    assert_eq!(std::fs::read_to_string(toml.join("monorm.toml")).unwrap(), "[apps]\nadmin = \"app:monorm-admin\"\nmain = \"schema.prisma\"\n\n[admin]\napp = \"admin:admin\"\n");
    assert_eq!(std::fs::read_to_string(toml.join("schema.prisma")).unwrap(), SCHEMA);

    let pyproject = project("admin-init-apps-pyproject", &[("schema.prisma", SCHEMA), ("pyproject.toml", "[tool.monorm.apps]\nmain = \"schema.prisma\"\n")]);
    assert!(monorm(&pyproject, &["admin", "init", "--lang", "python", "--models", "models"]).status.success());
    let text = std::fs::read_to_string(pyproject.join("pyproject.toml")).unwrap();
    assert!(text.starts_with("[tool.monorm.apps]\nadmin = \"app:monorm-admin\"\n") && text.ends_with("[tool.monorm.admin]\napp = \"admin:admin\"\n"), "{text}");

    let json = "{\n  \"monorm\": {\n    \"apps\": {\n      \"main\": \"schema.prisma\"\n    }\n  }\n}\n";
    let package = project("admin-init-apps-package", &[("schema.prisma", SCHEMA), ("package.json", json)]);
    assert!(monorm(&package, &["admin", "init", "--lang", "typescript"]).status.success());
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(package.join("package.json")).unwrap()).unwrap();
    assert_eq!((value["monorm"]["apps"]["admin"].as_str(), value["monorm"]["admin"]["app"].as_str()), (Some("app:admin"), Some("./admin.ts:admin")));
    // The module loads the project (the settings file), not one schema file, so it sees the admin app too.
    assert!(std::fs::read_to_string(package.join("admin.ts")).unwrap().contains("new URL(\"./package.json\", import.meta.url)"));
}

