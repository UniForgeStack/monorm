use super::*;
use crate::{json, parse};

/// A type with each feature.
const ALL: &str = r#"
enum Role {
  admin
  guest
}
type Status = "on" | "off"
type Card {
  kind   "card"
  number String @pattern("^[0-9]{12,19}$")
}
type Cash {
  kind "cash"
}
type Payment = Card | Cash
type Unused {
  x Int
}
type Order {
  id        BigInt
  count     Int       @range(1, 100) @default(1)
  ratio     Float?    @range(min: 0.5)
  price     Decimal   @range(min: 0) @default(1.50)
  paid      Boolean?
  title     String    @length(1, 40) @alias("orderTitle")
  slug      String    @trim @lower @length(max: 20) @pattern("^[a-z]+$")
  code      String?   @pattern("^\\d+$")
  at        DateTime  @default(now())
  day       Date
  hour      Time?
  wait      Duration
  key       Uuid      @optional
  file      Bytes     @length(max: 1000)
  data      Json
  any       Json?
  version   "v1"      @default("v1")
  origin    "web"?
  role      Role      @default(guest)
  status    Status?   @default("on")
  tags      String[]  @length(1, 5) @pattern("^[a-z]+$")
  scores    Int[]?    @range(max: 10)
  payment   Payment
  payments  Payment[] @default([])
  parent    Order?    @optional
  @@check(count > 0 | paid == true, "count or paid")
  @@extra(forbid)
}
"#;

fn of(source: &str, name: &str, direction: Direction) -> (String, Vec<String>) {
    let types = parse(source).unwrap_or_else(|e| panic!("{e:?}"));
    let out = schema(&types, types.id(name).unwrap(), direction);
    let gaps = out.gaps.iter().map(|gap| format!("{}.{} {}", gap.type_name, gap.field.as_deref().unwrap_or("*"), gap.rule)).collect();
    (String::from_utf8(json::write_tree(&out.schema).unwrap()).unwrap(), gaps)
}

/// The text of a file with line breaks, as the writer gives it.
fn compact(json: &str) -> String {
    String::from_utf8(json::write_tree(&json::read(json.as_bytes()).unwrap()).unwrap()).unwrap()
}

/// The definition of the type `A`, and the gaps.
fn definition(source: &str, direction: Direction) -> (String, Vec<String>) {
    let (text, gaps) = of(source, "A", direction);
    let Tree::Object(root) = json::read(text.as_bytes()).unwrap() else { panic!() };
    let Tree::Object(definitions) = &root[2].1 else { panic!() };
    let a = definitions.iter().find(|(name, _)| name == "A").unwrap();
    (String::from_utf8(json::write_tree(&a.1).unwrap()).unwrap(), gaps)
}

/// The JSON Schema of a field `x` of an object type.
fn field(ty: &str, direction: Direction) -> (String, Vec<String>) {
    let (text, gaps) = definition(&format!("type A {{\n x {ty}\n}}"), direction);
    let start = r#"{"type":"object","properties":{"x":"#;
    let rest = text.strip_prefix(start).unwrap();
    let end = rest.rfind(r#"},"required""#).or(rest.rfind("}}")).unwrap();
    (rest[..end].into(), gaps)
}

#[test]
fn a_type_with_each_feature() {
    let (input, gaps) = of(ALL, "Order", Direction::Input);
    assert_eq!(input, compact(include_str!("tests/order.input.json")));
    assert_eq!(gaps, [
        "Order.price @range", "Order.slug @trim", "Order.slug @lower", "Order.slug @length", "Order.slug @pattern", "Order.code @pattern",
        "Order.at @default", "Order.file @length", "Order.* @@check",
    ]);
    let (output, gaps) = of(ALL, "Order", Direction::Output);
    assert_eq!(output, compact(include_str!("tests/order.output.json")));
    assert_eq!(gaps, ["Order.price @range", "Order.slug @trim", "Order.slug @lower", "Order.code @pattern", "Order.file @length", "Order.* @@check"]);
}

#[test]
fn a_gap_has_its_reason() {
    let types = parse("type A {\n x Int @alias(\"y\") @check(x > 1)\n @@check(x != 5)\n}").unwrap();
    let gap = |field: Option<&str>, rule, reason: &str| Gap { type_name: "A".into(), field: field.map(Into::into), rule, reason: reason.into() };
    let gaps = schema(&types, types.id("A").unwrap(), Direction::Output).gaps;
    assert_eq!(gaps, [gap(Some("x"), "@check", "JSON Schema has no expressions: `x > 1`"), gap(None, "@@check", "JSON Schema has no expressions: `x != 5`")]);
}

#[test]
fn a_type_that_is_not_an_object_can_be_the_root() {
    let (text, gaps) = of("type S = \"a\" | \"b\"", "S", Direction::Input);
    assert_eq!(text, r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":"#/$defs/S","$defs":{"S":{"type":"string","enum":["a","b"]}}}"##);
    assert!(gaps.is_empty());
}

#[test]
fn the_rules_of_a_field() {
    use Direction::{Input, Output};
    let rows: &[(&str, Direction, &str, &[&str])] = &[
        // A count of a list is not a length of its items.
        ("Bytes[] @length(1, 2)", Input, r#"{"type":"array","items":{"type":"string","contentEncoding":"base64"},"minItems":1,"maxItems":2}"#, &[]),
        ("String[] @trim @length(min: 1)", Input, r#"{"type":"array","items":{"type":"string"},"minItems":1}"#, &["A.x @trim"]),
        ("String[] @lower @pattern(\"a\")", Input, r#"{"type":"array","items":{"type":"string"}}"#, &["A.x @lower", "A.x @pattern"]),
        ("String[] @lower @pattern(\"a\")", Output, r#"{"type":"array","items":{"type":"string","pattern":"a"}}"#, &["A.x @lower"]),
        ("Int @range(min: 3)", Output, r#"{"type":"integer","minimum":3,"maximum":2147483647}"#, &[]),
        ("BigInt? @range(max: 3)", Output, r#"{"type":["integer","null"],"minimum":-9223372036854775808,"maximum":3}"#, &[]),
        ("Float @range(-1.5, 1e300)", Output, r#"{"type":"number","minimum":-1.5,"maximum":1e+300}"#, &[]),
        ("Decimal[] @range(1, 2)", Output, r#"{"type":"array","items":{"type":"string","pattern":"^-?[0-9]+(\\.[0-9]+)?$"}}"#, &["A.x @range"]),
        ("Decimal?", Input, r#"{"type":["string","number","null"],"pattern":"^-?[0-9]+(\\.[0-9]+)?$"}"#, &[]),
        ("Date @default(now())", Input, r#"{"type":"string","format":"date"}"#, &["A.x @default"]),
        ("Date @default(now())", Output, r#"{"type":"string","format":"date"}"#, &[]),
        // A default has the text form of the writer.
        ("DateTime @default(\"2026-01-31T10:30:00+01:00\")", Input, r#"{"type":"string","format":"date-time","default":"2026-01-31T09:30:00Z"}"#, &[]),
    ];
    for (ty, direction, expected, gaps) in rows {
        let found = field(ty, *direction);
        assert_eq!(found.0, *expected, "{ty}");
        assert_eq!(found.1, *gaps, "{ty}");
    }
}

#[test]
fn a_union_needs_its_discriminator() {
    let source = "type B {\n kind \"b\" @alias(\"k\") @default(\"b\")\n}\ntype C {\n kind \"c\" @alias(\"k\")\n}\ntype A = B | C";
    let members = r##"{"oneOf":[{"$ref":"#/$defs/B"},{"$ref":"#/$defs/C"}]"##;
    assert_eq!(definition(source, Direction::Input).0, format!(r#"{members},"required":["k"]}}"#));
    assert_eq!(definition(source, Direction::Output).0, format!("{members}}}"));
}

#[test]
fn lax_mode_is_a_gap_of_each_type_that_it_reaches() {
    let source = "type A {\n b B?\n c C?\n u U?\n role R\n}\ntype B {\n x Int\n d D?\n @@mode(lax)\n}\ntype C {\n d D?\n @@mode(strict)\n}\ntype D {\n x Int\n}\ntype E {\n x Int\n}\ntype U = E\nenum R {\n r\n}";
    let gaps = |mode, direction| {
        let types = parse(source).unwrap().with_mode(mode);
        schema(&types, types.id("A").unwrap(), direction).gaps.into_iter().map(|gap| (gap.type_name, gap.rule)).collect::<Vec<_>>()
    };
    let expected = |names: &[&str]| names.iter().map(|name| (name.to_string(), "@@mode")).collect::<Vec<_>>();
    // `D` is strict in a `C` and lax in a `B`.
    assert_eq!(gaps(Mode::Strict, Direction::Input), expected(&["B", "D"]));
    assert_eq!(gaps(Mode::Lax, Direction::Input), expected(&["A", "B", "D", "E"]));
    assert_eq!(gaps(Mode::Lax, Direction::Output), []);
}

#[test]
fn the_pattern_of_a_time_and_of_a_duration_is_the_strict_form() {
    let times = ["10:30:01", "00:00:00", "23:59:59.123456789", "24:00:00", "10:60:00", "10:30:60", "10:30", "10:30:01.", " 10:30:01", "10:30:01Z", "1:30:00", "10:30:01\n", "٠١:30:00"];
    let durations = [
        "00:00:00", "-1 01:02:03.5", "+36:00:00", "100:00:00.123456", "PT1H", "PT1H1S", "pt1h30m", "-PT0.5S", "PT90M1.5s", "+PT1M", "PT", "PT1M1H", "PT1.5H", "P1D", "Pt1H", "PT1S1S", "1:2:3",
        "00:60:00", "00:00:60", "00:00:00.1234567", "00:00:00.", "1 day", "1  00:00:00", " 00:00:00", "00:00:00 ", "--00:00:00", "90", "",
    ];
    for (scalar, pattern, texts) in [(Scalar::Time, TIME, &times[..]), (Scalar::Duration, DURATION, &durations)] {
        assert!(pattern::is_portable(pattern), "{pattern}");
        let regex = regex::Regex::new(pattern).unwrap();
        for text in texts {
            assert_eq!(regex.is_match(text), crate::scalar::from_text(scalar, text).is_some(), "{scalar:?} {text:?}");
        }
    }
}

#[test]
fn a_reference_is_a_uri() {
    let (text, _) = of("type Größe {\n x Größe?\n}", "Größe", Direction::Input);
    assert_eq!(text.matches("#/$defs/Gr%C3%B6%C3%9Fe\"").count(), 2, "{text}");
    assert!(text.contains(r#""$defs":{"Größe""#), "{text}");
}

#[test]
fn each_hook_is_a_gap() {
    let types = parse("type A {\n x Int @alias(\"y\") @hook(\"even\")\n @@hook(\"ready\")\n}").unwrap();
    let gaps: Vec<_> = schema(&types, types.id("A").unwrap(), Direction::Input).gaps.into_iter().map(|gap| (gap.field, gap.rule, gap.reason)).collect();
    let gap = |field: Option<&str>, rule, reason: &str| (field.map(String::from), rule, reason.to_string());
    assert_eq!(gaps, [gap(Some("x"), "@hook", "JSON Schema calls no function: `even`"), gap(None, "@@hook", "JSON Schema calls no function: `ready`")]);
}

#[test]
fn the_extra_of_the_schema_closes_each_object_that_does_not_write_it() {
    let source = "type A {\n b B\n}\ntype B {\n x Int\n @@extra(ignore)\n}";
    let closed = |extra| {
        let types = parse(source).unwrap().with_extra(extra);
        let bytes = json::write_tree(&schema(&types, types.id("A").unwrap(), Direction::Input).schema).unwrap();
        String::from_utf8(bytes).unwrap().matches("\"additionalProperties\":false").count()
    };
    assert_eq!((closed(Extra::Ignore), closed(Extra::Forbid)), (0, 1));
}

#[test]
fn a_type_that_keeps_its_extra_keys_is_open() {
    assert_eq!(definition("type A {\n x Int\n @@extra(allow)\n}", Direction::Output).0.matches("\"additionalProperties\":true").count(), 1);
}

const DESCRIBED: &str = r#"
/// A person.
type User {
  /// The name.
  /// Two lines.
  name   String
  /// The role.
  role   Role?
  /// The tags.
  tags   String[] @optional
}
/// What a user can do.
enum Role {
  /// All.
  admin
}
type Card {
  kind "card"
}
type Cash {
  kind "cash"
}
/// How to pay.
type Payment = Card | Cash
/// Only the name.
type Named = Pick<User, name>
type Order {
  who     User
  payment Payment @alias("pay")
  named   Named
}
"#;

fn printed(source: &str, name: &str, options: SchemaOptions) -> String {
    let types = parse(source).unwrap();
    let out = schema(&types, types.id(name).unwrap(), options);
    String::from_utf8(json::write_tree(&out.schema).unwrap()).unwrap()
}

#[test]
fn a_description_is_on_the_type_and_on_the_property() {
    for direction in [Direction::Input, Direction::Output] {
        let out = printed(DESCRIBED, "Order", direction.into());
        for part in [
            r#""description":"A person.""#,
            r#""name":{"type":"string","description":"The name.\nTwo lines."}"#,
            r##""role":{"anyOf":[{"$ref":"#/$defs/Role"},{"type":"null"}],"description":"The role."}"##,
            r#""tags":{"type":"array","items":{"type":"string"},"description":"The tags."}"#,
            r#""enum":["admin"],"description":"What a user can do.""#,
            r#""description":"How to pay.""#,
            r#""description":"Only the name.""#,
        ] {
            assert!(out.contains(part), "{part}\n{out}");
        }
        // The values of an enum have no place in the schema, and `Pick` keeps the description of a field only.
        assert!(!out.contains("All."), "{out}");
        assert_eq!(out.matches("A person.").count(), 1);
        assert_eq!(out.matches("The name.").count(), 2);
    }
}

#[test]
fn the_openapi_discriminator_is_only_there_on_request() {
    assert!(!printed(DESCRIBED, "Order", Direction::Input.into()).contains("discriminator"));
    let out = printed(&DESCRIBED.replace("kind \"card\"", "kind \"card\" @alias(\"Kind\")").replace("kind \"cash\"", "kind \"cash\" @alias(\"Kind\")"), "Payment", SchemaOptions { direction: Direction::Input, openapi: true, target: Target::default() });
    let expected = r##""discriminator":{"propertyName":"Kind","mapping":{"card":"#/$defs/Card","cash":"#/$defs/Cash"}}"##;
    assert!(out.contains(expected), "{out}");
}

#[test]
fn draft_07_has_definitions_and_an_all_of_around_a_ref_with_other_keywords() {
    let source = "type B {\n  n Int\n}\n\ntype A {\n  /// One.\n  one B\n  two B\n}\n";
    let draft = |name| {
        let options = SchemaOptions { direction: Direction::Input, openapi: false, target: Target::Draft07 };
        printed(source, name, options)
    };
    let found = draft("A");
    assert!(found.starts_with(r##"{"$schema":"http://json-schema.org/draft-07/schema#","allOf":[{"$ref":"#/definitions/A"}],"definitions":{"##), "{found}");
    assert!(found.contains(r##""one":{"allOf":[{"$ref":"#/definitions/B"}],"description":"One."},"two":{"$ref":"#/definitions/B"}"##), "{found}");
    assert!(!found.contains("$defs"));
}

const NAMED: &str = r#"
/// A code.
type Sku = String @trim @pattern("^[A-Z]")
type Tags = String[] @length(max: 20)
type Grid = Float?[][]
type A {
  a Sku
  b Sku?    @length(max: 9)
  /// Codes.
  c Sku[]   @length(max: 5)
  d Tags    @pattern("a")
  e Int?[]?
  f Grid
  g Sku[]   @length(max: 5) @pattern("b")
}
"#;

#[test]
fn a_named_type_is_one_definition_and_a_field_has_its_own_rules_beside_the_ref() {
    let (text, gaps) = of(NAMED, "A", Direction::Output);
    for part in [
        r#""Sku":{"type":"string","pattern":"^[A-Z]","description":"A code."}"#,
        r#""Tags":{"type":"array","items":{"type":"string"},"maxItems":20}"#,
        r#""Grid":{"type":"array","items":{"type":"array","items":{"type":["number","null"]}}}"#,
        r##""a":{"$ref":"#/$defs/Sku"}"##,
        r##""b":{"anyOf":[{"$ref":"#/$defs/Sku","maxLength":9},{"type":"null"}]}"##,
        r##""c":{"type":"array","items":{"$ref":"#/$defs/Sku"},"maxItems":5,"description":"Codes."}"##,
        r##""d":{"$ref":"#/$defs/Tags","items":{"pattern":"a"}}"##,
        r#""e":{"type":["array","null"],"items":{"type":["integer","null"],"minimum":-2147483648,"maximum":2147483647}}"#,
        r##""f":{"$ref":"#/$defs/Grid"}"##,
        r##""g":{"type":"array","items":{"$ref":"#/$defs/Sku","pattern":"b"},"maxItems":5}"##,
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    // The gap is once at the type, not at each field that uses it.
    assert_eq!(gaps, ["Sku.* @trim"]);
    // The input can have spaces that `@trim` takes away, so a rule of the text says nothing about it.
    let (text, gaps) = of(NAMED, "A", Direction::Input);
    assert!(text.contains(r##""b":{"anyOf":[{"$ref":"#/$defs/Sku"},{"type":"null"}]}"##), "{text}");
    assert_eq!(gaps, ["Sku.* @trim", "Sku.* @pattern", "A.b @length", "A.g @pattern"]);
}

#[test]
fn a_named_type_can_be_the_root() {
    let (text, _) = of(NAMED, "Tags", Direction::Input);
    assert_eq!(text, r##"{"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":"#/$defs/Tags","$defs":{"Tags":{"type":"array","items":{"type":"string"},"maxItems":20}}}"##);
}

#[test]
fn draft_07_has_an_all_of_around_the_ref_of_a_named_type_with_more_rules() {
    let text = printed(NAMED, "A", SchemaOptions { direction: Direction::Output, openapi: false, target: Target::Draft07 });
    for part in [
        r##""a":{"$ref":"#/definitions/Sku"}"##,
        r##""b":{"anyOf":[{"allOf":[{"$ref":"#/definitions/Sku"}],"maxLength":9},{"type":"null"}]}"##,
        r##""d":{"allOf":[{"$ref":"#/definitions/Tags"}],"items":{"pattern":"a"}}"##,
        r##""g":{"type":"array","items":{"allOf":[{"$ref":"#/definitions/Sku"}],"pattern":"b"},"maxItems":5}"##,
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
}
