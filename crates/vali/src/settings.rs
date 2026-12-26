//! The settings of a folder: the file of types, the mode, and the files that the generator writes.
//!
//! They are in `vali.toml`, in `[tool.vali]` of `pyproject.toml`, or in `"vali"` of `package.json`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value as Json};

use crate::codegen::python::KEYWORDS;
use crate::hooks::is_identifier;
use crate::{Extra, Imports, Mode, TOOL};

const PYPROJECT: &str = "pyproject.toml";
const PACKAGE: &str = "package.json";

/// The paths start at the folder of the settings file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The file with the settings, for error texts.
    pub file: PathBuf,
    pub schema: PathBuf,
    /// For a type with no `@@mode`.
    pub mode: Mode,
    /// For a type with no `@@extra`.
    pub extra: Extra,
    /// The built-in names that the file of types has with no label: `std.exclude` or `std.import`.
    pub imports: Imports,
    pub python: Option<Language>,
    pub typescript: Option<Language>,
}

/// The settings of one language: `python` or `typescript`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Language {
    pub output: PathBuf,
    /// The module with the functions of the hooks, in the form that an import of the language has.
    pub hooks: Option<String>,
}

impl Settings {
    /// The settings of `folder`. Two files with settings are an error, because it is not clear which one counts.
    pub fn find(folder: &Path) -> Result<Self, String> {
        let own = format!("{TOOL}.toml");
        let mut found = vec![];
        for name in [own.as_str(), PYPROJECT, PACKAGE] {
            let file = folder.join(name);
            if file.is_file() {
                found.extend(section(&file)?.map(|content| (file, content)));
            }
        }
        match found.as_slice() {
            [] => Err(format!("no settings: write `{own}`, `[tool.{TOOL}]` in `{PYPROJECT}`, or `\"{TOOL}\"` in `{PACKAGE}`")),
            [(file, content)] => Self::from_json(file, content),
            [(first, _), (second, _), ..] => Err(format!("{} and {} both have settings: keep one", first.display(), second.display())),
        }
    }

    /// The settings in one file. The name of the file gives its form.
    pub fn read(file: &Path) -> Result<Self, String> {
        match section(file)? {
            Some(content) => Self::from_json(file, &content),
            None => Err(format!("{}: has no settings of `{TOOL}`", file.display())),
        }
    }

    fn from_json(file: &Path, content: &Json) -> Result<Self, String> {
        let wrong = |text: String| format!("{}: {text}", file.display());
        let keys = content.as_object().ok_or_else(|| wrong(format!("the settings of `{TOOL}` must be a table")))?;
        known(keys, &["schema", "mode", "extra", "std", "python", "typescript"], "").map_err(wrong)?;
        let folder = file.parent().unwrap_or(Path::new(""));
        let path = |keys: &Map<String, Json>, key: &str, shown: &str| match keys.get(key) {
            None => Ok(None),
            Some(Json::String(text)) if !text.is_empty() => Ok(Some(folder.join(text))),
            Some(_) => Err(wrong(format!("`{shown}` must be a path"))),
        };
        let language = |language: &str, is_module: fn(&str) -> bool| match keys.get(language) {
            None => Ok(None),
            Some(Json::Object(own)) => {
                known(own, &["output", "hooks"], &format!("{language}.")).map_err(wrong)?;
                let hooks = match own.get("hooks") {
                    None => None,
                    Some(Json::String(text)) if is_module(text) => Some(text.clone()),
                    Some(_) => return Err(wrong(format!("`{language}.hooks` must be the name of a module, as an import has it"))),
                };
                Ok(path(own, "output", &format!("{language}.output"))?.map(|output| Language { output, hooks }))
            }
            Some(_) => Err(wrong(format!("`{language}` must be a table"))),
        };
        let mode = match keys.get("mode") {
            None => Mode::Strict,
            Some(mode) => mode.as_str().and_then(Mode::from_name).ok_or_else(|| wrong("`mode` must be \"strict\" or \"lax\"".into()))?,
        };
        let extra = match keys.get("extra") {
            None => Extra::Ignore,
            Some(extra) => extra.as_str().and_then(Extra::from_name).ok_or_else(|| wrong("`extra` must be \"ignore\" or \"forbid\"".into()))?,
        };
        let imports = match keys.get("std") {
            None => Imports::default(),
            Some(Json::Object(own)) => imports(own).map_err(wrong)?,
            Some(_) => return Err(wrong("`std` must be a table".into())),
        };
        let schema = path(keys, "schema", "schema")?.ok_or_else(|| wrong("`schema` is required: the path of the file of types".into()))?;
        Ok(Settings { file: file.into(), schema, mode, extra, imports, python: language("python", |text| text.split('.').all(|part| is_identifier(part) && !KEYWORDS.contains(&part)))?, typescript: language("typescript", |text| !text.is_empty())? })
    }
}

/// The table `std`.
fn imports(keys: &Map<String, Json>) -> Result<Imports, String> {
    known(keys, &["exclude", "import"], "std.")?;
    match (keys.get("exclude"), keys.get("import")) {
        (Some(_), Some(_)) => Err("`std.exclude` and `std.import` are both there: keep one".into()),
        (Some(names), None) => {
            let names: Option<Vec<_>> = names.as_array().and_then(|names| names.iter().map(Json::as_str).collect());
            let names = names.ok_or("`std.exclude` must be a list of names")?;
            Imports::without(names).map_err(|text| format!("`std.exclude`: {text}"))
        }
        (None, Some(Json::Bool(false))) => Ok(Imports::none()),
        (None, None | Some(Json::Bool(true))) => Ok(Imports::default()),
        (None, Some(_)) => Err("`std.import` must be true or false".into()),
    }
}

fn known(keys: &Map<String, Json>, names: &[&str], before: &str) -> Result<(), String> {
    match keys.keys().find(|key| !names.contains(&key.as_str())) {
        None => Ok(()),
        Some(key) => {
            let names: Vec<_> = names.iter().map(|name| format!("`{before}{name}`")).collect();
            Err(format!("unknown key `{before}{key}`; the keys are {}", names.join(", ")))
        }
    }
}

/// The part of the file that holds the settings.
fn section(file: &Path) -> Result<Option<Json>, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    if name.ends_with(".json") {
        let content: Json = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        return Ok(content.get(TOOL).cloned());
    }
    let content: Json = toml::from_str(&text).map_err(|e| {
        let before = &text[..e.span().map_or(0, |span| span.start)];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        format!("{}:{line}:{column}: {}", file.display(), e.message())
    })?;
    if name == PYPROJECT {
        return Ok(content.get("tool").and_then(|tool| tool.get(TOOL)).cloned());
    }
    Ok(Some(content))
}

#[cfg(test)]
mod tests;
