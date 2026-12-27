use crate::{json, parse, Extra, Mode, Options, Schema, TypeKind};

fn schema(source: &str) -> Schema {
    parse(source).unwrap_or_else(|e| panic!("{source}: {}: {}", e.pos, e.msg))
}

fn error(source: &str) -> String {
    match parse(source) {
        Ok(schema) => panic!("{source}: no error, {schema:?}"),
        Err(e) => format!("{}: {}", e.pos, e.msg),
    }
}

/// The fields of a type: `?` after the name for a nullable one, `~` for an optional one and `=` for a default.
fn fields(source: &str, name: &str) -> String {
    let schema = schema(source);
    let TypeKind::Object(fields) = &schema.find(name).unwrap().kind else { panic!("{name} is not an object type") };
    fields.iter().map(|f| {
        let mark = |on: bool, sign| if on { sign } else { "" };
        format!("{}{}{}{}", f.name, mark(f.nullable, "?"), mark(f.optional, "~"), mark(f.default.is_some(), "="))
    }).collect::<Vec<_>>().join(" ")
}

/// The path and the message of each issue; nothing for a good value.
fn issues(source: &str, name: &str, json: &str) -> Vec<String> {
    let schema = schema(source);
    let issues = schema.check(schema.id(name).unwrap(), json::read(json.as_bytes()).unwrap(), Options::default()).err().unwrap_or_default();
    issues.iter().map(|issue| format!("{:?} {}", issue.path, issue.message)).collect()
}

/// Seven lines, so the line of an operator after it is 8.
const USER: &str = "type User {\n id Int\n name String? @length(min: 2) @alias(\"n\")\n age Int @default(1)\n nick String @optional\n @@check(age < 9, \"young\")\n}\n";

#[test]
fn each_operator_gives_the_fields_of_the_target() {
    let of = |operator: &str| fields(&format!("{USER}type A = {operator}"), "A");
    assert_eq!(of("Partial<User>"), "id~ name?~ age~ nick~");
    assert_eq!(of("Omit<User, id, nick>"), "name? age=");
    // The order is that of the target.
    assert_eq!(of("Pick<User, nick, age, id>"), "id age= nick~");
    assert_eq!(of("Partial<Omit<User, id>>"), "name?~ age~ nick~");
    assert_eq!(of("Omit<Partial<User>, id>"), "name?~ age~ nick~");
    assert_eq!(of("Omit<Pick<User, id, age>, id>"), "age=");
    // The target does not change.
    assert_eq!(fields(&format!("{USER}type A = Partial<User>"), "User"), "id name? age= nick~");
}

#[test]
fn the_target_can_stand_later_and_have_spreads() {
    let source = format!("type B = Partial<A>\ntype A = Omit<Admin, id>\ntype Admin {{\n level Int\n ...User\n}}\n{USER}");
    assert_eq!(fields(&source, "B"), "name?~ age~ nick~ level~");
    assert_eq!(issues(&source, "B", r#"{"age": 9}"#), ["[] young"]);
}

#[test]
fn a_spread_copies_the_result_of_an_operator() {
    let source = format!("{USER}type Patch = Partial<Omit<User, id>>\ntype A {{\n id Int\n ...Patch\n age Int\n}}");
    assert_eq!(fields(&source, "A"), "name?~ nick~ id age");
    // The same field, but one of them is optional.
    let both = format!("{USER}type Patch = Partial<User>\ntype A {{\n ...User\n ...Patch\n}}");
    assert_eq!(error(&both), "11:2: type A: the field `id` comes from `...User` and from `...Patch`; declare it in the type to replace both");
    // Two operators that keep the field as it is have one origin.
    let same = format!("{USER}type P = Pick<User, id, age>\ntype Q = Omit<User, name>\ntype A {{\n ...P\n ...Q\n}}");
    assert_eq!(fields(&same, "A"), "id age= nick~");
}

#[test]
fn the_result_keeps_rules_aliases_and_checks() {
    let source = format!("{USER}type A = Partial<User>");
    assert!(issues(&source, "A", "{}").is_empty());
    assert!(issues(&source, "A", r#"{"n": null}"#).is_empty());
    assert_eq!(issues(&source, "A", r#"{"n": "x"}"#), [r#"[Key("n")] must have 2 characters or more, and has 1"#]);
    assert_eq!(issues(&source, "A", r#"{"id": null}"#), [r#"[Key("id")] must not be null"#]);
    // A check on an absent field has an unknown result and passes.
    assert_eq!(issues(&source, "A", r#"{"age": 9}"#), ["[] young"]);
}

#[test]
fn a_check_that_names_an_absent_field_of_a_partial_passes() {
    let source = "type B {\n x Int @check(x < y, \"field\")\n y Int\n @@check(x + y < 9, \"sum\")\n}\ntype A = Partial<B>";
    for json in ["{}", r#"{"x": 100}"#, r#"{"y": 100}"#] {
        assert!(issues(source, "A", json).is_empty(), "{json}");
    }
    assert_eq!(issues(source, "A", r#"{"x": 9, "y": 9}"#), [r#"[Key("x")] field"#, "[] sum"]);
}

#[test]
fn a_check_cannot_name_a_removed_field() {
    let base = "type B {\n x Int @check(x < y)\n y Int\n z Int\n @@check(x < z)\n}\n";
    let of = |operator: &str| error(&format!("{base}type A = {operator}"));
    assert_eq!(of("Omit<B, z>"), "7:18: type A: the target `B`: `@@check(x < z)` names the field `z`, which `Omit` removes");
    assert_eq!(of("Partial<Omit<B, z, y>>"), "7:29: type A: the target `B`: `@check(x < y)` names the field `y`, which `Omit` removes");
    assert_eq!(of("Pick<B, x, y>"), "7:10: type A: the target `B`: `@@check(x < z)` names the field `z`, which `Pick` removes");
    // The `@check` of a removed field goes away with it.
    let own = "type B {\n x Int @check(x < y)\n y Int\n}\ntype A = Omit<B, x>";
    assert_eq!(fields(own, "A"), "y");
    assert!(schema(own).find("A").unwrap().checks.is_empty());
}

#[test]
fn a_removed_field_does_not_become_an_enum_value() {
    let source = "enum Role {\n admin\n guest\n}\ntype B {\n role Role\n admin Role\n @@check(role == admin)\n}\ntype A = Omit<B, admin>";
    assert_eq!(error(source), "10:18: type A: the target `B`: `@@check(role == admin)` names the field `admin`, which `Omit` removes");
}

#[test]
fn the_result_keeps_extra_and_mode() {
    let source = "type C = Partial<A>\ntype A = Partial<Omit<B, y>>\ntype B {\n x Int\n y Int\n @@extra(forbid)\n @@mode(lax)\n}\ntype D = Partial<A>";
    for name in ["A", "C", "D"] {
        let schema = schema(source);
        let declared = schema.find(name).unwrap();
        assert_eq!((declared.extra, declared.mode), (Some(Extra::Forbid), Some(Mode::Lax)));
        assert!(issues(source, name, r#"{"x": "1"}"#).is_empty());
        assert_eq!(issues(source, name, r#"{"y": 1}"#).len(), 1);
    }
}

#[test]
fn the_result_keeps_the_hooks() {
    let source = "type B {\n x Int @hook(\"one\")\n y Int @hook(\"two\")\n @@hook(\"all\")\n}\ntype A = Omit<B, y>";
    let schema = schema(source);
    let a = schema.find("A").unwrap();
    assert_eq!(a.hooks.len(), 2);
    assert_eq!(schema.find("B").unwrap().hooks.len(), 3);
    let mut hooked = schema.check_with_hooks::<()>(schema.id("A").unwrap(), json::read(br#"{"x": 1}"#).unwrap(), Options::default());
    let ran: Vec<_> = std::iter::from_fn(|| hooked.next_call()).map(|call| (schema.hooks(call.id)[call.hook].name.as_str(), call.path.len())).collect();
    assert_eq!(ran, [("one", 1), ("all", 0)]);
    assert!(hooked.finish().is_ok());
}

#[test]
fn a_type_has_one_declaration() {
    let (object, operator) = ("type A {\n x Int\n}\n", "type A = Partial<B>\n");
    for (source, message) in [
        (format!("{object}{operator}"), "4:1: A is declared twice; the first declaration is at 1:1"),
        (format!("{operator}{object}"), "2:1: A is declared twice; the first declaration is at 1:1"),
        (format!("{operator}{operator}"), "2:1: A is declared twice; the first declaration is at 1:1"),
    ] {
        assert_eq!(error(&format!("{source}type B {{\n y Int\n}}")), message);
    }
}

#[test]
fn a_wrong_operator_is_an_error_at_its_position() {
    for (operator, message) in [
        ("Required<User>", "8:10: type A: unknown type operator `Required`; the operators are `Partial`, `Omit`, `Pick`"),
        ("Partial<partial<User>>", "8:18: type A: unknown type operator `partial`; the operators are `Partial`, `Omit`, `Pick`"),
        ("Partial<User, id>", "8:24: type A: `Partial` takes only a type: `Partial<User>`"),
        ("Omit<User>", "8:10: type A: `Omit` takes a type and one or more fields: `Omit<User, id>`"),
        ("Partial<Pick<User>>", "8:18: type A: `Pick` takes a type and one or more fields: `Pick<User, id>`"),
        ("Omit<User, id, x>", "8:25: type A: the target of `Omit` has no field `x`"),
        ("Pick<User, id, age, id>", "8:30: type A: `Pick` has the field `id` twice"),
        ("Pick<Omit<User, id>, id>", "8:31: type A: the target of `Pick` has no field `id`"),
    ] {
        assert_eq!(error(&format!("{USER}type A = {operator}")), message);
    }
}

#[test]
fn the_target_is_an_object_type() {
    let types = "enum E {\n a\n}\ntype B {\n x Int\n}\ntype C {\n y Int\n}\ntype U = B | C\ntype L = \"a\" | \"b\"\n";
    for (target, what) in [("E", "an enum"), ("U", "a union"), ("Int", ""), ("Nope", "")] {
        let message = error(&format!("{types}type A = Partial<{target}>"));
        assert!(message.starts_with("12:18: type A: "), "{message}");
        assert!(message.contains(what) && message.contains(target), "{message}");
    }
    assert_eq!(error(&format!("{types}type A = Partial<U>")), "12:18: type A: `U` is a union; a type operator takes an object type");
    assert_eq!(error(&format!("{types}type A = Partial<L>")), "12:18: type A: `L` is a union; a type operator takes an object type");
}

#[test]
fn a_cycle_is_an_error() {
    assert_eq!(error("type A = Partial<A>"), "1:18: type A: the type operators have no end: A -> A");
    assert_eq!(error("type A = Partial<B>\ntype B {\n ...A\n}"), "1:18: type A: the type operators have no end: A -> B -> A");
    // A field can go back to the type.
    let source = "type A {\n next A?\n}\ntype B = Partial<A>";
    assert!(issues(source, "B", r#"{"next": {"next": null}}"#).is_empty());
}

#[test]
fn a_type_with_the_name_of_an_operator_is_declared_twice() {
    for source in ["type Partial {\n x Int\n}", "enum Omit {\n a\n}", "type Pick = \"a\" | \"b\"", "type B {\n x Int\n}\ntype Pick = Omit<B, x>"] {
        let message = error(source);
        assert!(message.contains(" is declared twice; the other one is built in: "), "{message}");
    }
}

#[test]
fn a_union_takes_a_result_but_not_a_partial_discriminator() {
    let types = "type Cat {\n kind \"cat\"\n x Int\n}\ntype Dog {\n kind \"dog\"\n x Int\n}\n";
    let good = format!("{types}type C = Omit<Cat, x>\ntype Pet = C | Dog");
    assert!(issues(&good, "Pet", r#"{"kind": "cat"}"#).is_empty());
    let bad = format!("{types}type C = Partial<Cat>\ntype Pet = C | Dog");
    assert_eq!(error(&bad), "10:1: type Pet: a union needs a discriminator, a required field with a different string literal in each member; `kind`: C.kind has `@optional`");
}

#[test]
fn an_alias_and_a_name_of_a_removed_field_are_free() {
    let source = "type B {\n x Int @alias(\"y\")\n z Int\n}\ntype P = Omit<B, x>\ntype A {\n ...P\n y Int\n}";
    assert_eq!(fields(source, "A"), "z y");
}

#[test]
fn a_removed_field_is_an_extra_key_that_allow_keeps() {
    let source = "type B {\n x Int\n y Int @alias(\"why\")\n @@extra(allow)\n}\ntype A = Omit<B, y>\ntype C {\n ...B\n}";
    let kept = |name: &str| {
        let schema = schema(source);
        let id = schema.id(name).unwrap();
        let value = schema.check(id, json::read(br#"{"why": 2, "y": 3, "x": 1, "z": 4}"#).unwrap(), Options::default()).map_err(|issues| issues.len());
        value.map(|value| String::from_utf8(json::write(&schema, id, &value).unwrap()).unwrap())
    };
    assert_eq!(kept("A"), Ok(r#"{"x":1,"why":2,"y":3,"z":4}"#.into()));
    assert_eq!(kept("B"), Err(1));
    // A spread does not copy it, and the name of the field `y` is an issue.
    assert_eq!(schema(source).find("C").unwrap().extra, None);
}
