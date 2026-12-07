//! A test project: the test source is the app `main`, and the installed packages (the admin app, the auth app of `auth.prisma`, the shop app) are labelled apps; admin models have the identities `admin.<Name>`.
#![allow(dead_code)]
use monorm_core::dsl::{self, Installed};
use monorm_core::ir::SchemaIr;

pub const ADMIN: &str = "import \"app:monorm-admin\"\n";
pub const SHOP: &str = "import \"app:monorm-shop\"\n";
/// The auth app of `auth_hash.prisma`: its `User` has the password hash, as the installed auth app has.
pub const AUTH_APP: &str = "import \"app:monorm-authpw\"\n";
pub const ADMIN_AUTH: &str = "import \"app:monorm-admin\"\nimport \"app:monorm-auth\"\n";

/// The keys of the `[database]` table that a test project sets.
pub const SQLITE: &str = "provider = \"sqlite\"";
pub const PG: &str = "provider = \"postgresql\"";

/// Compiles `source` as the entry file of the project app `main`. Each `import "app:<package>"` line of a test
/// source stands for an `[apps]` entry of that installed package; the entry file never holds the line.
pub fn compile(source: &str, database: &str) -> Result<SchemaIr, String> {
    use monorm_core::settings::{AppEntry, AppSource};
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let packages = [("monorm-admin", "admin", root.join("../../apps/admin/schema.prisma")), ("monorm-auth", "auth", root.join("tests/common/auth.prisma")), ("monorm-shop", "shop", root.join("tests/common/shop.prisma")), ("monorm-authpw", "auth", root.join("tests/common/auth_hash.prisma"))];
    let mut body = String::new();
    let mut apps = vec![];
    for line in source.lines() {
        match line.trim().strip_prefix("import \"app:").and_then(|rest| rest.strip_suffix('"')) {
            Some(package) => {
                let (name, label, _) = packages.iter().find(|p| p.0 == package).ok_or_else(|| format!("no test package {package}"))?;
                apps.push(AppEntry { label: (*label).to_owned(), source: AppSource::Installed((*name).to_owned()), prefix: None, managed: None, migrations: None });
            }
            None => { body.push_str(line); body.push('\n'); }
        }
    }
    let dir = std::env::temp_dir().join(format!("monorm-admin-test-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let entry = dir.join("main.prisma");
    std::fs::write(&entry, body).map_err(|e| e.to_string())?;
    // An empty label keeps the plain model names that the admin tests write; the installed apps keep their labels.
    apps.insert(0, AppEntry { label: String::new(), source: AppSource::Path(entry.clone()), prefix: None, managed: None, migrations: None });
    let installed = Installed::from(packages.iter().map(|p| (p.0.to_owned(), p.2.clone())).collect::<std::collections::BTreeMap<_, _>>()).with_database(database)?.with_apps(apps);
    let out = dsl::compile_project_file_with(&entry, &installed).map(|project| project.ir);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// `Site::build` for a site whose user model is `auth.User`: the config gets the `user_model` setting that the host reads.
pub fn build_with_user(schema: std::sync::Arc<monorm_core::schema::Schema>, mut config: serde_json::Value) -> Result<monorm_admin::Site, monorm_admin::AdminError> {
    // A schema with no `auth.User` (a plain test schema) has no user model.
    if schema.model_idx("auth.User").is_ok() {
        config.as_object_mut().expect("a config object").entry("user_model").or_insert_with(|| "auth.User".into());
    }
    monorm_admin::Site::build(schema, &config.to_string())
}
