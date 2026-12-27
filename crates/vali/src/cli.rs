//! The commands. The package of each language passes its arguments and prints the [`Output`].

use std::fs;
use std::path::{Path, PathBuf};

use crate::settings::Settings;
use crate::{codegen, json, parse_with, Schema};

/// What a command prints, and its exit code: 1 for an error or an old file, 2 for wrong arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub code: u8,
    pub stdout: String,
    pub stderr: String,
}

/// Run one command: `generate` writes the module of each language that the settings name, so each package gives the same files.
/// The arguments have no program name. `program` is how the user starts it, for the help.
pub fn run(program: &str, arguments: &[String]) -> Output {
    let usage = format!(
        "usage: {program} generate [--check] [--settings <file>]\n       {program} json-schema <Type> [--output-mode] [--openapi] [--target <draft>] [--settings <file>]\n"
    );
    let failed = |code, text: String| Output { code, stderr: text, ..Output::default() };
    if arguments.iter().any(|a| a == "--help" || a == "-h") {
        return Output { stdout: usage, ..Output::default() };
    }
    let command = match read_arguments(arguments) {
        Ok(command) => command,
        Err(text) => return failed(2, format!("{text}\n{usage}")),
    };
    command.run().unwrap_or_else(|text| failed(1, text + "\n"))
}

enum Task {
    Generate { check: bool },
    JsonSchema { name: String, options: json::SchemaOptions },
}

struct Command {
    task: Task,
    settings: Option<PathBuf>,
}

fn read_arguments(arguments: &[String]) -> Result<Command, String> {
    let (mut words, mut settings, mut check, mut output_mode, mut openapi, mut target) = (vec![], None, false, false, false, None);
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--settings" => settings = Some(rest.next().ok_or("`--settings` takes a file")?.into()),
            "--check" => check = true,
            "--output-mode" => output_mode = true,
            "--openapi" => openapi = true,
            "--target" => target = Some(rest.next().ok_or("`--target` takes the name of a draft")?.parse::<json::Target>()?),
            other if other.starts_with('-') => return Err(format!("unknown option `{other}`")),
            other => words.push(other),
        }
    }
    let task = match words.as_slice() {
        ["generate"] if !output_mode && !openapi && target.is_none() => Task::Generate { check },
        ["json-schema", name] if !check => {
            let direction = if output_mode { json::Direction::Output } else { json::Direction::Input };
            Task::JsonSchema { name: name.to_string(), options: json::SchemaOptions { direction, openapi, target: target.unwrap_or_default() } }
        }
        ["generate"] if openapi => return Err("`--openapi` is an option of `json-schema`".into()),
        ["generate"] if target.is_some() => return Err("`--target` is an option of `json-schema`".into()),
        ["generate"] => return Err("`--output-mode` is an option of `json-schema`".into()),
        ["json-schema", _] => return Err("`--check` is an option of `generate`".into()),
        ["json-schema"] => return Err("`json-schema` takes the name of a type".into()),
        [] => return Err("a command is required".into()),
        _ => return Err(format!("unknown command `{}`", words.join(" "))),
    };
    Ok(Command { task, settings })
}

impl Command {
    fn run(&self) -> Result<Output, String> {
        let settings = match &self.settings {
            Some(file) => Settings::read(file)?,
            None => Settings::find(Path::new(""))?,
        };
        let text = fs::read_to_string(&settings.schema).map_err(|e| format!("{}: {e}", settings.schema.display()))?;
        let at = |e: crate::Error| format!("{}:{}:{}: {}", settings.schema.display(), e.pos.line, e.pos.col, e.msg);
        let schema = parse_with(&text, settings.imports).map_err(at)?.with_mode(settings.mode).with_extra(settings.extra);
        match &self.task {
            Task::Generate { check } => {
                let mut files = vec![];
                if let Some(python) = &settings.python {
                    files.push((&python.output, codegen::python::generate(&schema, &text, python.hooks.as_deref()).map_err(at)?));
                }
                if let Some(typescript) = &settings.typescript {
                    files.push((&typescript.output, codegen::typescript::generate(&schema, &text, typescript.hooks.as_deref()).map_err(at)?));
                }
                if files.is_empty() {
                    return Err(format!("{}: `python.output` or `typescript.output` is required: the path of the generated module", settings.file.display()));
                }
                put(&files, *check)
            }
            Task::JsonSchema { name, options } => json_schema(&schema, name, *options),
        }
    }
}

/// Write a file only when it changes, so that a program that watches it does not start for nothing.
fn put(files: &[(&PathBuf, String)], check: bool) -> Result<Output, String> {
    let mut out = Output::default();
    for (file, text) in files {
        let shown = file.display();
        let wrong = |e: std::io::Error| format!("{shown}: {e}");
        if fs::read(file).is_ok_and(|old| old == text.as_bytes()) {
            out.stdout += &format!("{shown}: is up to date\n");
        } else if check {
            out.code = 1;
            out.stderr += &format!("{shown}: is not up to date; run `generate`\n");
        } else {
            if let Some(folder) = file.parent().filter(|folder| !folder.as_os_str().is_empty()) {
                fs::create_dir_all(folder).map_err(wrong)?;
            }
            fs::write(file, text).map_err(wrong)?;
            out.stdout += &format!("{shown}: is written\n");
        }
    }
    Ok(out)
}

fn json_schema(schema: &Schema, name: &str, options: json::SchemaOptions) -> Result<Output, String> {
    let id = schema.id(name).ok_or_else(|| {
        let names: Vec<_> = schema.types().iter().map(|t| format!("`{}`", t.name)).collect();
        format!("no type `{name}`; the types are {}", names.join(", "))
    })?;
    let found = json::schema(schema, id, options);
    let bytes = json::write_tree(&found.schema).map_err(|issue| issue.message)?;
    let stderr = found.gaps.iter().map(|gap| {
        let field = gap.field.iter().map(|field| format!(".{field}")).collect::<String>();
        format!("{}{field}: the JSON Schema does not have `{}`: {}\n", gap.type_name, gap.rule, gap.reason)
    });
    let stderr = stderr.collect();
    Ok(Output { stdout: String::from_utf8_lossy(&bytes).into_owned() + "\n", stderr, code: 0 })
}

#[cfg(test)]
mod tests;
