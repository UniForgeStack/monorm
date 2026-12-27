use serde_json::json;

use super::*;
use crate::{json as json_text, parse, parse_with, Options, Schema};

fn error(source: &str, imports: Imports) -> String {
    let e = parse_with(source, imports).unwrap_err();
    format!("{}: {}", e.pos, e.msg)
}

fn issues(schema: &Schema, text: &str) -> Vec<String> {
    let tree = json_text::read(text.as_bytes()).unwrap();
    let found = schema.check(schema.id("A").unwrap(), tree, Options::default());
    found.err().unwrap_or_default().into_iter().map(|issue| issue.message).collect()
}

#[test]
fn a_type_can_have_each_excluded_name() {
    for name in defaults() {
        let declared = format!("type {name} {{\n year Int\n}}\n");
        let twice = format!("1:1: {name} is declared twice; the other one is built in: use another name, or add `{name}` to `std.exclude` in the settings");
        for source in [&declared, &format!("enum {name} {{\n a\n}}"), &format!("type {name} = \"a\" | \"b\"")] {
            assert_eq!(error(source, Imports::default()), twice);
        }
        for imports in [Imports::without([name]).unwrap(), Imports::none()] {
            assert!(!imports.names().contains(&name));
            let field = if Scalar::from_name(name).is_some() { format!(" b std.{name} @optional\n") } else { String::new() };
            let source = format!("{declared}type A {{\n a {name}\n{field}}}");
            let schema = parse_with(&source, imports.clone()).unwrap();
            assert!(issues(&schema, r#"{"a": {"year": 1}}"#).is_empty(), "{name}");
            assert_eq!(issues(&schema, r#"{"a": 1}"#).len(), 1, "{name}");

            let used = match Scalar::from_name(name) {
                Some(_) => format!("type A {{\n a {name}\n}}"),
                None => format!("type A = {name}<B>"),
            };
            let what = if Scalar::from_name(name).is_some() { "2:4: A.a: unknown type" } else { "1:10: type A: unknown type operator" };
            assert_eq!(error(&used, imports), format!("{what} `{name}`; the settings exclude the built-in one: write `std.{name}`"));
        }
    }
}

#[test]
fn the_label_always_means_the_built_in_one() {
    let user = "type User {\n id Int\n at DateTime?\n}\n";
    for imports in [Imports::default(), Imports::none()] {
        let user = user.replace("DateTime", "std.DateTime");
        let source = format!("{user}type P = std.Partial<std.Omit<User, id>>\ntype Q = std.Pick<User, id>\ntype A {{\n p P\n q Q\n i std.Int\n}}");
        let schema = parse_with(&source, imports).unwrap();
        assert!(issues(&schema, r#"{"p": {}, "q": {"id": 1}, "i": 1}"#).is_empty());
    }
    // A declared type takes no `<`, so its name does not hide what is wrong.
    let source = "type Partial {\n x Int\n}\ntype A = Partial<Partial>";
    assert_eq!(error(source, Imports::none()), "4:10: type A: unknown type operator `Partial`; the settings exclude the built-in one: write `std.Partial`");
    assert!(parse_with(&source.replace("= Partial", "= std.Partial"), Imports::none()).is_ok());
}

#[test]
fn a_wrong_name_is_an_error_at_its_position() {
    let all = "the names are `BigInt`, `Int`, `Float`, `Boolean`, `String`, `DateTime`, `Date`, `Time`, `Duration`, `Uuid`, `Json`, `Decimal`, `Bytes`, `Partial`, `Omit`, `Pick`, `Map`";
    let apps = "a vali file has no apps, only `std.` for the built-in names";
    let b = "type B {\n x Int\n}\n";
    for (source, message) in [
        ("type A {\n x std.Set\n}", format!("2:4: A.x: unknown built-in name `std.Set`; {all}")),
        ("type A {\n x std.Unsupported\n}", format!("2:4: A.x: unknown built-in name `std.Unsupported`; {all}")),
        ("type A {\n x blog.Post\n}", format!("2:4: A.x: unknown label `blog` of `blog.Post`; {apps}")),
        ("type A {\n ...blog.Post\n}", format!("2:2: type A: unknown label `blog` of `blog.Post`; {apps}")),
        ("type A {\n ...std.Date\n}", "2:2: type A: `std.Date` is a scalar; a spread copies an object type".into()),
        ("type A = std.Date | std.Time", "1:10: type A: `std.Date` is a scalar; a member of a union is an object type or a string literal".into()),
        ("type A = std.Partial<std.Date>", "1:22: type A: `std.Date` is a scalar; a type operator takes an object type".into()),
        ("type A = std.Partial<Omit>", "1:22: type A: `Omit` is a type operator; a type operator takes an object type".into()),
        ("type A = blog.Partial<B>", format!("1:10: type A: unknown label `blog` of `blog.Partial`; {apps}")),
        ("type A = std.Date<B>", "1:10: type A: unknown type operator `std.Date`; the operators are `Partial`, `Omit`, `Pick`".into()),
        ("type A = std.Omit<B>", "1:10: type A: `std.Omit` takes a type and one or more fields: `std.Omit<User, id>`".into()),
        ("type A {\n x std.Partial\n}", "2:4: A.x: `std.Partial` is a type operator; it stands only in a `type` line: `type Name = std.Partial<...>`".into()),
    ] {
        assert_eq!(error(&format!("{source}\n{b}"), Imports::default()), message);
    }
    for name in ["Int", "BigInt", "Float", "Boolean", "String"] {
        assert_eq!(error(&format!("enum {name} {{\n a\n}}"), Imports::none()), format!("1:1: `{name}` is part of the language; use another name for the type"));
    }
}

#[test]
fn a_type_has_nothing_of_the_built_in_one() {
    let own = |field: &str| format!("type Date {{\n year Int\n}}\nenum Decimal {{\n long\n}}\ntype A {{\n {field}\n}}");
    let imports = || Imports::without(["Date", "Decimal"]).unwrap();
    for field in ["a Date @default(now())", "a Decimal @range(min: 0)", "a Date @check(a > \"2026-01-01\")"] {
        assert!(error(&own(field), imports()).starts_with("8:"), "{field}");
        let built_in = field.replacen(" D", " std.D", 1);
        // `now()` is for a `DateTime`.
        let built_in = if built_in.contains("now()") { "a std.DateTime @default(now())" } else { &built_in };
        parse_with(&own(built_in), imports()).unwrap();
    }
    assert!(parse_with(&own("a Decimal @default(long)"), imports()).is_ok());
}

#[test]
fn the_texts_have_the_plain_name() {
    let plain = parse("type A {\n a Date\n b Decimal\n}").unwrap();
    let labelled = parse_with("type A {\n a std.Date\n b std.Decimal\n}", Imports::none()).unwrap();
    let text = json!({"a": "x", "b": "y"}).to_string();
    assert_eq!(issues(&plain, &text), issues(&labelled, &text));
    assert_eq!(issues(&plain, &text).len(), 2);
}

#[test]
fn a_list_of_a_module_can_have_a_name_of_a_later_version() {
    assert_eq!(Imports::read(&["Date", "Later", "Pick"]).names(), ["Date", "Pick"]);
    assert_eq!(Imports::read::<&str>(&[]), Imports::none());
    let all = Imports::default();
    assert_eq!(Imports::read(all.names()), all);
}
