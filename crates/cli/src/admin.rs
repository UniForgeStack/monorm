//! `monorm admin init`: the admin settings, an admin module that registers every model, and the schema import.
//! Bare `monorm admin` starts the server. The server runs in the host (Python or Node), so the binary only explains that.

use std::path::Path;

use monorm_core::settings::{AppEntry, AppSource, Settings, Source};

use crate::{failed, Failure, Host, Result};

const STANDALONE: &str = "monorm admin runs through Python or Node, because the admin module and the setup hook are your code: use `python -m monorm admin` or `npx monorm admin`";

/// What `monorm admin <sub>` needs from the command line.
pub struct Request<'a> {
    pub lang: Option<&'a str>,
    pub models: Option<&'a str>,
    pub schema: &'a Path,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Python,
    TypeScript,
}

impl Lang {
    fn parse(request: &Request, host: Host) -> Result<Lang> {
        match (request.lang, host) {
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

    /// The admin app as an import line of a single-file project.
    fn app_import(self) -> String {
        format!("import \"app:{}\" (prefix: \"admin_\")", self.package())
    }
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

/// `load` compiles the schema; it runs after the checks that need no schema, so a second run fails first on what exists.
pub fn init(request: &Request, host: Host, load: impl FnOnce() -> Result<monorm_core::schema::Schema>) -> Result<i32> {
    let lang = Lang::parse(request, host)?;
    let settings = Settings::load(Path::new(".")).map_err(Failure::Setup)?;
    if settings.section("admin").is_some() {
        return Err(Failure::Setup("the settings already have an admin section".into()));
    }
    let module = Path::new(lang.module());
    if module.exists() {
        return Err(Failure::Setup(format!("{} exists", module.display())));
    }
    let schema = load()?;
    let apps = settings.apps().map_err(Failure::Setup)?;
    // With `[apps]` the module registers the models of the app that holds the schema file.
    let own = apps.iter().find(|a| matches!(&a.source, AppSource::Path(p) if p == request.schema)).map(|a| a.label.as_str());
    let registered: Vec<&_> = schema.models.iter().filter(|m| !m.ir.table.is_empty() && m.view.is_none() && own.is_none_or(|label| m.ir.app == label)).collect();
    let models: Vec<&str> = registered.iter().map(|m| m.ir.name.as_str()).collect();
    // With `[apps]` only the models of the one app are registered, and they live in its own module.
    let apps_of: Vec<&str> = registered.iter().map(|m| if own.is_some() { "" } else { m.ir.app.as_str() }).collect();
    if models.is_empty() {
        return Err(Failure::Setup("the schema has no model to register".into()));
    }
    let schema_text = std::fs::read_to_string(request.schema).map_err(|e| failed(format!("{}: {e}", request.schema.display())))?;
    // A project with `[apps]` installs the admin app there; a single-file project imports it in the schema.
    let install = if apps.is_empty() { None } else { Some(admin_entry(&apps, lang)?) };
    let settings_text = settings_file(&settings, lang, install.flatten())?;
    let import = (apps.is_empty() && !schema_text.contains("\"app:monorm-admin\"") && !schema_text.contains("\"app:admin\"")).then(|| lang.app_import());

    // With `[apps]` the models come from the whole project, so the module loads the settings file, not one schema file.
    let source = if apps.is_empty() { request.schema.to_string_lossy().replace('\\', "/") } else { settings_text.0.replace('\\', "/") };
    crate::write(module, &module_text(lang, request, &source, &models, &apps_of, own.is_some()))?;
    crate::write(Path::new(settings_text.0), &settings_text.1)?;
    if let Some(import) = import {
        let sep = if schema_text.ends_with('\n') || schema_text.is_empty() { "" } else { "\n" };
        crate::write(request.schema, &format!("{schema_text}{sep}\n{import}\n"))?;
    }
    if apps.is_empty() {
        println!("wrote {}, the admin settings in {}, and the admin import in {}", module.display(), settings_text.0, request.schema.display());
    } else {
        println!("wrote {} and the admin settings and app in {}", module.display(), settings_text.0);
    }
    let generate = if lang == Lang::Python && request.models.is_none() { "generate, " } else { "" };
    println!("next: {generate}makemigrations, migrate, then `{} admin`", host.prog());
    Ok(0)
}

/// The `[apps]` entry that installs the admin app: `Some(package)` to add, `None` when the project has it.
fn admin_entry(apps: &[AppEntry], lang: Lang) -> Result<Option<&'static str>> {
    match apps.iter().find(|a| a.label == "admin") {
        None => Ok(Some(lang.package())),
        Some(AppEntry { source: AppSource::Installed(package), .. }) if package == lang.package() => Ok(None),
        Some(_) => Err(Failure::Setup("`[apps]` has an `admin` entry that is not the admin app; the admin app needs that label".into())),
    }
}

/// The settings file with the `admin` section (and the admin app in `[apps]`) added, as (file, text). No settings file: a new `monorm.toml`.
fn settings_file(settings: &Settings, lang: Lang, install: Option<&str>) -> Result<(&'static str, String)> {
    let app = lang.app();
    let Some(source) = settings.source() else {
        return Ok(("monorm.toml", format!("[admin]\napp = \"{app}\"\n")));
    };
    let file = source.file();
    let text = std::fs::read_to_string(file).map_err(|e| failed(format!("{file}: {e}")))?;
    let by_hand = |what: &str| Failure::Setup(format!("{file}: cannot add {what}; add it by hand"));
    let text = match (install, source) {
        (None, _) => text,
        (Some(package), Source::PackageJson) => insert_member(&text, "apps", &format!("\"admin\": \"app:{package}\""), |v| v["monorm"]["apps"]["admin"] == format!("app:{package}")).ok_or_else(|| by_hand("`admin` to \"apps\""))?,
        (Some(package), _) => {
            let table = if source == Source::Pyproject { "[tool.monorm.apps]" } else { "[apps]" };
            let at = text.lines().scan(0, |pos, l| { let start = *pos; *pos += l.len() + 1; Some((start, l)) }).find(|(_, l)| l.trim() == table).map(|(start, l)| start + l.len() + 1);
            let at = at.filter(|at| *at <= text.len()).ok_or_else(|| by_hand(&format!("`admin` under {table}")))?;
            format!("{}admin = \"app:{package}\"\n{}", &text[..at], &text[at..])
        }
    };
    let sep = if text.ends_with('\n') { "" } else { "\n" };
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

fn module_text(lang: Lang, request: &Request, source: &str, models: &[&str], apps_of: &[&str], app_module: bool) -> String {
    let spec = if Path::new(source).is_absolute() { source.to_owned() } else { format!("./{source}") };
    match (lang, request.models) {
        (Lang::Python, module) => {
            let default = generated_module(request.schema, app_module);
            let module = module.unwrap_or(&default);
            // The models of an installed app live in `monorm_apps/<label>.py`, beside the settings file.
            let mut imports: std::collections::BTreeMap<String, Vec<&str>> = Default::default();
            for (model, app) in models.iter().zip(apps_of) {
                let from = if app.is_empty() { module.to_owned() } else { format!("monorm_apps.{}", crate::module_stem(app)) };
                imports.entry(from).or_default().push(model);
            }
            let lines: String = imports.iter().map(|(from, names)| format!("from {from} import {}\n", names.join(", "))).collect();
            let mut out = format!("\"\"\"The admin of this project: `monorm admin` imports `admin` from here.\"\"\"\n\nfrom monorm.admin import Admin\n{lines}\nadmin = Admin()\n");
            for model in models {
                out.push_str(&format!("admin.register({model})\n"));
            }
            out
        }
        (Lang::TypeScript, None) => {
            let mut out = format!("import {{ fileURLToPath }} from \"node:url\";\nimport {{ load }} from \"monorm\";\nimport {{ Admin }} from \"monorm/admin\";\n\nconst models = load(fileURLToPath(new URL(\"{spec}\", import.meta.url)));\nexport const admin = new Admin();\n");
            for model in models {
                out.push_str(&format!("admin.register(models.{model});\n"));
            }
            out
        }
        (Lang::TypeScript, Some(module)) => {
            let mut out = format!("import {{ Admin }} from \"monorm/admin\";\nimport {{ {} }} from \"{module}\";\n\nexport const admin = new Admin();\n", models.join(", "));
            for model in models {
                out.push_str(&format!("admin.register({model});\n"));
            }
            out
        }
    }
}
