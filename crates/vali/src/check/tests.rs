use super::*;
use crate::{json, parse};
use bigdecimal::BigDecimal;
use chrono::{NaiveDate, NaiveTime};
use serde_json::Value as Json;

const CAT: &str = "type Cat {\n kind \"cat\"\n name String @length(1, 40)\n lives Int @range(0, 9) @default(9)\n}\n";
const PETS: &str = "type Cat {\n kind \"cat\"\n lives Int @range(0, 9)\n}\ntype Dog {\n kind \"dog\"\n name String @length(min: 1)\n}\ntype Pet = Cat | Dog\ntype Owner {\n pets Pet[] @length(1, 2)\n}\n";

fn run(types: &str, name: &str, json: &str, options: Options) -> Result<Value, Vec<Issue>> {
    let schema = parse(types).unwrap_or_else(|e| panic!("{types}: {}: {}", e.pos, e.msg));
    let now = "2026-01-31T23:30:00Z".parse().unwrap();
    schema.check_at(schema.id(name).unwrap(), json::read(json.as_bytes()).unwrap(), options, now)
}

fn show(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Int(n) => n.to_string(),
        Value::BigInt(n) => n.to_string(),
        Value::Float(n) => format!("{n:?}f"),
        Value::Decimal(n) => format!("{}m", n.to_plain_string()),
        Value::Boolean(b) => b.to_string(),
        Value::String(text) => format!("{text:?}"),
        Value::DateTime(at) => format!("DateTime {at:?}"),
        Value::Date(date) => format!("Date {date}"),
        Value::Time(time) => format!("Time {time}"),
        Value::Uuid(text) => format!("Uuid {text}"),
        Value::Duration(micros) => format!("Duration {micros}"),
        Value::Bytes(bytes) => format!("Bytes {bytes:?}"),
        Value::Json(json) => format!("Json {}", json.to_serde().unwrap()),
        Value::List(items) => format!("[{}]", items.iter().map(show).collect::<Vec<_>>().join(", ")),
        Value::Object(keys) => format!("{{{}}}", keys.iter().map(|(k, v)| format!("{k}: {}", show(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// `path code {parameters} message` of each issue.
fn show_issues(issues: &[Issue]) -> Vec<String> {
    issues.iter().map(|issue| {
        let path: Vec<_> = issue.path.iter().map(|part| match part {
            PathPart::Key(key) => key.clone(),
            PathPart::Index(i) => i.to_string(),
        }).collect();
        let parameters: Vec<_> = issue.parameters.iter().map(|(name, value)| format!("{name}: {}", show(value))).collect();
        format!("{} {} {{{}}} {}", path.join("."), issue.code, parameters.join(", "), issue.message)
    }).collect()
}

fn good(types: &str, name: &str, json: &str) -> String {
    match run(types, name, json, Options::default()) {
        Ok(value) => show(&value),
        Err(issues) => panic!("{json}: {:?}", show_issues(&issues)),
    }
}

fn bad(types: &str, name: &str, json: &str) -> Vec<String> {
    show_issues(&run(types, name, json, Options::default()).expect_err(json))
}

/// The value or the codes of the field `x`.
fn field(declaration: &str, json: &str) -> String {
    match run(&format!("type A {{\n x {declaration}\n}}"), "A", &format!("{{\"x\": {json}}}"), Options::default()) {
        Ok(Value::Object(keys)) => show(&keys[0].1),
        Ok(other) => panic!("{other:?}"),
        Err(issues) => issues.iter().map(|issue| issue.code.as_str()).collect::<Vec<_>>().join(" "),
    }
}

fn build_error(declaration: &str) -> String {
    match parse(&format!("enum Role {{\n admin\n guest\n}}\ntype B {{\n y Int\n}}\ntype A {{\n x {declaration}\n}}")) {
        Ok(schema) => panic!("{declaration}: no error, {schema:?}"),
        Err(e) => format!("{}: {}", e.pos, e.msg),
    }
}

#[test]
fn a_value_has_the_order_and_the_defaults_of_the_type() {
    assert_eq!(good(CAT, "Cat", r#"{"name": "Tom", "extra": 1, "kind": "cat"}"#), r#"{kind: "cat", name: "Tom", lives: 9}"#);
}

#[test]
fn each_wrong_part_is_an_issue_in_the_order_of_the_type() {
    let issues = run(CAT, "Cat", r#"{"lives": 12, "name": "", "kind": "cat"}"#, Options::default()).unwrap_err();
    assert_eq!(issues, [
        Issue {
            path: vec![PathPart::Key("name".into())],
            code: Code::Length,
            parameters: vec![("min", Value::BigInt(1)), ("max", Value::BigInt(40)), ("actual", Value::BigInt(0))],
            message: "must have from 1 to 40 characters, and has 0".into(),
        },
        Issue {
            path: vec![PathPart::Key("lives".into())],
            code: Code::Range,
            parameters: vec![("min", Value::Int(0)), ("max", Value::Int(9))],
            message: "must be from 0 to 9".into(),
        },
    ]);
    assert_eq!(bad(CAT, "Cat", r#"{"lives": "12", "name": 1, "kind": "dog"}"#), [
        r#"kind not_accepted {accepted: ["cat"]} must be "cat""#,
        r#"name type {expected: "String"} must be a string"#,
        r#"lives type {expected: "Int"} must be a whole number in 32 bits"#,
    ]);
    assert_eq!(bad(CAT, "Cat", "[]"), [r#" type {expected: "Object"} must be an object"#]);
    assert_eq!(bad(CAT, "Cat", "null"), [" null_not_allowed {} must not be null"]);
}

#[test]
fn each_scalar_reads_its_json_form_only() {
    type Case = (&'static str, &'static [(&'static str, &'static str)], &'static [&'static str]);
    let cases: &[Case] = &[
        ("Int", &[("2147483647", "2147483647"), ("-2147483648", "-2147483648"), ("-0", "0")], &["2147483648", "-2147483649", "1.0", "1e2", "\"1\"", "true"]),
        ("BigInt", &[("9223372036854775807", "9223372036854775807"), ("-9223372036854775808", "-9223372036854775808"), ("-0", "0")], &["9223372036854775808", "1.0", "\"1\""]),
        ("Float", &[("1", "1.0f"), ("1.5", "1.5f"), ("-1e3", "-1000.0f"), ("9007199254740993", "9007199254740992.0f"), ("1e-999", "0.0f")], &["1e999", "\"1.5\"", "\"NaN\"", "false"]),
        (
            "Decimal",
            &[("\"1.50\"", "1.50m"), ("\"-0.10\"", "-0.10m"), ("\"12345678901234567890.123456789\"", "12345678901234567890.123456789m"), ("7", "7m"), ("18446744073709551616", "18446744073709551616m"), ("1.50", "1.50m"), ("-0.1", "-0.1m"), ("1.5E+2", "150m")],
            &["1e1000", "1e0001", "\"1e2\"", "\"1.\"", "\".5\"", "\"+1\"", "\"NaN\"", "\"\"", "\"-\"", "true"],
        ),
        ("Boolean", &[("true", "true"), ("false", "false")], &["1", "0", "\"true\""]),
        ("String", &[("\"\"", "\"\""), ("\"é\"", "\"é\"")], &["1", "true", "[]", "{}"]),
        (
            "DateTime",
            &[("\"2026-01-31T09:30:00Z\"", "DateTime 2026-01-31T09:30:00Z"), ("\"2026-01-31T01:30:00.25+02:00\"", "DateTime 2026-01-30T23:30:00.250Z"), ("\"2026-01-31T09:30:00.1234569Z\"", "DateTime 2026-01-31T09:30:00.123456Z"), ("\"0001-01-01T00:00:00Z\"", "DateTime 0001-01-01T00:00:00Z")],
            &["\"2026-01-31T09:30:00\"", "\"2026-01-31\"", "\"2026-02-30T09:30:00Z\"", "\"2026-01-31T12:34:60Z\"", "\"2026-01-31T09:30:00−01:00\"", "\"0000-12-31T23:59:59Z\"", "\"0001-01-01T00:00:00+00:01\"", "\"9999-12-31T23:59:59-01:00\"", "1769851800"],
        ),
        ("Date", &[("\"2024-02-29\"", "Date 2024-02-29"), ("\"0001-01-01\"", "Date 0001-01-01"), ("\"9999-12-31\"", "Date 9999-12-31")], &["\"0000-12-31\"", "\"2026-02-29\"", "\"2024-1-5\"", "\"2024-01-05T00:00:00Z\"", "\"20240105\"", "\"+024-01-05\"", "\" 024-01-05\"", "20240105"]),
        (
            "Time",
            &[("\"09:30:00\"", "Time 09:30:00"), ("\"23:59:59.000001\"", "Time 23:59:59.000001"), ("\"09:30:00.5\"", "Time 09:30:00.500"), ("\"09:30:00.1234569\"", "Time 09:30:00.123456")],
            &["\"1:2:3\"", "\"09:30\"", "\"24:00:00\"", "\"23:59:60\"", "\"09:30:00.\"", "\"09:30:00.1234567x\"", "\"09:30:00Z\"", "\"09:30:00+01:00\"", "\"09:30:00.5+01\""],
        ),
        (
            "Uuid",
            &[("\"550E8400-e29b-41d4-A716-446655440000\"", "Uuid 550e8400-e29b-41d4-a716-446655440000")],
            &["\"550e8400e29b41d4a716446655440000\"", "\"{550e8400-e29b-41d4-a716-446655440000}\"", "\"550e8400-e29b-41d4-a716-44665544000g\"", "\"550e8400e-29b-41d4-a716-446655440000\""],
        ),
        ("Duration", &[("\"1 01:02:03.5\"", "Duration 90123500000"), ("\"PT1H30M\"", "Duration 5400000000")], &["\"1:2\"", "\"P1D\"", "90"]),
        ("Bytes", &[("\"aGk=\"", "Bytes [104, 105]"), ("\"\"", "Bytes []")], &["\"aGk\"", "\"a-_=\"", "\"h i\"", "[104]"]),
        ("Json", &[("{\"b\": [1, null]}", "Json {\"b\":[1,null]}"), ("1.5", "Json 1.5"), ("\"a\"", "Json \"a\"")], &[]),
    ];
    assert_eq!(cases.len(), 13);
    for (scalar, accepted, refused) in cases {
        for (json, value) in *accepted {
            assert_eq!(field(scalar, json), *value, "{scalar} {json}");
        }
        for json in *refused {
            assert_eq!(field(scalar, json), "type", "{scalar} {json}");
        }
        assert_eq!(field(scalar, "null"), "null_not_allowed", "{scalar}");
        assert_eq!(field(&format!("{scalar}?"), "null"), "null", "{scalar}");
    }
}

#[test]
fn a_decimal_has_at_most_1000_digits() {
    let text = |whole: usize, fraction: usize| format!("\"-{}.{}\"", "9".repeat(whole), "9".repeat(fraction));
    assert!(field("Decimal", &text(500, 500)).ends_with('m'));
    for json in [text(500, 501), text(1_000_000, 1)] {
        assert_eq!(field("Decimal", &json), "type");
        assert_eq!(field("Decimal", json.trim_matches('"')), "type");
    }
    // The limit is on the text without an exponent, so the text of each value is again a value.
    for (json, is_good) in [("1e999", true), ("12e999", false), ("1e-999", true), ("1.5e-999", false), ("0e999", true), ("0.0e-999", false)] {
        assert_eq!(field("Decimal", json) != "type", is_good, "{json}");
    }
}

#[test]
fn an_absent_key_and_a_null_are_different() {
    let types = "type A {\n a Int\n b Int?\n c Int? @default(3)\n d Int[]?\n}";
    assert_eq!(bad(types, "A", "{}"), ["a required {} is required", "b required {} is required", "d required {} is required"]);
    assert_eq!(good(types, "A", r#"{"a": 1, "b": null, "c": null, "d": null}"#), "{a: 1, b: null, c: null, d: null}");
    assert_eq!(bad(types, "A", r#"{"a": null, "b": 1, "d": [1, null]}"#), ["a null_not_allowed {} must not be null", "d.1 null_not_allowed {} must not be null"]);
}

#[test]
fn an_enum_and_a_type_of_literals_accept_their_texts() {
    let types = "enum Role {\n admin\n guest\n}\ntype Status = \"on\" | \"off\"\ntype A {\n role Role\n status Status\n}";
    assert_eq!(good(types, "A", r#"{"role": "guest", "status": "on"}"#), r#"{role: "guest", status: "on"}"#);
    assert_eq!(bad(types, "A", r#"{"role": "Admin", "status": 1}"#), [
        r#"role not_accepted {accepted: ["admin", "guest"]} must be one of "admin", "guest""#,
        r#"status not_accepted {accepted: ["on", "off"]} must be one of "on", "off""#,
    ]);
    assert_eq!(good(types, "Role", "\"admin\""), "\"admin\"");
}

#[test]
fn a_union_checks_the_member_of_the_discriminator_only() {
    let owner = |pets: &str| format!("{{\"pets\": {pets}}}");
    let many = PETS.replace("(1, 2)", "(1, 5)");
    assert_eq!(good(PETS, "Owner", &owner(r#"[{"kind": "dog", "name": "Rex"}, {"lives": 1, "kind": "cat"}]"#)), r#"{pets: [{kind: "dog", name: "Rex"}, {kind: "cat", lives: 1}]}"#);
    let unknown = r#"kind discriminator {accepted: ["cat", "dog"]} must be one of "cat", "dog""#;
    assert_eq!(bad(&many, "Owner", &owner(r#"[{"kind": "dog", "lives": 99}, {"kind": "cow"}, {}, {"kind": 1}, 5]"#)), [
        "pets.0.name required {} is required".into(),
        format!("pets.1.{unknown}"),
        format!("pets.2.{unknown}"),
        format!("pets.3.{unknown}"),
        r#"pets.4 type {expected: "Object"} must be an object"#.into(),
    ]);
    assert_eq!(good(&format!("{CAT}type One = Cat"), "One", r#"{"kind": "cat", "name": "Tom"}"#), r#"{kind: "cat", name: "Tom", lives: 9}"#);
}

#[test]
fn the_count_of_a_list_comes_before_its_items() {
    let types = "type A {\n x Int[] @length(2, 3) @range(min: 1)\n}";
    let above = |count| [format!("x length {{min: 2, max: 3, actual: {count}}} must have from 2 to 3 items, and has {count}")];
    let below = "x length {min: 2, max: 3, actual: 1} must have from 2 to 3 items, and has 1".to_string();
    for item in ["\"a\"", "null", "0"] {
        for count in [5, 5000] {
            assert_eq!(bad(types, "A", &format!(r#"{{"x": [{}]}}"#, vec![item; count].join(","))), above(count));
        }
    }
    assert_eq!(bad(types, "A", r#"{"x": ["a"]}"#), [below.clone(), r#"x.0 type {expected: "Int"} must be a whole number in 32 bits"#.into()]);
    assert_eq!(bad(types, "A", r#"{"x": [0]}"#), [below, "x.0 range {min: 1} must be 1 or more".into()]);
    let shape = Options { shape_only: true, ..Default::default() };
    assert_eq!(run(types, "A", r#"{"x": [0, 0, 0, 0]}"#, shape).map(|v| show(&v)), Ok("{x: [0, 0, 0, 0]}".into()));
    assert_eq!(run(types, "A", r#"{"x": [1, 1, 1, "a", "b"]}"#, shape).unwrap_err().len(), 2);
}

#[test]
fn the_schema_gives_the_extra_of_a_type_that_does_not_write_it() {
    let types = "type Loose {\n a Int\n @@extra(ignore)\n}\ntype Plain {\n a Int\n}\ntype A {\n loose Loose\n plain Plain\n @@extra(forbid)\n}";
    let json = r#"{"loose": {"a": 1, "x": 1}, "plain": {"a": 1, "x": 1}, "x": 1}"#;
    let paths = |schema: Schema| {
        let id = schema.id("A").unwrap();
        let issues = schema.check(id, json::read(json.as_bytes()).unwrap(), Options::default()).unwrap_err();
        issues.iter().map(|issue| issue.path.len()).collect::<Vec<_>>()
    };
    let schema = parse(types).unwrap();
    assert_eq!(paths(schema.clone()), [1]);
    assert_eq!(paths(schema.with_extra(Extra::Forbid)), [2, 1]);
}

#[test]
fn the_shape_option_drops_an_extra_key() {
    let shape = Options { shape_only: true, ..Default::default() };
    let types = "type A {\n a Int @alias(\"b\") @default(1)\n @@extra(forbid)\n}";
    assert_eq!(run(types, "A", r#"{"b": 2, "x": 1}"#, shape).map(|v| show(&v)), Ok("{a: 2}".into()));
    assert_eq!(run(types, "A", r#"{"a": 2, "x": 1}"#, shape).unwrap_err().iter().map(|issue| issue.path.len()).collect::<Vec<_>>(), [1]);
}

#[test]
fn a_rule_of_a_list_runs_when_only_a_part_below_an_item_is_wrong() {
    let dog = r#"{"kind": "dog", "name": ""}"#;
    let length = "0.name length {min: 1, actual: 0} must have 1 character or more, and has 0";
    assert_eq!(bad(PETS, "Owner", &format!("{{\"pets\": [{dog}]}}")), [format!("pets.{length}")]);
    let three = bad(PETS, "Owner", r#"{"pets": [{"kind": "dog"}, {"kind": "dog", "name": "a"}, {"kind": "dog", "name": "a"}]}"#);
    assert_eq!(three, ["pets length {min: 1, max: 2, actual: 3} must have from 1 to 2 items, and has 3"]);
}

#[test]
fn a_recursive_type_reports_the_full_path() {
    let types = "type Node {\n id Int @range(min: 1)\n next Node[]\n}";
    assert_eq!(good(types, "Node", r#"{"id": 1, "next": [{"id": 2, "next": []}]}"#), "{id: 1, next: [{id: 2, next: []}]}");
    assert_eq!(bad(types, "Node", r#"{"id": 1, "next": [{"id": 2, "next": [{"id": 0, "next": []}]}]}"#), ["next.0.next.0.id range {min: 1} must be 1 or more"]);
}

#[test]
fn a_deep_value_is_one_issue() {
    let schema = parse("type Node {\n next Node?\n}\ntype Any {\n x Json\n}").unwrap();
    let nodes = |levels| (0..levels).fold(Json::Null, |inner, _| serde_json::json!({"next": inner}));
    let lists = |levels| (0..levels).fold(Json::Null, |inner, _| Json::Array(vec![inner]));
    let check = |name: &str, input: Json| schema.check(schema.id(name).unwrap(), input.into(), Options::default());
    assert!(check("Node", nodes(128)).is_ok());
    assert!(check("Any", serde_json::json!({"x": lists(127)})).is_ok());
    for (name, input) in [("Node", nodes(129)), ("Node", nodes(400)), ("Any", lists(100_000)), ("Any", serde_json::json!({"x": lists(128)})), ("Any", serde_json::json!({"x": 1, "extra": lists(128)}))] {
        assert_eq!(show_issues(&check(name, input).unwrap_err()), [" depth {max: 128} must have 128 levels of objects and lists or fewer"], "{name}");
    }
}

#[test]
fn length_counts_characters_bytes_and_items() {
    for (declaration, json, out) in [
        ("String @length(2, 3)", "\"éé\"", "\"éé\""),
        ("String @length(2, 3)", "\"👍🏽a\"", "\"👍🏽a\""),
        ("String @length(2, 3)", "\"a\"", "length"),
        ("String @length(2, 3)", "\"abcd\"", "length"),
        ("String @length(max: 1)", "\"\"", "\"\""),
        ("String @length(max: 1)", "\"ab\"", "length"),
        ("String @length(min: 1)", "\"\"", "length"),
        ("String @length(max: 3, min: 3)", "\"abc\"", "\"abc\""),
        ("Bytes @length(max: 2)", "\"aGk=\"", "Bytes [104, 105]"),
        ("Bytes @length(max: 1)", "\"aGk=\"", "length"),
        ("String[] @length(max: 1)", "[\"long text\"]", "[\"long text\"]"),
        ("String[] @length(max: 1)", "[\"\", \"\"]", "length"),
        ("Json[] @length(max: 1)", "[1, 2]", "length"),
        ("String? @length(min: 1)", "null", "null"),
    ] {
        assert_eq!(field(declaration, json), out, "{declaration} {json}");
    }
}

#[test]
fn range_includes_both_ends() {
    for (declaration, json, out) in [
        ("Int @range(-5, 9)", "-5", "-5"),
        ("Int @range(-5, 9)", "9", "9"),
        ("Int @range(-5, 9)", "-6", "range"),
        ("Int @range(-5, 9)", "10", "range"),
        ("Int @range(max: 9)", "-100", "-100"),
        ("BigInt @range(min: 9007199254740993)", "9007199254740992", "range"),
        ("BigInt @range(min: 9007199254740993)", "9007199254740993", "9007199254740993"),
        ("Float @range(0.5, 1)", "0.5", "0.5f"),
        ("Float @range(0.5, 1)", "1.01", "range"),
        ("Decimal @range(0.10, 99.99)", "\"0.1\"", "0.1m"),
        ("Decimal @range(0.10, 99.99)", "\"99.990000000000000000001\"", "range"),
        ("Int[] @range(0, 9)", "[1, 10, 2, 11]", "range range"),
        ("Int[] @range(0, 9)", "[1, \"a\", 11]", "type"),
        ("Int? @range(0, 9)", "null", "null"),
    ] {
        assert_eq!(field(declaration, json), out, "{declaration} {json}");
    }
    let types = "type A {\n x Decimal[] @range(max: 1.50)\n}";
    assert_eq!(bad(types, "A", r#"{"x": ["1.5", "1.51"]}"#), ["x.1 range {max: 1.50m} must be 1.50 or less"]);
}

#[test]
fn pattern_is_found_anywhere() {
    let types = "type A {\n x String @pattern(\"\\\\d+\")\n y String[] @pattern(\"^[a-z]+$\")\n}";
    assert_eq!(good(types, "A", r#"{"x": "ab12cd", "y": ["a"]}"#), r#"{x: "ab12cd", y: ["a"]}"#);
    assert_eq!(bad(types, "A", r#"{"x": "ab", "y": ["a", "A1"]}"#), [
        r#"x pattern {pattern: "\\d+"} must match the pattern `\d+`"#,
        r#"y.1 pattern {pattern: "^[a-z]+$"} must match the pattern `^[a-z]+$`"#,
    ]);
    assert_eq!(field("String @pattern(\"b\") @length(max: 1)", "\"aa\""), "length pattern");
}

#[test]
fn a_default_fills_an_absent_key() {
    let types = "enum Role {\n admin\n guest\n}\ntype Status = \"on\" | \"off\"\ntype A {\n a Int @default(-1)\n b BigInt @default(9223372036854775807)\n c Float @default(1.5)\n d Decimal @default(1.50)\n e Boolean @default(true)\n f String @default(\"hi\")\n g DateTime @default(now())\n h Date @default(now())\n i Time @default(\"09:30:00\")\n j Role @default(guest)\n k Status @default(\"off\")\n l String[] @default([])\n m \"x\" @default(\"x\")\n n Date @default(\"2024-02-29\")\n o Duration @default(\"PT1M\")\n p Bytes @default(\"aGk=\")\n q Decimal @default(\"0.10\")\n r Uuid @default(\"550E8400-E29B-41D4-A716-446655440000\")\n s Role[] @default([])\n}";
    assert_eq!(good(types, "A", "{}"), r#"{a: -1, b: 9223372036854775807, c: 1.5f, d: 1.50m, e: true, f: "hi", g: DateTime 2026-01-31T23:30:00Z, h: Date 2026-01-31, i: Time 09:30:00, j: "guest", k: "off", l: [], m: "x", n: Date 2024-02-29, o: Duration 60000000, p: Bytes [104, 105], q: 0.10m, r: Uuid 550e8400-e29b-41d4-a716-446655440000, s: []}"#);
    assert_eq!(field("Int @default(1)", "null"), "null_not_allowed");
    assert_eq!(good("enum E {\n true\n false\n}\ntype A {\n x E @default(true)\n}", "A", "{}"), "{x: \"true\"}");
}

#[test]
fn the_shape_option_skips_the_rules_only() {
    let shape = Options { shape_only: true, ..Default::default() };
    let types = "type A {\n a String @length(min: 3)\n b Int[] @length(max: 1) @range(max: 1)\n c String @pattern(\"x\") @default(\"x\")\n}";
    assert_eq!(run(types, "A", r#"{"a": "", "b": [1, 2]}"#, shape).map(|v| show(&v)), Ok(r#"{a: "", b: [1, 2], c: "x"}"#.into()));
    let issues = run(types, "A", r#"{"b": null, "c": 1}"#, shape).unwrap_err();
    assert_eq!(issues.iter().map(|issue| issue.code).collect::<Vec<_>>(), [Code::Required, Code::NullNotAllowed, Code::Type]);
    assert_eq!(run(PETS, "Pet", r#"{"kind": "cow"}"#, shape).unwrap_err()[0].code, Code::Discriminator);
}

#[test]
fn no_issue_holds_the_input() {
    let types = format!("{PETS}enum Role {{\n admin\n}}\ntype A {{\n a String @length(max: 2)\n b String @pattern(\"^x$\")\n c Role\n d Pet\n e \"lit\"\n{}}}",
        ["Int", "BigInt", "Float", "Decimal", "Boolean", "DateTime", "Date", "Time", "Uuid", "Duration", "Bytes", "Int[]", "Owner"].iter().enumerate().map(|(i, s)| format!(" s{i} {s}\n")).collect::<String>());
    let mut input: serde_json::Map<String, Json> = ["a", "b", "c", "e"].map(|key| (key.to_string(), "SECRET!".into())).into_iter().collect();
    input.extend((0..13).map(|i| (format!("s{i}"), "SECRET!".into())));
    input.insert("d".into(), serde_json::json!({"kind": "SECRET!", "SECRET!": 1}));
    let issues = run(&types, "A", &Json::Object(input).to_string(), Options::default()).unwrap_err();
    assert_eq!(issues.len(), 18);
    assert!(!format!("{issues:?}").contains("SECRET"), "{issues:?}");
    let checked = run("type A {\n x String @check(x == \"a\")\n y Int\n @@check(y < 5)\n}", "A", r#"{"x": "SECRET", "y": 987654}"#, Options::default()).unwrap_err();
    assert_eq!(checked.len(), 2);
    assert!(!format!("{checked:?}").contains("SECRET") && !format!("{checked:?}").contains("987654"));
    let number = run("type A {\n x Int @range(max: 5)\n}", "A", r#"{"x": 987654}"#, Options::default()).unwrap_err();
    assert!(!format!("{number:?}").contains("987654"));
}

#[test]
fn a_check_stops_after_the_last_issue_that_a_result_can_have() {
    let types = "type A {\n x Int[]\n y String[] @length(min: 0) @pattern(\"^a$\")\n z Int\n @@extra(forbid)\n}";
    let many = |item: &str, count: usize| vec![item; count].join(",");
    let paths = |json: &str| bad(types, "A", json);
    let wrong = paths(&format!(r#"{{"x": [{}], "y": [], "w": 1}}"#, many("null", MAX_ISSUES + 5)));
    assert_eq!((wrong.len(), wrong.last().unwrap().as_str()), (MAX_ISSUES, "x.999 null_not_allowed {} must not be null"));
    let rules = paths(&format!(r#"{{"x": [], "y": [{}], "z": 1}}"#, many("\"b\"", MAX_ISSUES + 5)));
    assert_eq!(rules.len(), MAX_ISSUES);
    let extra: String = (0..MAX_ISSUES + 5).map(|i| format!(r#", "e{i}": 1"#)).collect();
    assert_eq!(paths(&format!(r#"{{"x": [], "y": [], "z": 1{extra}}}"#)).len(), MAX_ISSUES);
    assert_eq!(paths(&format!(r#"{{"x": [{}], "y": [], "z": 1}}"#, many("null", MAX_ISSUES - 1))).len(), MAX_ISSUES - 1);
}

#[test]
fn the_codes_are_stable() {
    let codes = Code::ALL.map(Code::as_str);
    assert_eq!(codes, ["required", "null_not_allowed", "type", "not_accepted", "discriminator", "length", "range", "pattern", "depth", "size", "check", "extra", "json"]);
    // A new code fails to compile here until it is in the list above.
    for code in Code::ALL {
        match code {
            Code::Required | Code::NullNotAllowed | Code::Type | Code::NotAccepted | Code::Discriminator | Code::Length | Code::Range | Code::Pattern | Code::Depth | Code::Size | Code::Check | Code::Extra | Code::Json => {}
        }
    }
}

#[test]
fn a_schema_is_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Schema>();
}

#[test]
fn a_wrong_rule_is_a_build_error() {
    for (declaration, message) in [
        ("Int @length(1, 2)", "9:8: A.x: `@length` is only for a `String`, a `Bytes`, a list or a map"),
        ("String @range(1, 2)", "9:11: A.x: `@range` is only for an `Int`, a `BigInt`, a `Float`, a `Decimal` or a list of them"),
        ("B @range(1, 2)", "9:6: A.x: `@range` is only for an `Int`, a `BigInt`, a `Float`, a `Decimal` or a list of them"),
        ("Int @pattern(\"a\")", "9:8: A.x: `@pattern` is only for a `String` or a list of them"),
        ("String @length(3, 2)", "9:11: A.x: the minimum of `@length` is above the maximum"),
        ("Decimal @range(max: 1.1, min: 1.2)", "9:12: A.x: the minimum of `@range` is above the maximum"),
        ("Int @range(1, 2) @range(1, 2)", "9:21: A.x: `@range` is written twice"),
        ("Int @default(1) @default(1)", "9:20: A.x: `@default` is written twice"),
        ("String @length(size: 2)", "9:19: A.x: `@length` has no argument `size`; it has `min` and `max`"),
        ("String @length(1, 2, max: 3)", "9:25: A.x: `max` of `@length` is written twice"),
        ("String @length(1)", "9:11: A.x: `@length` takes two ends, or one by name: `@length(1, 40)`, `@length(max: 40)`"),
        ("String @length()", "9:11: A.x: `@length` takes two ends, or one by name: `@length(1, 40)`, `@length(max: 40)`"),
        ("String @length(-1, 2)", "9:19: A.x: an end of `@length` must be a whole number from 0 to 4294967295"),
        ("Int @range(max: 2.5)", "9:20: A.x: an end of `@range` must be a whole number in 32 bits"),
        ("Int @range(0, 2147483648)", "9:18: A.x: an end of `@range` must be a whole number in 32 bits"),
        ("String @pattern(\"(\")", "9:20: A.x: bad pattern: unclosed group"),
        ("String @pattern(\"a{99999}{99999}\")", "9:20: A.x: bad pattern: Compiled regex exceeds size limit of 10485760 bytes."),
        ("String @pattern(1)", "9:11: A.x: `@pattern` takes one string: `@pattern(\"^[a-z]+$\")`"),
        ("String @pattern(\"a\", \"b\")", "9:11: A.x: `@pattern` takes one string: `@pattern(\"^[a-z]+$\")`"),
    ] {
        assert_eq!(build_error(declaration), message, "{declaration}");
    }
}

#[test]
fn a_wrong_default_is_a_build_error() {
    for (declaration, message) in [
        ("Int @range(0, 9) @default(12)", "9:30: A.x: the default does not pass `@range`: it must be from 0 to 9"),
        ("String @default(\"\") @length(min: 1)", "9:20: A.x: the default does not pass `@length`: it must have 1 character or more, and has 0"),
        ("String[] @default([]) @length(min: 1)", "9:22: A.x: the default does not pass `@length`: it must have 1 item or more, and has 0"),
        ("Int @default(\"1\")", "9:17: A.x: the default must be a whole number in 32 bits"),
        ("Int @default(now())", "9:17: A.x: the default must be a whole number in 32 bits"),
        ("Int? @default(null)", "9:18: A.x: the default must be a whole number in 32 bits"),
        ("DateTime @default(\"2026-01-31\")", "9:22: A.x: the default must be a date and time with an offset, such as 2026-01-31T09:30:00Z"),
        ("Date @default(now(1))", "9:18: A.x: the default must be a date, YYYY-MM-DD"),
        ("Date[] @default(now())", "9:20: A.x: the default must be `[]`"),
        ("Role @default(owner)", "9:18: A.x: the default must be a value of the enum `Role`"),
        ("Role @default(\"admin\")", "9:18: A.x: the default must be a value of the enum `Role`"),
        ("\"a\" @default(\"b\")", "9:17: A.x: the default must be \"a\""),
        ("Int[] @default([1])", "9:19: A.x: the default must be `[]`"),
        ("Json @default(1)", "9:9: A.x: a `Json` field takes no default"),
        ("B @default(1)", "9:6: A.x: a field with an object type takes no default"),
        ("Int @default()", "9:8: A.x: `@default` takes one value"),
        ("Int @default(1, 2)", "9:8: A.x: `@default` takes one value"),
    ] {
        assert_eq!(build_error(declaration), message, "{declaration}");
    }
}

fn lax(declaration: &str, json: &str) -> String {
    field(&format!("{declaration}\n @@mode(lax)"), json)
}

#[test]
fn an_optional_key_can_be_absent() {
    let types = "type A {\n x Int @optional\n y Int? @optional\n z Int?\n @@check(x == null | x > 1, \"small\")\n}";
    assert_eq!(good(types, "A", r#"{"z": 1}"#), "{z: 1}");
    assert_eq!(good(types, "A", r#"{"x": 2, "y": null, "z": null}"#), "{x: 2, y: null, z: null}");
    assert_eq!(bad(types, "A", r#"{"x": null}"#), ["x null_not_allowed {} must not be null", "z required {} is required"]);
    assert_eq!(bad(types, "A", r#"{"x": 1, "z": 1}"#), [r#" check {expression: "x == null | x > 1", fields: ["x"]} small"#]);
    // An end of a recursive type.
    assert_eq!(good("type A {\n a A @optional\n}", "A", r#"{"a": {"a": {}}}"#), "{a: {a: {}}}");
    // The check of an absent field runs, and reads a null.
    assert_eq!(bad("type A {\n x Int @optional @check(x != null, \"needed\")\n}", "A", "{}"), [r#"x check {expression: "x != null", fields: ["x"]} needed"#]);
    assert_eq!(good("type A {\n x Int @optional @check(x > 1)\n}", "A", "{}"), "{}");
}

#[test]
fn an_alias_is_the_key_in_the_input_and_in_a_path() {
    let types = "type B {\n at Int @alias(\"the_at\") @range(min: 1) @check(at < 9, \"big\")\n}\ntype A {\n items B[] @alias(\"rows\")\n @@extra(forbid)\n}";
    assert_eq!(good(types, "A", r#"{"rows": [{"the_at": 1}]}"#), "{items: [{at: 1}]}");
    let paths = |json| bad(types, "A", json).iter().map(|issue| issue.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>();
    assert_eq!(paths(r#"{"rows": [{"the_at": 0}, {"the_at": 9}, {"at": 1}]}"#), ["rows.0.the_at range", "rows.1.the_at check", "rows.2.the_at required", "rows.2.at extra"]);
    assert_eq!(paths(r#"{"items": []}"#), ["rows required", "items extra"]);
}

#[test]
fn an_alias_of_the_discriminator_selects_the_member() {
    let types = "type Cat {\n kind \"cat\" @alias(\"type\")\n}\ntype Dog {\n kind \"dog\" @alias(\"type\")\n}\ntype Pet = Cat | Dog\ntype A {\n pet Pet\n}";
    assert_eq!(good(types, "A", r#"{"pet": {"type": "dog"}}"#), r#"{pet: {kind: "dog"}}"#);
    for json in [r#"{"pet": {"type": "cow"}}"#, r#"{"pet": {"kind": "dog"}}"#] {
        assert!(bad(types, "A", json)[0].starts_with("pet.type discriminator "), "{json}");
    }
}

#[test]
fn a_type_can_forbid_an_extra_key() {
    let types = "type B {\n y Int\n}\ntype A {\n x Int\n b B @optional\n @@extra(forbid)\n @@check(x > 1, \"small\")\n}\ntype C {\n x Int\n @@extra(ignore)\n}";
    assert_eq!(bad(types, "A", r#"{"p": 1, "q": null, "x": "a"}"#)[1..], ["p extra {} is not a key of the type", "q extra {} is not a key of the type"]);
    let codes = |json| bad(types, "A", json).iter().map(|issue| issue.split(' ').take(2).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>();
    // After the fields and before a `@@check`.
    assert_eq!(codes(r#"{"p": 1, "x": 0}"#), ["p extra", " check"]);
    // The own keys only.
    assert_eq!(good(types, "A", r#"{"b": {"y": 1, "z": 2}, "x": 2}"#), "{x: 2, b: {y: 1}}");
    assert_eq!(good(types, "C", r#"{"p": 1, "x": 2}"#), "{x: 2}");
    let shape = run(types, "A", r#"{"p": 1, "x": 0}"#, Options { shape_only: true, ..Default::default() });
    assert_eq!(shape.map(|v| show(&v)), Ok("{x: 0}".into()));
}

#[test]
fn trim_and_lower_run_before_the_rules() {
    for (declaration, json, value) in [
        ("String @trim", r#"" \u00a0 A b\u3000\n""#, r#""A b""#),
        ("String @lower", r#"" \u00c9A ""#, "\" \u{e9}a \""),
        ("String @lower @pattern(\"^[a-z]+$\") @trim @length(1, 2)", r#""  AB ""#, r#""ab""#),
        ("String @trim @length(min: 1)", r#""  ""#, "length"),
        ("String[] @trim @lower @length(max: 2) @pattern(\"^[a-z]$\")", r#"[" A", "b "]"#, r#"["a", "b"]"#),
        ("String? @trim", "null", "null"),
        ("String @trim @check(x == \"a\")", r#"" a ""#, r#""a""#),
    ] {
        assert_eq!(field(declaration, json), value, "{declaration}");
    }
    let shape = run("type A {\n x String @trim @lower\n}", "A", r#"{"x": " A "}"#, Options { shape_only: true, ..Default::default() });
    assert_eq!(show(&shape.unwrap()), r#"{x: " A "}"#);
}

#[test]
fn a_wrong_shape_attribute_is_a_build_error() {
    for (declaration, message) in [
        ("Int @optional(1)", "9:8: A.x: `@optional` takes no arguments"),
        ("Int @optional @optional", "9:18: A.x: `@optional` is written twice"),
        ("Int @optional @default(1)", "9:8: A.x: `@optional` has no use with `@default`, which already fills an absent key"),
        ("Int @alias", "9:8: A.x: `@alias` takes one string that is not empty: `@alias(\"created_at\")`"),
        ("Int @alias(\"\")", "9:8: A.x: `@alias` takes one string that is not empty: `@alias(\"created_at\")`"),
        ("Int @alias(y)", "9:8: A.x: `@alias` takes one string that is not empty: `@alias(\"created_at\")`"),
        ("Int @alias(\"a\") @alias(\"b\")", "9:20: A.x: `@alias` is written twice"),
        ("Int @alias(\"y\")\n y Int", "9:8: A.x: the alias \"y\" is also the name of `y`"),
        ("Int @alias(\"y\")\n y Int @alias(\"x\")", "9:8: A.x: the alias \"y\" is also the name of `y`"),
        ("Int @alias(\"y\")\n y Int @alias(\"z\")", "9:8: A.x: the alias \"y\" is also the name of `y`"),
        ("Int @alias(\"k\")\n y Int @alias(\"k\")", "10:8: A.y: the alias \"k\" is also the alias of `x`"),
        ("Int @trim", "9:8: A.x: `@trim` is only for a `String` or a list of them"),
        ("Role @lower", "9:9: A.x: `@lower` is only for a `String` or a list of them"),
        ("String @trim(1)", "9:11: A.x: `@trim` takes no arguments"),
        ("String @lower @lower", "9:18: A.x: `@lower` is written twice"),
        ("String @trim @default(\" a\")", "9:26: A.x: `@trim` or `@lower` would change the default; write \"a\""),
        ("String @default(\"A\") @lower", "9:20: A.x: `@trim` or `@lower` would change the default; write \"a\""),
        ("Int @extra(forbid)", "9:8: A.x: write `@@extra` on its own line in an object type"),
        ("Int @mode(lax)", "9:8: A.x: write `@@mode` on its own line in an object type"),
        ("Int\n @@extra(drop)", "10:2: type A: write `@@extra(forbid)`, `@@extra(ignore)` or `@@extra(allow)`"),
        ("Int\n @@extra", "10:2: type A: write `@@extra(forbid)`, `@@extra(ignore)` or `@@extra(allow)`"),
        ("Int\n @@extra(forbid)\n @@extra(ignore)", "11:2: type A: `@@extra` is written twice"),
        ("Int\n @@mode(\"lax\")", "10:2: type A: write `@@mode(lax)` or `@@mode(strict)`"),
        ("Int\n @@mode(lax, strict)", "10:2: type A: write `@@mode(lax)` or `@@mode(strict)`"),
        ("Int\n @@mode(lax)\n @@mode(lax)", "11:2: type A: `@@mode` is written twice"),
        ("Int\n @@trim", "10:2: type A: `@trim` is only for a field of an object type"),
    ] {
        assert_eq!(build_error(declaration), message, "{declaration}");
    }
}

/// Each cell of the mode table: the type, the JSON, and the value or the code in each mode.
#[test]
fn each_scalar_in_both_modes() {
    for (ty, json, strict, in_lax) in [
        ("Int", "5", "5", "5"),
        ("Int", r#"" -5 ""#, "type", "-5"),
        ("Int", r#""+5""#, "type", "5"),
        ("Int", "1.0", "type", "1"),
        ("Int", "1.5", "type", "type"),
        ("Int", r#""1.0""#, "type", "type"),
        ("Int", r#""""#, "type", "type"),
        ("Int", r#""2147483648""#, "type", "type"),
        ("Int", "2147483648.0", "type", "type"),
        ("Int", "true", "type", "type"),
        ("BigInt", r#""9223372036854775807""#, "type", "9223372036854775807"),
        ("BigInt", "-1000000000000.0", "type", "-1000000000000"),
        ("BigInt", "4503599627370496.0", "type", "4503599627370496"),
        ("BigInt", "9223372036854775807.0", "type", "9223372036854775807"),
        ("BigInt", "9223372036854775808.0", "type", "type"),
        ("Float", "1.5", "1.5f", "1.5f"),
        ("Float", r#"" 1.5e2 ""#, "type", "150.0f"),
        ("Float", r#""+1.5""#, "type", "type"),
        ("Float", r#""NaN""#, "type", "type"),
        ("Float", r#""1e999""#, "type", "type"),
        ("Decimal", r#""1.50""#, "1.50m", "1.50m"),
        ("Decimal", "0.1", "0.1m", "0.1m"),
        ("Decimal", "1.0", "1.0m", "1.0m"),
        ("Decimal", "9007199254740993.0", "9007199254740993.0m", "9007199254740993.0m"),
        ("Decimal", "1e-7", "0.0000001m", "0.0000001m"),
        ("Decimal", "123456789012345678901234567890", "123456789012345678901234567890m", "123456789012345678901234567890m"),
        ("Decimal", r#"" 1.5E+3 ""#, "type", "1500m"),
        ("Decimal", r#""1e-999""#, "type", &format!("0.{}1m", "0".repeat(998))),
        ("Decimal", r#""1e1000""#, "type", "type"),
        ("Boolean", "true", "true", "true"),
        ("Boolean", r#"" TRUE ""#, "type", "true"),
        ("Boolean", r#""1""#, "type", "true"),
        ("Boolean", r#""Yes""#, "type", "true"),
        ("Boolean", r#""on""#, "type", "true"),
        ("Boolean", r#""False""#, "type", "false"),
        ("Boolean", r#""0""#, "type", "false"),
        ("Boolean", r#""no""#, "type", "false"),
        ("Boolean", r#""OFF""#, "type", "false"),
        ("Boolean", r#""t""#, "type", "type"),
        ("Boolean", "1", "type", "true"),
        ("Boolean", "0", "type", "false"),
        ("Boolean", "2", "type", "type"),
        ("DateTime", r#""2026-01-31T10:00:00+01:00""#, "DateTime 2026-01-31T09:00:00Z", "DateTime 2026-01-31T09:00:00Z"),
        ("DateTime", r#""2026-01-31 10:00:00+01:00""#, "type", "DateTime 2026-01-31T09:00:00Z"),
        ("DateTime", r#"" 2026-01-31T10:00:00 ""#, "type", "DateTime 2026-01-31T10:00:00Z"),
        ("DateTime", r#""2026-01-31 10:00:00.5""#, "type", "DateTime 2026-01-31T10:00:00.500Z"),
        ("DateTime", r#""2026-01-31""#, "type", "type"),
        ("DateTime", "1", "type", "type"),
        ("Date", r#""2026-01-31""#, "Date 2026-01-31", "Date 2026-01-31"),
        ("Date", r#""2026-01-31T00:00:00Z""#, "type", "Date 2026-01-31"),
        ("Date", r#""2026-01-31 02:00:00+02:00""#, "type", "Date 2026-01-31"),
        ("Date", r#""2026-01-31T00:00:00+02:00""#, "type", "type"),
        ("Date", r#""2026-01-31T00:00:00.0000001Z""#, "type", "type"),
        ("Time", r#""10:30:01""#, "Time 10:30:01", "Time 10:30:01"),
        ("Time", r#""10:30""#, "type", "Time 10:30:00"),
        ("Date", r#"" 2026-01-31 ""#, "type", "Date 2026-01-31"),
        ("Time", r#"" 10:30:01 ""#, "type", "Time 10:30:01"),
        ("Time", r#""1:30""#, "type", "type"),
        ("Duration", "90", "type", "Duration 90000000"),
        ("Duration", "-1.5", "type", "Duration -1500000"),
        ("Duration", "0.0000001", "type", "type"),
        ("Duration", "1e300", "type", "type"),
        ("Duration", r#""00:01:30""#, "Duration 90000000", "Duration 90000000"),
        ("Duration", r#""PT1M30S""#, "Duration 90000000", "Duration 90000000"),
        ("Duration", r#"" 00:01:30 ""#, "type", "Duration 90000000"),
        ("Duration", r#""1  00:01:30""#, "type", "type"),
        ("Duration", r#""90""#, "type", "type"),
        ("Uuid", r#""a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11""#, "Uuid a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11", "Uuid a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        ("Uuid", r#""A0EEBC999C0B4EF8BB6D6BB9BD380A11""#, "type", "Uuid a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        ("Uuid", r#"" a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11 ""#, "type", "Uuid a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        ("Uuid", r#""A0EEBC999C0B4EF8BB6D6BB9BD380A1-""#, "type", "type"),
        ("Bytes", r#""+/8=""#, "Bytes [251, 255]", "Bytes [251, 255]"),
        ("Bytes", r#""-_8""#, "type", "Bytes [251, 255]"),
        ("Bytes", r#""+/8""#, "type", "Bytes [251, 255]"),
        ("Bytes", r#"" +/8= ""#, "type", "Bytes [251, 255]"),
        ("Bytes", r#""+_8""#, "type", "type"),
        ("Bytes", r#""YQ==""#, "Bytes [97]", "Bytes [97]"),
        ("Bytes", r#""YQ""#, "type", "Bytes [97]"),
        ("Bytes", r#""YQ=""#, "type", "type"),
        ("Bytes", r#""-_8=""#, "type", "Bytes [251, 255]"),
        ("Bytes", r#""-w=""#, "type", "type"),
        ("String", r#"" a ""#, r#"" a ""#, r#"" a ""#),
        ("String", "1", "type", "type"),
        ("Json", r#"" 1 ""#, r#"Json " 1 ""#, r#"Json " 1 ""#),
        ("\"a\"", r#"" a""#, "not_accepted", "not_accepted"),
        ("Int[]", r#"["1"]"#, "type", "[1]"),
        ("Int[]", r#""1""#, "type", "type"),
        ("Int?", "null", "null", "null"),
        ("Int?", r#""""#, "type", "type"),
        ("Int", "null", "null_not_allowed", "null_not_allowed"),
    ] {
        assert_eq!(field(ty, json), strict, "strict {ty} {json}");
        assert_eq!(lax(ty, json), in_lax, "lax {ty} {json}");
    }
    let long = "1".repeat(1_001);
    assert_eq!(lax("Decimal", &format!("\"{long}\"")), "type");
    assert_eq!(lax("Decimal", &format!("\" {long} \"")), "type");
    let types = "enum E {\n a\n}\ntype A {\n e E\n o O\n}\ntype O {\n s String\n}";
    for mode in [Mode::Strict, Mode::Lax] {
        let read = |json| run(types, "A", json, Options { mode: Some(mode), ..Default::default() });
        assert_eq!(show(&read(r#"{"e": "a", "o": {"s": " "}}"#).unwrap()), r#"{e: "a", o: {s: " "}}"#);
        assert_eq!(read(r#"{"e": " a", "o": "{}"}"#).unwrap_err().iter().map(|issue| issue.code).collect::<Vec<_>>(), [Code::NotAccepted, Code::Type]);
    }
}

#[test]
fn the_mode_comes_from_the_call_the_type_the_object_around_it_and_the_host() {
    let types = "type Free {\n x Int\n}\ntype Strict {\n x Int\n f Free\n @@mode(strict)\n}\ntype Lax {\n x Int\n f Free\n s Strict @optional\n y Int\n @@mode(lax)\n}\ntype P {\n k \"p\"\n x Int\n}\ntype Q {\n k \"q\"\n x Int\n @@mode(strict)\n}\ntype U = P | Q\ntype Items {\n us U[]\n @@mode(lax)\n}";
    let paths = |name: &str, json: &str, host: Mode, call: Option<Mode>| {
        let schema = parse(types).unwrap().with_mode(host);
        let options = Options { mode: call, ..Default::default() };
        match schema.check(schema.id(name).unwrap(), json::read(json.as_bytes()).unwrap(), options) {
            Ok(_) => vec![],
            Err(issues) => show_issues(&issues).iter().map(|issue| issue.split(' ').next().unwrap().to_string()).collect(),
        }
    };
    let none: [&str; 0] = [];
    let (free, strict) = (r#"{"x": "1"}"#, r#"{"x": "1", "f": {"x": "1"}}"#);
    let nested = r#"{"x": "1", "f": {"x": "1"}, "s": {"x": "1", "f": {"x": "1"}}, "y": "1"}"#;
    assert_eq!(paths("Free", free, Mode::Strict, None), ["x"]);
    assert_eq!(paths("Free", free, Mode::Lax, None), none);
    assert_eq!(paths("Free", free, Mode::Lax, Some(Mode::Strict)), ["x"]);
    assert_eq!(paths("Strict", strict, Mode::Lax, None), ["x", "f.x"]);
    // `y` after a strict object is lax again.
    assert_eq!(paths("Lax", nested, Mode::Strict, None), ["s.x", "s.f.x"]);
    assert_eq!(paths("Lax", nested, Mode::Strict, Some(Mode::Lax)), none);
    assert_eq!(paths("Lax", nested, Mode::Lax, Some(Mode::Strict)), ["x", "f.x", "s.x", "s.f.x", "y"]);
    assert_eq!(paths("Items", r#"{"us": [{"k": "p", "x": "1"}, {"k": "q", "x": "1"}, {"k": "p", "x": "1"}]}"#, Mode::Strict, None), ["us.1.x"]);
}

#[test]
fn an_unknown_key_has_the_place_of_the_input() {
    let types = "type A {\n a Int\n @@extra(forbid)\n}";
    assert_eq!(bad(types, "A", r#"{"z": 1, "a": "x", "b": 2, "m": 3}"#).iter().map(|issue| &issue[..issue.find(' ').unwrap()]).collect::<Vec<_>>(), ["a", "z", "b", "m"]);
}

#[test]
fn a_json_field_keeps_the_digits_and_the_order_of_the_keys() {
    let text = r#"{"z": 1.50, "a": [100000000000000000000, 1E+2]}"#;
    let Value::Object(keys) = run("type A {\n x Json\n}", "A", &format!("{{\"x\": {text}}}"), Options::default()).unwrap() else { panic!() };
    assert_eq!(keys[0].1, Value::Json(json::read(text.as_bytes()).unwrap().into()));
}

/// The result of a field `x` for a scalar that the host already has, which is the same in both modes.
fn typed(ty: &str, value: Value) -> String {
    let schema = parse(&format!("enum E {{\n a\n}}\ntype O {{\n k \"o\"\n}}\ntype U = O\ntype A {{\n x {ty}\n}}")).unwrap();
    let [strict, lax] = [Mode::Strict, Mode::Lax].map(|mode| {
        let input = Tree::Object(vec![("x".into(), Tree::Scalar(value.clone()))]);
        match schema.check(schema.id("A").unwrap(), input, Options { mode: Some(mode), ..Default::default() }) {
            Ok(Value::Object(keys)) => show(&keys[0].1),
            Ok(other) => panic!("{other:?}"),
            Err(issues) => issues.iter().map(|issue| issue.code.as_str()).collect::<Vec<_>>().join(" "),
        }
    });
    assert_eq!(strict, lax, "{ty} {value:?}");
    strict
}

#[test]
fn a_typed_scalar_passes_for_its_own_type_only() {
    let date = NaiveDate::from_ymd_opt(2026, 1, 31).unwrap();
    let time = NaiveTime::from_hms_nano_opt(9, 30, 0, 1_999).unwrap();
    let values = [
        ("Int", Value::Int(1), "1"),
        ("BigInt", Value::BigInt(1), "1"),
        ("Float", Value::Float(1.5), "1.5f"),
        ("Decimal", Value::Decimal("1.50".parse().unwrap()), "1.50m"),
        ("Boolean", Value::Boolean(true), "true"),
        ("String", Value::String(" a ".into()), "\" a \""),
        ("DateTime", Value::DateTime(date.and_time(time).and_utc()), "DateTime 2026-01-31T09:30:00.000001Z"),
        ("Date", Value::Date(date), "Date 2026-01-31"),
        ("Time", Value::Time(time), "Time 09:30:00.000001"),
        ("Duration", Value::Duration(-1), "Duration -1"),
        ("Uuid", Value::Uuid("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11".into()), "Uuid a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11"),
        ("Bytes", Value::Bytes(vec![1]), "Bytes [1]"),
    ];
    for (ty, value, out) in &values {
        assert_eq!(typed(ty, value.clone()), *out);
        for (other, wrong, _) in &values {
            if ty != other {
                assert_eq!(typed(ty, wrong.clone()), "type", "{ty} {wrong:?}");
            }
        }
        assert_eq!(typed("Json", value.clone()), "type");
        assert_eq!(typed("O", value.clone()), "type");
        assert_eq!(typed("U", value.clone()), "type");
        assert_eq!(typed(&format!("{ty}[]"), value.clone()), "type");
    }
    assert_eq!(typed("Int?", Value::Null), "null");
    assert_eq!(typed("Int", Value::Null), "null_not_allowed");
    assert_eq!(typed("E", Value::String("a".into())), "\"a\"");
    assert_eq!(typed("\"a\"", Value::String("b".into())), "not_accepted");
}

#[test]
fn a_typed_scalar_has_the_limits_of_its_text() {
    let year = |year| NaiveDate::from_ymd_opt(year, 1, 1).unwrap();
    let leap = NaiveTime::from_hms_milli_opt(23, 59, 59, 1_500).unwrap();
    for (ty, value) in [
        ("Float", Value::Float(f64::NAN)),
        ("Float", Value::Float(f64::INFINITY)),
        ("Decimal", Value::Decimal(BigDecimal::new(1.into(), 1_000))),
        ("Decimal", Value::Decimal(BigDecimal::new(1.into(), i64::MIN))),
        ("Date", Value::Date(year(0))),
        ("Date", Value::Date(year(10_000))),
        ("DateTime", Value::DateTime(year(10_000).and_time(NaiveTime::MIN).and_utc())),
        ("DateTime", Value::DateTime(year(2_000).and_time(leap).and_utc())),
        ("Time", Value::Time(leap)),
        ("Uuid", Value::Uuid("x".into())),
        ("Json", Value::Json(Tree::Null.into())),
        ("Int[]", Value::List(vec![Value::Int(1)].into())),
        ("O", Value::Object(vec![("k".into(), Value::String("o".into()))].into())),
    ] {
        assert_eq!(typed(ty, value.clone()), "type", "{ty} {value:?}");
    }
}

/// `{"next": {"next": ...}}` with this many objects.
fn chain(levels: usize) -> Tree {
    (1..levels).fold(Tree::Object(vec![]), |inner, _| Tree::Object(vec![("next".into(), inner)]))
}

#[test]
fn a_default_list_counts_as_a_level() {
    let schema = parse("type A {\n next A? @optional\n tags Int[] @default([])\n bad Int @default(1)\n}").unwrap();
    let id = schema.id("A").unwrap();
    let value = schema.check(id, chain(MAX_DEPTH - 1), Options::default()).unwrap();
    assert!(json::write(&schema, id, &value).is_ok());
    let Tree::Object(mut keys) = chain(MAX_DEPTH) else { panic!() };
    keys.push(("bad".into(), Tree::Text("x".into())));
    // The limit is on the whole value, so no other issue has a use.
    assert_eq!(schema.check(id, Tree::Object(keys), Options::default()), Err(vec![Issue::depth()]));
}

#[test]
fn a_deep_value_of_a_host_is_the_depth_issue() {
    let schema = parse("type A {\n x Json\n}").unwrap();
    let id = schema.id("A").unwrap();
    let deep_tree = || (0..200_000).fold(Tree::Null, |inner, _| Tree::List(vec![inner]));
    let deep_value = || (0..200_000).fold(Value::Null, |inner, _| Value::List(vec![inner].into()));
    for input in [deep_tree(), Tree::Scalar(Value::Json(deep_tree().into())), Tree::Scalar(deep_value()), Tree::Scalar(Value::Object(vec![("k".into(), deep_value())].into()))] {
        let input = Tree::Object(vec![("x".into(), input)]);
        assert_eq!(schema.check(id, input, Options::default()), Err(vec![Issue::depth()]));
    }
    let deep = deep_tree();
    assert_eq!(deep.to_serde(), None);
    deep.dismantle();
}

const NAMED: &str = "type Sku = String @trim @pattern(\"^[A-Z]\") @length(max: 5)\ntype Tags = String[] @length(max: 2)\ntype Matrix = Float?[][][]\ntype Item {\n sku Sku @length(min: 3) @pattern(\"[0-9]$\")\n more Sku[] @length(max: 1) @optional\n grid Matrix @optional\n}\n";

#[test]
fn each_level_of_a_list_has_its_place_and_its_null() {
    assert_eq!(good(NAMED, "Matrix", "[[[1, null], []], []]"), "[[[1.0f, null], []], []]");
    assert_eq!(bad(NAMED, "Matrix", "[[[1, null, \"a\"], null], 2]"), [
        "0.0.2 type {expected: \"Float\"} must be a number",
        "0.1 null_not_allowed {} must not be null",
        "1 type {expected: \"List\"} must be a list",
    ]);
    assert_eq!(field("Int?[]", "[1, null]"), "[1, null]");
    assert_eq!(field("Int[]?", "null"), "null");
    assert_eq!(field("Int[]?", "[null]"), "null_not_allowed");
}

#[test]
fn a_named_type_is_checked_on_its_own() {
    assert_eq!(good(NAMED, "Sku", "\" A1 \""), "\"A1\"");
    assert_eq!(good(NAMED, "Tags", "[\"a\"]"), "[\"a\"]");
    assert_eq!(bad(NAMED, "Tags", "[\"a\", 1]"), ["1 type {expected: \"String\"} must be a string"]);
    assert_eq!(bad(NAMED, "Tags", "[\"a\", \"b\", \"c\"]"), [" length {max: 2, actual: 3} must have 2 items or fewer, and has 3"]);
    assert_eq!(bad(NAMED, "Tags", "null"), [" null_not_allowed {} must not be null"]);
}

#[test]
fn a_field_adds_its_rules_to_those_of_its_named_type() {
    assert_eq!(good(NAMED, "Item", r#"{"sku": " AB1 "}"#), "{sku: \"AB1\"}");
    // The rules of the type come first, and each one that fails is an issue.
    assert_eq!(bad(NAMED, "Item", r#"{"sku": "a", "more": ["b"]}"#), [
        "sku pattern {pattern: \"^[A-Z]\"} must match the pattern `^[A-Z]`",
        "sku length {min: 3, actual: 1} must have 3 characters or more, and has 1",
        "sku pattern {pattern: \"[0-9]$\"} must match the pattern `[0-9]$`",
        "more.0 pattern {pattern: \"^[A-Z]\"} must match the pattern `^[A-Z]`",
    ]);
}

#[test]
fn a_change_of_the_text_runs_before_each_rule() {
    let types = "type Low = String @lower\ntype Code = Low @pattern(\"^a\")\ntype A {\n x Code @trim @length(max: 1)\n}";
    assert_eq!(good(types, "A", r#"{"x": " A "}"#), "{x: \"a\"}");
}

#[test]
fn a_length_counts_the_outer_list_and_the_other_rules_apply_to_the_innermost_items() {
    let types = "type Row = Int[] @length(max: 2)\ntype A {\n x Row[] @length(max: 2) @range(max: 5)\n}";
    assert_eq!(good(types, "A", r#"{"x": [[1, 2]]}"#), "{x: [[1, 2]]}");
    assert_eq!(bad(types, "A", r#"{"x": [[1, 2, 3], [9]]}"#), [
        "x.0 length {max: 2, actual: 3} must have 2 items or fewer, and has 3",
        "x.1.0 range {max: 5} must be 5 or less",
    ]);
    assert_eq!(bad(types, "A", r#"{"x": [[], [], []]}"#), ["x length {max: 2, actual: 3} must have 2 items or fewer, and has 3"]);
}

#[test]
fn a_default_passes_the_rules_of_its_named_type() {
    let named = |ty: &str, field: &str| match parse(&format!("type T = {ty}\ntype A {{\n x T {field}\n}}")) {
        Ok(_) => "good".into(),
        Err(e) => e.msg,
    };
    assert_eq!(named("String @length(max: 2)", "@default(\"ab\")"), "good");
    assert_eq!(named("DateTime", "@default(now())"), "good");
    assert_eq!(named("Int[]", "@default([])"), "good");
    assert_eq!(named("String @length(max: 2)", "@default(\"abc\")"), "A.x: the default does not pass `@length`: it must have 2 characters or fewer, and has 3");
    assert_eq!(named("Int[] @length(min: 1)", "@default([])"), "A.x: the default does not pass `@length`: it must have 1 item or more, and has 0");
    assert_eq!(named("String @trim", "@default(\" a \")"), "A.x: `@trim` or `@lower` would change the default; write \"a\"");
}

#[test]
fn the_limit_of_the_depth_counts_each_level_of_a_named_type() {
    let marks = "[]".repeat(MAX_DEPTH + 1);
    let deep = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    let types = format!("type Deep = Int{marks}");
    run(&types, "Deep", &deep(MAX_DEPTH), Options::default()).unwrap();
    assert!(json::read(deep(MAX_DEPTH + 1).as_bytes()).is_err());
}

#[test]
fn a_map_has_free_keys_in_the_order_of_the_input() {
    let types = "type A {\n x Map<Int?>\n}\ntype B = Map<Map<Decimal[]>?>";
    assert_eq!(good(types, "A", r#"{"x": {"b": 1, "10": null, "": 3, "__proto__": 4, "a": 5}}"#), r#"{x: {b: 1, 10: null, : 3, __proto__: 4, a: 5}}"#);
    assert_eq!(good(types, "B", r#"{"p": {"q": [1, "2.50"]}, "r": null, "s": {}}"#), "{p: {q: [1m, 2.50m]}, r: null, s: {}}");
    assert_eq!(bad(types, "B", r#"{"p": {"q": [true, null]}, "r": 1, "s": {"t": null}}"#), [
        r#"p.q.0 type {expected: "Decimal"} must be a decimal number, or a string with one"#,
        "p.q.1 null_not_allowed {} must not be null",
        r#"r type {expected: "Object"} must be an object"#,
        "s.t null_not_allowed {} must not be null",
    ]);
    assert_eq!(bad(types, "A", r#"{"x": []}"#), [r#"x type {expected: "Object"} must be an object"#]);
    assert_eq!(bad(types, "A", r#"{"x": null}"#), ["x null_not_allowed {} must not be null"]);
    assert_eq!(bad(types, "A", "{}"), ["x required {} is required"]);
}

#[test]
fn the_count_of_a_map_comes_before_its_values() {
    let types = "type A {\n x Map<Int> @length(2, 3) @range(min: 1)\n}";
    let above = |count| [format!("x length {{min: 2, max: 3, actual: {count}}} must have from 2 to 3 entries, and has {count}")];
    let below = "x length {min: 2, max: 3, actual: 1} must have from 2 to 3 entries, and has 1".to_string();
    let entries = |count: usize| format!(r#"{{"x": {{{}}}}}"#, (0..count).map(|i| format!("\"k{i}\": \"a\"")).collect::<Vec<_>>().join(","));
    for count in [5, 5000] {
        assert_eq!(bad(types, "A", &entries(count)), above(count));
    }
    assert_eq!(bad(types, "A", r#"{"x": {"k": 0}}"#), [below, "x.k range {min: 1} must be 1 or more".into()]);
    let shape = Options { shape_only: true, ..Default::default() };
    assert_eq!(run(types, "A", r#"{"x": {"k": 0}}"#, shape).map(|v| show(&v)), Ok("{x: {k: 0}}".into()));
    assert_eq!(run(types, "A", &entries(4), shape).unwrap_err().len(), 4);
    assert_eq!(bad("type A = Map<String> @length(max: 1)", "A", r#"{"a": "", "b": ""}"#), ["length {max: 1, actual: 2} must have 1 entry or fewer, and has 2"].map(|text| format!(" {text}")));
}

#[test]
fn the_rules_of_a_map_apply_to_the_innermost_values() {
    let types = "type Name = String @trim\ntype A {\n x Map<Map<Name[]>> @length(max: 1) @pattern(\"^a\") @lower\n}";
    assert_eq!(good(types, "A", r#"{"x": {"K": {"L": [" AB "], "M": []}}}"#), r#"{x: {K: {L: ["ab"], M: []}}}"#);
    assert_eq!(bad(types, "A", r#"{"x": {"K": {"L": ["ab", "b"]}}}"#), ["x.K.L.1 pattern {pattern: \"^a\"} must match the pattern `^a`"]);
    // The rules of a named map run before the ones of the field.
    let named = "type Prices = Map<Int> @length(max: 2) @range(max: 9)\ntype A {\n x Prices @length(max: 1) @range(max: 5)\n}";
    assert_eq!(bad(named, "A", r#"{"x": {"a": 7}}"#), ["x.a range {max: 5} must be 5 or less"]);
    assert_eq!(bad(named, "A", r#"{"x": {"a": 1, "b": 1}}"#).len(), 1);
}

#[test]
fn a_map_of_a_host_can_hold_the_values_of_its_type() {
    let tree = |value: Value| Tree::Object(vec![("k".into(), Tree::Scalar(value))]);
    let schema = parse("type A = Map<BigInt>").unwrap();
    let id = schema.id("A").unwrap();
    assert_eq!(schema.check(id, tree(Value::BigInt(1)), Options::default()).map(|v| show(&v)), Ok("{k: 1}".into()));
    assert_eq!(show_issues(&schema.check(id, tree(Value::Boolean(true)), Options::default()).unwrap_err()).len(), 1);
}

#[test]
fn a_map_has_the_limits_of_the_depth_and_of_the_size() {
    let types = "type Tree {\n a Map<Tree>\n}\ntype A {\n x Map<Int> @default({})\n}";
    let schema = parse(types).unwrap();
    // Each object has a map, so the levels are a pair.
    let nested = |pairs: usize| {
        let object = |value: Tree| Tree::Object(vec![("a".into(), value)]);
        let input = (1..pairs).fold(object(Tree::Object(vec![])), |tree, _| object(object(tree)));
        schema.check(schema.id("Tree").unwrap(), input, Options::default())
    };
    assert!(nested(MAX_DEPTH / 2).is_ok());
    assert_eq!(nested(MAX_DEPTH / 2 + 1).unwrap_err()[0].code, Code::Depth);
    assert_eq!(good(types, "A", "{}"), "{x: {}}");
    let entries: Vec<_> = (0..100_000).map(|i| format!("\"k{i}\": {i}")).collect();
    let value = run(types, "A", &format!("{{\"x\": {{{}}}}}", entries.join(",")), Options::default()).unwrap();
    assert!(matches!(value, Value::Object(keys) if matches!(&keys[0].1, Value::Object(entries) if entries.len() == 100_000 && entries[99_999].1 == Value::Int(99_999))));
}

const OPEN: &str = "type A {\n a Int? @alias(\"b\") @optional\n c String[] @optional\n @@extra(allow)\n @@check(a != 9)\n}";

#[test]
fn a_type_can_keep_its_extra_keys() {
    let json = r#"{"z": [1, {"y": null}], "c": ["x"], "": 1.50, "n": null, "10": 1, "__proto__": "p"}"#;
    assert_eq!(good(OPEN, "A", json), r#"{c: ["x"], z: Json [1,{"y":null}], : Json 1.5, n: null, 10: Json 1, __proto__: Json "p"}"#);
    assert_eq!(good("type A {\n @@extra(allow)\n}", "A", r#"{"x": 1}"#), "{x: Json 1}");
    let shape = Options { shape_only: true, ..Default::default() };
    assert_eq!(run(OPEN, "A", r#"{"b": 9, "x": 1}"#, shape).map(|v| show(&v)), Ok("{a: 9, x: Json 1}".into()));
}

#[test]
fn a_kept_key_cannot_have_the_name_of_a_field() {
    for (json, options) in [(r#"{"a": 1}"#, Options::default()), (r#"{"a": 1, "b": 2}"#, Options::default()), (r#"{"a": 1}"#, Options { shape_only: true, ..Default::default() })] {
        assert_eq!(show_issues(&run(OPEN, "A", json, options).unwrap_err()), ["a extra {} is not a key of the type"]);
    }
    // After the fields and before a check.
    assert_eq!(bad(OPEN, "A", r#"{"a": 1, "c": 1, "b": 9}"#).iter().map(|issue| &issue[..2]).collect::<Vec<_>>(), ["c ", "a ", " c"]);
}

#[test]
fn a_kept_key_has_a_json_value() {
    let schema = parse(OPEN).unwrap();
    let input = |item| Tree::Object(vec![("x".into(), Tree::List(vec![item]))]);
    let issues = schema.check(schema.id("A").unwrap(), input(Tree::Scalar(Value::Bytes(vec![1]))), Options::default()).unwrap_err();
    assert_eq!(issues.iter().map(|issue| (issue.code, issue.path.len())).collect::<Vec<_>>(), [(Code::Type, 1)]);
}
