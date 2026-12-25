use crate::{json, parse, Options, TypeKind};

fn error(source: &str) -> String {
    match parse(source) {
        Ok(schema) => panic!("{source}: no error, {schema:?}"),
        Err(e) => format!("{}: {}", e.pos, e.msg),
    }
}

/// The names of the fields of a type.
fn names(source: &str, name: &str) -> String {
    let schema = parse(source).unwrap_or_else(|e| panic!("{source}: {}: {}", e.pos, e.msg));
    match &schema.find(name).unwrap().kind {
        TypeKind::Object(fields) => fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(" "),
        other => panic!("{other:?}"),
    }
}

/// The path and the message of each issue; nothing for a good value.
fn issues(source: &str, name: &str, json: &str) -> Vec<String> {
    let schema = parse(source).unwrap_or_else(|e| panic!("{source}: {}: {}", e.pos, e.msg));
    let issues = schema.check(schema.id(name).unwrap(), json::read(json.as_bytes()).unwrap(), Options::default()).err().unwrap_or_default();
    issues.iter().map(|issue| format!("{:?} {}", issue.path, issue.message)).collect()
}

const BASE: &str = "type Base {\n a Int @default(1)\n b Int @range(min: 1)\n @@check(a < b, \"order\")\n}\n";

#[test]
fn a_spread_copies_the_fields_before_the_own_ones() {
    assert_eq!(names("type A {\n x Int\n ...C\n y Int\n ...B\n}\ntype B {\n b Int\n}\ntype C {\n c Int\n ...B\n}", "A"), "b c x y");
    // A replaced field is an own field.
    assert_eq!(names(&format!("{BASE}type A {{\n x Int\n a Int\n ...Base\n}}"), "A"), "b x a");
}

#[test]
fn a_spread_copies_rules_defaults_and_checks() {
    let source = format!("{BASE}type Middle {{\n ...Base\n}}\ntype A {{\n ...Middle\n c Int\n @@check(b < c, \"own\")\n}}");
    assert!(issues(&source, "A", r#"{"b": 2, "c": 3}"#).is_empty());
    assert_eq!(issues(&source, "A", r#"{"b": 1, "c": 1}"#), ["[] order", "[] own"]);
    assert_eq!(issues(&source, "A", r#"{"b": 0, "c": 1}"#), [r#"[Key("b")] must be 1 or more"#]);
    let copied = "type B {\n x Int @check(x > y, \"field\")\n y Int\n}\n";
    assert_eq!(issues(&format!("{copied}type A {{\n ...B\n}}"), "A", r#"{"x": 1, "y": 1}"#), [r#"[Key("x")] field"#]);
    // The own field takes the place of the field and its `@check`.
    assert!(issues(&format!("{copied}type A {{\n ...B\n x Int\n}}"), "A", r#"{"x": 1, "y": 1}"#).is_empty());
}

#[test]
fn a_spread_does_not_copy_extra_and_mode() {
    let source = "type B {\n x Int\n @@extra(forbid)\n @@mode(lax)\n}\ntype A {\n ...B\n}";
    assert!(issues(source, "B", r#"{"x": "1"}"#).is_empty());
    assert_eq!(issues(source, "A", r#"{"x": "1"}"#), [r#"[Key("x")] must be a whole number in 32 bits"#]);
    assert!(issues(source, "A", r#"{"x": 1, "y": 1}"#).is_empty());
}

#[test]
fn a_copied_check_reads_the_field_that_replaces_another() {
    let source = format!("{BASE}type A {{\n ...Base\n b Float\n}}");
    assert_eq!(issues(&source, "A", r#"{"b": 0.5}"#), ["[] order"]);
    assert!(issues(&source, "A", r#"{"b": 1.5}"#).is_empty());
    assert_eq!(error(&format!("{BASE}type A {{\n x Int\n ...Base\n b String\n}}")), "8:2: type A: the spread `...Base`: `@@check(a < b)`: type mismatch: cannot compare Int with String");
    let role = "enum Role {\n admin\n guest\n}\ntype Base {\n role Role\n @@check(role == admin)\n}\ntype A {\n ...Base\n admin Role\n}";
    assert_eq!(error(role), "10:2: type A: the spread `...Base`: `@@check(role == admin)`: `admin` is an enum value there and a field of A; rename the field");
}

#[test]
fn a_field_of_two_spreads_needs_one_origin_or_an_own_field() {
    let two = "type B {\n x Int\n}\ntype C {\n x Int\n}\n";
    assert_eq!(error(&format!("{two}type A {{\n ...B\n ...C\n}}")), "9:2: type A: the field `x` comes from `...B` and from `...C`; declare it in the type to replace both");
    assert_eq!(names(&format!("{two}type A {{\n ...B\n ...C\n x String\n}}"), "A"), "x");
    let diamond = format!("{BASE}type B {{\n ...Base\n x Int\n}}\ntype C {{\n ...Base\n y Int\n}}\ntype A {{\n ...B\n ...C\n ...Base\n}}");
    assert_eq!(names(&diamond, "A"), "a b x y");
    assert_eq!(issues(&diamond, "A", r#"{"b": 1, "x": 1, "y": 1}"#), ["[] order"]);
}

#[test]
fn a_wrong_spread_is_an_error_at_its_line() {
    for (source, message) in [
        ("type A {\n x Int\n ...Nope\n}", "3:2: type A: unknown type `Nope`"),
        ("type A {\n ...Int\n}", "2:2: type A: `Int` is a scalar; a spread copies an object type"),
        ("enum E {\n a\n}\ntype A {\n ...E\n}", "5:2: type A: `E` is an enum; a spread copies an object type"),
        ("type L = \"a\" | \"b\"\ntype A {\n ...L\n}", "3:2: type A: `L` is a union; a spread copies an object type"),
        ("type A {\n x Int\n ...A\n}", "3:2: type A: the spreads have no end: A -> A"),
        ("type A {\n ...B\n}\ntype B {\n x Int\n ...C\n}\ntype C {\n ...B\n}", "6:2: type B: the spreads have no end: B -> C -> B"),
    ] {
        assert_eq!(error(source), message, "{source}");
    }
}

#[test]
fn a_shared_key_of_a_spread_is_an_error() {
    let base = "type B {\n x Int @alias(\"k\")\n}\n";
    assert_eq!(error(&format!("{base}type A {{\n ...B\n k Int\n}}")), "6:2: A.x: the alias \"k\" is also the name of `k`");
    assert_eq!(error(&format!("{base}type A {{\n ...B\n y Int @alias(\"k\")\n}}")), "6:8: A.y: the alias \"k\" is also the alias of `x`");
    assert_eq!(error(&format!("{base}type C {{\n y Int @alias(\"k\")\n}}\ntype A {{\n ...B\n ...C\n}}")), "9:2: A.y: the alias \"k\" is also the alias of `x`");
    assert!(issues(&format!("{base}type A {{\n ...B\n}}"), "A", r#"{"k": 1}"#).is_empty());
}

#[test]
fn a_copied_literal_can_be_the_discriminator() {
    let source = "type K {\n k \"a\"\n}\ntype A {\n ...K\n x Int\n}\ntype B {\n k \"b\"\n}\ntype U = A | B\ntype O {\n u U\n}";
    assert!(issues(source, "O", r#"{"u": {"k": "a", "x": 1}}"#).is_empty());
    assert_eq!(issues(source, "O", r#"{"u": {"k": "a"}}"#), [r#"[Key("u"), Key("x")] is required"#]);
}

#[test]
fn a_discriminator_is_not_optional_and_has_one_alias() {
    let union = |a: &str, b: &str| format!("type A {{\n k \"a\"{a}\n}}\ntype B {{\n k \"b\"{b}\n}}\ntype U = A | B");
    assert_eq!(error(&union("", " @optional")), "7:1: type U: a union needs a discriminator, a required field with a different string literal in each member; `k`: B.k has `@optional`");
    assert_eq!(error(&union("", " @alias(\"t\")")), "7:1: type U: a union needs a discriminator, a required field with a different string literal in each member; `k`: B.k has the key \"t\" and A.k has \"k\"");
}
