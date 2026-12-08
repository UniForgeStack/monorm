//! The `monorm` command line. There is one implementation, this crate, and it runs as:
//!
//! * the `monorm` binary (`src/main.rs`),
//! * `python -m monorm`, through the Python extension (`languages/python/native`),
//! * `npx monorm` / `bunx monorm`, through the Node addon (`languages/js/native`).
//!
//! ```text
//! monorm [--schema FILE] [--dir DIR] [--url URL] [--app NAME=PATH]... <command>
//!   init [dir] [--lang L] [--tool T] [--db D] [--url URL] [--ext a,b] [--yes]   a starter project
//!   check [-o FILE]                               compile the schema and check the package lock
//!   compile [-o ir.json]                          the compiled schema (JSON IR)
//!   generate [python|typescript|rust] [-o FILE] [--import MODULE] [--query-set Model=TARGET]... [--model-methods Model=TARGET]...
//!   makemigrations [name | app] [--name name] [--empty] [--check]
//!   squashmigrations --to <migration> [--name NAME]
//!   sqlmigrate <migration> [--down] [--dialect postgres|sqlite]
//!   migrate [target] [--allow-destructive]
//!   rollback [--steps N | --to <migration>|zero] [--allow-destructive]
//!   showmigrations
//!   pull [-o FILE] [--force] [--unmanaged]
//!   baseline
//!   drift [--unmanaged [--strict]]
//!   audit
//! ```
//!
//! The schema file comes from `--schema`, else from `[apps]` in the settings, else `schema.prisma`.
//! The migrations directory comes from `--dir`, else from the `migrations` setting, else `migrations`.
//! The settings come from the first of `monorm.toml`, `[tool.monorm]` in `pyproject.toml` and
//! the `"monorm"` key of `package.json` (see `monorm_core::settings`; the files are not merged).
//! The database URL comes from `--url`, else from the environment variable that `[database] url_env` names
//! (`MONORM_DATABASE_URL` when there is none). `generate` also reads the query-set classes
//! from `query_sets` (`"querySets"` in `package.json`) and the model-methods classes from `model_methods`
//! (`"modelMethods"`); each is a table of model name to target. Other sections, such as `[admin]`, belong to their owner.
//!
//! `--app NAME=PATH` (repeatable) gives the schema file of an installed app that `[apps]` names (`label = "app:NAME"`);
//! `python -m monorm` and `npx monorm` add it for the apps they find.
//! `--extension ID=MANIFEST` (repeatable) gives the `monorm-extension.toml` of an installed extension package;
//! they add it for the extensions they find. The schema selects the extensions it uses.
//!
//! Output goes to the process's stdout and stderr. Exit codes: 0 success, 1 failure
//! (an invalid schema, a migration error, a database error, `makemigrations --check`
//! finding changes, `drift` finding differences), 2 bad usage.

mod init;
mod package_lock;

use std::path::{Path, PathBuf};

use monorm_core::settings::{Settings, Source};
use monorm_core::{codegen, dsl, migrate as files};
use monorm_engine::introspect;
use monorm_engine::migrate::{self, Down};

/// Which program is running the CLI: it decides the name in the help and what `generate` writes by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// The standalone `monorm` binary.
    Binary,
    /// `python -m monorm`.
    Python,
    /// `npx monorm`.
    Node,
}

impl Host {
    pub fn prog(self) -> &'static str {
        match self {
            Host::Binary => "monorm",
            Host::Python => "python -m monorm",
            Host::Node => "npx monorm",
        }
    }

    pub fn parse(name: &str) -> Option<Host> {
        match name {
            "binary" => Some(Host::Binary),
            "python" => Some(Host::Python),
            "node" => Some(Host::Node),
            _ => None,
        }
    }
}

const COMMANDS: &str = "  init [dir] [--lang python|typescript] [--tool uv|pip|npm|pnpm|yarn|bun] [--db sqlite|postgresql] [--url URL] [--ext a,b|all] [--yes]\n                                           write a starter project; it asks for what no flag answers\n  identities [--rename Old=New] [--restore Model]\n                                           explicitly update frozen ContentType IDs\n  check [-o FILE]                          compile the schema and check the package lock
  fmt --native                            convert supported SQL expressions offline
  compile [-o ir.json]                     print or write the compiled schema (JSON IR)
  generate [python|typescript|rust] [-o FILE] [--import MODULE] [--query-set Model=TARGET]... [--model-methods Model=TARGET]...
                                           the models module from the schema; TARGET is
                                           module:Class (Python) or specifier#Export (TypeScript)
  makemigrations [name | app] [--name name] [--empty] [--check]
                                           write the next migration from schema changes
  squashmigrations --to <migration> [--name NAME]
                                           fold the first migrations, up to --to, into one folder and delete them
  sqlmigrate <migration> [--down] [--dialect postgres|sqlite]
                                           print a migration's SQL, for the dialect of the project or another one
  migrate [target] [--allow-destructive]   apply pending migrations; a drop on a table with rows needs the flag
  rollback [--steps N | --to <migration>|zero] [--allow-destructive]
                                           revert applied migrations (default: the last one)
  showmigrations                           list migrations and whether they are applied
  pull [-o FILE] [--force] [--unmanaged]
                                           write the schema file from the live database
  baseline                                 make the first migration if there is none and mark
                                           it applied; it does not run (after pull)
  drift [--unmanaged [--strict]]           compare the database with the last migration's
                                           snapshot; exit 1 if they differ. With --unmanaged,
                                           compare the unmanaged models with the live tables
                                           (columns, types, nullability, foreign keys), print a
                                           warning for each difference and exit 0; --strict exits 1
  audit                                    compare the row-level security of the database with the
                                           schema, and list each trigger as installed, disabled,
                                           outdated, missing or unknown (PostgreSQL); exit 1 if the
                                           security differs or a trigger is disabled, outdated or
                                           missing; warn when the role skips it
";

const FOOTER: &str = "The schema and migrations directory come from --schema / --dir, else from the first settings
file: monorm.toml, [tool.monorm] in pyproject.toml, or \"monorm\" in package.json (the files
are not merged), else schema.prisma and migrations/.
The database URL comes from --url, else from the environment variable that [database] url_env names
(MONORM_DATABASE_URL when there is none).";

/// A command that a package registers. `help` is the usage lines of the command, in the format of the built-in ones.
/// With no `run`, the host (Python or Node) runs the command and the core CLI only lists it and names the host when it gets the command itself.
/// With a `run`, the CLI calls it for a command line that the host did not run.
#[derive(Clone, Copy, Debug)]
pub struct Command {
    pub name: &'static str,
    pub help: &'static str,
    pub run: Option<fn(&Context) -> Result<i32>>,
    /// The first arguments after the command name that need every installed app: the host finds the schema files of all of them (`*`).
    pub all_apps: &'static [&'static str],
}

impl Command {
    pub const fn new(name: &'static str, help: &'static str) -> Self {
        Command { name, help, run: None, all_apps: &[] }
    }

    pub const fn with_run(self, run: fn(&Context) -> Result<i32>) -> Self {
        Command { run: Some(run), ..self }
    }

    pub const fn with_all_apps(self, all_apps: &'static [&'static str]) -> Self {
        Command { all_apps, ..self }
    }
}

/// What a registered command reads from the command line, the settings and the project.
pub struct Context<'a> {
    host: Host,
    command: &'a str,
    args: &'a Args,
    schema: &'a Path,
}

impl Context<'_> {
    pub fn host(&self) -> Host {
        self.host
    }

    /// The first argument after the command name.
    pub fn sub(&self) -> Option<&str> {
        self.args.arg(0)
    }

    pub fn opt(&self, names: &[&str]) -> Option<&str> {
        self.args.opt(names)
    }

    /// Only these options (besides the global ones) and at most `max` arguments after the command name.
    pub fn allow(&self, options: &[&str], max: usize) -> Result<()> {
        self.args.allow(self.command, options, max)
    }

    /// The schema file of the project, as the other commands resolve it.
    pub fn schema(&self) -> &Path {
        self.schema
    }

    pub fn migrations(&self) -> Result<PathBuf> {
        migrations_dir(self.args, &settings()?)
    }

    /// The installed apps that the host found (`--app NAME=PATH`), by package name, with the path of their schema file.
    pub fn installed_apps(&self) -> Result<std::collections::BTreeMap<String, PathBuf>> {
        Ok(self.args.installed()?.apps)
    }

    /// Compiles the project. `apps` replaces the `[apps]` that the settings file holds, for a command that is about to write it.
    pub fn load(&self, apps: Option<&[monorm_core::settings::AppEntry]>) -> Result<monorm_core::schema::Schema> {
        let mut installed = self.args.installed()?;
        if let Some(apps) = apps {
            installed.project = apps.to_vec();
            installed.settings_dir = Some(PathBuf::from("."));
        }
        load_with(self.schema, &installed).map(|(_, compiled)| compiled)
    }
}

fn usage(host: Host, commands: &[Command]) -> String {
    let registered: String = commands.iter().map(|c| format!("{}\n", c.help.trim_end_matches('\n'))).collect();
    format!("usage: {} [--schema FILE] [--dir DIR] [--url URL] [--app NAME=PATH]... <command>\n{COMMANDS}{registered}\n{FOOTER}", host.prog())
}

#[derive(Debug)]
pub enum Failure {
    /// Bad arguments: exit 2 with the usage.
    Usage(String),
    /// Exit 2 without the usage.
    Setup(String),
    /// Exit 1.
    Failed(String),
}

impl From<monorm_engine::Error> for Failure {
    fn from(e: monorm_engine::Error) -> Self {
        Failure::Failed(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

pub fn failed(e: impl std::fmt::Display) -> Failure {
    Failure::Failed(e.to_string())
}

struct Args {
    positional: Vec<String>,
    options: Vec<(String, Option<String>)>,
}

const FLAGS: [&str; 11] = ["--native", "--empty", "--check", "--down", "--force", "--unmanaged", "--strict", "--allow-destructive", "--yes", "-h", "--help"];
const VALUED: [&str; 23] = ["--dialect", "--models", "--lang", "--tool", "--db", "--ext", "--schema", "--dir", "--url", "-o", "--out", "--import", "--name", "--steps", "--to", "--rename", "--restore", "--query-set", "--model-methods", "--ext-dir", "--app", "--extension", "--extension-module"];

impl Args {
    fn parse(raw: &[String]) -> Result<Self> {
        let (mut positional, mut options) = (vec![], vec![]);
        let mut it = raw.iter();
        while let Some(a) = it.next() {
            let (key, inline) = match a.split_once('=') {
                Some((k, v)) if k.starts_with("--") => (k, Some(v.to_string())),
                _ => (a.as_str(), None),
            };
            if FLAGS.contains(&key) && inline.is_none() {
                options.push((key.to_string(), None));
            } else if VALUED.contains(&key) {
                let v = match inline {
                    Some(v) => v,
                    None => it.next().cloned().ok_or_else(|| Failure::Usage(format!("{key} needs a value")))?,
                };
                options.push((key.to_string(), Some(v)));
            } else if a.starts_with('-') && a != "-" && a.parse::<f64>().is_err() {
                return Err(Failure::Usage(format!("unknown option {a}")));
            } else {
                positional.push(a.clone());
            }
        }
        Ok(Args { positional, options })
    }

    fn opt(&self, names: &[&str]) -> Option<&str> {
        self.options.iter().rev().find(|(k, _)| names.contains(&k.as_str())).and_then(|(_, v)| v.as_deref())
    }

    fn flag(&self, name: &str) -> bool {
        self.options.iter().any(|(k, _)| k == name)
    }

    /// Only these options (besides the global ones) and at most `max` positionals
    /// after the command.
    fn allow(&self, command: &str, options: &[&str], max: usize) -> Result<()> {
        let global = ["--schema", "--dir", "--url", "--app", "--extension", "--extension-module"];
        self.allow_only(command, &[options, &global].concat(), max)
    }

    /// Like [`Args::allow`], without the global options: a command that reads no schema takes none of them.
    fn allow_only(&self, command: &str, options: &[&str], max: usize) -> Result<()> {
        if let Some((k, _)) = self.options.iter().find(|(k, _)| !options.contains(&k.as_str())) {
            return Err(Failure::Usage(format!("{command} doesn't take {k}")));
        }
        if self.positional.len() > max + 1 {
            return Err(Failure::Usage(format!("too many arguments for {command}")));
        }
        Ok(())
    }

    /// The `--app NAME=PATH` and `--extension ID=MANIFEST` options: what the host found installed.
    fn installed(&self) -> Result<dsl::Installed> {
        let mut installed = dsl::Installed::new();
        for (key, value) in &self.options {
            if key != "--app" { continue; }
            let (name, path) = value.as_deref().and_then(|v| v.split_once('=')).filter(|(n, p)| !n.is_empty() && !p.is_empty())
                .ok_or_else(|| Failure::Usage("--app needs NAME=PATH".into()))?;
            installed.apps.entry(name.to_owned()).or_insert_with(|| PathBuf::from(path));
        }
        for (key, value) in &self.options {
            if key != "--extension" { continue; }
            let (id, path) = value.as_deref().and_then(|v| v.split_once('=')).filter(|(n, p)| !n.is_empty() && !p.is_empty())
                .ok_or_else(|| Failure::Usage("--extension needs ID=MANIFEST".into()))?;
            let entry = (id.to_owned(), PathBuf::from(path));
            if !installed.extensions.contains(&entry) { installed.extensions.push(entry); }
        }
        let settings = settings()?;
        installed.database = settings.database().map_err(Failure::Setup)?;
        // `--schema FILE` is a one-app project: the flag answers `[apps]`.
        if self.opt(&["--schema"]).is_none() {
            installed.project = settings.apps().map_err(Failure::Setup)?;
            if !installed.project.is_empty() { installed.settings_dir = Some(PathBuf::from(".")); }
        }
        Ok(installed)
    }

    fn arg(&self, i: usize) -> Option<&str> {
        self.positional.get(i + 1).map(String::as_str)
    }
}

/// The settings of the project in the working directory: `monorm.toml`, else `pyproject.toml`, else `package.json`.
fn settings() -> Result<Settings> {
    Settings::load(Path::new(".")).map_err(Failure::Setup)
}

/// The schema file: `--schema`, else the entry file of the first project app of `[apps]` (the anchor of the project),
/// else `schema.prisma`.
fn schema_file(args: &Args, settings: &Settings) -> Result<PathBuf> {
    if args.opt(&["--schema"]).is_none() {
        let apps = settings.apps().map_err(Failure::Setup)?;
        if let Some(anchor) = monorm_core::settings::anchor(&apps) {
            return Ok(anchor.to_path_buf());
        }
    }
    Ok(PathBuf::from(args.opt(&["--schema"]).unwrap_or("schema.prisma")))
}

/// The migrations directory: `--dir`, else `migrations`, else `migrations`. Only a command that uses it reads it,
/// so a wrong `migrations` setting does not stop the others.
fn migrations_dir(args: &Args, settings: &Settings) -> Result<PathBuf> {
    if let Some(value) = args.opt(&["--dir"]) {
        return Ok(PathBuf::from(value));
    }
    let dir = settings.migrations().map_err(Failure::Setup)?.dir;
    Ok(PathBuf::from(dir.unwrap_or_else(|| "migrations".into())))
}

/// The `migrations.online` setting: write PostgreSQL migrations in the online form.
/// `--dir` answers a `migrations` value that is not a table, so such a value does not fail the command.
fn migrations_online(args: &Args, settings: &Settings) -> Result<bool> {
    match settings.migrations() {
        Ok(found) => Ok(found.online),
        Err(_) if args.opt(&["--dir"]).is_some() && !matches!(settings.section("migrations"), Some(serde_json::Value::Object(_))) => Ok(false),
        Err(message) => Err(Failure::Setup(message)),
    }
}

/// The `migrations.name` setting: the template of new file names. Like `online`, a `migrations` value that is not a table
/// does not fail a command that names `--dir`.
fn migrations_name(args: &Args, settings: &Settings) -> Result<files::files::NameTemplate> {
    let text = match settings.migrations() {
        Ok(found) => found.name,
        Err(_) if args.opt(&["--dir"]).is_some() && !matches!(settings.section("migrations"), Some(serde_json::Value::Object(_))) => None,
        Err(message) => return Err(Failure::Setup(message)),
    };
    match text {
        Some(t) => files::files::NameTemplate::parse(&t).map_err(Failure::Setup),
        None => Ok(Default::default()),
    }
}

/// The `what` classes of the project's settings: `query_sets` (`querySets` in `package.json`) and the like.
/// The spelling of the other file format is an error, so a setting does not fail silently.
fn configured_targets(settings: &Settings, language: &str, what: &str, py_key: &str, js_key: &str) -> Result<std::collections::BTreeMap<String, String>> {
    if language == "rust" { return Ok(Default::default()); }
    let (key, other) = if settings.source() == Some(Source::PackageJson) {
        (js_key, py_key)
    } else {
        (py_key, js_key)
    };
    settings
        .reject_spelling(other, key)
        .and_then(|()| settings.string_table(key))
        .map_err(|m| Failure::Setup(format!("{what}: {m}")))
}

fn load(path: &Path, args: &Args) -> Result<(monorm_core::ir::SchemaIr, monorm_core::schema::Schema)> {
    load_with(path, &args.installed()?)
}

fn load_with(path: &Path, installed: &dsl::Installed) -> Result<(monorm_core::ir::SchemaIr, monorm_core::schema::Schema)> {
    let project = dsl::compile_project_file_with(path, installed).map_err(Failure::Failed)?;
    print_warnings(&project);
    dsl::check(project.ir).map_err(Failure::Failed)
}

/// The histories of the project: one folder when the project has no `[apps]` or a command names `--dir`, else one for each app that owns a model, and the project history.
fn layout_of(args: &Args, settings: &Settings, apps: &[dsl::AppUnit], state: &files::logical::State) -> Result<files::histories::Layout> {
    let dir = migrations_dir(args, settings)?;
    if args.opt(&["--dir"]).is_some() || settings.apps().map_err(Failure::Setup)?.is_empty() {
        return Ok(files::histories::Layout::single(&dir));
    }
    let settings_dir = args.installed()?.settings_dir.unwrap_or_else(|| PathBuf::from("."));
    files::histories::Layout::of_state(apps, state, &settings_dir, &dir.to_string_lossy()).map_err(Failure::Setup)
}

/// `load`, the logical form of the project for each dialect (what the migration commands lower from), and the histories of the project.
fn load_layout(path: &Path, args: &Args, settings: &Settings) -> Result<(monorm_core::ir::SchemaIr, monorm_core::schema::Schema, files::logical::Project, files::histories::Layout)> {
    let compiled = files::dialects::compile(path, &args.installed()?).map_err(Failure::Failed)?;
    print_warnings(&compiled.compiled);
    for warning in &compiled.warnings {
        eprintln!("{warning}");
    }
    let layout = layout_of(args, settings, &compiled.compiled.apps, &compiled.project.state)?;
    let (ir, schema) = dsl::check(compiled.compiled.ir).map_err(Failure::Failed)?;
    Ok((ir, schema, compiled.project, layout))
}

/// The histories of the project, with no compile when the project has one folder.
fn layout_only(path: &Path, args: &Args, settings: &Settings) -> Result<files::histories::Layout> {
    if args.opt(&["--dir"]).is_some() || settings.apps().map_err(Failure::Setup)?.is_empty() {
        return Ok(files::histories::Layout::single(&migrations_dir(args, settings)?));
    }
    Ok(load_layout(path, args, settings)?.3)
}

fn print_warnings(project: &dsl::CompiledProject) {
    for warning in &project.warnings {
        eprintln!("{warning}");
    }
}

pub fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| failed(format!("{}: {e}", parent.display())))?;
    }
    std::fs::write(path, text).map_err(|e| failed(format!("{}: {e}", path.display())))
}

/// Schema file, migrations directory, database URL, target and `--allow-destructive`.
pub type MigrateArgs = (PathBuf, PathBuf, Option<String>, Option<String>, bool, Option<String>);

/// For a `migrate` command line: the schema file, the migrations directory, the database
/// URL, the target, `--allow-destructive` and `--ops`, as [`run`] resolves them; `None` for anything
/// else. The Python and Node hosts use it to apply migrations with a data step themselves.
pub fn migrate_args(argv: &[String]) -> Option<MigrateArgs> {
    let args = Args::parse(argv).ok()?;
    if args.positional.first().map(String::as_str) != Some("migrate") || args.flag("-h") || args.flag("--help") {
        return None;
    }
    args.allow("migrate", &["--allow-destructive", "--ops"], 1).ok()?;
    let settings = settings().ok()?;
    let (schema, dir) = (
        schema_file(&args, &settings).ok()?,
        migrations_dir(&args, &settings).ok()?,
    );
    let env = settings.url_env().ok().and_then(|name| std::env::var(name).ok()).filter(|u| !u.is_empty());
    let url = args.opt(&["--url"]).map(String::from).or(env);
    Some((schema, dir, url, args.arg(0).map(String::from), args.flag("--allow-destructive"), args.opt(&["--ops"]).map(String::from)))
}

/// The schema file a command line reads, as [`run`] resolves it. The Python and Node hosts
/// use it before they run the command.
pub fn schema_path(argv: &[String]) -> PathBuf {
    Args::parse(argv)
        .ok()
        .and_then(|args| schema_file(&args, &settings().ok()?).ok())
        .unwrap_or_else(|| PathBuf::from("schema.prisma"))
}

/// The installed packages that `[apps]` names (`app:<package>`) for a command line, in label order.
/// The Python and Node hosts find their schema files, as they do for any installed app; a wrong `[apps]` gives none, and the command reports it.
pub fn app_packages(argv: &[String]) -> Vec<String> {
    app_packages_with(argv, &[])
}

/// [`app_packages`] with the commands that the packages of the build register: a command that names `all_apps` gets every installed app (`*`).
pub fn app_packages_with(argv: &[String], commands: &[Command]) -> Vec<String> {
    let Ok(args) = Args::parse(argv) else { return vec![] };
    let apps = settings().ok().and_then(|s| s.apps().ok()).unwrap_or_default();
    let all = commands.iter().any(|c| args.positional.first().map(String::as_str) == Some(c.name) && args.arg(0).is_some_and(|sub| c.all_apps.contains(&sub)));
    if all {
        return vec!["*".to_owned()];
    }
    if args.opt(&["--schema"]).is_some() { return vec![] }
    apps.into_iter().filter_map(|a| match a.source { monorm_core::settings::AppSource::Installed(package) => Some(package), _ => None }).collect()
}

/// Runs the command line `argv` (without the program name) and gives the exit code.
pub async fn run(argv: &[String], host: Host) -> i32 {
    run_with(argv, host, &[]).await
}

/// [`run`] with the commands that the packages of the build register.
pub async fn run_with(argv: &[String], host: Host, commands: &[Command]) -> i32 {
    match command(argv, host, commands).await {
        Ok(code) => code,
        Err(Failure::Usage(m)) => {
            eprintln!("error: {m}\n(see `{} --help`)", host.prog());
            2
        }
        Err(Failure::Setup(m)) => {
            eprintln!("error: {m}");
            2
        }
        Err(Failure::Failed(m)) => {
            eprintln!("error: {}", if host == Host::Binary { app_hint(m) } else { m });
            1
        }
    }
}

/// Adds the `--app` hint to a "not installed" app error: only the standalone binary takes that flag from the user.
fn app_hint(mut m: String) -> String {
    const HEAD: &str = "not installed; install the `";
    if let Some(i) = m.find(HEAD).map(|i| i + HEAD.len()) {
        if let Some(j) = m[i..].find("` package") {
            let name = m[i..i + j].to_owned();
            m.insert_str(i + j + "` package".len(), &format!(" (or pass --app {name}=PATH)"));
        }
    }
    m
}

/// [`run`] on a runtime of its own, for callers that aren't async.
pub fn run_blocking(argv: &[String], host: Host) -> i32 {
    run_blocking_with(argv, host, &[])
}

/// [`run_blocking`] with the commands that the packages of the build register.
pub fn run_blocking_with(argv: &[String], host: Host, commands: &[Command]) -> i32 {
    match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(rt) => rt.block_on(run_with(argv, host, commands)),
        Err(e) => {
            eprintln!("error: {e}");
            1
        }
    }
}

async fn command(argv: &[String], host: Host, commands: &[Command]) -> Result<i32> {
    let args = Args::parse(argv)?;
    let Some(command) = args.positional.first().map(String::as_str) else {
        if args.flag("-h") || args.flag("--help") {
            println!("{}", usage(host, commands));
            return Ok(0);
        }
        return Err(Failure::Usage("no command".into()));
    };
    if args.flag("-h") || args.flag("--help") || command == "help" {
        println!("{}", usage(host, commands));
        return Ok(0);
    }
    if command == "init" {
        args.allow_only(command, &["--lang", "--tool", "--db", "--url", "--ext", "--yes"], 1)?;
        let request = init::Request {
            dir: args.arg(0), lang: args.opt(&["--lang"]), tool: args.opt(&["--tool"]), db: args.opt(&["--db"]),
            url: args.opt(&["--url"]), ext: args.opt(&["--ext"]), yes: args.flag("--yes"),
        };
        return init::run(&request, host, &init::Env::current());
    }
    let settings = settings()?;
    let schema = schema_file(&args, &settings)?;
    if let Some(registered) = commands.iter().find(|c| c.name == command) {
        return match registered.run {
            Some(run) => run(&Context { host, command, args: &args, schema: &schema }),
            None => Err(Failure::Setup(format!("`{} {}` runs through the host that registered it: start it from the host entry point", host.prog(), registered.name))),
        };
    }
    match command {
        "identities" => {
            args.allow(command, &["--rename", "--restore"], 0)?;
            let mut renames = vec![];
            let mut restores = vec![];
            for (key, value) in &args.options {
                match (key.as_str(), value.as_deref()) {
                    ("--rename", Some(value)) => {
                        let (old, new) = value.split_once('=').filter(|(a, b)| !a.is_empty() && !b.is_empty())
                            .ok_or_else(|| Failure::Usage("--rename needs Old=New".into()))?;
                        renames.push((old.to_owned(), new.to_owned()));
                    }
                    ("--restore", Some(value)) => restores.push(value.to_owned()),
                    _ => {}
                }
            }
            let installed = args.installed()?;
            let path = monorm_core::identity::manifest_path(&schema, installed.settings_dir.as_deref());
            let legacy = monorm_core::identity::legacy_manifest_path(&schema);
            let previous = if path.exists() || legacy.is_file() { monorm_core::identity::read_project(&path, &[legacy]).map_err(Failure::Failed)? } else { Default::default() };
            let manifest = dsl::generate_identities_with(&schema, &renames, &restores, &installed).map_err(Failure::Failed)?;
            let changes = monorm_core::identity::changes(&previous, &manifest);
            if changes.is_empty() { println!("no identity changes"); }
            for change in changes { println!("{change}"); }
            println!("wrote {}", path.display());
        }
        "fmt" => {
            args.allow(command, &["--native"], 0)?;
            if !args.flag("--native") { return Err(Failure::Usage("fmt requires --native".into())); }
            let (_, _, project, layout) = load_layout(&schema, &args, &settings)?;
            let graph = layout.graph().map_err(Failure::Failed)?;
            let previous = if graph.nodes.is_empty() {
                Default::default()
            } else {
                files::snapshot(&project.lowering.schema(&graph.latest_state()).map_err(Failure::Failed)?).map_err(Failure::Failed)?
            };
            let conversion = dsl::native::prepare(&schema, &args.installed()?, &previous).map_err(Failure::Failed)?;
            for report in conversion.reports { eprintln!("{report}"); }
            for (path, source) in conversion.files {
                write(&path, &source)?;
                println!("converted {}", path.display());
            }
        }
        "check" => {
            args.allow(command, &["-o", "--out"], 0)?;
            package_lock::check(&schema, args.opt(&["-o", "--out"]), &args.installed()?).map_err(Failure::Failed)?;
            let (ir, _) = load(&schema, &args)?;
            println!("{}: ok ({} models)", schema.display(), ir.models.len());
        }
        "compile" => {
            args.allow(command, &["-o", "--out"], 0)?;
            let (ir, _) = load(&schema, &args)?;
            let json = serde_json::to_string_pretty(&ir).map_err(failed)? + "\n";
            match args.opt(&["-o", "--out"]) {
                Some(out) => write(Path::new(out), &json)?,
                None => print!("{json}"),
            }
        }
        "generate" => {
            args.allow(command, &["-o", "--out", "--import", "--query-set", "--model-methods", "--ext-dir"], 1)?;
            generate(&args, host, &schema, &settings)?;
        }
        "makemigrations" => {
            args.allow(command, &["--name", "--empty", "--check"], 1)?;
            let (_, _, project, layout) = load_layout(&schema, &args, &settings)?;
            let template = migrations_name(&args, &settings)?;
            // With apps, the argument is the label of the history that an `--empty` file goes into.
            let (layout, name) = if layout.is_single() { (layout, args.arg(0).or(args.opt(&["--name"]))) } else {
                let scoped = match args.arg(0) { Some(label) => layout.scoped(label).map_err(Failure::Usage)?, None => layout };
                (scoped, args.opt(&["--name"]))
            };
            let opts = files::files::MakeOptions { name, template: &template, empty: false, online: migrations_online(&args, &settings)? };
            if args.flag("--check") {
                let planned = files::histories::next_in(&layout, &project, &opts).map_err(Failure::Failed)?;
                let mut start = layout.graph().map_err(Failure::Failed)?.latest_state();
                let mut changes = 0;
                for p in &planned {
                    let history = &layout.histories[p.history];
                    if !layout.is_single() { println!("{}", history.record(&p.name)); }
                    print_operations(&p.file.operations);
                    let here = p.file.operations.iter().filter(|o| matches!(o.kind, files::ops::OpKind::Logical(_) | files::ops::OpKind::Separate { .. })).count();
                    if here > 0 {
                        for warning in files::dialects::lowering_warnings(&project.lowering, history.writer_app(), &history.dir, &history.record(&p.name), &p.file, &start) { eprintln!("{warning}"); }
                    }
                    changes += here;
                    for op in &p.file.operations { files::logical::apply_operation(&mut start, op); }
                }
                if changes > 0 {
                    eprintln!("the schema has changes without a migration");
                    return Ok(1);
                }
                return Ok(0);
            }
            let opts = files::files::MakeOptions { empty: args.flag("--empty"), ..opts };
            for p in files::histories::next_in(&layout, &project, &opts).map_err(Failure::Failed)? {
                let history = &layout.histories[p.history];
                if history.shipped && !p.file.operations.is_empty() {
                    eprintln!("warning: {} goes into the migrations folder that the package of {} ships ({}); a package update can replace it. Set `migrations` for the app to a folder of the project to keep it", history.record(&p.name), history.name, history.dir.display());
                }
            }
            let single_start = if layout.is_single() { Some(files::files::latest_state(&layout.histories[0].dir).map_err(Failure::Failed)?) } else { None };
            let made = files::histories::make_in(&layout, &project, &opts).map_err(Failure::Failed)?;
            if made.is_empty() {
                println!("No changes.");
            }
            let graph = if layout.is_single() { None } else { Some(layout.graph().map_err(Failure::Failed)?) };
            for (h, entry, file) in &made {
                println!("Created {}", entry.path.display());
                print_operations(&file.operations);
                let history = &layout.histories[*h];
                let record = history.record(&entry.name);
                let start = match (&graph, &single_start) {
                    (Some(g), _) => g.index_of(&record).map(|at| g.state_before(at)).unwrap_or_default(),
                    (None, Some(s)) => s.clone(),
                    (None, None) => Default::default(),
                };
                for warning in files::dialects::lowering_warnings(&project.lowering, history.writer_app(), &history.dir, &record, file, &start) { eprintln!("{warning}"); }
            }
        }
        "squashmigrations" => {
            args.allow(command, &["--to", "--name"], 0)?;
            let to = args.opt(&["--to"]).ok_or_else(|| Failure::Usage("squashmigrations needs --to <migration>".into()))?;
            let layout = layout_only(&schema, &args, &settings)?;
            let template = migrations_name(&args, &settings)?;
            let (at, entry) = layout.resolve(to).map_err(Failure::Failed)?;
            let (entry, file) = files::files::squash(&layout.histories[at].dir, &entry.name, args.opt(&["--name"]), &template).map_err(Failure::Failed)?;
            println!("Created {} (replaces {} migrations)", entry.path.display(), file.replaces.len());
            println!("Keep the replaced files until every database has passed them.");
        }
        "sqlmigrate" => {
            args.allow(command, &["--down", "--dialect"], 1)?;
            let name = args.arg(0).ok_or_else(|| Failure::Usage("sqlmigrate needs a migration".into()))?;
            let (_, _, project, layout) = load_layout(&schema, &args, &settings)?;
            let lowering = project.lowering.for_dialect_name(args.opt(&["--dialect"])).map_err(Failure::Usage)?;
            let direction = if args.flag("--down") { files::render::Direction::Down } else { files::render::Direction::Up };
            print!("{}", files::render_migration_in(&lowering, &layout, name, direction).map_err(Failure::Failed)?);
        }
        "migrate" | "rollback" | "showmigrations" | "pull" | "baseline" | "drift" | "audit" => {
            match command {
                "migrate" => args.allow(command, &["--allow-destructive", "--ops"], 2)?,
                "rollback" => args.allow(command, &["--steps", "--to", "--force", "--allow-destructive", "--ops"], 1)?,
                "pull" => args.allow(command, &["-o", "--out", "--force", "--unmanaged"], 0)?,
                "drift" => {
                    args.allow(command, &["--unmanaged", "--strict"], 0)?;
                    if args.flag("--strict") && !args.flag("--unmanaged") {
                        return Err(Failure::Usage("--strict goes with drift --unmanaged".into()));
                    }
                }
                "showmigrations" => args.allow(command, &[], 1)?,
                _ => args.allow(command, &[], 0)?,
            }
            if command == "pull" {
                if !args.installed()?.project.is_empty() {
                    return Err(Failure::Usage("pull writes one schema file for the whole database, not for a project with `[apps]`; run it with `--schema FILE` on an empty project".into()));
                }
                let out = args.opt(&["-o", "--out"]).map(PathBuf::from).unwrap_or_else(|| schema.clone());
                if out.exists() && !args.flag("--force") {
                    return Err(Failure::Setup(format!("{} exists; pass --force to overwrite it, or -o FILE", out.display())));
                }
            }
            return database(command, &args, &settings, &schema).await;
        }
        other => return Err(Failure::Usage(format!("unknown command {other}"))),
    }
    Ok(0)
}

fn generate(args: &Args, host: Host, schema: &Path, settings: &Settings) -> Result<()> {
    let out = args.opt(&["-o", "--out"]).map(PathBuf::from);
    let ext = out.as_ref().and_then(|o| o.extension()).and_then(|e| e.to_str());
    let language = match (args.arg(0), ext, host) {
        (Some(l), _, _) => l,
        (None, Some("py" | "pyi"), _) => "python",
        (None, Some("ts" | "mts"), _) => "typescript",
        (None, Some("rs"), _) => "rust",
        (None, _, Host::Python) => "python",
        (None, _, Host::Node) => "typescript",
        (None, _, Host::Binary) => return Err(Failure::Usage("generate needs a language: python, typescript or rust".into())),
    };
    let project = dsl::compile_project_file_with(schema, &args.installed()?).map_err(Failure::Failed)?;
    print_warnings(&project);
    let (ir, compiled) = dsl::check(project.ir).map_err(Failure::Failed)?;
    let source = schema.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut options = codegen::Options { query_sets: configured_targets(settings, language, "query set", "query_sets", "querySets")?, model_methods: configured_targets(settings, language, "model methods", "model_methods", "modelMethods")?, settings: settings.clone(), ..codegen::Options::default() };
    if language != "rust" {
        let mut modules = std::collections::BTreeMap::new();
        for (key, value) in &args.options {
            if key == "--extension-module" {
                let (id, module) = value.as_deref().and_then(|v| v.split_once('=')).filter(|(id, module)| !id.is_empty() && !module.is_empty())
                    .ok_or_else(|| Failure::Usage("--extension-module needs ID=MODULE".into()))?;
                modules.insert(id.to_owned(), module.to_owned());
            }
        }
        options.with_packages(&ir, language, &modules).map_err(Failure::Failed)?;
    }
    if language == "rust" && args.opt(&["--ext-dir"]).is_some() { return Err(Failure::Usage("--ext-dir is for python and typescript".into())); }
    for (kind, targets) in [(codegen::lookup::ClassKind::QuerySet, &mut options.query_sets), (codegen::lookup::ClassKind::ModelMethods, &mut options.model_methods)] {
        let flag = kind.flag();
        let mut flag_models = std::collections::BTreeSet::new();
        for (key, value) in &args.options {
            if let (true, Some(value)) = (key == flag, value) {
                let (model, target) = value.split_once('=').filter(|(m, t)| !m.is_empty() && !t.is_empty())
                    .ok_or_else(|| Failure::Usage(format!("{flag} needs Model=TARGET")))?;
                if !flag_models.insert(model) {
                    return Err(Failure::Usage(format!("duplicate {flag} for model {model}")));
                }
                targets.insert(model.to_owned(), target.to_owned());
            }
        }
    }
    match language {
        #[cfg(feature = "generate-rust")]
        "rust" => {
            if !options.query_sets.is_empty() || !options.model_methods.is_empty() || args.opt(&["--import"]).is_some() { return Err(Failure::Usage("Rust generation uses native extension traits; --query-set, --model-methods and --import are unsupported".into())); }
            let out = out.unwrap_or_else(|| schema.with_file_name("models.rs"));
            write(&out, &codegen::rust::generate(&ir, &compiled).map_err(Failure::Failed)?)?;
            println!("wrote {}", out.display());
        }
        #[cfg(not(feature = "generate-rust"))]
        "rust" => return Err(Failure::Usage("rust generator is not compiled into this profile".into())),
        #[cfg(feature = "generate-python")]
        "python" => {
            if args.opt(&["--import"]).is_some() {
                return Err(Failure::Usage("--import is for typescript".into()));
            }
            let app_mode = ir.models.iter().any(|m| !m.app.is_empty());
            let explicit_out = out.is_some();
            let out = out.unwrap_or_else(|| schema.with_extension("py"));
            options.with_schema_classes(&ir, &project.units, codegen::lookup::Language::Python, out.parent().unwrap_or(Path::new("."))).map_err(Failure::Failed)?;
            let ext_dir = args.opt(&["--ext-dir"]).map(PathBuf::from).unwrap_or_else(|| out.with_file_name("monorm_ext"));
            if !options.extensions.is_empty() {
                let name = ext_dir.file_name().unwrap().to_string_lossy().into_owned();
                options.ext_import = Some(module_paths(&absolute(out.parent().unwrap_or(Path::new(".")))?, &absolute(&ext_dir)?, &name)?.1);
            }
            if !app_mode {
                let g = codegen::python::generate_with(&ir, &compiled, &source, &options).map_err(Failure::Failed)?;
                write_extensions(&options, "python", &ext_dir)?;
                write(&out, &g.module)?;
                write(&out.with_extension("pyi"), &g.stub)?;
                println!("wrote {} and {}", out.display(), out.with_extension("pyi").display());
                return Ok(());
            }
            // One module per app, named like the entry file and beside it. The modules of an installed app belong to the
            // consumer: they go to `monorm_apps/<label>.py` beside the settings file, and no file is written into the app package.
            let own = project.apps.iter().filter(|a| a.package.is_none()).count();
            // `-o` names the module of the one app that has models; with several, the module of the one app of the project.
            let modeled: std::collections::BTreeSet<&str> = ir.models.iter().map(|m| m.app.as_str()).collect();
            let named = |app: &monorm_core::dsl::AppUnit| explicit_out && match modeled.len() {
                1 => modeled.contains(app.label.as_str()),
                _ => own == 1 && app.package.is_none(),
            };
            let mut targets: Vec<(String, PathBuf)> = vec![];
            for app in &project.apps {
                let target = if named(app) {
                    out.clone()
                } else if app.package.is_some() {
                    settings.dir().join("monorm_apps").join(format!("{}.py", module_stem(&app.label)))
                } else {
                    app.entry.with_extension("py")
                };
                targets.push((app.label.clone(), target));
            }
            let mut modules = std::collections::BTreeMap::new();
            let mut seen: std::collections::HashMap<String, String> = Default::default();
            let mut init_files = vec![];
            for (label, target) in &targets {
                let absolute_target = absolute(target)?;
                // An app with no models writes no module, so its entry file name need not be an identifier.
                let empty = !modeled.contains(label.as_str()) && !(modeled.contains("") && project.apps.iter().any(|a| a.package.is_none() && a.label == *label));
                let (dotted, init) = match dotted_module(&absolute_target) {
                    Err(_) if empty => { modules.insert(label.clone(), label.clone()); continue; }
                    other => other?,
                };
                if let Some(first) = seen.insert(dotted.clone(), label.clone()) {
                    return Err(Failure::Failed(format!("the apps {first} and {label} would both be the module {dotted}; give one of the entry files another name")));
                }
                if let Some(init) = init { init_files.push(init); }
                modules.insert(label.clone(), dotted);
            }
            // A schema file of the old form has models of no app: they live in the module of the root file.
            let root = project.apps.iter().find(|a| a.package.is_none()).map(|a| a.label.clone());
            if let Some(module) = root.as_ref().and_then(|r| modules.get(r)).cloned() { modules.insert(String::new(), module); }
            let input = codegen::python_app::AppSources { apps: &project.apps, units: &project.units, modules: &modules };
            let generated = codegen::python_app::generate_apps(&ir, &options, &input).map_err(Failure::Failed)?;
            write_extensions(&options, "python", &ext_dir)?;
            for init in init_files {
                if !init.exists() { write(&init, "")?; }
            }
            for (label, g) in generated {
                let key = if label.is_empty() { root.clone().unwrap_or_default() } else { label };
                let target = &targets.iter().find(|(l, _)| *l == key).ok_or_else(|| Failure::Failed(format!("no file for the app {key}")))?.1;
                write(target, &g.module)?;
                write(&target.with_extension("pyi"), &g.stub)?;
                println!("wrote {} and {}", target.display(), target.with_extension("pyi").display());
            }
        }
        #[cfg(feature = "generate-typescript")]
        "typescript" => {
            let app_mode = ir.models.iter().any(|m| !m.app.is_empty());
            let explicit_out = out.is_some();
            let out = out.unwrap_or_else(|| schema.with_extension("ts"));
            options.with_schema_classes(&ir, &project.units, codegen::lookup::Language::TypeScript, out.parent().unwrap_or(Path::new("."))).map_err(Failure::Failed)?;
            let ext_dir = args.opt(&["--ext-dir"]).map(PathBuf::from).unwrap_or_else(|| out.with_file_name("monorm-ext"));
            if !options.extensions.is_empty() {
                options.ext_import = Some(codegen::lookup::relative(&absolute(out.parent().unwrap_or(Path::new(".")))?, &absolute(&ext_dir)?));
            }
            let runtime = args.opt(&["--import"]).unwrap_or("monorm");
            if !app_mode {
                write_extensions(&options, "typescript", &ext_dir)?;
                write(&out, &codegen::typescript::generate_with(&ir, &compiled, &source, runtime, &options).map_err(Failure::Failed)?)?;
                println!("wrote {}", out.display());
                return Ok(());
            }
            // One module per app, named like the entry file and beside it. The modules of an installed app belong to the
            // consumer: they go to `monorm_apps/<label>.ts` beside the settings file, and no file is written into the app package.
            let own = project.apps.iter().filter(|a| a.package.is_none()).count();
            // `-o` names the module of the one app that has models; with several, the module of the one app of the project.
            let modeled: std::collections::BTreeSet<&str> = ir.models.iter().map(|m| m.app.as_str()).collect();
            let named = |app: &monorm_core::dsl::AppUnit| explicit_out && match modeled.len() {
                1 => modeled.contains(app.label.as_str()),
                _ => own == 1 && app.package.is_none(),
            };
            let mut targets = std::collections::BTreeMap::new();
            let mut seen: std::collections::HashMap<PathBuf, String> = Default::default();
            for app in &project.apps {
                let target = if named(app) {
                    out.clone()
                } else if app.package.is_some() {
                    settings.dir().join("monorm_apps").join(format!("{}.ts", app.label))
                } else {
                    app.entry.with_extension("ts")
                };
                let target = absolute(&target)?;
                if let Some(first) = seen.insert(target.clone(), app.label.clone()) {
                    return Err(Failure::Failed(format!("the apps {first} and {} would both write {}; give one of the entry files another name", app.label, target.display())));
                }
                targets.insert(app.label.clone(), target);
            }
            let ext_dir = absolute(&ext_dir)?;
            let input = codegen::typescript::AppSources { apps: &project.apps, units: &project.units, files: &targets, ext_dir: Some(&ext_dir) };
            let generated = codegen::typescript::generate_apps(&ir, &options, runtime, &input).map_err(Failure::Failed)?;
            write_extensions(&options, "typescript", &ext_dir)?;
            for (label, module) in generated {
                write(&targets[&label], &module)?;
                println!("wrote {}", targets[&label].display());
            }
        }
        #[cfg(not(feature = "generate-python"))]
        "python" => return Err(Failure::Usage("python generator is not compiled into this profile; select the generate-python feature in the build".into())),
        #[cfg(not(feature = "generate-typescript"))]
        "typescript" => return Err(Failure::Usage("typescript generator is not compiled into this profile; select the generate-typescript feature in the build".into())),
        other => return Err(Failure::Usage(format!("unknown language {other}; known: python, typescript, rust"))),
    }
    Ok(())
}

// Every extension in the artifact gets its files, also when no model uses it.
#[cfg(any(feature = "generate-python", feature = "generate-typescript"))]
fn write_extensions(options: &codegen::Options, language: &str, dir: &Path) -> Result<()> {
    if options.extensions.iter().all(|e| e.runtime_module.is_some()) { return Ok(()); }
    let mut files: Vec<(PathBuf, String)> = options.extensions.iter().filter(|e| e.runtime_module.is_none())
        .flat_map(|e| e.generated_files(language))
        .map(|(name, content)| (dir.join(name), content))
        .collect();
    if language == "python" {
        files.push((dir.join("__init__.py"), "# Generated by `monorm generate`. Do not edit.\n".into()));
    }
    for (path, content) in files {
        write(&path, &content)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}

// Normalize output paths without requiring generated files to exist yet.
fn absolute(path: &Path) -> Result<PathBuf> {
    let path = if path.is_absolute() { path.to_path_buf() } else {
        std::env::current_dir().map_err(failed)?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => { normalized.pop(); }
            std::path::Component::CurDir => {}
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn module_paths(from: &Path, shared: &Path, module: &str) -> Result<(String, String)> {
    let a: Vec<_> = from.components().collect();
    let b: Vec<_> = shared.parent().unwrap().components().collect();
    let common = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let mut relative = PathBuf::new();
    for _ in common..a.len() { relative.push(".."); }
    let mut modules = vec![];
    for component in &b[common..] {
        relative.push(component.as_os_str());
        let name = component.as_os_str().to_string_lossy().into_owned();
        modules.push(name);
    }
    relative.push(shared.file_name().unwrap());
    modules.push(module.into());
    let mut package = Vec::new();
    let mut package_root = shared.parent().unwrap();
    while package_root.join("__init__.py").is_file() {
        package.push(package_root.file_name().unwrap().to_string_lossy().into_owned());
        package_root = package_root.parent().unwrap();
    }
    let import = if !package.is_empty() && !from.starts_with(package_root.join(package.last().unwrap())) {
        package.reverse();
        package.push(module.into());
        package.join(".")
    } else {
        format!("{}{}", ".".repeat(a.len() - common + 1), modules.join("."))
    };
    for name in import.split('.').filter(|name| !name.is_empty()) {
        if name.chars().enumerate().any(|(i, c)| !(c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()))) {
            return Err(Failure::Failed(format!("generated Python package directory must be an identifier: {name}")));
        }
    }
    Ok((relative.to_string_lossy().into_owned(), import))
}

/// The module file name of an installed app: a label such as `acme-blog` takes `_` for each character that is not valid in a name.
pub fn module_stem(label: &str) -> String {
    label.chars().map(|c| if c == '_' || c.is_alphanumeric() { c } else { '_' }).collect()
}

/// The dotted path of the module file `path`: the folder names of the `__init__.py` chain above it, then the module name.
/// A folder under `monorm_apps` that has no `__init__.py` yet gets one, which the caller writes.
fn dotted_module(path: &Path) -> Result<(String, Option<PathBuf>)> {
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let mut parts = vec![stem];
    let mut folder = path.parent().unwrap().to_path_buf();
    let mut init = None;
    if folder.file_name().is_some_and(|n| n == "monorm_apps") && !folder.join("__init__.py").is_file() { init = Some(folder.join("__init__.py")); }
    while folder.join("__init__.py").is_file() || init.as_ref().is_some_and(|i| i.parent() == Some(folder.as_path())) {
        parts.push(folder.file_name().unwrap().to_string_lossy().into_owned());
        let Some(parent) = folder.parent() else { break };
        folder = parent.to_path_buf();
    }
    parts.reverse();
    for name in &parts {
        if name.chars().enumerate().any(|(i, c)| !(c == '_' || c.is_alphabetic() || (i > 0 && c.is_ascii_digit()))) || name.is_empty() {
            return Err(Failure::Failed(format!("{}: the module path part {name:?} is not a Python identifier; rename the file or folder", path.display())));
        }
    }
    Ok((parts.join("."), init))
}

/// One line for each operation of a new migration, with its warning and the destructive mark.
fn print_operations(operations: &[files::ops::Operation]) {
    for (i, o) in operations.iter().enumerate() {
        println!("  {}. {}", i + 1, o.summary());
        if let Some(w) = o.warning() {
            println!("     ! {w}");
        }
        if o.destructive() {
            println!("     needs --allow-destructive");
        }
        if !o.atomic {
            println!("     outside a transaction");
        }
    }
}

fn print_steps(steps: &[files::Step]) {
    for s in steps {
        println!("  - {}", s.summary);
    }
}

fn print_gaps(gaps: &[String]) {
    for g in gaps {
        println!("  gap: {g}");
    }
}

/// The `bypass_roles` and `exempt_roles` of a schema that has row-level security, or `None` when it has none or does not compile.
fn row_security_roles(schema: &Path, args: &Args) -> Option<(Vec<String>, Vec<String>)> {
    let installed = args.installed().ok()?;
    let project = dsl::compile_project_file_with(schema, &installed).ok()?;
    project.ir.models.iter().any(|m| m.rls.enabled).then(|| (project.ir.bypass_roles.clone(), project.ir.exempt_roles.clone()))
}

/// Names each role of `bypass_roles` and `exempt_roles` that the database lacks: a missing exempt role gets no policy,
/// and a missing bypass role never opens the bypass.
async fn missing_role_warnings(driver: &dyn monorm_engine::db::Executor, bypass: &[String], exempt: &[String]) -> Vec<String> {
    if driver.dialect() != monorm_core::dialect::Dialect::Postgres || (bypass.is_empty() && exempt.is_empty()) {
        return vec![];
    }
    let mut out = vec![];
    for (list, roles) in [("bypass_roles", bypass), ("exempt_roles", exempt)] {
        let names = roles.iter().map(|r| format!("'{}'", r.replace('\'', "''"))).collect::<Vec<_>>().join(", ");
        if roles.is_empty() {
            continue;
        }
        let sql = format!("SELECT r FROM unnest(ARRAY[{names}]::text[]) AS r WHERE NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) ORDER BY r");
        let Ok(rows) = driver.query_text(sql).await else { continue };
        let effect = if list == "bypass_roles" { "it never opens the bypass" } else { "it gets no read policy" };
        for row in rows {
            if let Some(Some(role)) = row.first() {
                out.push(format!("the role {role} of {list} does not exist in the database: {effect}"));
            }
        }
    }
    out
}

/// Says so when the connected role skips row-level security (a superuser or a role with `BYPASSRLS`): the policies do not apply to it.
async fn role_warning(driver: &dyn monorm_engine::db::Executor) -> Option<String> {
    if driver.dialect() != monorm_core::dialect::Dialect::Postgres {
        return None;
    }
    let rows = driver.query_text("SELECT rolsuper::text, rolbypassrls::text FROM pg_roles WHERE rolname = current_user".into()).await.ok()?;
    let row = rows.first()?;
    let on = |i: usize| row.get(i).and_then(|c| c.as_deref()) == Some("true");
    match (on(0), on(1)) {
        (true, _) => Some("the connected role is a superuser: row-level security does not apply to it, so run the application as another role".into()),
        (_, true) => Some("the connected role has BYPASSRLS: row-level security does not apply to it, so run the application as another role".into()),
        _ => None,
    }
}

async fn database(command: &str, args: &Args, settings: &Settings, schema: &Path) -> Result<i32> {
    let url_env = settings.url_env().map_err(Failure::Setup)?;
    let env = std::env::var(&url_env).ok().filter(|u| !u.is_empty());
    let Some(url) = args.opt(&["--url"]).map(String::from).or(env) else {
        return Err(Failure::Setup(format!("no database; pass --url or set {url_env}")));
    };
    let driver = monorm_engine::db::connect(&url, 1).await.map_err(failed)?;
    let result = async {
        match command {
            "migrate" => {
                if let Some((bypass, exempt)) = row_security_roles(schema, args) {
                    if let Some(w) = role_warning(&*driver).await {
                        eprintln!("warning: this schema has row-level security; {w}");
                    }
                    for w in missing_role_warnings(&*driver, &bypass, &exempt).await {
                        eprintln!("warning: {w}");
                    }
                }
                let slice = args.opt(&["--ops"]).map(migrate::parse_slice).transpose()?;
                if slice.is_some() && args.arg(0).is_none() {
                    return Err(Failure::Usage("--ops needs one named migration: migrate <migration> --ops A-B".into()));
                }
                let (_, _, project, layout) = load_layout(schema, args, settings)?;
                // `migrate <app> [target]` works on the history of one app; `migrate <history>/<file>` stops at one file.
                let (layout, target) = match (args.arg(0), layout.is_single(), slice) {
                    (Some(first), false, None) if layout.find(first).is_some() => (layout.scoped(first).map_err(Failure::Usage)?, args.arg(1)),
                    _ => (layout, args.arg(0)),
                };
                if args.arg(1).is_some() && layout.only.is_none() {
                    return Err(Failure::Usage("migrate takes one migration, or an app and a migration of it".into()));
                }
                let refresh = |steps: &[files::Step]| {
                    println!("Refreshing the database to the applied migrations under the current code and settings:");
                    print_steps(steps);
                };
                let done = migrate::upgrade_with(&*driver, &project.lowering, &layout, target, slice, args.flag("--allow-destructive"), refresh).await?;
                for m in &done {
                    println!("Applied {}", m.name);
                }
                if done.is_empty() {
                    println!("Nothing to apply.");
                }
            }
            "rollback" => {
                let down = match (args.opt(&["--to"]), args.opt(&["--steps"])) {
                    (Some(_), Some(_)) => return Err(Failure::Usage("pass --steps or --to, not both".into())),
                    (Some(to), None) => Down::To(to.into()),
                    (None, steps) => Down::Steps(
                        steps.map_or(Ok(1), str::parse).map_err(|_| Failure::Usage("--steps takes a number".into()))?,
                    ),
                };
                let (_, _, project, layout) = load_layout(schema, args, settings)?;
                let slice = match (args.opt(&["--ops"]), args.arg(0)) {
                    (Some(ops), Some(name)) => Some((name, migrate::parse_slice(ops)?)),
                    (Some(_), None) => return Err(Failure::Usage("--ops needs one named migration: rollback <migration> --ops A-B".into())),
                    (None, Some(_)) if layout.is_single() => return Err(Failure::Usage("rollback names a migration only with --ops; use --to or --steps to pick migrations".into())),
                    (None, _) => None,
                };
                // `rollback <app> --to M | --steps N` reverts the history of one app.
                let layout = match (args.arg(0), slice) {
                    (Some(app), None) => layout.scoped(app).map_err(Failure::Usage)?,
                    _ => layout,
                };
                let done = migrate::downgrade(&*driver, &project.lowering, &layout, down, slice, args.flag("--force"), args.flag("--allow-destructive")).await?;
                for m in &done {
                    println!("Reverted {}", m.name);
                }
                if done.is_empty() {
                    println!("Nothing to revert.");
                }
            }
            "pull" => {
                let out = args.opt(&["-o", "--out"]).map(PathBuf::from).unwrap_or_else(|| schema.to_path_buf());
                let unmanaged = args.flag("--unmanaged");
                let pulled = introspect::pull_with(&*driver, &args.installed()?, unmanaged).await?;
                write(&out, &pulled.schema)?;
                println!("wrote {}", out.display());
                println!("Put this table in the settings file (monorm.toml):\n\n{}", pulled.database.to_toml());
                for (path, body) in &pulled.views {
                    let file = out.parent().unwrap_or(Path::new("")).join(path);
                    write(&file, body)?;
                    println!("wrote {}", file.display());
                }
                if unmanaged && pulled.steps.is_empty() {
                    println!("Pulled table models are unmanaged.");
                } else if pulled.steps.is_empty() && pulled.gaps.is_empty() {
                    println!("The schema reproduces the database.");
                } else if pulled.steps.is_empty() {
                    println!("The schema matches the database, except for what is not reproduced.");
                } else {
                    println!("The schema differs from the database; a migration from it would:");
                    print_steps(&pulled.steps);
                }
                if !pulled.gaps.is_empty() {
                    println!("Not reproduced:");
                    print_gaps(&pulled.gaps);
                }
            }
            "baseline" => {
                let (_, _, project, layout) = load_layout(schema, args, settings)?;
                if !layout.is_single() {
                    return Err(Failure::Usage("baseline works on a project with one migrations folder, not on a project with `[apps]`".into()));
                }
                let dir = layout.histories[0].dir.as_path();
                let applied = migrate::applied_names(&*driver).await?;
                if !applied.is_empty() {
                    return Err(failed(format!("the database already has applied migrations ({}); baseline only marks the first", applied.join(", "))));
                }
                if files::files::list(dir).map_err(failed)?.is_empty() {
                    let template = migrations_name(args, settings)?;
                    let opts = files::files::MakeOptions { template: &template, ..Default::default() };
                    if let Some((entry, _)) = files::files::make(dir, &project, &opts).map_err(failed)? {
                        println!("Created {}", entry.path.display());
                    }
                    if let Some((entry, _)) = files::files::make_baseline_rules(dir, &project, &template).map_err(failed)? {
                        println!("Created {}: it creates the triggers that replace the rules of the database; run `migrate` to apply it", entry.path.display());
                    }
                }
                let m = migrate::baseline(&*driver, dir).await?;
                println!("Marked {} as applied", m.name);
                // the mark is done: a failed check is a warning, not a failed baseline
                match introspect::drift(&*driver, &project.lowering, dir).await {
                    Ok(found) if !found.steps.is_empty() => {
                        println!("warning: the database differs from {}; a migration to it would:", m.name);
                        print_steps(&found.steps);
                    }
                    Ok(_) => {}
                    Err(e) => println!("warning: the database was not compared with {}: {e}", m.name),
                }
            }
            "audit" => {
                let (ir, compiled) = load(schema, args)?;
                let target = files::snapshot(&compiled).map_err(failed)?;
                let warning = role_warning(&*driver).await;
                if let Some(w) = &warning {
                    println!("warning: {w}");
                }
                for w in missing_role_warnings(&*driver, &ir.bypass_roles, &ir.exempt_roles).await {
                    println!("warning: {w}");
                }
                let (steps, _) = introspect::compare_with(&*driver, &target, introspect::Kind::Security).await?;
                let mut differs = !steps.is_empty();
                if steps.is_empty() {
                    println!("The row-level security of the database equals the schema.");
                } else {
                    println!("The row-level security of the database differs from the schema; a migration to it would:");
                    print_steps(&steps);
                }
                let triggers = introspect::audit_triggers(&*driver, &target).await?;
                if !triggers.is_empty() {
                    println!("Triggers:");
                    for t in &triggers {
                        println!("  {}.{}: {}", t.table, t.name, t.state.label());
                    }
                    // a trigger that the schema does not name is listed, not a failure: other tools and hand-written triggers are not drift of the schema
                    differs |= triggers.iter().any(|t| !matches!(t.state, introspect::TriggerState::Installed | introspect::TriggerState::Unknown));
                }
                return Ok(i32::from(differs));
            }
            "drift" if args.flag("--unmanaged") => {
                let (_, compiled) = load(schema, args)?;
                let target = files::snapshot(&compiled).map_err(failed)?;
                let found = introspect::unmanaged_differences(&*driver, &target).await?;
                let models = &compiled.physical().models;
                for d in &found {
                    let model = models.iter().find(|m| m.table() == d.table);
                    let field = d.column.as_deref().and_then(|c| model?.fields().iter().find(|f| f.column == c)).map(|f| f.name.as_str());
                    let at = match (model, field, &d.column) {
                        (Some(m), Some(f), Some(c)) => format!("{}.{f} ({}.{c})", m.ir.name, d.table),
                        (Some(m), _, Some(c)) => format!("{} ({}.{c})", m.ir.name, d.table),
                        (Some(m), _, None) => format!("{} ({})", m.ir.name, d.table),
                        (None, _, Some(c)) => format!("{}.{c}", d.table),
                        (None, _, None) => d.table.clone(),
                    };
                    println!("warning: {at}: {}: the schema has {}, the database has {}", d.what.label(), d.schema, d.database);
                }
                if found.is_empty() {
                    println!("The unmanaged models match the database.");
                }
                return Ok(i32::from(args.flag("--strict") && !found.is_empty()));
            }
            "drift" => {
                let (_, _, project, layout) = load_layout(schema, args, settings)?;
                let found = introspect::drift(&*driver, &project.lowering, &layout).await?;
                let against = found.migration.as_deref().unwrap_or("an empty migrations directory");
                if found.steps.is_empty() {
                    println!("No drift from {against}.");
                } else {
                    println!("The database differs from {against}; a migration to it would:");
                    print_steps(&found.steps);
                }
                if !found.refresh.is_empty() {
                    println!("A refresh is pending: the stored state differs from the applied migrations under the current code and settings; `migrate` would:");
                    print_steps(&found.refresh);
                }
                if !found.gaps.is_empty() {
                    println!("Not compared:");
                    print_gaps(&found.gaps);
                }
                return Ok(if found.steps.is_empty() && found.refresh.is_empty() { 0 } else { 1 });
            }
            _ => {
                let layout = layout_only(schema, args, settings)?;
                let layout = match args.arg(0) {
                    Some(app) if !layout.is_single() => layout.scoped(app).map_err(Failure::Usage)?,
                    _ => layout,
                };
                let statuses = migrate::status(&*driver, &layout).await?;
                for (h, history) in layout.histories.iter().enumerate().filter(|(h, _)| layout.only.is_none_or(|o| o == *h)) {
                    if !layout.is_single() && history.project && !statuses.iter().any(|s| s.migration.history == h) {
                        continue;
                    }
                    if !layout.is_single() {
                        println!("{}{}", history.name, if history.shipped { " (shipped by the package)" } else { "" });
                    }
                    for s in statuses.iter().filter(|s| s.migration.history == h) {
                        let at = s.applied_at.as_ref().map(|a| format!("  ({a})")).unwrap_or_default();
                        let name = if layout.is_single() { &s.migration.name } else { s.migration.stem() };
                        println!("{}[{}] {name}{at}", if layout.is_single() { "" } else { " " }, if s.applied { "x" } else { " " });
                    }
                }
            }
        }
        Ok(0)
    }
    .await;
    driver.close().await;
    result
}

#[cfg(test)]
mod command_table_tests {
    use super::*;

    const SAMPLE: Command = Command::new("sample", "  sample [--flag]                          run the sample\n  sample other                             run the other");

    #[test]
    fn help_names_no_admin_and_lists_what_is_registered() {
        let bare = usage(Host::Python, &[]);
        assert!(!bare.contains("admin serve") && !bare.contains("admin sync-permissions") && !bare.contains("sample"), "{bare}");
        let with = usage(Host::Python, &[SAMPLE]);
        assert!(with.contains("  sample [--flag]") && with.contains("  sample other"), "{with}");
        assert!(with.find("  sample other").unwrap() < with.find("The schema and migrations directory").unwrap(), "{with}");
    }

    #[test]
    fn a_registered_command_that_reaches_the_cli_names_its_host() {
        let argv = vec!["sample".to_owned()];
        let run = |commands: &[Command]| tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(command(&argv, Host::Node, commands));
        match run(&[SAMPLE]) {
            Err(Failure::Setup(m)) => assert!(m.contains("npx monorm sample") && m.contains("host"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(run(&[]), Err(Failure::Usage(m)) if m.contains("unknown command sample")));
    }

    #[test]
    fn a_command_with_a_run_gets_the_command_line_and_names_the_arguments_that_need_every_app() {
        fn run(cx: &Context) -> Result<i32> {
            cx.allow(&["--lang"], 1)?;
            Ok(if cx.sub() == Some("go") && cx.opt(&["--lang"]) == Some("python") { 7 } else { 0 })
        }
        const WITH_RUN: Command = Command::new("sample", "  sample go").with_run(run).with_all_apps(&["go"]);
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let exec = |a: &[&str]| tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(command(&argv(a), Host::Node, &[WITH_RUN]));
        assert!(matches!(exec(&["sample", "go", "--lang", "python"]), Ok(7)));
        assert!(matches!(exec(&["sample", "go", "--models", "m"]), Err(Failure::Usage(m)) if m.contains("doesn't take --models")));
        assert_eq!(app_packages_with(&argv(&["sample", "go"]), &[WITH_RUN]), vec!["*".to_owned()]);
        assert!(app_packages_with(&argv(&["sample", "stop"]), &[WITH_RUN]).is_empty());
        assert!(app_packages_with(&argv(&["sample", "go"]), &[]).is_empty());
    }
}
