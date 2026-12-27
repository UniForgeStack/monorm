use std::fs;
use std::path::PathBuf;

use super::*;

const SCHEMA: &str = "type User {\n  name String @range(1, 2)\n}\n";

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str, schema: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("{}-cli-{name}-{}", crate::TOOL, std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("vali.toml"), "schema = \"a.prisma\"\npython.output = \"app/types.py\"\n").unwrap();
        fs::write(folder.join("a.prisma"), schema).unwrap();
        Folder(folder)
    }

    /// The output with the folder cut from it.
    fn run(&self, arguments: &[&str]) -> Output {
        let settings = self.0.join("vali.toml").display().to_string();
        let arguments: Vec<String> = arguments.iter().chain(&["--settings", &settings]).map(|a| a.to_string()).collect();
        let out = super::run("tool", &arguments);
        let cut = |text: String| text.replace(&format!("{}/", self.0.display()), "");
        Output { code: out.code, stdout: cut(out.stdout), stderr: cut(out.stderr) }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn printed(text: &str) -> Output {
    Output { stdout: text.into(), ..Output::default() }
}

fn failed(text: &str) -> Output {
    Output { code: 1, stderr: text.into(), ..Output::default() }
}

#[test]
fn generate_writes_the_file_and_check_does_not() {
    let folder = Folder::new("generate", "type User {\n  name String\n}\n");
    let file = folder.0.join("app/types.py");
    let old = failed("app/types.py: is not up to date; run `generate`\n");
    assert_eq!(folder.run(&["generate", "--check"]), old);
    assert!(!file.exists());
    assert_eq!(folder.run(&["generate"]), printed("app/types.py: is written\n"));
    assert_eq!(folder.run(&["generate"]), printed("app/types.py: is up to date\n"));
    assert_eq!(folder.run(&["generate", "--check"]), printed("app/types.py: is up to date\n"));
    fs::write(&file, "x").unwrap();
    assert_eq!(folder.run(&["generate", "--check"]), old);
    assert_eq!(fs::read_to_string(&file).unwrap(), "x");
}

#[test]
fn generate_writes_the_module_of_each_language_in_the_settings() {
    let folder = Folder::new("languages", "type User {\n  name String\n}\n");
    let settings = |text: &str| fs::write(folder.0.join("vali.toml"), format!("schema = \"a.prisma\"\n{text}")).unwrap();
    settings("python.output = \"app/types.py\"\ntypescript.output = \"src/types.ts\"\n");
    assert_eq!(folder.run(&["generate"]), printed("app/types.py: is written\nsrc/types.ts: is written\n"));
    fs::write(folder.0.join("app/types.py"), "x").unwrap();
    let old = "app/types.py: is not up to date; run `generate`\n";
    assert_eq!(folder.run(&["generate", "--check"]), Output { stdout: "src/types.ts: is up to date\n".into(), ..failed(old) });
    fs::write(folder.0.join("src/types.ts"), "x").unwrap();
    assert_eq!(folder.run(&["generate", "--check"]), failed(&format!("{old}src/types.ts: is not up to date; run `generate`\n")));
    // An error of one language stops the command before it writes the file of the other.
    fs::write(folder.0.join("a.prisma"), "type let {\n}\n").unwrap();
    assert_eq!(folder.run(&["generate"]).code, 1);
    assert_eq!(fs::read_to_string(folder.0.join("app/types.py")).unwrap(), "x");
    fs::write(folder.0.join("a.prisma"), "").unwrap();
    settings("");
    assert_eq!(folder.run(&["generate"]), failed("vali.toml: `python.output` or `typescript.output` is required: the path of the generated module\n"));
}

#[test]
fn an_error_of_the_schema_has_its_place() {
    let out = Folder::new("schema", SCHEMA).run(&["generate"]);
    assert_eq!(out.code, 1);
    assert!(out.stderr.starts_with("a.prisma:2:"), "{}", out.stderr);
    let out = Folder::new("name", "type User {\n  class String\n}\n").run(&["generate"]);
    assert_eq!(out, failed("a.prisma:2:3: User.class: the name `class` is a keyword of Python; give the field another name and add `@alias(\"class\")`\n"));
}

#[test]
fn json_schema_prints_the_schema_and_the_gaps() {
    let folder = Folder::new("json", "type User {\n  name String @default(\"a\")\n  low Int\n  @@check(low > 1)\n}\n");
    let input = folder.run(&["json-schema", "User"]);
    assert_eq!(input.code, 0);
    assert!(input.stdout.contains("\"required\":[\"low\"]") && input.stdout.ends_with("}\n"), "{}", input.stdout);
    assert!(input.stderr.starts_with("User: the JSON Schema does not have `@@check`: "), "{}", input.stderr);
    assert!(folder.run(&["json-schema", "User", "--output-mode"]).stdout.contains("\"required\":[\"name\",\"low\"]"));
    assert_eq!(folder.run(&["json-schema", "Users"]), failed("no type `Users`; the types are `User`\n"));
}

#[test]
fn wrong_arguments_show_the_help() {
    let folder = Folder::new("arguments", SCHEMA);
    for (arguments, text) in [
        (&["generate", "--all"][..], "unknown option `--all`"),
        (&["make"], "unknown command `make`"),
        (&["json-schema"], "`json-schema` takes the name of a type"),
        (&["json-schema", "User", "--check"], "`--check` is an option of `generate`"),
        (&["generate", "--output-mode"], "`--output-mode` is an option of `json-schema`"),
        (&["generate", "--openapi"], "`--openapi` is an option of `json-schema`"),
        (&[], "a command is required"),
    ] {
        let out = folder.run(arguments);
        assert_eq!((out.code, out.stderr.lines().next()), (2, Some(text)));
    }
    assert!(super::run("tool", &["--help".into()]).stdout.starts_with("usage: tool generate"));
}

#[test]
fn a_hook_needs_the_module_of_each_language_with_an_output() {
    let folder = Folder::new("hooks", "type User {\n  name String @hook(\"noName\")\n}\n");
    let settings = |text: &str| fs::write(folder.0.join("vali.toml"), format!("schema = \"a.prisma\"\n{text}")).unwrap();
    settings("python.output = \"a.py\"\n");
    assert_eq!(folder.run(&["generate"]), failed("a.prisma:2:15: the hook `noName`: the setting `python.hooks` is required: the module that has its function\n"));
    settings("python = {output = \"a.py\", hooks = \"b\"}\ntypescript.output = \"a.ts\"\n");
    assert_eq!(folder.run(&["generate"]), failed("a.prisma:2:15: the hook `noName`: the setting `typescript.hooks` is required: the module that has its function\n"));
    settings("python = {output = \"a.py\", hooks = \"b\"}\ntypescript = {output = \"a.ts\", hooks = \"./b.js\"}\n");
    assert_eq!(folder.run(&["generate"]), printed("a.py: is written\na.ts: is written\n"));
    // No module is there, so both commands read only the schema.
    assert_eq!(folder.run(&["generate", "--check"]), printed("a.py: is up to date\na.ts: is up to date\n"));
    assert_eq!(folder.run(&["json-schema", "User"]).stderr, "User.name: the JSON Schema does not have `@hook`: JSON Schema calls no function: `noName`\n");
}

#[test]
fn json_schema_adds_the_openapi_discriminator_on_request() {
    let folder = Folder::new("openapi", "type Cat {\n  kind \"cat\"\n}\ntype Dog {\n  kind \"dog\"\n}\ntype Pet = Cat | Dog\n");
    assert!(!folder.run(&["json-schema", "Pet"]).stdout.contains("discriminator"));
    assert!(folder.run(&["json-schema", "Pet", "--openapi"]).stdout.contains("\"discriminator\":{\"propertyName\":\"kind\","));
}

#[test]
fn json_schema_writes_the_draft_of_the_target() {
    let folder = Folder::new("target", "type A {\n  n Int\n}\n");
    let with = |target| folder.run(&["json-schema", "A", "--target", target]);
    assert!(with("draft-07").stdout.contains(r##""allOf":[{"$ref":"#/definitions/A"}]"##));
    assert!(with("draft-2020-12").stdout.contains(r##""$ref":"#/$defs/A""##));
    let wrong = with("openapi-3.0");
    assert_eq!(wrong.code, 2);
    assert!(wrong.stderr.contains("unknown target `openapi-3.0`; the targets are `draft-2020-12` and `draft-07`"), "{}", wrong.stderr);
}
