//! `monorm admin init`: the admin settings, an admin module that registers every model, and the admin app in `[apps]`.
//! Bare `monorm admin` starts the server. The server runs in the host (Python or Node), so the binary only explains that.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use monorm_core::settings::{AppEntry, AppSource, Settings, Source};

use monorm_cli::{failed, module_stem, write, Command, Context, Failure, Host, Result};

const HELP: &str = "  admin                                    serve the admin (through python -m monorm or npx monorm)\n  admin init [--lang python|typescript] [--models MODULE]\n                                           write the admin settings, an admin module that registers every model, and the admin app in [apps]\n  admin sync-permissions                   create the permission names of the admin strategy and seed the pattern-grant roles (through python -m monorm or npx monorm)";

const STANDALONE: &str = "monorm admin runs through Python or Node, because the admin module and the setup hook are your code: use `python -m monorm admin` or `npx monorm admin`";

/// What `admin init` needs from the command line.
struct Request<'a> {
    lang: Option<&'a str>,
    models: Option<&'a str>,
    schema: &'a Path,
    migrations: &'a Path,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Python,
    TypeScript,
}

impl Lang {
    fn parse(request: &Request, host: Host) -> Result<Lang> {
        Lang::of(request.lang, host)
    }

    fn of(lang: Option<&str>, host: Host) -> Result<Lang> {
        match (lang, host) {
            (Some("python"), _) | (None, Host::Python) => Ok(Lang::Python),
            (Some("typescript"), _) | (None, Host::Node) => Ok(Lang::TypeScript),
            (None, Host::Binary) => Err(Failure::Usage("admin init needs --lang python|typescript".into())),
            (Some(other), _) => Err(Failure::Usage(format!("--lang is python or typescript, not {other}"))),
        }
    }

    fn module(self) -> &'static str {
        match self {
            Lang::Python => "admin.py",
            Lang::TypeScript => "admin.ts",
        }
    }

    /// The `app` setting: where `monorm admin` finds the `Admin` object.
    fn app(self) -> &'static str {
        match self {
            Lang::Python => "admin:admin",
            Lang::TypeScript => "./admin.ts:admin",
        }
    }

    /// The installed package of the admin app.
    fn package(self) -> &'static str {
        match self {
            Lang::Python => "monorm-admin",
            Lang::TypeScript => "admin",
        }
    }

    /// The key of this language in `identity` of the snippet.
    fn snippet_key(self) -> &'static str {
        match self {
            Lang::Python => "python",
            Lang::TypeScript => "typescript",
        }
    }
}

/// The file that an installed app ships beside its schema file to say how `admin init` wires it: the label, the user model, the identity provider and the config of the models it registers.
const SNIPPET: &str = "admin-init.json";

/// The import line and the name of an identity provider.
struct Identity {
    import: String,
    name: String,
}

/// What an installed app ships in [`SNIPPET`].
struct Snippet {
    /// The installed package (the `--app` name).
    package: String,
    label: String,
    user_model: String,
    /// The identity provider in the language of the project.
    identity: Option<Identity>,
    /// The config of the models that the app registers, by model name. The app registers no other model.
    register: BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
}

fn snippets(installed: &BTreeMap<String, PathBuf>, lang: Lang) -> Result<Vec<Snippet>> {
    let mut found = vec![];
    for (package, schema) in installed {
        let file = schema.with_file_name(SNIPPET);
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let bad = |what: &str| failed(format!("{}: {what}", file.display()));
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|e| bad(&e.to_string()))?;
        let string = |v: &serde_json::Value, key: &str| v[key].as_str().map(str::to_owned).ok_or_else(|| bad(&format!("`{key}` must be a string")));
        let identity = match value["identity"].get(lang.snippet_key()) {
            Some(i) => Some(Identity { import: string(i, "import")?, name: string(i, "name")? }),
            None => None,
        };
        let mut register = BTreeMap::new();
        for (model, config) in value["register"].as_object().into_iter().flatten() {
            register.insert(model.clone(), config.as_object().cloned().ok_or_else(|| bad(&format!("`register.{model}` must be an object")))?);
        }
        found.push(Snippet { package: package.clone(), label: string(&value, "label")?, user_model: string(&value, "user_model")?, identity, register });
    }
    Ok(found)
}

fn is_listed(on_disk: &[AppEntry], package: &str) -> bool {
    on_disk.iter().any(|a| matches!(&a.source, AppSource::Installed(p) if p == package))
}

/// The snippet of the one app that provides an identity for this project: among the apps of `[apps]`, else among all installed apps.
fn provider(snippets: Vec<Snippet>, on_disk: &[AppEntry]) -> Result<Option<Snippet>> {
    let (listed, unlisted): (Vec<Snippet>, Vec<Snippet>) = snippets.into_iter().partition(|s| is_listed(on_disk, &s.package));
    let mut found = if listed.is_empty() { unlisted } else { listed };
    if found.len() > 1 {
        let names: Vec<&str> = found.iter().map(|s| s.package.as_str()).collect();
        return Err(Failure::Setup(format!("more than one installed app ships `{SNIPPET}` ({}): list the one to use in `[apps]`", names.join(", "))));
    }
    Ok(found.pop())
}

/// The failure of an admin command other than `init`.
fn other(sub: Option<&str>, host: Host) -> Failure {
    match sub {
        None if host == Host::Binary => Failure::Setup(STANDALONE.into()),
        // The host runs these before the CLI sees the command.
        None => Failure::Setup("monorm admin must start from the host entry point".into()),
        Some("sync-permissions") if host == Host::Binary => Failure::Setup(STANDALONE.into()),
        Some("sync-permissions") => Failure::Setup("monorm admin sync-permissions must start from the host entry point".into()),
        Some(other) => Failure::Usage(format!("unknown admin command {other}")),
    }
}

/// One model the admin module registers.
struct Reg<'a> {
    model: &'a str,
    /// The app label.
    label: &'a str,
    /// The model of the app that holds the schema file (or of a project with no matching app): imported from the generated module.
    own: bool,
    /// The config that the app of the model ships for it.
    config: Option<&'a serde_json::Map<String, serde_json::Value>>,
    /// The import name when another registered model has the same name.
    alias: Option<String>,
}

impl Reg<'_> {
    fn name(&self) -> &str {
        self.alias.as_deref().unwrap_or(self.model)
    }
}

/// The `admin` command: `admin init` runs here; the host runs the others before the CLI sees them.
pub(crate) fn command() -> Command {
    Command::new("admin", HELP).with_run(run).with_all_apps(&["init"])
}

fn run(cx: &Context) -> Result<i32> {
    cx.allow(&["--lang", "--models"], 1)?;
    if cx.sub() != Some("init") {
        return Err(other(cx.sub(), cx.host()));
    }
    let migrations = cx.migrations()?;
    let request = Request { lang: cx.opt(&["--lang"]), models: cx.opt(&["--models"]), schema: cx.schema(), migrations: &migrations };
    init(&request, cx.host(), &cx.installed_apps()?, |added| cx.load(added))
}

/// `load` compiles the schema (with the apps this command adds when the project has none); it runs after the checks that need no schema, so a second run fails first on what exists.
fn init(request: &Request, host: Host, installed: &BTreeMap<String, PathBuf>, load: impl FnOnce(Option<&[AppEntry]>) -> Result<monorm_core::schema::Schema>) -> Result<i32> {
    let lang = Lang::parse(request, host)?;
    let settings = Settings::load(Path::new(".")).map_err(Failure::Setup)?;
    if settings.section("admin").is_some() {
        return Err(Failure::Setup("the settings already have an admin section".into()));
    }
    let module = Path::new(lang.module());
    if module.exists() {
        return Err(Failure::Setup(format!("{} exists", module.display())));
    }
    let on_disk = settings.apps().map_err(Failure::Setup)?;
    let provider = provider(snippets(installed, lang)?, &on_disk)?;
    // No `[apps]`: the table gets the schema app, the app that provides the identity and `admin`, as the apps guide shows.
    let synthesized = on_disk.is_empty();
    let mut added = None;
    let (apps, entries) = if synthesized {
        if let Some(found) = history(request, lang) {
            return Err(Failure::Setup(format!("{found} exists and the project has no `[apps]`: `[apps]` would move it onto the apps layout (module names, migration folders, identities). Add `[apps]` by hand with the steps in the \"Upgrade from 0.1.x\" section of the apps guide (docs/guides/apps.md), then run `admin init` again")));
        }
        let app = |label: &str, source| AppEntry { label: label.into(), source, prefix: None, managed: None, migrations: None };
        let mut apps = vec![app("main", AppSource::Path(request.schema.to_path_buf()))];
        let mut entries = vec![("main", request.schema.to_string_lossy().replace('\\', "/"))];
        if let Some(p) = &provider {
            apps.push(app(&p.label, AppSource::Installed(p.package.clone())));
            entries.push((&p.label, format!("app:{}", p.package)));
        }
        apps.push(app("admin", AppSource::Installed(lang.package().into())));
        entries.push(("admin", format!("app:{}", lang.package())));
        (apps, entries)
    } else {
        let mut entries: Vec<(&str, String)> = admin_entry(&on_disk, lang)?.map(|package| vec![("admin", format!("app:{package}"))]).unwrap_or_default();
        // An installed identity app that `[apps]` lacks is added to it, as a project with no `[apps]` gets it.
        let mut apps = on_disk;
        if let Some(p) = provider.as_ref().filter(|p| !is_listed(&apps, &p.package)) {
            if apps.iter().any(|a| a.label == p.label) {
                return Err(Failure::Setup(format!("`[apps]` has a `{}` entry that is not the `{}` app, which provides the identity: list that app under another label", p.label, p.package)));
            }
            apps.push(AppEntry { label: p.label.clone(), source: AppSource::Installed(p.package.clone()), prefix: None, managed: None, migrations: None });
            entries.insert(0, (&p.label, format!("app:{}", p.package)));
            added = Some(format!("{} = \"app:{}\"", p.label, p.package));
        }
        (apps, entries)
    };
    let schema = load((synthesized || added.is_some()).then_some(&apps[..]))?;
    // The module registers the models of the app that holds the schema file, and those of the installed apps.
    let own = apps.iter().find(|a| matches!(&a.source, AppSource::Path(p) if p == request.schema)).map(|a| a.label.as_str());
    let admin_package = lang.package();
    let mut regs: Vec<Reg> = vec![];
    for m in schema.models.iter().filter(|m| !m.ir.table.is_empty() && m.view.is_none()) {
        let label = m.ir.app.as_str();
        let is_own = own == Some(label);
        let package = apps.iter().find(|a| a.label == label).and_then(|a| match &a.source { AppSource::Installed(p) => Some(p.as_str()), _ => None });
        // The snippet of the identity app lists the models it registers: its other tables are built in to the admin.
        let shipped = provider.as_ref().filter(|s| Some(s.package.as_str()) == package);
        let config = shipped.and_then(|s| s.register.get(&m.ir.name));
        // The admin app's own tables (sessions, preferences) are not pages.
        let wanted = own.is_none() || is_own || package.is_some_and(|p| p != admin_package && shipped.is_none_or(|s| s.register.contains_key(&m.ir.name)));
        if wanted {
            regs.push(Reg { model: &m.ir.name, label, own: is_own, config, alias: None });
        }
    }
    if regs.is_empty() {
        return Err(Failure::Setup("the schema has no model to register".into()));
    }
    // One imported name per model: a repeated name gets the label in front, except the model of the schema app.
    let names: Vec<String> = regs.iter().map(|r| r.model.to_owned()).collect();
    for r in regs.iter_mut().filter(|r| !r.own) {
        if names.iter().filter(|n| *n == r.model).count() > 1 {
            r.alias = Some(format!("{}_{}", module_stem(r.label), r.model));
        }
    }
    let user_model = match &provider {
        Some(p) if settings.user_model().map_err(Failure::Setup)?.is_none() => Some(p.user_model.as_str()),
        _ => None,
    };
    let settings_text = settings_file(&settings, lang, &entries, user_model)?;

    // With `[apps]` the models come from the whole project, so the module loads the settings file, not one schema file.
    let source = settings_text.0.replace('\\', "/");
    write(module, &module_text(lang, request, &source, &regs, own.is_some(), provider.as_ref().and_then(|p| p.identity.as_ref())))?;
    write(Path::new(settings_text.0), &settings_text.1)?;
    println!("wrote {} and the admin settings and app in {}", module.display(), settings_text.0);
    if let Some(line) = added {
        println!("added `{line}` to `[apps]`: the identity app of the admin");
    }
    let generate = if lang == Lang::Python && request.models.is_none() { "generate, " } else { "" };
    if provider.is_none() {
        println!("note: no installed app ships `{SNIPPET}`, so the admin has no identity and `monorm admin` does not start: add `identity` to `Admin(...)`");
    }
    println!("next: {generate}makemigrations, migrate, then `{} admin`", host.prog());
    Ok(0)
}

/// A migration file or a generated module of the schema: the project has a history that the apps layout would move.
fn history(request: &Request, lang: Lang) -> Option<String> {
    fn first_file(dir: &Path) -> Option<PathBuf> {
        for entry in std::fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            // `.gitkeep` and `.DS_Store` keep a folder, not a history.
            if entry.file_name().to_string_lossy().starts_with('.') { continue; }
            if path.is_dir() { if let Some(found) = first_file(&path) { return Some(found); } } else { return Some(path); }
        }
        None
    }
    if let Some(file) = first_file(request.migrations) {
        return Some(format!("`{}`", file.display()));
    }
    let candidates: Vec<PathBuf> = match lang {
        Lang::Python => {
            let named = request.models.map(|m| m.replace('.', "/"));
            [named, Some("models".to_owned()), Some(generated_module(request.schema, true).replace('.', "/"))].into_iter().flatten().map(|m| PathBuf::from(format!("{m}.py"))).collect()
        }
        // Without `--models`, `generate typescript` writes the module beside the schema file.
        Lang::TypeScript => vec![request.models.map_or_else(|| request.schema.with_extension("ts"), |m| PathBuf::from(m.strip_suffix(".js").unwrap_or(m)).with_extension("ts"))],
    };
    candidates.into_iter().find(|c| c.is_file()).map(|c| format!("the generated module `{}`", c.display()))
}

/// The `[apps]` entry that installs the admin app: `Some(package)` to add, `None` when the project has it.
fn admin_entry(apps: &[AppEntry], lang: Lang) -> Result<Option<&'static str>> {
    match apps.iter().find(|a| a.label == "admin") {
        None => Ok(Some(lang.package())),
        Some(AppEntry { source: AppSource::Installed(package), .. }) if package == lang.package() => Ok(None),
        Some(_) => Err(Failure::Setup("`[apps]` has an `admin` entry that is not the admin app; the admin app needs that label".into())),
    }
}

/// The settings file with the `admin` section and the `[apps]` `entries` added, as (file, text). No settings file: a new `monorm.toml`.
/// `entries` are `(label, value)`; a project with no `[apps]` table gets one.
fn settings_file(settings: &Settings, lang: Lang, entries: &[(&str, String)], user_model: Option<&str>) -> Result<(&'static str, String)> {
    let app = lang.app();
    let quoted = |v: &str| serde_json::to_string(v).unwrap_or_default();
    let toml_lines: String = entries.iter().map(|(label, value)| format!("{label} = {}\n", quoted(value))).collect();
    let Some(source) = settings.source() else {
        let table = if entries.is_empty() { String::new() } else { format!("[apps]\n{toml_lines}\n") };
        let user = user_model.map(|u| format!("user_model = {}\n\n", quoted(u))).unwrap_or_default();
        return Ok(("monorm.toml", format!("{user}{table}[admin]\napp = \"{app}\"\n")));
    };
    let file = source.file();
    let text = std::fs::read_to_string(file).map_err(|e| failed(format!("{file}: {e}")))?;
    let by_hand = |what: &str| Failure::Setup(format!("{file}: cannot add {what}; add it by hand"));
    let has_table = settings.section("apps").is_some();
    let members: String = entries.iter().map(|(label, value)| format!("{}: {}", quoted(label), quoted(value))).collect::<Vec<_>>().join(", ");
    let check = |v: &serde_json::Value| entries.iter().all(|(label, value)| v["monorm"]["apps"][label] == *value);
    let sep_of = |t: &str| if t.ends_with('\n') { "" } else { "\n" };
    // A TOML table header ends the top-level keys, so `user_model` goes first in `monorm.toml`.
    let text = match (user_model, source) {
        (None, _) => text,
        (Some(u), Source::MonormToml) => format!("user_model = {}\n{}{text}", quoted(u), if text.starts_with('[') { "\n" } else { "" }),
        (Some(u), Source::Pyproject) => match after_header(&text, "[tool.monorm]") {
            Some(at) => format!("{}user_model = {}\n{}", &text[..at], quoted(u), &text[at..]),
            None => format!("{text}{}\n[tool.monorm]\nuser_model = {}\n", if text.ends_with('\n') { "" } else { "\n" }, quoted(u)),
        },
        (Some(u), Source::PackageJson) => insert_member(&text, "monorm", &format!("\"userModel\": {}", quoted(u)), |v| v["monorm"]["userModel"] == u).ok_or_else(|| by_hand("\"userModel\" to \"monorm\""))?,
    };
    let text = match source {
        _ if entries.is_empty() => text,
        Source::PackageJson if has_table => insert_member(&text, "apps", &members, check).ok_or_else(|| by_hand("`admin` to \"apps\""))?,
        Source::PackageJson => insert_member(&text, "monorm", &format!("\"apps\": {{ {members} }}"), check).ok_or_else(|| by_hand("\"apps\" to \"monorm\""))?,
        _ => {
            let table = if source == Source::Pyproject { "[tool.monorm.apps]" } else { "[apps]" };
            if has_table {
                let at = after_header(&text, table).ok_or_else(|| by_hand(&format!("`admin` under {table}")))?;
                format!("{}{toml_lines}{}", &text[..at], &text[at..])
            } else {
                format!("{text}{}\n{table}\n{toml_lines}", sep_of(&text))
            }
        }
    };
    let sep = sep_of(&text);
    let edited = match source {
        Source::MonormToml => format!("{text}{sep}\n[admin]\napp = \"{app}\"\n"),
        Source::Pyproject => format!("{text}{sep}\n[tool.monorm.admin]\napp = \"{app}\"\n"),
        Source::PackageJson => insert_member(&text, "monorm", &format!("\"admin\": {{\"app\": \"{app}\"}}"), |v| v["monorm"]["admin"]["app"] == app).ok_or_else(|| Failure::Setup(format!("package.json: cannot add \"admin\" to \"monorm\"; add {{\"app\": \"{app}\"}} by hand")))?,
    };
    Ok((file, edited))
}

/// The byte offset of the line after the TOML table header `table`.
fn after_header(text: &str, table: &str) -> Option<usize> {
    let at = text.lines().scan(0, |pos, l| { let start = *pos; *pos += l.len() + 1; Some((start, l)) }).find(|(_, l)| l.trim() == table).map(|(start, l)| start + l.len() + 1);
    at.filter(|at| *at <= text.len())
}

/// Puts `entry` first in the object of `key`. The text edit keeps the other keys in their order. `check` must hold on the parsed result.
fn insert_member(text: &str, key: &str, entry: &str, check: impl Fn(&serde_json::Value) -> bool) -> Option<String> {
    let quoted = format!("\"{key}\"");
    let mut from = 0;
    while let Some(at) = text[from..].find(&quoted) {
        let key_end = from + at + quoted.len();
        let rest = text[key_end..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let body = after_colon.trim_start();
            if body.starts_with('{') {
                let open = text.len() - body.len();
                let inner = &text[open + 1..];
                let indent: String = inner.trim_start_matches(['\r', '\n']).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
                let closes = inner.trim_start().starts_with('}');
                let edited = if closes { format!("{{ {entry} }}") } else { format!("{{\n{indent}{entry},") };
                let skip = if closes { inner.find('}').map(|i| i + 1)? } else { 0 };
                let result = format!("{}{}{}", &text[..open], edited, &text[open + 1 + skip..]);
                if let Some(result) = serde_json::from_str::<serde_json::Value>(&result).ok().filter(|v| check(v)).map(|_| result) {
                    return Some(result);
                }
            }
        }
        from = key_end;
    }
    None
}

/// The Python module of the schema file `generate` writes beside it (`db/schema.prisma`: `db.schema`); the older form writes `models`.
fn generated_module(schema: &Path, app_module: bool) -> String {
    if !app_module { return "models".into(); }
    let path = schema.with_extension("");
    let parts: Vec<_> = path.components().filter_map(|c| match c { std::path::Component::Normal(p) => p.to_str(), _ => None }).collect();
    parts.join(".")
}

fn ts_admin_args(identity: Option<&Identity>) -> String {
    identity.map(|i| format!("undefined, {{ identity: {} }}", i.name)).unwrap_or_default()
}

/// A config value as a Python literal.
fn py_literal(v: &serde_json::Value) -> String {
    use serde_json::Value::*;
    match v {
        Null => "None".into(),
        Bool(b) => if *b { "True" } else { "False" }.into(),
        Object(m) => format!("{{{}}}", m.iter().map(|(k, v)| format!("{}: {}", py_literal(&String(k.clone())), py_literal(v))).collect::<Vec<_>>().join(", ")),
        Array(a) => format!("[{}]", a.iter().map(py_literal).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

fn camel(snake: &str) -> String {
    let mut out = String::new();
    for (i, part) in snake.split('_').enumerate() {
        let mut chars = part.chars();
        match chars.next() {
            Some(c) if i > 0 => { out.extend(c.to_uppercase()); out.push_str(chars.as_str()); }
            Some(c) => { out.push(c); out.push_str(chars.as_str()); }
            None => {}
        }
    }
    out
}

/// A config value as a TypeScript literal. Only the keys of the config itself are camel case: deeper keys name fields.
fn ts_literal(v: &serde_json::Value, top: bool) -> String {
    use serde_json::Value::*;
    let key = |k: &str| {
        let k = if top { camel(k) } else { k.to_owned() };
        if k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') { k } else { serde_json::to_string(&k).unwrap_or_default() }
    };
    match v {
        Object(m) => format!("{{ {} }}", m.iter().map(|(k, v)| format!("{}: {}", key(k), ts_literal(v, false))).collect::<Vec<_>>().join(", ")),
        Array(a) => format!("[{}]", a.iter().map(|v| ts_literal(v, false)).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

fn config_arg(r: &Reg, lang: Lang) -> String {
    let Some(config) = r.config.filter(|c| !c.is_empty()) else { return String::new() };
    let value = serde_json::Value::Object(config.clone());
    format!(", {}", if lang == Lang::Python { py_literal(&value) } else { ts_literal(&value, true) })
}

fn module_text(lang: Lang, request: &Request, source: &str, regs: &[Reg], app_module: bool, identity: Option<&Identity>) -> String {
    let identity_import = identity.map(|i| format!("{}\n", i.import)).unwrap_or_default();
    let spec = if Path::new(source).is_absolute() { source.to_owned() } else { format!("./{source}") };
    // `from` module -> the names it gives, each `Model` or `Model as alias`.
    let imports = |from: &dyn Fn(&Reg) -> String| {
        let mut imports: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for r in regs {
            let name = r.alias.as_ref().map_or_else(|| r.model.to_owned(), |a| format!("{} as {a}", r.model));
            imports.entry(from(r)).or_default().push(name);
        }
        imports
    };
    match (lang, request.models) {
        (Lang::Python, module) => {
            let default = generated_module(request.schema, app_module);
            let module = module.unwrap_or(&default);
            // The models of an installed app live in `monorm_apps/<label>.py`, beside the settings file.
            let imports = imports(&|r| if r.own { module.to_owned() } else { format!("monorm_apps.{}", module_stem(r.label)) });
            let lines: String = imports.iter().map(|(from, names)| format!("from {from} import {}\n", names.join(", "))).collect();
            let mut out = format!("\"\"\"The admin of this project: `monorm admin` imports `admin` from here.\"\"\"\n\nfrom monorm.admin import Admin\n{identity_import}{lines}\nadmin = Admin({})\n", identity.map(|i| format!("identity={}", i.name)).unwrap_or_default());
            for r in regs {
                out.push_str(&format!("admin.register({}{})\n", r.name(), config_arg(r, lang)));
            }
            out
        }
        (Lang::TypeScript, None) => {
            // `load` keys a model by its name only when the name is unique, so a model that two apps share goes by `label.Model`.
            let mut out = format!("import {{ fileURLToPath }} from \"node:url\";\nimport {{ load }} from \"monorm\";\nimport {{ Admin }} from \"monorm/admin\";\n{identity_import}\nconst models = load(fileURLToPath(new URL(\"{spec}\", import.meta.url)));\nexport const admin = new Admin({});\n", ts_admin_args(identity));
            for r in regs {
                let shared = regs.iter().filter(|x| x.model == r.model).count() > 1;
                let model = if r.own && !shared { format!("models.{}", r.model) } else { format!("models[\"{}.{}\"]", r.label, r.model) };
                out.push_str(&format!("admin.register({model}{});\n", config_arg(r, lang)));
            }
            out
        }
        (Lang::TypeScript, Some(module)) => {
            // The models of an installed app live in `monorm_apps/<label>.ts`, beside the settings file.
            let imports = imports(&|r| if r.own { module.to_owned() } else { format!("./monorm_apps/{}.js", r.label) });
            let lines: String = imports.iter().map(|(from, names)| format!("import {{ {} }} from \"{from}\";\n", names.join(", "))).collect();
            let mut out = format!("import {{ Admin }} from \"monorm/admin\";\n{identity_import}{lines}\nexport const admin = new Admin({});\n", ts_admin_args(identity));
            for r in regs {
                out.push_str(&format!("admin.register({}{});\n", r.name(), config_arg(r, lang)));
            }
            out
        }
    }
}
