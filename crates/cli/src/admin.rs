//! `monorm admin init`: the admin settings, an admin module that registers every model, and the admin app in `[apps]`.
//! Bare `monorm admin` starts the server. The server runs in the host (Python or Node), so the binary only explains that.

use std::path::{Path, PathBuf};

use monorm_core::settings::{AppEntry, AppSource, Settings, Source};

use crate::{failed, Failure, Host, Result};

const STANDALONE: &str = "monorm admin runs through Python or Node, because the admin module and the setup hook are your code: use `python -m monorm admin` or `npx monorm admin`";

/// What `monorm admin <sub>` needs from the command line.
pub struct Request<'a> {
    pub lang: Option<&'a str>,
    pub models: Option<&'a str>,
    pub schema: &'a Path,
    pub migrations: &'a Path,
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

    /// The installed package of the auth app.
    fn auth_package(self) -> &'static str {
        match self {
            Lang::Python => "monorm-auth",
            Lang::TypeScript => "auth",
        }
    }
}

/// The packages `admin init` installs in a project with no `[apps]`: the host finds their schema files.
pub fn default_packages(lang: Option<&str>, host: Host) -> Vec<String> {
    Lang::of(lang, host).map(|l| vec![l.auth_package().to_owned(), l.package().to_owned()]).unwrap_or_default()
}

/// The failure of an admin command other than `init`.
pub fn other(sub: Option<&str>, host: Host) -> Failure {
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
    /// The auth `User`: its password is set by the `set_password` action.
    set_password: bool,
    /// The import name when another registered model has the same name.
    alias: Option<String>,
}

impl Reg<'_> {
    fn name(&self) -> &str {
        self.alias.as_deref().unwrap_or(self.model)
    }
}

/// `load` compiles the schema (with the apps this command adds when the project has none); it runs after the checks that need no schema, so a second run fails first on what exists.
pub fn init(request: &Request, host: Host, load: impl FnOnce(Option<&[AppEntry]>) -> Result<monorm_core::schema::Schema>) -> Result<i32> {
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
    // No `[apps]`: the table gets the schema app, `auth` and `admin`, as the apps guide shows.
    let synthesized = on_disk.is_empty();
    let (apps, entries) = if synthesized {
        if let Some(found) = history(request, lang) {
            return Err(Failure::Setup(format!("{found} exists and the project has no `[apps]`: `[apps]` would move it onto the apps layout (module names, migration folders, identities). Add `[apps]` by hand with the steps in the \"Upgrade from 0.1.x\" section of the apps guide (docs/guides/apps.md), then run `admin init` again")));
        }
        let app = |label: &str, source| AppEntry { label: label.into(), source, prefix: None, managed: None, migrations: None };
        let apps = vec![
            app("main", AppSource::Path(request.schema.to_path_buf())),
            app("auth", AppSource::Installed(lang.auth_package().into())),
            app("admin", AppSource::Installed(lang.package().into())),
        ];
        let entries = vec![("main", request.schema.to_string_lossy().replace('\\', "/")), ("auth", format!("app:{}", lang.auth_package())), ("admin", format!("app:{}", lang.package()))];
        (apps, entries)
    } else {
        let entries = admin_entry(&on_disk, lang)?.map(|package| vec![("admin", format!("app:{package}"))]).unwrap_or_default();
        (on_disk, entries)
    };
    let schema = load(synthesized.then_some(&apps[..]))?;
    // The module registers the models of the app that holds the schema file, and those of the installed apps.
    let own = apps.iter().find(|a| matches!(&a.source, AppSource::Path(p) if p == request.schema)).map(|a| a.label.as_str());
    let admin_package = lang.package();
    let mut regs: Vec<Reg> = vec![];
    for m in schema.models.iter().filter(|m| !m.ir.table.is_empty() && m.view.is_none()) {
        let label = m.ir.app.as_str();
        let is_own = own == Some(label);
        let installed = apps.iter().find(|a| a.label == label).and_then(|a| match &a.source { AppSource::Installed(p) => Some(p.as_str()), _ => None });
        let set_password = installed == Some(lang.auth_package()) && m.ir.name == "User";
        // The admin app's own tables (sessions, preferences) are not pages. The auth app registers only `User`: the roles, permissions and audit log are built in.
        let wanted = own.is_none() || is_own || (installed.is_some_and(|p| p != admin_package && (p != lang.auth_package() || set_password)));
        if wanted {
            regs.push(Reg { model: &m.ir.name, label, own: is_own, set_password, alias: None });
        }
    }
    if regs.is_empty() {
        return Err(Failure::Setup("the schema has no model to register".into()));
    }
    // One imported name per model: a repeated name gets the label in front, except the model of the schema app.
    let names: Vec<String> = regs.iter().map(|r| r.model.to_owned()).collect();
    for r in regs.iter_mut().filter(|r| !r.own) {
        if names.iter().filter(|n| *n == r.model).count() > 1 {
            r.alias = Some(format!("{}_{}", crate::module_stem(r.label), r.model));
        }
    }
    let settings_text = settings_file(&settings, lang, &entries)?;

    // With `[apps]` the models come from the whole project, so the module loads the settings file, not one schema file.
    let source = settings_text.0.replace('\\', "/");
    crate::write(module, &module_text(lang, request, &source, &regs, own.is_some()))?;
    crate::write(Path::new(settings_text.0), &settings_text.1)?;
    println!("wrote {} and the admin settings and app in {}", module.display(), settings_text.0);
    let generate = if lang == Lang::Python && request.models.is_none() { "generate, " } else { "" };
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
fn settings_file(settings: &Settings, lang: Lang, entries: &[(&str, String)]) -> Result<(&'static str, String)> {
    let app = lang.app();
    let quoted = |v: &str| serde_json::to_string(v).unwrap_or_default();
    let toml_lines: String = entries.iter().map(|(label, value)| format!("{label} = {}\n", quoted(value))).collect();
    let Some(source) = settings.source() else {
        let table = if entries.is_empty() { String::new() } else { format!("[apps]\n{toml_lines}\n") };
        return Ok(("monorm.toml", format!("{table}[admin]\napp = \"{app}\"\n")));
    };
    let file = source.file();
    let text = std::fs::read_to_string(file).map_err(|e| failed(format!("{file}: {e}")))?;
    let by_hand = |what: &str| Failure::Setup(format!("{file}: cannot add {what}; add it by hand"));
    let has_table = settings.section("apps").is_some();
    let members: String = entries.iter().map(|(label, value)| format!("{}: {}", quoted(label), quoted(value))).collect::<Vec<_>>().join(", ");
    let check = |v: &serde_json::Value| entries.iter().all(|(label, value)| v["monorm"]["apps"][label] == *value);
    let sep_of = |t: &str| if t.ends_with('\n') { "" } else { "\n" };
    let text = match source {
        _ if entries.is_empty() => text,
        Source::PackageJson if has_table => insert_member(&text, "apps", &members, check).ok_or_else(|| by_hand("`admin` to \"apps\""))?,
        Source::PackageJson => insert_member(&text, "monorm", &format!("\"apps\": {{ {members} }}"), check).ok_or_else(|| by_hand("\"apps\" to \"monorm\""))?,
        _ => {
            let table = if source == Source::Pyproject { "[tool.monorm.apps]" } else { "[apps]" };
            if has_table {
                let at = text.lines().scan(0, |pos, l| { let start = *pos; *pos += l.len() + 1; Some((start, l)) }).find(|(_, l)| l.trim() == table).map(|(start, l)| start + l.len() + 1);
                let at = at.filter(|at| *at <= text.len()).ok_or_else(|| by_hand(&format!("`admin` under {table}")))?;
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

fn ts_set_password(r: &Reg) -> &'static str {
    if r.set_password { ", { setPassword: true, fieldRoles: { password: \"password\" } }" } else { "" }
}

fn module_text(lang: Lang, request: &Request, source: &str, regs: &[Reg], app_module: bool) -> String {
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
            let imports = imports(&|r| if r.own { module.to_owned() } else { format!("monorm_apps.{}", crate::module_stem(r.label)) });
            let lines: String = imports.iter().map(|(from, names)| format!("from {from} import {}\n", names.join(", "))).collect();
            let mut out = format!("\"\"\"The admin of this project: `monorm admin` imports `admin` from here.\"\"\"\n\nfrom monorm.admin import Admin\n{lines}\nadmin = Admin()\n");
            for r in regs {
                let config = if r.set_password { ", {\"set_password\": True, \"field_roles\": {\"password\": \"password\"}}" } else { "" };
                out.push_str(&format!("admin.register({}{config})\n", r.name()));
            }
            out
        }
        (Lang::TypeScript, None) => {
            // `load` keys a model by its name only when the name is unique, so an installed app's model goes by `label.Model`.
            let mut out = format!("import {{ fileURLToPath }} from \"node:url\";\nimport {{ load }} from \"monorm\";\nimport {{ Admin }} from \"monorm/admin\";\n\nconst models = load(fileURLToPath(new URL(\"{spec}\", import.meta.url)));\nexport const admin = new Admin();\n");
            for r in regs {
                let model = if r.own && r.alias.is_none() { format!("models.{}", r.model) } else { format!("models[\"{}.{}\"]", r.label, r.model) };
                let config = ts_set_password(r);
                out.push_str(&format!("admin.register({model}{config});\n"));
            }
            out
        }
        (Lang::TypeScript, Some(module)) => {
            // The models of an installed app live in `monorm_apps/<label>.ts`, beside the settings file.
            let imports = imports(&|r| if r.own { module.to_owned() } else { format!("./monorm_apps/{}.js", r.label) });
            let lines: String = imports.iter().map(|(from, names)| format!("import {{ {} }} from \"{from}\";\n", names.join(", "))).collect();
            let mut out = format!("import {{ Admin }} from \"monorm/admin\";\n{lines}\nexport const admin = new Admin();\n");
            for r in regs {
                let config = ts_set_password(r);
                out.push_str(&format!("admin.register({}{config});\n", r.name()));
            }
            out
        }
    }
}
