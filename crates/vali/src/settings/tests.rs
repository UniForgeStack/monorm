use std::fs;
use std::path::PathBuf;

use super::*;

/// A folder of its own for each test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let folder = std::env::temp_dir().join(format!("{TOOL}-settings-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        files.iter().for_each(|(file, text)| fs::write(folder.join(file), text).unwrap());
        Folder(folder)
    }

    /// The error with the folder cut from it.
    fn error(&self) -> String {
        Settings::find(&self.0).unwrap_err().replace(&format!("{}/", self.0.display()), "")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn each_file_gives_the_same_settings() {
    let cases = [
        ("own", "vali.toml", "schema = \"a.prisma\"\nmode = \"lax\"\nextra = \"forbid\"\n[std]\nexclude = [\"Date\", \"Partial\"]\n[python]\noutput = \"app/types.py\"\nhooks = \"app.hooks\"\n[typescript]\noutput = \"src/types.ts\"\nhooks = \"./hooks.js\"\n"),
        ("pyproject", "pyproject.toml", "[project]\nname = \"x\"\n[tool.vali]\nschema = \"a.prisma\"\nmode = \"lax\"\nextra = \"forbid\"\nstd = {exclude = [\"Date\", \"Partial\"]}\npython = {output = \"app/types.py\", hooks = \"app.hooks\"}\ntypescript = {output = \"src/types.ts\", hooks = \"./hooks.js\"}\n"),
        ("package", "package.json", r#"{"name": "x", "vali": {"schema": "a.prisma", "mode": "lax", "extra": "forbid", "std": {"exclude": ["Date", "Partial"]}, "python": {"output": "app/types.py", "hooks": "app.hooks"}, "typescript": {"output": "src/types.ts", "hooks": "./hooks.js"}}}"#),
    ];
    for (name, file, text) in cases {
        let folder = Folder::new(name, &[(file, text)]);
        let at = |path: &str| folder.0.join(path);
        let language = |output: &str, hooks: &str| Some(Language { output: at(output), hooks: Some(hooks.into()) });
        let expected = Settings { file: at(file), schema: at("a.prisma"), mode: Mode::Lax, extra: Extra::Forbid, imports: Imports::without(["Partial", "Date"]).unwrap(), python: language("app/types.py", "app.hooks"), typescript: language("src/types.ts", "./hooks.js") };
        assert_eq!(Settings::find(&folder.0).unwrap(), expected, "{file}");
        assert_eq!(Settings::read(&at(file)).unwrap(), expected, "{file}");
    }
}

#[test]
fn only_the_schema_is_required() {
    let folder = Folder::new("short", &[("vali.toml", "schema = \"a.prisma\""), ("pyproject.toml", "[tool.other]\nx = 1"), ("package.json", "{}")]);
    let settings = Settings::find(&folder.0).unwrap();
    assert_eq!((settings.mode, settings.extra, settings.imports, settings.python, settings.typescript), (Mode::Strict, Extra::Ignore, Imports::default(), None, None));
}

#[test]
fn wrong_settings_are_errors() {
    let own = |name: &str, text: &str| Folder::new(name, &[("vali.toml", text)]).error();
    assert_eq!(own("top", "schema = \"a\"\nschemas = 1"), "vali.toml: unknown key `schemas`; the keys are `schema`, `mode`, `extra`, `std`, `python`, `typescript`");
    assert_eq!(own("below", "schema = \"a\"\npython.out = \"b\""), "vali.toml: unknown key `python.out`; the keys are `python.output`, `python.hooks`");
    for wrong in ["python.hooks = 1", "python.hooks = \"app.class.hooks\"", "python.hooks = \"./hooks.py\"", "python.hooks = \"\"", "typescript.hooks = \"\""] {
        let language = wrong.split('.').next().unwrap();
        assert_eq!(own("hooks", &format!("schema = \"a\"\n{wrong}")), format!("vali.toml: `{language}.hooks` must be the name of a module, as an import has it"));
    }
    assert_eq!(own("absent", "mode = \"lax\""), "vali.toml: `schema` is required: the path of the file of types");
    assert_eq!(own("mode", "schema = \"a\"\nmode = \"loose\""), "vali.toml: `mode` must be \"strict\" or \"lax\"");
    assert_eq!(own("extra", "schema = \"a\"\nextra = \"allow\""), "vali.toml: `extra` must be \"ignore\" or \"forbid\"");
    assert_eq!(own("path", "schema = \"a\"\npython.output = 1"), "vali.toml: `python.output` must be a path");
    assert_eq!(own("table", "schema = \"a\"\npython = \"b\""), "vali.toml: `python` must be a table");
    assert!(own("toml", "schema = \"a\"\nmode = = 1").starts_with("vali.toml:2:8: "));
    assert!(Folder::new("none", &[]).error().starts_with("no settings: write `vali.toml`"));
    let two = Folder::new("two", &[("vali.toml", "schema = \"a\""), ("package.json", r#"{"vali": {"schema": "a"}}"#)]);
    assert_eq!(two.error(), "vali.toml and package.json both have settings: keep one");
    let other = Folder::new("other", &[("pyproject.toml", "")]);
    assert!(Settings::read(&other.0.join("pyproject.toml")).unwrap_err().ends_with("pyproject.toml: has no settings of `vali`"));
}

#[test]
fn std_gives_the_imports() {
    let read = |name: &str, std: &str| {
        let folder = Folder::new(name, &[("vali.toml", &format!("schema = \"a\"\n{std}"))]);
        Settings::find(&folder.0).map(|settings| settings.imports).map_err(|text| text.split_once("vali.toml: ").unwrap().1.to_string())
    };
    assert_eq!(read("std-table", "[std]"), Ok(Imports::default()));
    assert_eq!(read("std-true", "[std]\nimport = true"), Ok(Imports::default()));
    assert_eq!(read("std-false", "[std]\nimport = false"), Ok(Imports::none()));
    assert_eq!(read("std-empty", "[std]\nexclude = []"), Ok(Imports::default()));
    let names = "the names are `DateTime`, `Date`, `Time`, `Duration`, `Uuid`, `Json`, `Decimal`, `Bytes`, `Partial`, `Omit`, `Pick`, `Map`";
    for (std, message) in [
        ("std = 1", "`std` must be a table".to_string()),
        ("[std]\nexcluded = []", "unknown key `std.excluded`; the keys are `std.exclude`, `std.import`".into()),
        ("[std]\nexclude = [\"Date\"]\nimport = false", "`std.exclude` and `std.import` are both there: keep one".into()),
        ("[std]\nexclude = \"Date\"", "`std.exclude` must be a list of names".into()),
        ("[std]\nexclude = [\"Date\", 1]", "`std.exclude` must be a list of names".into()),
        ("[std]\nimport = \"no\"", "`std.import` must be true or false".into()),
        ("[std]\nexclude = [\"Date\", \"Set\"]", format!("`std.exclude`: `Set` is not a built-in name; {names}")),
        ("[std]\nexclude = [\"Int\"]", format!("`std.exclude`: `Int` is part of the language and cannot be excluded; {names}")),
    ] {
        assert_eq!(read("std-wrong", std), Err(message), "{std}");
    }
}
