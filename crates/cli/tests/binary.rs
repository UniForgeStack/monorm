//! The standalone `monorm` binary. The commands themselves are tested through
//! `python -m monorm` (languages/python/tests/test_migrations.py) and `npx monorm` (languages/js/test/migrations.test.ts),
//! which run the same code; this checks what is specific to the binary.

use std::path::Path;
use std::process::{Command, Output};

const SCHEMA: &str = "model Book {\n  id    BigInt @id @default(autoincrement())\n  title String\n}\n";

fn monorm(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_monorm")).args(args).current_dir(dir).env_remove("MONORM_DATABASE_URL").output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn binary() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("db")).unwrap();
    std::fs::write(dir.join("db/schema.prisma"), SCHEMA).unwrap();

    let help = monorm(&dir, &["--help"]);
    assert!(help.status.success());
    assert!(text(&help.stdout).starts_with("usage: monorm "));
    assert_eq!(monorm(&dir, &[]).status.code(), Some(2));

    // no schema.prisma in the working directory
    assert_eq!(monorm(&dir, &["check"]).status.code(), Some(1));
    // configuration: pyproject.toml
    std::fs::write(dir.join("pyproject.toml"), "[tool.monorm]\nmigrations = \"migrations\"\n[tool.monorm.apps]\nmain = \"db/schema.prisma\"\n").unwrap();
    let check = monorm(&dir, &["check"]);
    assert_eq!(text(&check.stdout), "./db/schema.prisma: ok (1 models)\n");

    // the binary has no default language: it needs one, or an output file to tell
    assert_eq!(monorm(&dir, &["generate"]).status.code(), Some(2));
    assert!(monorm(&dir, &["generate", "-o", "out/models.ts"]).status.success());
    assert!(dir.join("out/models.ts").is_file());
    assert!(monorm(&dir, &["generate", "python"]).status.success());
    assert!(dir.join("db/schema.py").is_file() && dir.join("db/schema.pyi").is_file());

    assert!(monorm(&dir, &["makemigrations", "--name", "start"]).status.success());
    assert!(dir.join("db/migrations/0001_start.json").is_file());
    let sql = monorm(&dir, &["sqlmigrate", "main/0001_start"]);
    assert!(text(&sql.stdout).contains("CREATE TABLE \"book\""), "{}", text(&sql.stdout));

    let no_db = monorm(&dir, &["migrate"]);
    assert_eq!(no_db.status.code(), Some(2));
    assert!(text(&no_db.stderr).contains("MONORM_DATABASE_URL"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn squashmigrations_writes_one_file_that_replaces_the_range() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-squash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    assert!(monorm(&dir, &["makemigrations", "--name", "start"]).status.success());
    std::fs::write(dir.join("schema.prisma"), format!("{SCHEMA}\nmodel Tag {{\n  id   BigInt @id @default(autoincrement())\n  name String\n}}\n")).unwrap();
    assert!(monorm(&dir, &["makemigrations", "--name", "tags"]).status.success());
    assert_eq!(monorm(&dir, &["squashmigrations"]).status.code(), Some(2));
    let squash = monorm(&dir, &["squashmigrations", "--to", "2"]);
    assert!(squash.status.success(), "{}", text(&squash.stderr));
    assert!(text(&squash.stdout).contains("replaces 2 migrations"), "{}", text(&squash.stdout));
    let squashed = std::fs::read_to_string(dir.join("migrations/0001_squashed_0002.json")).unwrap();
    assert!(squashed.contains("\"replaces\"") && squashed.contains("0002_tags"), "{squashed}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_warning_prints_with_its_file_line_and_column() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-warning-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), "import \"library.prisma\"\n").unwrap();
    std::fs::write(dir.join("library.prisma"), "\nmodel Item {\n  id Int @id\n  qty Int @check(\"qty > 0\")\n}\n").unwrap();
    let check = monorm(&dir, &["check", "--schema", "schema.prisma"]);
    assert!(check.status.success(), "{}", text(&check.stderr));
    let stderr = text(&check.stderr);
    assert!(stderr.contains("library.prisma:4:") && stderr.contains("warning:") && stderr.contains("raw("), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_imported_schema_file_joins_the_module_of_the_root() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-import-one-module-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), "import \"library.prisma\"\n").unwrap();
    std::fs::write(dir.join("library.prisma"), SCHEMA).unwrap();
    let result = monorm(&dir, &["generate", "python"]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert!(dir.join("schema.py").exists() && !dir.join("library.py").exists() && !dir.join("_monorm_models.py").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn identity_cli_allocates_explicitly_and_compile_never_mutates() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.test-tmp").join(format!("monorm-cli-identities-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("schema.prisma");
    std::fs::write(&path, "model Post {\nid Int @id\n}\nmodel Tag {\nid Int @id\nkind ContentType\nobject_id Int\n}").unwrap();
    assert!(!monorm(&dir, &["compile"]).status.success());
    let generated = monorm(&dir, &["identities"]);
    assert!(generated.status.success(), "{}", text(&generated.stderr));
    assert!(text(&generated.stdout).contains("added Post = 1\nadded Tag = 2\n"), "{}", text(&generated.stdout));
    let before = std::fs::read(dir.join("monorm.identities.json")).unwrap();
    for args in [&["compile"][..], &["check"][..], &["generate", "python"][..], &["generate", "typescript"][..]] {
        let out = monorm(&dir, args); assert!(out.status.success(), "{}", text(&out.stderr));
    }
    assert_eq!(std::fs::read(dir.join("monorm.identities.json")).unwrap(), before);
    let py = std::fs::read_to_string(dir.join("schema.pyi")).unwrap();
    let ts = std::fs::read_to_string(dir.join("schema.ts")).unwrap();
    assert!(!dir.join("models.ts").exists(), "the default TypeScript module is named like the entry file");
    assert!(py.contains("class ContentType(IntEnum)"));
    assert!(ts.contains("Post: 1"), "{ts}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn pull_baseline_and_drift_on_sqlite() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-pull-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("sqlite://{}", dir.join("live.db").display());
    let source = SCHEMA.to_string();
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n").unwrap();
    std::fs::write(dir.join("made.prisma"), &source).unwrap();
    let made = ["--url", url.as_str(), "--schema", "made.prisma", "--dir", "made"];
    assert!(monorm(&dir, &[&made[..], &["makemigrations"]].concat()).status.success());
    assert!(monorm(&dir, &[&made[..], &["migrate"]].concat()).status.success());

    // pull writes the configured schema file, and refuses to overwrite one
    let pulled = monorm(&dir, &["--url", &url, "pull"]);
    assert!(pulled.status.success(), "{}", text(&pulled.stderr));
    assert!(text(&pulled.stdout).contains("The schema reproduces the database."), "{}", text(&pulled.stdout));
    assert!(std::fs::read_to_string(dir.join("schema.prisma")).unwrap().contains("model Book {"));
    // the schema has no datasource block; the command prints the [database] table for the settings file
    assert!(!std::fs::read_to_string(dir.join("schema.prisma")).unwrap().contains("datasource"));
    assert!(text(&pulled.stdout).contains("[database]\nprovider = \"sqlite\""), "{}", text(&pulled.stdout));
    assert_eq!(monorm(&dir, &["--url", &url, "pull"]).status.code(), Some(2));

    let unmanaged = monorm(&dir, &["--url", &url, "pull", "--unmanaged", "-o", "unmanaged.prisma"]);
    assert!(unmanaged.status.success(), "{}", text(&unmanaged.stderr));
    let unmanaged = std::fs::read_to_string(dir.join("unmanaged.prisma")).unwrap();
    assert_eq!(unmanaged.matches("@@managed(false)").count(), unmanaged.matches("model ").count());
    assert!(!std::fs::read_to_string(dir.join("schema.prisma")).unwrap().contains("@@managed"));

    // baseline refuses a database that has applied migrations, before writing one
    let refused = monorm(&dir, &["--url", &url, "baseline"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(text(&refused.stderr).contains("already has applied migrations"), "{}", text(&refused.stderr));
    assert!(!dir.join("migrations").exists());

    let drift = monorm(&dir, &[&made[..], &["drift"]].concat());
    assert_eq!(drift.status.code(), Some(0), "{}", text(&drift.stdout));
    assert!(text(&drift.stdout).contains("No drift from 0001_initial."));
    // a newer snapshot than the database: drift exits 1 and names the change
    std::fs::write(dir.join("made.prisma"), source.replace("title String", "title String\n  pages Int @default(0)")).unwrap();
    assert!(monorm(&dir, &[&made[..], &["makemigrations"]].concat()).status.success());
    let drift = monorm(&dir, &[&made[..], &["drift"]].concat());
    assert_eq!(drift.status.code(), Some(1));
    assert!(text(&drift.stdout).contains("add column book.pages"), "{}", text(&drift.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_flag_gives_the_loader_the_schema_of_an_app() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("vendor")).unwrap();
    std::fs::write(dir.join("vendor/auth.prisma"), "app settings {\n  label = \"auth\"\n}\nmodel User {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("schema.prisma"), "model Post {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("monorm.toml"), "[apps]\nauth = \"app:monorm-auth\"\nmain = \"schema.prisma\"\n").unwrap();

    let missing = monorm(&dir, &["check"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("install the `monorm-auth` package (or pass --app monorm-auth=PATH)"), "{}", text(&missing.stderr));
    assert_eq!(monorm(&dir, &["check", "--app", "monorm-auth"]).status.code(), Some(2));

    let ok = monorm(&dir, &["check", "--app", "monorm-auth=vendor/auth.prisma"]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    assert!(text(&ok.stdout).contains("(2 models)"), "{}", text(&ok.stdout));
}

#[test]
fn generate_python_writes_nothing_into_an_app_package() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-app-gen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("site/monorm_auth")).unwrap();
    std::fs::create_dir_all(dir.join("proj")).unwrap();
    std::fs::write(dir.join("site/monorm_auth/schema.prisma"), "app settings {\n  label = \"auth\"\n}\nmodel User {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("proj/schema.prisma"), "model Post {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("proj/monorm.toml"), "[apps]\nauth = \"app:monorm-auth\"\nmain = \"schema.prisma\"\n").unwrap();
    let before = std::fs::read_dir(dir.join("site/monorm_auth")).unwrap().count();

    let out = monorm(&dir.join("proj"), &["--app", "monorm-auth=../site/monorm_auth/schema.prisma", "generate", "python"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(std::fs::read_dir(dir.join("site/monorm_auth")).unwrap().count(), before, "{}", text(&out.stdout));
    let own = std::fs::read_to_string(dir.join("proj/schema.py")).unwrap();
    let installed = std::fs::read_to_string(dir.join("proj/monorm_apps/auth.py")).unwrap();
    assert!(own.contains("\"Post\",") && installed.contains("\"User\","), "{own}\n{installed}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_app_flags_of_the_user_win_over_later_ones() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-app-win-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dev.prisma"), "app settings {\n  label = \"auth\"\n}\nmodel User {\n  id Int @id\n}\nmodel Dev {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("installed.prisma"), "app settings {\n  label = \"auth\"\n}\nmodel User {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("schema.prisma"), "model Home {\n  id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("monorm.toml"), "[apps]\nauth = \"app:monorm-auth\"\nmain = \"schema.prisma\"\n").unwrap();

    let out = monorm(&dir, &["check", "--app", "monorm-auth=dev.prisma", "--app", "monorm-auth=installed.prisma"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("(3 models)"), "{}", text(&out.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

fn extension_fixture(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("monorm-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/outside-extension");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-outside");
    let build = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["build", "--offline", "--quiet", "--manifest-path"]).arg(root.join("Cargo.toml")).arg("--target-dir").arg(&target).status().unwrap();
    assert!(build.success(), "the outside extension did not build");
    let library = format!("{}outside_extension{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    std::fs::copy(target.join("debug").join(&library), dir.join(&library)).unwrap();
    std::fs::copy(root.join("monorm-extension.toml"), dir.join("monorm-extension.toml")).unwrap();
    std::fs::write(dir.join("schema.prisma"), "model Post {\n  id Int @id\n  @@outside.tag(\"blue\")\n}\n").unwrap();

    dir
}

#[test]
fn extension_flag_gives_the_loader_an_installed_library() {
    let dir = extension_fixture("extension");

    let missing = monorm(&dir, &["check", "--schema", "schema.prisma"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("outside.tag"), "{}", text(&missing.stderr));
    assert_eq!(monorm(&dir, &["check", "--extension", "acme.outside"]).status.code(), Some(2));

    let ok = monorm(&dir, &["check", "--schema", "schema.prisma", "--extension", "acme.outside=monorm-extension.toml"]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    let generated = monorm(&dir, &["generate", "--schema", "schema.prisma", "--extension", "acme.outside=monorm-extension.toml", "--extension-module", "acme.outside=acme_outside", "-o", "out/models.ts"]);
    assert!(generated.status.success(), "{}", text(&generated.stderr));
    assert!(std::fs::read_to_string(dir.join("out/models.ts")).unwrap().contains("tag"));

    let manifest = ["--extension", "acme.outside=monorm-extension.toml"];
    let made = monorm(&dir, &[&["makemigrations", "--schema", "schema.prisma"][..], &manifest].concat());
    assert!(made.status.success(), "{}", text(&made.stderr));
    let sql = monorm(&dir, &[&["sqlmigrate", "1", "--schema", "schema.prisma"][..], &manifest].concat());
    assert!(sql.status.success(), "{}", text(&sql.stderr));
    assert!(text(&sql.stdout).contains("\"tag\""), "{}", text(&sql.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn outside_adapter_generates_its_runtime_and_rejects_a_method_collision() {
    let dir = extension_fixture("adapter");
    let flags = ["--extension", "acme.outside=monorm-extension.toml", "--extension-module", "acme.outside=acme_outside"];
    std::fs::write(dir.join("schema.prisma"), "model Note {\n  id Int @id\n  note Json? @outside.wrapped(\"w:\")\n}\n").unwrap();
    for (language, output, expected) in [
        ("python", "models.py", ["from acme_outside import install", "configure_outside"]),
        ("typescript", "models.ts", ["from \"@acme/outside\"", "configureOutside"]),
    ] {
        let generated = monorm(&dir, &[&["generate", language, "--schema", "schema.prisma", "-o", output][..], &flags].concat());
        assert!(generated.status.success(), "{language}: {}", text(&generated.stderr));
        let models = std::fs::read_to_string(dir.join(output)).unwrap();
        for part in expected { assert!(models.contains(part), "{language}: {part} is missing from {models}"); }
    }
    // `note_unwrap` is the Python method and `noteUnwrap` the TypeScript one; TypeScript also camel-cases the field name.
    for (language, field, method) in [("python", "note_unwrap", "note_unwrap"), ("typescript", "noteUnwrap", "noteUnwrap"), ("typescript", "note_unwrap", "noteUnwrap")] {
        std::fs::write(dir.join("schema.prisma"), format!("model Note {{\n  id Int @id\n  note Json? @outside.wrapped(\"w:\")\n  {field} String\n}}\n")).unwrap();
        let rejected = monorm(&dir, &[&["generate", language, "--schema", "schema.prisma", "-o", "clash.out"][..], &flags].concat());
        assert_eq!(rejected.status.code(), Some(1), "{language} {field}");
        assert!(text(&rejected.stderr).contains(method), "{language} {field}: {}", text(&rejected.stderr));
        assert!(!dir.join("clash.out").exists(), "{language} {field}: a rejected generate wrote its output");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_skips_handwritten_defaults_and_rust_models_on_every_host() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-check-defaults-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let schema = dir.join("schema.prisma");
    std::fs::write(&schema, SCHEMA).unwrap();
    for name in ["schema.py", "models.py", "schema.ts", "models.rs"] {
        std::fs::write(dir.join(name), "handwritten models\n").unwrap();
    }
    for host in [monorm_cli::Host::Binary, monorm_cli::Host::Python, monorm_cli::Host::Node] {
        let args = vec!["check".into(), "--schema".into(), schema.display().to_string()];
        assert_eq!(monorm_cli::run_blocking(&args, host), 0);
    }
    // Rust output is outside this slice, including Rust's non-JSON Unicode escapes.
    std::fs::write(dir.join("models.rs"), "const JSON: &'static str = \"\\u{301}\";\n").unwrap();
    assert!(monorm(&dir, &["check"]).status.success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn check_reads_generated_defaults_from_other_languages_on_every_host() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-check-hosts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let schema = dir.join("schema.prisma");
    std::fs::write(&schema, SCHEMA).unwrap();
    for (name, header) in [
        ("schema.py", "# Generated from schema.prisma by `python -m monorm generate`. Do not edit.\n"),
        ("schema.ts", "// Generated from schema.prisma by `monorm generate typescript`. Do not edit.\n"),
    ] {
        std::fs::write(dir.join(name), header).unwrap();
        for host in [monorm_cli::Host::Binary, monorm_cli::Host::Python, monorm_cli::Host::Node] {
            let args = vec!["check".into(), "--schema".into(), schema.display().to_string()];
            assert_eq!(monorm_cli::run_blocking(&args, host), 1, "{name}");
        }
        std::fs::remove_file(dir.join(name)).unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn check_rejects_a_missing_explicit_output() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-check-explicit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    let result = monorm(&dir, &["check", "-o", "typo.py"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(text(&result.stderr).contains("no generated models at typo.py; run `monorm generate`"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn check_compares_extension_locks_and_python_facades() {
    let dir = extension_fixture("check-lock");
    let generated = monorm(&dir, &["generate", "--extension", "acme.outside=monorm-extension.toml", "--extension-module", "acme.outside=acme_outside", "-o", "out/models.ts"]);
    assert!(generated.status.success(), "{}", text(&generated.stderr));
    // The lock comes from the same schema bytes consumed by define().
    let models = std::fs::read_to_string(dir.join("out/models.ts")).unwrap();
    assert!(models.contains("manifest_hash"), "{models}");
    // Independently measured with shasum -a 256 on the fixture's raw bytes.
    assert!(models.contains("c29639c3e3f2641f1d1040bb4a2dce575f912ea7e39e0368d327c74b4164f39c"));
    let original = std::fs::read_to_string(dir.join("monorm-extension.toml")).unwrap();
    for output in ["out/models.ts", "models.py"] {
        let generated = monorm(&dir, &["generate", "--extension", "acme.outside=monorm-extension.toml", "--extension-module", "acme.outside=acme_outside", "-o", output]);
        assert!(generated.status.success(), "{}", text(&generated.stderr));
        let check = || monorm(&dir, &["check", "--extension", "acme.outside=monorm-extension.toml", "--out", output]);
        assert!(check().status.success());
        for changed in [original.replace("0.1.0", "0.2.0"), format!("{original}\n# manifest changed\n")] {
            std::fs::write(dir.join("monorm-extension.toml"), &changed).unwrap();
            let stale = check();
            assert_eq!(stale.status.code(), Some(1));
            let error = text(&stale.stderr);
            for expected in ["acme.outside", "locked", "0.1.0", "installed", "hash", "run `monorm generate`"] {
                assert!(error.contains(expected), "missing {expected}: {error}");
            }
            if changed.contains("0.2.0") { assert!(error.contains("0.2.0"), "{error}"); }
        }
        std::fs::write(dir.join("monorm-extension.toml"), &original).unwrap();
        let missing = monorm(&dir, &["check", "-o", output]);
        assert_eq!(missing.status.code(), Some(1));
        let error = text(&missing.stderr);
        assert!(error.contains("acme.outside") && error.contains("not installed") && error.contains("run `monorm generate`"), "{error}");
        // Installation alone never adds a lock requirement.
        std::fs::write(dir.join("unused.toml"), "id = \"acme.unused\"\nversion = \"9.0.0\"\n").unwrap();
        let unused = monorm(&dir, &["check", "-o", output, "--extension", "acme.outside=monorm-extension.toml", "--extension", "acme.unused=unused.toml"]);
        assert!(unused.status.success(), "{}", text(&unused.stderr));
    }

    std::fs::write(dir.join("app.prisma"), "app settings {\n label = \"sample\"\n}\nmodel AppItem {\n id Int @id\n}\n").unwrap();
    std::fs::create_dir_all(dir.join("consumer")).unwrap();
    std::fs::write(dir.join("consumer/consumer.prisma"), "model Consumer {\n id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("consumer/monorm.toml"), "[apps]\nmain = \"consumer.prisma\"\nsample = \"app:sample\"\n").unwrap();
    let consumer = dir.join("consumer");
    let app = monorm(&consumer, &["generate", "python", "--app", "sample=../app.prisma", "-o", "app_models.py"]);
    assert!(app.status.success(), "{}", text(&app.stderr));
    let app_check = monorm(&consumer, &["check", "--app", "sample=../app.prisma", "-o", "app_models.py"]);
    assert!(app_check.status.success(), "{}", text(&app_check.stderr));

    // Default paths and the shared Python schema behind generated facades.
    std::fs::create_dir_all(dir.join("multi")).unwrap();
    std::fs::write(dir.join("multi/schema.prisma"), "import \"../schema.prisma\"\nmodel Other {\n id Int @id\n}\n").unwrap();
    let multi = monorm(&dir, &["generate", "python", "--schema", "multi/schema.prisma", "--extension", "acme.outside=monorm-extension.toml", "--extension-module", "acme.outside=acme_outside"]);
    assert!(multi.status.success(), "{}", text(&multi.stderr));
    assert!(dir.join("multi/schema.py").is_file() && !dir.join("multi/_monorm_models.py").exists());
    let current = monorm(&dir, &["check", "--schema", "multi/schema.prisma", "--extension", "acme.outside=monorm-extension.toml"]);
    assert!(current.status.success(), "{}", text(&current.stderr));
    std::fs::write(dir.join("monorm-extension.toml"), format!("{original}\n# changed\n")).unwrap();
    let stale = monorm(&dir, &["check", "--schema", "multi/schema.prisma", "--extension", "acme.outside=monorm-extension.toml"]);
    assert_eq!(stale.status.code(), Some(1));
    assert!(text(&stale.stderr).contains("run `monorm generate`"));
    std::fs::write(dir.join("monorm-extension.toml"), &original).unwrap();

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn makemigrations_and_its_check_refuse_an_unknown_placeholder_in_a_migration_file() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-placeholder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    assert!(monorm(&dir, &["makemigrations", "--name", "start"]).status.success());
    std::fs::write(dir.join("migrations/0002_seed.json"), r#"{"version": 2, "operations": [{"run_sql": {"sql": "SELECT * FROM {{Nope}}", "portable": true, "reverse_sql": "noop"}}]}"#).unwrap();
    for args in [&["makemigrations", "--check"][..], &["makemigrations", "--empty"]] {
        let run = monorm(&dir, args);
        assert_eq!(run.status.code(), Some(1), "{args:?}");
        assert!(text(&run.stderr).contains("{{Nope}}: unknown model Nope"), "{}", text(&run.stderr));
    }
    assert_eq!(std::fs::read_dir(dir.join("migrations")).unwrap().count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fmt_native_is_offline_idempotent_and_preserves_imports_comments_and_history() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let root = "// root stays intact\nimport \"item.prisma\"\n";
    let old = "// comment é\nmodel Item {\n id Int @id\n qty Int @map(\"Qty\") @check(raw(\"(\\\"Qty\\\" > 0)\")) // field comment\n label String\n @@check(raw(\"mystery(label) IS NOT NULL\"), name: \"unsupported\")\n @@index([sql(\"abs( \\\"Qty\\\" )\")], where: raw(\"\\\"Qty\\\" > 0\"))\n}\n";
    std::fs::write(dir.join("schema.prisma"), root).unwrap();
    std::fs::write(dir.join("item.prisma"), old).unwrap();
    let initial = monorm(&dir, &["makemigrations", "initial"]);
    assert!(initial.status.success(), "{}", text(&initial.stderr));
    let snapshot = std::fs::read(dir.join("migrations/0001_initial.json")).unwrap();
    let old = old.replace(" label String", " pending String?\n label String");
    std::fs::write(dir.join("item.prisma"), &old).unwrap();
    let converted = monorm(&dir, &["fmt", "--native"]);
    assert!(converted.status.success(), "{}", text(&converted.stderr));
    assert!(text(&converted.stderr).contains("item.prisma:7:"), "{}", text(&converted.stderr));
    let expected = old.replace("raw(\"(\\\"Qty\\\" > 0)\")", "((qty > 0))").replace("sql(\"abs( \\\"Qty\\\" )\")", "abs(qty)").replace("raw(\"\\\"Qty\\\" > 0\")", "(qty > 0)");
    assert_eq!(std::fs::read_to_string(dir.join("item.prisma")).unwrap(), expected);
    assert_eq!(std::fs::read_to_string(dir.join("schema.prisma")).unwrap(), root);
    let second = monorm(&dir, &["fmt", "--native"]);
    assert!(second.status.success(), "{}", text(&second.stderr));
    assert_eq!(std::fs::read_to_string(dir.join("item.prisma")).unwrap(), expected);
    assert_eq!(monorm(&dir, &["makemigrations", "--check"]).status.code(), Some(1));
    assert_eq!(std::fs::read(dir.join("migrations/0001_initial.json")).unwrap(), snapshot);
    // Conversion must not absorb changes that still need a migration.
    std::fs::write(dir.join("item.prisma"), expected.replace(" label String", " note String?\n label String")).unwrap();
    assert_eq!(monorm(&dir, &["makemigrations", "--check"]).status.code(), Some(1));
    assert!(monorm(&dir, &["makemigrations", "unrelated"]).status.success());
    assert!(monorm(&dir, &["makemigrations", "--check"]).status.success());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fmt_native_without_history_reports_fallbacks_and_never_writes_invalid_schemas() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-native-no-history-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("schema.prisma");
    let old = "model Item {\n id Int @id\n qty Int @check(\"qty BETWEEN 1 AND 10\")\n @@check(raw(\"qty::int > 0\"), name: \"cast_rule\")\n}\n";
    std::fs::write(&path, old).unwrap();
    let converted = monorm(&dir, &["fmt", "--native"]);
    assert!(converted.status.success(), "{}", text(&converted.stderr));
    assert!(text(&converted.stderr).contains("no migration history"));
    assert!(text(&converted.stderr).contains("schema.prisma:4:"));
    let converted = std::fs::read_to_string(&path).unwrap();
    assert_eq!(converted, old.replace("\"qty BETWEEN 1 AND 10\"", "(qty).between(1, 10)"));
    assert!(!dir.join("migrations").exists());
    let invalid = converted.replace("qty Int", "qty MissingType");
    std::fs::write(&path, &invalid).unwrap();
    assert_eq!(monorm(&dir, &["fmt", "--native"]).status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(path).unwrap(), invalid);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fmt_native_rejects_a_proposed_target_that_cannot_retain_history() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-native-ambiguous-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("schema.prisma");
    let history = "model Item {\n id Int @id\n qty Int\n @@check(raw(\"(qty > 0)\"))\n @@check(raw(\"((qty > 0))\"))\n}\n";
    std::fs::write(&path, history).unwrap();
    assert!(monorm(&dir, &["makemigrations", "initial"]).status.success());
    let source = "model Item {\n id Int @id\n qty Int\n @@check(raw(\"(((qty > 0)))\"))\n}\n";
    std::fs::write(&path, source).unwrap();
    let result = monorm(&dir, &["fmt", "--native"]);
    assert!(result.status.success(), "{}", text(&result.stderr));
    assert!(text(&result.stderr).contains("cannot uniquely retain"), "{}", text(&result.stderr));
    assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn monorm_toml_is_the_first_settings_file_and_the_others_stay_a_fallback() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("from-toml")).unwrap();
    std::fs::create_dir_all(dir.join("from-pyproject")).unwrap();
    std::fs::create_dir_all(dir.join("from-json")).unwrap();
    for sub in ["from-toml", "from-pyproject", "from-json"] {
        std::fs::write(dir.join(sub).join("schema.prisma"), SCHEMA).unwrap();
    }
    let ok = |args: &[&str]| {
        let out = monorm(&dir, args);
        assert!(out.status.success(), "{}", text(&out.stderr));
        text(&out.stdout)
    };

    // package.json alone, then pyproject.toml over it, then monorm.toml over both: the files do not merge
    std::fs::write(dir.join("package.json"), "{\"monorm\": {\"apps\": {\"main\": \"from-json/schema.prisma\"}}}").unwrap();
    assert_eq!(ok(&["check"]), "./from-json/schema.prisma: ok (1 models)\n");
    std::fs::write(dir.join("pyproject.toml"), "[tool.monorm.apps]\nmain = \"from-pyproject/schema.prisma\"\n").unwrap();
    assert_eq!(ok(&["check"]), "./from-pyproject/schema.prisma: ok (1 models)\n");
    std::fs::write(dir.join("monorm.toml"), "migrations = \"db/migrations\"\n").unwrap();
    let no_schema = monorm(&dir, &["check"]);
    assert_eq!(no_schema.status.code(), Some(1), "monorm.toml has no [apps], so the default schema.prisma is missing");
    std::fs::write(dir.join("monorm.toml"), "[apps]\nmain = \"from-toml/schema.prisma\"\n[admin]\napp = \"shop.admin:admin\"\n").unwrap();
    assert_eq!(ok(&["check"]), "./from-toml/schema.prisma: ok (1 models)\n");
    assert_eq!(ok(&["--schema", "from-json/schema.prisma", "check"]), "from-json/schema.prisma: ok (1 models)\n");

    // a wrong type is a usage error that names the file and the key
    std::fs::write(dir.join("monorm.toml"), "[apps]\nmain = 3\n").unwrap();
    let bad = monorm(&dir, &["check"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(text(&bad.stderr).contains("monorm.toml: `apps.main`"), "{}", text(&bad.stderr));
    // the old `schema` key is an error that names the file and `[apps]`
    std::fs::write(dir.join("monorm.toml"), "schema = \"from-toml/schema.prisma\"\n").unwrap();
    let old = monorm(&dir, &["check"]);
    assert_eq!(old.status.code(), Some(2));
    assert!(text(&old.stderr).contains("monorm.toml: `schema` is not a setting; list the schema file under [apps]"), "{}", text(&old.stderr));
    std::fs::write(dir.join("monorm.toml"), "schema = \n").unwrap();
    let broken = monorm(&dir, &["check"]);
    assert_eq!(broken.status.code(), Some(2));
    assert!(text(&broken.stderr).contains("monorm.toml: "), "{}", text(&broken.stderr));

    // generate reads query_sets from the winning file
    std::fs::write(dir.join("monorm.toml"), "[apps]\nmain = \"from-toml/schema.prisma\"\n[query_sets]\nBook = \"app.queries:BookQueries\"\n").unwrap();
    assert!(monorm(&dir, &["generate", "python"]).status.success());
    let models = std::fs::read_to_string(dir.join("from-toml/schema.py")).unwrap();
    assert!(
        models.contains("use_query_set(Book, \"app.queries:BookQueries\")"),
        "{models}"
    );
    std::fs::write(dir.join("monorm.toml"), "[apps]\nmain = \"from-toml/schema.prisma\"\n[query_sets]\nBook = 1\n").unwrap();
    let bad_targets = monorm(&dir, &["generate", "python"]);
    assert_eq!(bad_targets.status.code(), Some(2));
    assert!(text(&bad_targets.stderr).contains("monorm.toml: `query_sets.Book` must be a string"), "{}", text(&bad_targets.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_flag_overrides_a_wrong_setting_and_a_command_reads_only_the_keys_it_uses() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-flag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();

    // the flag is not read against the key, and `check` does not read `migrations`
    std::fs::write(dir.join("monorm.toml"), "migrations = 3\n[apps]\nmain = 3\n").unwrap();
    let flagged = monorm(&dir, &["--schema", "schema.prisma", "check"]);
    assert!(flagged.status.success(), "{}", text(&flagged.stderr));
    assert_eq!(text(&flagged.stdout), "schema.prisma: ok (1 models)\n");
    std::fs::write(dir.join("monorm.toml"), "migrations = 3\n").unwrap();
    let check = monorm(&dir, &["check"]);
    assert!(check.status.success(), "{}", text(&check.stderr));

    // a command that uses the migrations directory names the key, and `--dir` answers it
    let make = monorm(&dir, &["makemigrations", "initial"]);
    assert_eq!(make.status.code(), Some(2));
    assert!(
        text(&make.stderr).contains("monorm.toml: `migrations` must be a directory or a table"),
        "{}",
        text(&make.stderr)
    );
    let make = monorm(&dir, &["--dir", "db", "makemigrations", "initial"]);
    assert!(make.status.success(), "{}", text(&make.stderr));
    assert!(dir.join("db/0001_initial.json").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_spelling_of_another_file_format_is_an_error_that_names_the_file_and_the_key() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-spelling-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    let rejects = |file: &str, content: &str, args: &[&str], message: &str| {
        for name in ["monorm.toml", "pyproject.toml", "package.json"] {
            let _ = std::fs::remove_file(dir.join(name));
        }
        std::fs::write(dir.join(file), content).unwrap();
        let out = monorm(&dir, args);
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
        assert!(text(&out.stderr).contains(message), "{}", text(&out.stderr));
    };

    // the TOML files spell `query_sets` and `model_methods`, `package.json` spells `querySets` and `modelMethods`
    let python = ["generate", "python"];
    let typescript = ["generate", "typescript", "-o", "models.ts"];
    rejects(
        "monorm.toml",
        "[querySets]\nBook = \"app.queries:BookQueries\"\n",
        &python,
        "query set: monorm.toml: `querySets` is not a setting; use `query_sets`",
    );
    rejects(
        "monorm.toml",
        "[modelMethods]\nBook = \"app.methods:BookMethods\"\n",
        &python,
        "model methods: monorm.toml: `modelMethods` is not a setting; use `model_methods`",
    );
    rejects(
        "pyproject.toml",
        "[tool.monorm.querySets]\nBook = \"app.queries:BookQueries\"\n",
        &python,
        "query set: pyproject.toml: `tool.monorm.querySets` is not a setting; use `query_sets`",
    );
    rejects(
        "package.json",
        "{\"monorm\": {\"query_sets\": {\"Book\": \"./q.js#Book\"}}}",
        &typescript,
        "query set: package.json: `monorm.query_sets` is not a setting; use `querySets`",
    );
    rejects(
        "package.json",
        "{\"monorm\": {\"model_methods\": {\"Book\": \"./m.js#Book\"}}}",
        &typescript,
        "model methods: package.json: `monorm.model_methods` is not a setting; use `modelMethods`",
    );
    assert!(
        !dir.join("schema.py").exists() && !dir.join("models.py").exists() && !dir.join("schema.ts").exists() && !dir.join("models.ts").exists(),
        "a rejected setting writes nothing"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn destructive_gate_flag_on_migrate_rollback_and_makemigrations() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-gate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("sqlite://{}", dir.join("live.db").display());
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n").unwrap();
    let source = format!("{SCHEMA}\nmodel Note {{\n  id   BigInt @id @default(autoincrement())\n  body String\n}}\n");
    std::fs::write(dir.join("schema.prisma"), &source).unwrap();
    let run = |args: &[&str]| monorm(&dir, &[&["--url", url.as_str()][..], args].concat());
    assert!(run(&["makemigrations", "--name", "initial"]).status.success());
    assert!(run(&["migrate"]).status.success());
    // a hand-written migration puts a row in each table
    assert!(run(&["makemigrations", "--empty", "--name", "seed"]).status.success());
    let seed = dir.join("migrations/0002_seed.json");
    std::fs::write(
        &seed,
        r#"{"version": 2, "operations": [{"run_sql": {"portable": true, "sql": "INSERT INTO book (title) VALUES ('a'); INSERT INTO note (body) VALUES ('a')", "reverse_sql": "noop"}}]}"#,
    )
    .unwrap();
    assert!(run(&["migrate"]).status.success());

    // makemigrations prints the flag next to the destructive step
    std::fs::write(dir.join("schema.prisma"), source.split("\nmodel Note").next().unwrap()).unwrap();
    let made = run(&["makemigrations", "--name", "drop_note"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    assert!(text(&made.stdout).contains("needs --allow-destructive"), "{}", text(&made.stdout));

    // migrate refuses without the flag, and applies with it
    let refused = run(&["migrate"]);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused.stderr));
    let message = text(&refused.stderr);
    assert!(message.contains("0003_drop_note") && message.contains("drops table note") && message.contains("--allow-destructive"), "{message}");
    assert!(run(&["migrate", "--allow-destructive"]).status.success());

    // rollback: the down of the first migration drops `book`, which has a row
    let refused = run(&["rollback", "--to", "zero"]);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused.stderr));
    let message = text(&refused.stderr);
    assert!(message.contains("0001_initial") && message.contains("drops table book") && message.contains("--allow-destructive"), "{message}");
    let done = run(&["rollback", "--to", "zero", "--allow-destructive"]);
    assert!(done.status.success(), "{}", text(&done.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_atomic_false_migration_runs_and_rolls_back_on_postgres() {
    let Ok(base) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    let (server, _) = base.rsplit_once('/').unwrap();
    let name = format!("monorm_cli_notx_{}", std::process::id());
    let url = format!("{server}/{name}");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let admin = runtime.block_on(monorm_engine::db::connect(&base, 1)).unwrap();
    runtime.block_on(admin.batch(format!("DROP DATABASE IF EXISTS {name}"))).unwrap();
    runtime.block_on(admin.batch(format!("CREATE DATABASE {name}"))).unwrap();
    let dir = std::env::temp_dir().join(format!("monorm-cli-notx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    let run = |args: &[&str]| monorm(&dir, &[&["--url", url.as_str()][..], args].concat());
    let valid = || {
        let live = runtime.block_on(monorm_engine::db::connect(&url, 1)).unwrap();
        let rows = runtime.block_on(live.query_text("SELECT indisvalid::text FROM pg_index WHERE indexrelid = to_regclass('book_title_idx')".into())).unwrap();
        rows.into_iter().next().map(|r| r[0].clone().unwrap())
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert!(run(&["makemigrations", "--name", "initial"]).status.success());
        assert!(run(&["migrate"]).status.success());
        assert!(run(&["makemigrations", "--empty", "--name", "book_title_idx"]).status.success());
        std::fs::write(
            dir.join("migrations/0002_book_title_idx.json"),
            r#"{"version": 2, "operations": [{"run_sql": {"portable": true, "sql": "CREATE INDEX CONCURRENTLY book_title_idx ON book (title)", "reverse_sql": "DROP INDEX CONCURRENTLY IF EXISTS book_title_idx"}, "atomic": false}]}"#,
        )
        .unwrap();
        let done = run(&["migrate"]);
        assert!(done.status.success(), "{}", text(&done.stderr));
        assert_eq!(valid().as_deref(), Some("true"));
        let back = run(&["rollback"]);
        assert!(back.status.success(), "{}", text(&back.stderr));
        assert_eq!(valid(), None);
    }));
    let _ = runtime.block_on(admin.batch(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

#[test]
fn an_atomic_false_migration_runs_and_rolls_back_on_sqlite() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-notx-lite-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n").unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    let url = format!("sqlite://{}", dir.join("live.db").display());
    let run = |args: &[&str]| monorm(&dir, &[&["--url", url.as_str()][..], args].concat());
    assert!(run(&["makemigrations", "--name", "initial"]).status.success());
    assert!(run(&["migrate"]).status.success());
    assert!(run(&["makemigrations", "--empty", "--name", "indexes"]).status.success());
    std::fs::write(
        dir.join("migrations/0002_indexes.json"),
        r#"{"version": 2, "operations": [
            {"add_index": {"model": "Book", "index": {"name": "book_title_idx", "columns": [{"field": "title"}]}}, "atomic": false},
            {"run_sql": {"portable": true, "sql": "UPDATE book SET title = title", "reverse_sql": "noop"}, "atomic": false}
        ]}"#,
    )
    .unwrap();
    let shown = run(&["sqlmigrate", "0002_indexes"]);
    assert!(shown.status.success(), "{}", text(&shown.stderr));
    let shown = text(&shown.stdout);
    assert!(shown.contains("CREATE INDEX \"book_title_idx\"") && !shown.contains("CONCURRENTLY"), "{shown}");
    let done = run(&["migrate"]);
    assert!(done.status.success(), "{}", text(&done.stderr));
    let drift = run(&["drift"]);
    assert_eq!(drift.status.code(), Some(0), "{}", text(&drift.stdout));
    let back = run(&["rollback"]);
    assert!(back.status.success(), "{}", text(&back.stderr));
    // the index is gone: the database lacks what 0002_indexes made
    let drift = run(&["drift"]);
    assert_eq!(drift.status.code(), Some(1), "{}", text(&drift.stdout));
    assert!(text(&drift.stdout).contains("book_title_idx"), "{}", text(&drift.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

fn project(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("monorm-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, content) in files {
        std::fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
        std::fs::write(dir.join(path), content).unwrap();
    }
    dir
}

fn scratch(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("monorm-cli-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn generate_reads_query_sets_from_the_project_config() {
    let dir = scratch("query-sets-config");
    std::fs::write(dir.join("schema.prisma"), "model Book {\n id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("pyproject.toml"), "[tool.monorm.query_sets]\nBook = \"app.queries:BookQueries\"\n").unwrap();
    let done = monorm(&dir, &["generate", "python", "-o", "models.py"]);
    assert!(done.status.success(), "{}", text(&done.stderr));
    assert!(std::fs::read_to_string(dir.join("models.py")).unwrap().contains("use_query_set(Book, \"app.queries:BookQueries\")"));
    assert!(std::fs::read_to_string(dir.join("models.pyi")).unwrap().contains("objects: ClassVar[_BookObjects]"));
    let bad = monorm(&dir, &["generate", "python", "-o", "models.py", "--query-set", "Book=nomodule"]);
    assert_eq!(bad.status.code(), Some(1));
    assert!(text(&bad.stderr).contains("expected module:Class"), "{}", text(&bad.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_query_set_flags_fail_before_writing() {
    let dir = scratch("query-sets-duplicate");
    std::fs::write(dir.join("schema.prisma"), "model Book {\n id Int @id\n}\n").unwrap();
    let out = monorm(&dir, &["generate", "python", "-o", "models.py", "--query-set", "Book=a:B", "--query-set", "Book=c:D"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("duplicate --query-set for model Book"), "{}", text(&out.stderr));
    assert!(!dir.join("models.py").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_query_set_flag_overrides_the_project_config() {
    let dir = scratch("query-sets-flag");
    std::fs::write(dir.join("schema.prisma"), "model Book {\n id Int @id\n}\n").unwrap();
    std::fs::write(dir.join("pyproject.toml"), "[tool.monorm.query_sets]\nBook = \"app.queries:BookQueries\"\n").unwrap();
    let done = monorm(&dir, &["generate", "python", "-o", "models.py", "--query-set", "Book=other:Queries"]);
    assert!(done.status.success(), "{}", text(&done.stderr));
    assert!(std::fs::read_to_string(dir.join("models.py")).unwrap().contains("use_query_set(Book, \"other:Queries\")"));
    assert!(std::fs::read_to_string(dir.join("models.pyi")).unwrap().contains("from other import Queries as _BookObjects"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn migrate_showmigrations_and_rollback_print_their_progress() {
    let dir = scratch("progress");
    let url = format!("sqlite://{}", dir.join("live.db").display());
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n").unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    let run = |args: &[&str]| monorm(&dir, &[&["--url", url.as_str()][..], args].concat());
    let made = run(&["makemigrations"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    let migrate = run(&["migrate"]);
    assert_eq!((migrate.status.code(), text(&migrate.stdout), text(&migrate.stderr)), (Some(0), "Applied 0001_initial\n".to_string(), String::new()));
    let shown = text(&run(&["showmigrations"]).stdout);
    assert!(shown.starts_with("[x] 0001_initial  ("), "{shown}");
    assert_eq!(text(&run(&["migrate"]).stdout), "Nothing to apply.\n");
    let back = run(&["rollback", "--to", "zero"]);
    assert_eq!((back.status.code(), text(&back.stdout), text(&back.stderr)), (Some(0), "Reverted 0001_initial\n".to_string(), String::new()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pull_and_baseline_without_create_privilege() {
    let Ok(url) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    let Some((base, name)) = url.split('?').next().unwrap().rsplit_once('/') else { return };
    let (admin_url, name) = (format!("{base}/postgres"), format!("{name}_cli_pull"));
    let host = base.rsplit_once('@').map_or(base, |(_, h)| h).trim_start_matches("postgres://");
    let (db_url, role) = (format!("{base}/{name}"), format!("monorm_pull_reader_{name}"));
    let reader_url = format!("postgres://{role}:r@{host}/{name}");
    let dir = scratch("pull-no-create");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let admin = monorm_engine::db::connect(&admin_url, 1).await.unwrap();
        if admin.query_text(format!("SELECT 1 FROM pg_database WHERE datname = '{name}'")).await.unwrap().is_empty() {
            admin.batch(format!("CREATE DATABASE \"{name}\"")).await.unwrap();
        }
        let db = monorm_engine::db::connect(&db_url, 1).await.unwrap();
        db.batch(format!(
            "DROP SCHEMA public CASCADE; CREATE SCHEMA public; CREATE TABLE t (id bigint PRIMARY KEY);\
             DROP ROLE IF EXISTS {role}; CREATE ROLE {role} LOGIN PASSWORD 'r';\
             REVOKE CREATE ON DATABASE \"{name}\" FROM PUBLIC; GRANT USAGE ON SCHEMA public TO {role};\
             GRANT SELECT ON ALL TABLES IN SCHEMA public TO {role}"
        )).await.unwrap();
    });
    let run = |args: &[&str]| monorm(&dir, &[&["--url", reader_url.as_str()][..], args].concat());
    let pulled = run(&["pull"]);
    let cleanup = || runtime.block_on(async {
        let db = monorm_engine::db::connect(&db_url, 1).await.unwrap();
        db.batch(format!("GRANT CREATE ON DATABASE \"{name}\" TO PUBLIC; DROP TABLE IF EXISTS monorm_migrations; DROP TABLE IF EXISTS monorm_migration_state; DROP OWNED BY {role}; DROP ROLE {role}")).await.unwrap();
    });
    let outcome = std::panic::catch_unwind(|| {
        assert!(pulled.status.success(), "{}", text(&pulled.stderr));
        let schema = std::fs::read_to_string(dir.join("schema.prisma")).unwrap();
        assert!(schema.contains("model T {"), "{schema}");
        assert!(text(&pulled.stdout).contains("the schema was not checked against the database"), "{}", text(&pulled.stdout));
    });
    if let Err(panic) = outcome { cleanup(); std::panic::resume_unwind(panic) }
    // baseline marks the migration; a drift check it cannot run is a warning
    runtime.block_on(async {
        let db = monorm_engine::db::connect(&db_url, 1).await.unwrap();
        db.batch(format!("GRANT CREATE ON SCHEMA public TO {role}")).await.unwrap();
    });
    let baseline = run(&["--schema", "schema.prisma", "--dir", "migrations", "baseline"]);
    let (code, stdout, stderr) = (baseline.status.code(), text(&baseline.stdout), text(&baseline.stderr));
    cleanup();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.contains("warning: the database was not compared with 0001_initial"), "{stdout}");
}

const UNMANAGED_LIVE: &str = "\
model Shop {
  id    Int    @id
  lines Line[]
}

model Order {
  id      Int    @id
  shop_id Int
  qty     Int
  note    String
}

model Line {
  id      Int  @id
  shop_id Int
  shop    Shop @relation(fields: [shop_id], references: [id], onDelete: Cascade)
  weight  Int
}
";

/// The live schema as unmanaged models, with four differences on `Order`, and three that must give no warning: a `@default`, another `ON DELETE` and a model that has no table.
const UNMANAGED_CHECKED: &str = "\
model Shop {
  id     Int     @id
  orders Order[]
  lines  Line[]

  @@managed(false)
}

model Order {
  id      Int    @id
  shop_id Int
  shop    Shop   @relation(fields: [shop_id], references: [id])
  qty     String
  note    String?
  total   Int

  @@managed(false)
}

model Line {
  id      Int  @id
  shop_id Int
  shop    Shop @relation(fields: [shop_id], references: [id])
  weight  Int  @default(5)

  @@managed(false)
}

model Extra {
  id Int @id
}
";

fn unmanaged_check(dir: &Path, url: &str, provider: &str) {
    std::fs::write(dir.join("monorm.toml"), format!("[database]\nprovider = \"{provider}\"\n")).unwrap();
    let write = |name: &str, body: &str| std::fs::write(dir.join(name), body).unwrap();
    write("live.prisma", UNMANAGED_LIVE);
    write("checked.prisma", UNMANAGED_CHECKED);
    write("same.prisma", &UNMANAGED_LIVE.replace("\n}", "\n\n  @@managed(false)\n}"));
    let made = |args: &[&str]| monorm(dir, &[&["--url", url, "--schema", "live.prisma", "--dir", "made"][..], args].concat());
    assert!(made(&["makemigrations"]).status.success());
    let applied = made(&["migrate"]);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
    let check = |schema: &str, extra: &[&str]| monorm(dir, &[&["--url", url, "--schema", schema, "drift", "--unmanaged"][..], extra].concat());

    let found = check("checked.prisma", &[]);
    let out = text(&found.stdout);
    assert_eq!(found.status.code(), Some(0), "{out}{}", text(&found.stderr));
    let warnings: Vec<&str> = out.lines().filter(|l| l.starts_with("warning:")).collect();
    assert_eq!(warnings.len(), 4, "{out}");
    let has = |parts: &[&str]| warnings.iter().any(|w| parts.iter().all(|p| w.to_lowercase().contains(&p.to_lowercase())));
    assert!(has(&["Order.qty", "type", "integer"]), "{out}");
    assert!(has(&["Order.note", "nullability", "NULL", "NOT NULL"]), "{out}");
    assert!(has(&["Order.total", "column", "no such column"]), "{out}");
    assert!(has(&["Order.shop_id", "foreign key", "shop(id)"]), "{out}");
    assert!(!out.contains("Line") && !out.contains("Extra") && !out.contains("Shop"), "{out}");
    assert_eq!(check("checked.prisma", &["--strict"]).status.code(), Some(1));
    // the mode reads no migrations folder
    assert!(!dir.join("migrations").exists());

    let same = check("same.prisma", &["--strict"]);
    assert_eq!(same.status.code(), Some(0), "{}", text(&same.stdout));
    assert!(text(&same.stdout).contains("The unmanaged models match the database."), "{}", text(&same.stdout));
    // a table that is gone is one warning for the table
    let lonely = "model Order {\n  id Int @id\n  @@map(\"order_gone\")\n  @@managed(false)\n}\n".to_string();
    std::fs::write(dir.join("gone.prisma"), lonely).unwrap();
    let gone = check("gone.prisma", &[]);
    assert!(text(&gone.stdout).contains("warning: Order (order_gone): table: the schema has order_gone, the database has no such table"), "{}", text(&gone.stdout));
    assert_eq!(monorm(dir, &["--schema", "same.prisma", "drift", "--strict"]).status.code(), Some(2));
}

#[test]
fn drift_unmanaged_warns_about_each_difference_on_sqlite() {
    let dir = project("unmanaged-sqlite", &[]);
    let url = format!("sqlite://{}", dir.join("live.db").display());
    unmanaged_check(&dir, &url, "sqlite");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drift_unmanaged_warns_about_each_difference_on_postgres() {
    let Ok(base) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    let (server, _) = base.rsplit_once('/').unwrap();
    let name = format!("monorm_cli_unmanaged_{}", std::process::id());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let admin = runtime.block_on(monorm_engine::db::connect(&base, 1)).unwrap();
    runtime.block_on(admin.batch(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))).unwrap();
    runtime.block_on(admin.batch(format!("CREATE DATABASE {name}"))).unwrap();
    let dir = project("unmanaged-postgres", &[]);
    let result = std::panic::catch_unwind(|| unmanaged_check(&dir, &format!("{server}/{name}"), "postgresql"));
    let _ = runtime.block_on(admin.batch(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

#[test]
fn the_database_table_names_the_url_variable_and_a_datasource_block_is_an_error() {
    let dir = std::env::temp_dir().join(format!("monorm-cli-database-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\nurl_env = \"PROJECT_DB\"\n").unwrap();
    std::fs::write(dir.join("schema.prisma"), SCHEMA).unwrap();
    let url = format!("sqlite://{}", dir.join("live.db").display());
    let run = |args: &[&str], var: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_monorm"));
        command.args(args).current_dir(&dir).env_remove("MONORM_DATABASE_URL").env_remove("PROJECT_DB");
        if var { command.env("PROJECT_DB", &url); }
        command.output().unwrap()
    };

    // compile-time commands need no URL
    assert!(run(&["check"], false).status.success());
    // a command that connects reads the variable that url_env names, and the default variable is not read
    let none = run(&["migrate"], false);
    assert_eq!(none.status.code(), Some(2));
    assert!(text(&none.stderr).contains("no database; pass --url or set PROJECT_DB"), "{}", text(&none.stderr));
    let default = Command::new(env!("CARGO_BIN_EXE_monorm")).args(["migrate"]).current_dir(&dir).env("MONORM_DATABASE_URL", &url).env_remove("PROJECT_DB").output().unwrap();
    assert_eq!(default.status.code(), Some(2));
    assert!(run(&["makemigrations"], false).status.success());
    let applied = run(&["migrate"], true);
    assert!(applied.status.success(), "{}", text(&applied.stderr));
    assert!(dir.join("live.db").exists());
    // --url wins over the variable
    assert!(run(&["showmigrations", "--url", &url], false).status.success());

    // a datasource block is an error that names the line and the settings file
    std::fs::write(dir.join("schema.prisma"), format!("datasource db {{\n  provider = \"sqlite\"\n}}\n{SCHEMA}")).unwrap();
    let both = run(&["check"], false);
    assert_eq!(both.status.code(), Some(1));
    assert!(text(&both.stderr).contains("schema.prisma:1:") && text(&both.stderr).contains("datasource is not a schema block; put provider and the other keys under [database] in monorm.toml"), "{}", text(&both.stderr));
    // a wrong [database] is a setup error
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"mysql\"\n").unwrap();
    let wrong = run(&["check"], false);
    assert_eq!(wrong.status.code(), Some(2));
    assert!(text(&wrong.stderr).contains("monorm.toml: `database.provider` must be"), "{}", text(&wrong.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_apps_table_builds_the_project_and_reports_a_wrong_app_with_its_file() {
    let dir = project("apps-table", &[
        ("monorm.toml", "[database]\nprovider = \"sqlite\"\n[apps]\nshop = \"shop.prisma\"\nauth = \"app:monorm-auth\"\n"),
        ("shop.prisma", "import \"./items.prisma\"\nmodel Order {\n  id Int @id\n}\n"),
        ("items.prisma", "model Item {\n  id Int @id\n}\n"),
        ("auth/schema.prisma", "app settings {\n  label = \"auth\"\n}\nmodel User {\n  id Int @id\n}\n"),
    ]);
    // no schema file and no --schema: the apps are the project, and an installed app comes from --app
    let ok = monorm(&dir, &["--app", "monorm-auth=auth/schema.prisma", "check"]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    let missing = monorm(&dir, &["check"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).contains("`auth` is `app:monorm-auth`, which is not installed"), "{}", text(&missing.stderr));
    // a wrong label in the package names both labels and the file
    std::fs::write(dir.join("auth/schema.prisma"), "app settings {\n  label = \"identity\"\n}\nmodel User {\n  id Int @id\n}\n").unwrap();
    let wrong = monorm(&dir, &["--app", "monorm-auth=auth/schema.prisma", "check"]);
    assert_eq!(wrong.status.code(), Some(1));
    let err = text(&wrong.stderr);
    assert!(err.contains("`identity`") && err.contains("`auth`") && err.contains("auth/schema.prisma"), "{err}");
    // the `schema` key is an error
    std::fs::write(dir.join("monorm.toml"), "schema = \"shop.prisma\"\n[apps]\nshop = \"shop.prisma\"\n").unwrap();
    let both = monorm(&dir, &["check"]);
    assert_eq!(both.status.code(), Some(2));
    assert!(text(&both.stderr).contains("`schema` is not a setting; list the schema file under [apps]"), "{}", text(&both.stderr));
    // --schema compiles one file as a one-app project and leaves [apps] alone
    std::fs::write(dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n[apps]\nshop = \"shop.prisma\"\nauth = \"app:monorm-auth\"\n").unwrap();
    let one = monorm(&dir, &["--schema", "shop.prisma", "check"]);
    assert!(one.status.success(), "{}", text(&one.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

const PG_ENUM: &str = "enum Role {\n  member\n  admin\n}\n\nmodel Member {\n  id   Int  @id\n  role Role\n  name String\n  @@check(raw(\"length(name) > 0\"), name: \"name_ok\")\n}\n";

#[test]
fn sqlmigrate_dialect_shows_the_sql_of_another_dialect_and_makemigrations_warns_when_it_does_not_port() {
    let dir = project("sqlmigrate-dialect", &[("schema.prisma", PG_ENUM)]);
    let made = monorm(&dir, &["makemigrations"]);
    assert!(made.status.success(), "{}", text(&made.stderr));
    assert!(text(&made.stderr).contains("warning: 0001_initial does not lower for sqlite (up): 0001_initial: operation 1: model Member, constraint name_ok, expr holds SQL written for postgres"), "{}", text(&made.stderr));
    assert!(!text(&made.stderr).contains("does not lower for postgres"), "{}", text(&made.stderr));
    assert_eq!(monorm(&dir, &["makemigrations", "--check"]).status.code(), Some(0));

    let postgres = monorm(&dir, &["sqlmigrate", "1"]);
    assert!(text(&postgres.stdout).contains("CREATE TYPE \"role\" AS ENUM"), "{}", text(&postgres.stdout));
    let same = monorm(&dir, &["sqlmigrate", "1", "--dialect", "postgres"]);
    assert_eq!(text(&same.stdout), text(&postgres.stdout));
    let sqlite = monorm(&dir, &["sqlmigrate", "1", "--dialect", "sqlite"]);
    assert_eq!(sqlite.status.code(), Some(1));
    assert!(text(&sqlite.stderr).contains("0001_initial: operation 1") && text(&sqlite.stderr).contains("written for postgres"), "{}", text(&sqlite.stderr));
    assert_eq!(monorm(&dir, &["sqlmigrate", "1", "--dialect", "mysql"]).status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);

    let plain = project("sqlmigrate-plain", &[("schema.prisma", SCHEMA)]);
    assert!(monorm(&plain, &["makemigrations"]).status.success());
    let sqlite = monorm(&plain, &["sqlmigrate", "1", "--dialect", "sqlite"]);
    assert!(sqlite.status.success(), "{}", text(&sqlite.stderr));
    assert!(text(&sqlite.stdout).contains("CREATE TABLE \"__orm_new_book\"") || text(&sqlite.stdout).contains("CREATE TABLE \"book\""), "{}", text(&sqlite.stdout));
    let _ = std::fs::remove_dir_all(&plain);
}

#[test]
fn a_history_that_needs_an_extension_that_is_not_loaded_fails_before_any_change() {
    let dir = extension_fixture("missing-extension");
    let manifest = ["--extension", "acme.outside=monorm-extension.toml"];
    let made = monorm(&dir, &[&["makemigrations", "--schema", "schema.prisma"][..], &manifest].concat());
    assert!(made.status.success(), "{}", text(&made.stderr));
    std::fs::write(dir.join("schema.prisma"), "model Post {\n  id Int @id\n}\n").unwrap();
    let url = format!("sqlite://{}", dir.join("live.db").display());
    for args in [vec!["sqlmigrate", "1"], vec!["migrate", "--url", &url]] {
        let out = monorm(&dir, &[&["--schema", "schema.prisma"][..], &args].concat());
        assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
        let error = text(&out.stderr);
        assert!(error.contains("outside") && error.contains("0001_initial"), "{error}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_changed_setting_is_a_refresh_that_migrate_prints_and_drift_reports() {
    let Ok(base_url) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    // a database of its own: drift compares the whole schema, and the shared one holds the tables of other tests
    let Some((base, name)) = base_url.split('?').next().unwrap().rsplit_once('/') else { return };
    let (admin_url, name) = (format!("{base}/postgres"), format!("{name}_cli_refresh"));
    let url = format!("{base}/{name}");
    let settings = |roles: &str| format!("[database]\nprovider = \"postgresql\"\nbypass_roles = [{roles}]\n");
    let schema = "model RefreshItem {\n  id BigInt @id\n  stock Int\n  @@trigger(refresh_guard, when: before, operation: [insert], condition: \"NEW.stock > 0\", skippable: true, func: \"BEGIN RETURN NEW; END;\")\n}\n";
    let dir = project("refresh-setting", &[("monorm.toml", &settings("\"ops\"")), ("schema.prisma", schema)]);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let admin = monorm_engine::db::connect(&admin_url, 1).await.unwrap();
        if admin.query_text(format!("SELECT 1 FROM pg_database WHERE datname = '{name}'")).await.unwrap().is_empty() {
            admin.batch(format!("CREATE DATABASE \"{name}\"")).await.unwrap();
        }
        admin.close().await;
    });
    let sql = |sql: &str| runtime.block_on(async {
        let db = monorm_engine::db::connect(&url, 1).await.unwrap();
        let rows = db.query_text(sql.to_string()).await.unwrap();
        db.close().await;
        rows
    });
    sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public");
    let run = |args: &[&str]| monorm(&dir, &[&["--url", url.as_str()][..], args].concat());
    let trigger = || sql("SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE tgname = 'refresh_guard'")[0][0].clone().unwrap();
    let outcome = std::panic::catch_unwind(|| {
        assert!(run(&["makemigrations"]).status.success());
        assert_eq!(text(&run(&["migrate"]).stdout), "Applied 0001_initial\n");
        assert!(trigger().contains("'ops'") && !trigger().contains("'admin'"), "{}", trigger());
        assert_eq!(run(&["drift"]).status.code(), Some(0));
        // the setting changes: the migration files stay, the database follows through a refresh
        std::fs::write(dir.join("monorm.toml"), settings("\"ops\", \"admin\"")).unwrap();
        let drift = run(&["drift"]);
        assert_eq!(drift.status.code(), Some(1), "{}{}", text(&drift.stdout), text(&drift.stderr));
        assert!(text(&drift.stdout).contains("A refresh is pending"), "{}", text(&drift.stdout));
        let refused = run(&["rollback"]);
        assert_eq!(refused.status.code(), Some(1));
        assert!(text(&refused.stderr).contains("run `migrate` for the refresh first"), "{}", text(&refused.stderr));
        let migrate = run(&["migrate"]);
        let out = text(&migrate.stdout);
        assert!(migrate.status.success() && out.starts_with("Refreshing the database") && out.ends_with("Nothing to apply.\n"), "{out}{}", text(&migrate.stderr));
        assert!(trigger().contains("'admin'"), "{}", trigger());
        assert_eq!(run(&["drift"]).status.code(), Some(0));
        let back = run(&["rollback"]);
        assert_eq!((back.status.code(), text(&back.stdout)), (Some(0), "Reverted 0001_initial\n".to_string()), "{}", text(&back.stderr));
    });
    let _ = std::fs::remove_dir_all(&dir);
    runtime.block_on(async {
        let admin = monorm_engine::db::connect(&admin_url, 1).await.unwrap();
        admin.batch(format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)")).await.unwrap();
        admin.close().await;
    });
    if let Err(panic) = outcome { std::panic::resume_unwind(panic) }
}

/// A migration file that an older version made: the enum `Date` is a native type with the name of a type of PostgreSQL.
const OLD_ENUM_HISTORY: &str = r#"{
  "version": 2,
  "history": "main",
  "operations": [
    {"create_enum": {"enum": {"app": "main", "db_name": "date", "name": "Date", "storage": "native", "values": [{"name": "a", "value": "a"}, {"name": "b", "value": "b"}]}}},
    {"create_model": {"model": {"name": "main.A", "fields": [
      {"column": "id", "name": "id", "primary_key": true, "type": "int"},
      {"column": "d", "db_type": "\"date\"", "enum": "main.Date", "name": "d", "nullable": true, "type": "string", "write_sql": "CAST({} AS \"date\")"},
      {"array": true, "column": "l", "db_type": "\"date\"", "enum": "main.Date", "name": "l", "nullable": true, "type": "string", "write_sql": "CAST({} AS \"date\"[])"}
    ]}}}
  ]
}
"#;

#[test]
fn an_old_history_with_an_enum_named_as_a_postgres_type_can_be_corrected() {
    let Ok(base_url) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    let Some((base, name)) = base_url.split('?').next().unwrap().rsplit_once('/') else { return };
    let (admin_url, name) = (format!("{base}/postgres"), format!("{name}_cli_old_enum"));
    let url = format!("{base}/{name}");
    let schema = |fix: &str| format!("enum Date {{\n  a\n  b\n{fix}}}\nmodel A {{\n  id Int @id\n  d Date?\n  l Date[]?\n}}\n");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let admin = |sql: String| runtime.block_on(async {
        let db = monorm_engine::db::connect(&admin_url, 1).await.unwrap();
        db.batch(sql).await.unwrap();
        db.close().await;
    });
    let sql = |sql: &str| runtime.block_on(async {
        let db = monorm_engine::db::connect(&url, 1).await.unwrap();
        let rows = db.query_text(sql.to_string()).await.unwrap();
        db.close().await;
        rows
    });
    admin(format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"));
    admin(format!("CREATE DATABASE \"{name}\""));
    let outcome = std::panic::catch_unwind(|| {
        for (i, (fix, column)) in [("  @@map(\"day_kind\")\n", "day_kind"), ("  @@storage(text)\n", "text")].into_iter().enumerate() {
            sql("DROP SCHEMA public CASCADE; CREATE SCHEMA public");
            let dir = project(&format!("old-enum-{i}"), &[("monorm.toml", "[database]\nprovider = \"postgresql\"\n[apps]\nmain = \"schema.prisma\"\n"), ("schema.prisma", &schema(fix)), ("migrations/0001_initial.json", OLD_ENUM_HISTORY)]);
            let run = |args: &[&str]| {
                let out = monorm(&dir, &[&["--url", url.as_str()][..], args].concat());
                assert!(out.status.success(), "{fix}{args:?}: {}{}", text(&out.stdout), text(&out.stderr));
                text(&out.stdout)
            };
            run(&["makemigrations", "--name", "fix"]);
            run(&["migrate", "main/0001_initial"]);
            let types = || sql("SELECT format_type(atttypid, atttypmod) FROM pg_attribute WHERE attrelid = 'a'::regclass AND attnum > 1 ORDER BY attnum").into_iter().map(|r| r[0].clone().unwrap()).collect::<Vec<_>>();
            assert_eq!(types(), ["date", "date[]"], "PostgreSQL gave the column its own type");

            // the schema without the correction is an error that names it
            std::fs::write(dir.join("schema.prisma"), schema("")).unwrap();
            let refused = monorm(&dir, &["makemigrations"]);
            assert!(!refused.status.success() && text(&refused.stderr).contains("enum Date: PostgreSQL has its own type \"date\""), "{}", text(&refused.stderr));
            std::fs::write(dir.join("schema.prisma"), schema(fix)).unwrap();

            run(&["migrate", "--allow-destructive"]);
            assert_eq!(types(), [column.to_string(), format!("{column}[]")]);
            sql("INSERT INTO a (id, d, l) VALUES (1, 'a', '{a,b}')");
            assert!(sql("SELECT 1 FROM pg_type t JOIN pg_namespace n ON n.oid = typnamespace WHERE typname = 'date' AND nspname = 'public'").is_empty());
            run(&["drift"]);
            sql("DELETE FROM a");
            run(&["rollback"]);
            assert_eq!(types(), ["date", "date[]"]);
            let _ = std::fs::remove_dir_all(&dir);
        }
    });
    admin(format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"));
    if let Err(panic) = outcome { std::panic::resume_unwind(panic) }
}

type Rows = Vec<Vec<Option<String>>>;

/// Runs `test` with the URL of a database of its own and a function that runs SQL in it, then drops the database.
fn with_database(suffix: &str, test: impl FnOnce(&str, &dyn Fn(&str) -> Rows)) {
    let Ok(base_url) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    let Some((base, name)) = base_url.split('?').next().unwrap().rsplit_once('/') else { return };
    let (admin_url, name) = (format!("{base}/postgres"), format!("{name}_{suffix}"));
    let url = format!("{base}/{name}");
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let run = |url: &str, sql: &str| runtime.block_on(async {
        let db = monorm_engine::db::connect(url, 1).await.unwrap();
        let rows = db.query_text(sql.to_string()).await;
        db.close().await;
        rows.unwrap()
    });
    run(&admin_url, &format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"));
    run(&admin_url, &format!("CREATE DATABASE \"{name}\""));
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&url, &|sql| run(&url, sql))));
    run(&admin_url, &format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"));
    if let Err(panic) = outcome { std::panic::resume_unwind(panic) }
}

/// A PostgreSQL project with a schema that the test changes, and the commands that must succeed in it.
struct EnumProject<'a> { dir: std::path::PathBuf, url: &'a str }

impl<'a> EnumProject<'a> {
    fn new(name: &str, url: &'a str, schema: &str) -> Self {
        let dir = project(name, &[("monorm.toml", "[database]\nprovider = \"postgresql\"\n[apps]\nmain = \"schema.prisma\"\n"), ("schema.prisma", schema)]);
        EnumProject { dir, url }
    }

    fn output(&self, args: &[&str]) -> Output {
        monorm(&self.dir, &[&["--url", self.url][..], args].concat())
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.output(args);
        assert!(out.status.success(), "{args:?}: {}{}", text(&out.stdout), text(&out.stderr));
        text(&out.stdout) + &text(&out.stderr)
    }

    /// Makes `0001_initial` with the enum type `plain_kind`, then gives the type the name that an older version accepted.
    fn old_history(&self, type_name: &str) {
        self.run(&["makemigrations", "--name", "initial"]);
        let path = self.dir.join("migrations/0001_initial.json");
        let file = std::fs::read_to_string(&path).unwrap();
        assert!(file.contains("plain_kind"));
        std::fs::write(path, file.replace("plain_kind", type_name)).unwrap();
    }

    fn correct(&self, schema: &str) {
        std::fs::write(self.dir.join("schema.prisma"), schema).unwrap();
        self.run(&["makemigrations", "--name", "fix"]);
    }
}

#[test]
fn the_comment_of_an_old_enum_does_not_go_to_the_postgres_type() {
    with_database("enum_comment", |url, sql| {
        let schema = |map: &str| format!("enum Date {{\n  a\n  b\n  @@map(\"{map}\")\n  @@comment(\"it's 5%s\")\n}}\nmodel A {{\n  id Int @id\n  d Date?\n}}\n");
        let comments = || {
            let row = sql("SELECT obj_description('pg_catalog.date'::regtype, 'pg_type'), (SELECT obj_description(t.oid, 'pg_type') FROM pg_type t JOIN pg_namespace n ON n.oid = typnamespace WHERE nspname = 'public' AND typname IN ('date', 'day_kind'))");
            (row[0][0].clone(), row[0][1].clone())
        };
        let (own, mine) = (comments().0, Some("it's 5%s".to_string()));
        assert!(own.is_some());
        let p = EnumProject::new("enum-comment", url, &schema("plain_kind"));
        p.old_history("date");
        p.correct(&schema("day_kind"));
        // the whole history on a new database, one step back, and forward again
        for args in [&["migrate", "--allow-destructive"][..], &["rollback"], &["migrate", "--allow-destructive"]] {
            p.run(args);
            assert_eq!(comments(), (own.clone(), mine.clone()), "{args:?}");
        }
        p.run(&["drift"]);
        let _ = std::fs::remove_dir_all(&p.dir);
    });
}

const NATIVE: &str = "  @@map(\"kind\")\n";
const STORED: &str = "  @@storage(text)\n";

/// Each case is an enum, the name of its type in the old history, the correction, and the type and the default before and after it.
fn check_default_change(suffix: &str, cases: &[(&str, Option<&str>, &str, &str, &str)]) {
    with_database(suffix, |url, sql| {
        let schema = |name: &str, end: &str| format!("enum {name} {{\n  t\n  u\n{end}}}\nmodel A {{\n  id Int @id\n  k {name} @default(t)\n}}\n");
        let default = || sql("SELECT format_type(atttypid, atttypmod) || ' ' || pg_get_expr(adbin, adrelid) FROM pg_attribute a JOIN pg_attrdef d ON (adrelid, adnum) = (attrelid, attnum) WHERE attrelid = 'a'::regclass AND attname = 'k'")[0][0].clone().unwrap();
        for (i, &(name, old, fix, before, after)) in cases.iter().enumerate() {
            sql("DROP SCHEMA public CASCADE");
            sql("CREATE SCHEMA public");
            let first = match old { Some(_) => "  @@map(\"plain_kind\")\n", None if fix == NATIVE => STORED, None => NATIVE };
            let p = EnumProject::new(&format!("{suffix}-{i}"), url, &schema(name, first));
            match old { Some(old) => p.old_history(old), None => { p.run(&["makemigrations", "--name", "initial"]); } }
            p.correct(&schema(name, fix));
            p.run(&["migrate", "main/0001_initial"]);
            assert_eq!(default(), before, "{name}");
            sql("INSERT INTO a (id) VALUES (1)");
            p.run(&["migrate", "--allow-destructive"]);
            assert_eq!(default(), after, "{name}");
            p.run(&["drift"]);
            p.run(&["rollback", "--allow-destructive"]);
            assert_eq!(default(), before, "{name}");
            assert_eq!(sql("SELECT k::text FROM a"), [[Some("t".to_string())]]);
            let _ = std::fs::remove_dir_all(&p.dir);
        }
    });
}

#[test]
fn a_text_column_with_a_default_becomes_a_native_enum_and_back() {
    check_default_change("enum_native", &[
        ("Text", Some("text"), NATIVE, "text 't'::text", "kind 't'::kind"),
        ("Kind", None, NATIVE, "text 't'::text", "kind 't'::kind"),
    ]);
}

#[test]
fn the_default_follows_the_column_to_text_and_back() {
    check_default_change("enum_text", &[
        ("Name", Some("name"), STORED, "name 't'::name", "text 't'::text"),
        ("Char", Some("char"), STORED, "\"char\" 't'::\"char\"", "text 't'::text"),
        ("Kind", None, STORED, "kind 't'::kind", "text 't'::text"),
    ]);
}

#[test]
fn a_new_enum_named_as_a_postgres_type_stops_migrate_on_postgres_for_each_provider() {
    with_database("enum_refused", |url, sql| {
        let schema = |map: &str| format!("enum Date {{\n  a\n  b\n{map}}}\nmodel A {{\n  id Int @id\n  d Date?\n}}\n");
        let p = EnumProject::new("enum-refused", url, &schema(""));
        std::fs::write(p.dir.join("monorm.toml"), "[database]\nprovider = \"sqlite\"\n[apps]\nmain = \"schema.prisma\"\n").unwrap();
        p.run(&["makemigrations", "--name", "initial"]);
        let refused = p.output(&["migrate"]);
        assert!(!refused.status.success() && text(&refused.stderr).contains("enum Date: PostgreSQL has its own type \"date\"; give the enum another type name"), "{}", text(&refused.stderr));
        assert_eq!(sql("SELECT to_regclass('a')::text"), [[None]]);
        // SQLite has no such type
        assert!(monorm(&p.dir, &["--url", "sqlite://a.db", "migrate"]).status.success());
        // a later file corrects the name
        p.correct(&schema("  @@map(\"day_kind\")\n"));
        p.run(&["migrate", "--allow-destructive"]);
        assert_eq!(sql("SELECT format_type(atttypid, atttypmod) FROM pg_attribute WHERE attrelid = 'a'::regclass AND attname = 'd'"), [[Some("day_kind".to_string())]]);
        let _ = std::fs::remove_dir_all(&p.dir);
    });
}

#[test]
fn the_sqlite_refresh_keeps_only_the_date_or_the_time_of_an_old_now_default() {
    let dir = project("sqlite-now", &[("monorm.toml", "[database]\nprovider = \"sqlite\"\n[apps]\nmain = \"schema.prisma\"\n"), ("schema.prisma", "model A {\n  id Int @id\n  day Date? @default(now())\n  at Time? @default(now())\n  made DateTime? @default(now())\n  note Date?\n}\n")]);
    let run = |args: &[&str]| {
        let out = monorm(&dir, &[&["--url", "sqlite://a.db"][..], args].concat());
        assert!(out.status.success(), "{args:?}: {}{}", text(&out.stdout), text(&out.stderr));
    };
    run(&["makemigrations", "--name", "initial"]);
    run(&["migrate"]);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let url = format!("sqlite://{}", dir.join("a.db").display());
    let sql = |sql: &str| runtime.block_on(async {
        let db = monorm_engine::db::connect(&url, 1).await.unwrap();
        let rows = db.query_text(sql.to_string()).await.unwrap();
        db.close().await;
        rows
    });
    // the state and the rows of an older version: each default was `CURRENT_TIMESTAMP`
    sql("UPDATE monorm_migration_state SET state = replace(replace(state, 'CURRENT_DATE', 'CURRENT_TIMESTAMP'), 'strftime(''%H:%M:%f000'', ''now'')', 'CURRENT_TIMESTAMP')");
    assert_eq!(sql("SELECT state LIKE '%CURRENT_DATE%' OR state LIKE '%strftime%' FROM monorm_migration_state"), [[Some("0".to_string())]]);
    let full = "2026-12-26 02:54:41";
    let kept = ["2026-12-26T02:54:41", "2026-12-26 02:54:41.5", "2026-12-26 02:54:41Z", "2026-12-26", "02:54:41.000000", "x"];
    let values = [full].iter().chain(&kept).enumerate().map(|(i, v)| format!("({i}, '{v}', '{v}', '{v}', '{v}')")).collect::<Vec<_>>().join(", ");
    sql(&format!("INSERT INTO a (id, day, at, made, note) VALUES {values}, (99, NULL, NULL, NULL, NULL)"));
    run(&["migrate"]);
    let row = |r: [&str; 4]| r.map(|v| Some(v.to_string())).to_vec();
    let mut expected = vec![row(["2026-12-26", "02:54:41.000000", full, full])];
    expected.extend(kept.map(|v| row([v; 4])));
    expected.push(vec![None; 4]);
    assert_eq!(sql("SELECT day, at, made, note FROM a ORDER BY id"), expected);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A table that plain SQL made, the way Django makes a `choices` column; an enum with a `@db.*` type must match it.
fn enum_storage_drift(dir: &Path, url: &str, provider: &str) {
    std::fs::write(dir.join("monorm.toml"), format!("[database]\nprovider = \"{provider}\"\n")).unwrap();
    let schema = "enum Tier {\n  free\n  paid\n  @@storage(text)\n}\n\nenum Level {\n  low @value(1)\n  high @value(10)\n  @@storage(int)\n}\n\n\
         model Ticket {\n  id Int @id\n  tier Tier @db.VarChar(16)\n  level Level @db.SmallInt\n  rank Level @db.BigInt\n  note Tier @db.Text\n\n  @@managed(false)\n}\n"
    .to_string();
    std::fs::write(dir.join("schema.prisma"), &schema).unwrap();
    std::fs::write(dir.join("plain.prisma"), schema.replace("@db.VarChar(16)", "").replace("@db.SmallInt", "")).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let db = runtime.block_on(monorm_engine::db::connect(url, 1)).unwrap();
    runtime
        .block_on(db.batch("CREATE TABLE ticket (id integer PRIMARY KEY, tier varchar(16) NOT NULL, level smallint NOT NULL, rank bigint NOT NULL, note text NOT NULL)".into()))
        .unwrap();
    let check = |schema: &str| monorm(dir, &["--url", url, "--schema", schema, "drift", "--unmanaged", "--strict"]);
    let same = check("schema.prisma");
    assert_eq!(same.status.code(), Some(0), "{}{}", text(&same.stdout), text(&same.stderr));
    assert!(text(&same.stdout).contains("The unmanaged models match the database."), "{}", text(&same.stdout));
    // without the `@db.*` types the enum columns are `text` and `integer`: the table differs on PostgreSQL
    if provider == "postgresql" {
        let plain = check("plain.prisma");
        let out = text(&plain.stdout);
        assert_eq!(plain.status.code(), Some(1), "{out}");
        assert!(out.contains("Ticket.tier") && out.contains("Ticket.level"), "{out}");
    }
}

#[test]
fn drift_unmanaged_is_clean_for_an_enum_on_a_plain_sql_column_on_sqlite() {
    let dir = project("enum-storage-sqlite", &[]);
    let url = format!("sqlite://{}", dir.join("live.db").display());
    enum_storage_drift(&dir, &url, "sqlite");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn drift_unmanaged_is_clean_for_an_enum_on_a_plain_sql_column_on_postgres() {
    let Ok(base) = std::env::var("ORM_RUST_TEST_POSTGRES_URL") else { return };
    let (server, _) = base.rsplit_once('/').unwrap();
    let name = format!("monorm_cli_enum_storage_{}", std::process::id());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let admin = runtime.block_on(monorm_engine::db::connect(&base, 1)).unwrap();
    runtime.block_on(admin.batch(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))).unwrap();
    runtime.block_on(admin.batch(format!("CREATE DATABASE {name}"))).unwrap();
    let dir = project("enum-storage-postgres", &[]);
    let result = std::panic::catch_unwind(|| enum_storage_drift(&dir, &format!("{server}/{name}"), "postgresql"));
    let _ = runtime.block_on(admin.batch(format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)")));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}
