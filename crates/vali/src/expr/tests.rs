use schema_syntax::MAX_NESTING;

use crate::{json, parse, Issue, Options, PathPart, Value};

const NOW: &str = "2026-01-31T23:30:00.123456789Z";

fn run_with(source: &str, name: &str, json: &str, options: Options) -> Result<Value, Vec<Issue>> {
    let schema = parse(source).unwrap_or_else(|e| panic!("{source}\n{}: {}", e.pos, e.msg));
    schema.check_at(schema.id(name).unwrap(), json::read(json.as_bytes()).unwrap(), options, NOW.parse().unwrap())
}

/// `path code message` of each issue.
fn issues(source: &str, name: &str, json: &str) -> Vec<String> {
    let issues = run_with(source, name, json, Options::default()).err().unwrap_or_default();
    issues.iter().map(|issue| {
        let path: Vec<_> = issue.path.iter().map(|part| match part {
            PathPart::Key(key) => key.clone(),
            PathPart::Index(i) => i.to_string(),
        }).collect();
        format!("{} {} {}", path.join("."), issue.code, issue.message)
    }).collect()
}

const FIELDS: &str = "enum Role {
 admin
 guest
}
type Kind = \"gift\" | \"sale\"
type B {
 y Int
}
type C {
 kind \"c\"
}
type D {
 kind \"d\"
}
type U = C | D
type A {
 i Int? @default(7)
 j Int? @default(2)
 big BigInt? @default(9223372036854775807)
 d Decimal? @default(0.1)
 f Float? @default(0.5)
 t Boolean? @default(true)
 s String? @default(\"Straße\")
 r Role? @default(admin)
 k Kind? @default(\"gift\")
 lit \"one\"? @default(\"one\")
 at DateTime? @default(\"2026-01-31T09:30:00Z\")
 made DateTime? @default(now())
 day Date? @default(\"2026-01-31\")
 clock Time? @default(\"09:30:00\")
 id Uuid? @default(\"6F9619FF-8B86-D011-B42D-00CF4FC964FF\")
 dur Duration? @default(\"01:30:00\")
 raw Bytes? @default(\"aGk=\")
 list Int[]? @default([])
";

fn with(expression: &str) -> String {
    format!("{FIELDS} @@check({expression})\n}}")
}

fn passes(expression: &str, json: &str) -> bool {
    match run_with(&with(expression), "A", json, Options::default()) {
        Ok(_) => true,
        Err(issues) => {
            assert!(issues.len() == 1 && issues[0].code.as_str() == "check", "{expression}: {issues:?}");
            false
        }
    }
}

/// `true`, `false`, `unknown`, or `fault` when the check fails with and without `~`.
fn truth(expression: &str, json: &str) -> &'static str {
    match (passes(expression, json), passes(&format!("~({expression})"), json)) {
        (true, false) => "true",
        (false, true) => "false",
        (true, true) => "unknown",
        (false, false) => "fault",
    }
}

fn all(cases: &[(&str, &str)]) {
    for (expression, expected) in cases {
        assert_eq!(truth(expression, "{}"), *expected, "{expression}");
    }
}

fn build_error(expression: &str) -> String {
    let e = parse(&with(expression)).expect_err(expression);
    let line = FIELDS.lines().count() as u32 + 1;
    assert_eq!(e.pos.line, line, "{expression}");
    // The column in the expression.
    format!("{}: {}", e.pos.col - 9, e.msg.strip_prefix("type A: ").unwrap_or_else(|| panic!("{}", e.msg)))
}

const ORDER: &str = "type Kind = \"gift\" | \"sale\"
type Order {
 kind Kind
 note String? @check(kind != \"gift\" | note != null, \"a gift needs a note\")
 start DateTime
 end DateTime
 @@check(end > start, \"end must be after start\")
}";

#[test]
fn a_check_gives_an_issue_at_its_field_or_its_object() {
    let both = r#"{"kind": "gift", "note": null, "start": "2026-01-02T00:00:00Z", "end": "2026-01-01T00:00:00Z"}"#;
    assert_eq!(issues(ORDER, "Order", both), ["note check a gift needs a note", " check end must be after start"]);
    assert!(issues(ORDER, "Order", &both.replace("gift", "sale").replace("-02T", "-01T").replace("\"end\": \"2026-01-01", "\"end\": \"2026-01-02")).is_empty());
    let found = run_with(ORDER, "Order", both, Options::default()).unwrap_err();
    let text = |s: &str| Value::String(s.into());
    assert_eq!(found[0].parameters, [("expression", text("kind != \"gift\" | note != null")), ("fields", Value::List(vec![text("kind"), text("note")].into()))]);
    assert!(run_with(ORDER, "Order", both, Options { shape_only: true, ..Default::default() }).is_ok());
}

#[test]
fn the_expression_is_the_text_of_the_schema() {
    for (written, names) in [
        ("(b > 1) & a == 1", vec!["b", "a"]),
        ("1 == b", vec!["b"]),
        ("s == \"é\" & a == 2", vec!["s", "a"]),
        ("a.in_([ 5, b ])", vec!["a", "b"]),
        ("~(a == 1 | a > 0)", vec!["a"]),
        ("char_length( s ) == 9", vec!["s"]),
        ("s . contains(\"x\")", vec!["s"]),
        ("-a > 0", vec!["a"]),
        ("a > 5 & (b > 1)", vec!["a", "b"]),
        ("false", vec![]),
    ] {
        let source = format!("type A {{\n a Int\n b Int\n s String @check({written})\n}}");
        let found = run_with(&source, "A", r#"{"a": 1, "b": 0, "s": "é"}"#, Options::default()).unwrap_err();
        assert_eq!(found[0].parameters[0].1, Value::String(written.into()));
        assert_eq!(found[0].parameters[1].1, Value::List(names.into_iter().map(|n| Value::String(n.into())).collect::<Vec<_>>().into()), "{written}");
        assert_eq!(found[0].message, format!("must pass the check `{written}`"));
    }
    let shifted = "type A {\n s String @pattern(\"[éü]\") @check(s == \"ü\")\n}";
    assert_eq!(issues(shifted, "A", r#"{"s": "é"}"#), ["s check must pass the check `s == \"ü\"`"]);
}

#[test]
fn null_follows_sql() {
    let null = r#"{"i": null, "d": null, "f": null, "t": null, "s": null, "r": null, "k": null, "at": null, "raw": null, "list": null}"#;
    let cases = [
        // `i`, `d`, `f`, `t`, `s`, `r`, `k`, `at` are null.
        ("i == 2", "unknown"), ("2 == i", "unknown"), ("i == i", "unknown"), ("i != j", "unknown"), ("j != i", "unknown"),
        ("i < j", "unknown"), ("j < i", "unknown"), ("i <= j", "unknown"), ("j <= i", "unknown"),
        ("i > j", "unknown"), ("j > i", "unknown"), ("i >= j", "unknown"), ("j >= i", "unknown"),
        ("r == admin", "unknown"), ("k != \"gift\"", "unknown"), ("at < now()", "unknown"),
        ("i + 1 == 1", "unknown"), ("1 + i == 1", "unknown"), ("i - 1 == 1", "unknown"), ("1 - i == 1", "unknown"),
        ("i * 0 == 0", "unknown"), ("0 * i == 0", "unknown"), ("i / 1 == 0", "unknown"), ("1 / i == 0", "unknown"),
        ("i / 0 == 0", "unknown"), ("d / 0 == 0", "unknown"), ("f / 0 == 0", "unknown"), ("-i == 1", "unknown"),
        ("t", "unknown"), ("t == true", "unknown"),
        ("t & true", "unknown"), ("true & t", "unknown"), ("t & false", "false"), ("false & t", "false"), ("t & t", "unknown"),
        ("t | true", "true"), ("true | t", "true"), ("t | false", "unknown"), ("false | t", "unknown"), ("t | t", "unknown"),
        ("i == null", "true"), ("null == i", "true"), ("i != null", "false"), ("null != i", "false"),
        ("j == null", "false"), ("j != null", "true"), ("raw == null", "true"), ("list != null", "false"), ("i + 1 == null", "true"),
        ("lower(s) == \"a\"", "unknown"), ("upper(s) == \"A\"", "unknown"), ("char_length(s) > 0", "unknown"), ("abs(i) > 0", "unknown"),
        ("coalesce(i, j) == 2", "true"), ("coalesce(j, i) == 2", "true"), ("coalesce(i, i) == 2", "unknown"), ("coalesce(i, i) == null", "true"),
        ("i.in_([1, 2])", "unknown"), ("i.not_in([1, 2])", "unknown"), ("i.in_([])", "false"), ("i.not_in([])", "true"),
        ("j.in_([2, null])", "true"), ("j.in_([1, null])", "unknown"), ("j.not_in([2, null])", "false"), ("j.not_in([1, null])", "unknown"),
        ("j.in_([i, 2])", "true"), ("j.in_([1, i])", "unknown"),
        ("i.between(1, 3)", "unknown"), ("j.between(i, 3)", "unknown"), ("j.between(1, i)", "unknown"), ("j.between(i, 1)", "false"), ("j.between(3, i)", "false"),
        ("s.contains(\"a\")", "unknown"), ("s.icontains(\"a\")", "unknown"), ("s.startswith(\"a\")", "unknown"), ("s.endswith(\"a\")", "unknown"),
        ("\"a\" == s", "unknown"), ("coalesce(s, \"abc\").icontains(s)", "unknown"), ("coalesce(s, \"abc\").startswith(s)", "unknown"), ("coalesce(s, \"abc\").endswith(s)", "unknown"), ("coalesce(s, \"abc\").contains(s)", "unknown"),
    ];
    for (expression, expected) in cases {
        assert_eq!(truth(expression, null), expected, "{expression}");
    }
}

#[test]
fn numbers_calculate_exactly() {
    all(&[
        ("i == 7 & j == 2 & 7 == i", "true"),
        ("big + 1 == 9223372036854775807", "false"), ("big + 1 > big", "true"), ("big * big / big == big", "true"), ("i + 2147483647 > 2147483647", "true"),
        ("i / j == 3", "true"), ("-i / j == -3", "true"), ("i / -2 == -3", "true"), ("abs(-i) == 7", "true"), ("i - j * 2 == 3", "true"),
        ("d + 0.2 == 0.3", "true"), ("0.3 == 0.2 + d", "true"), ("0.1 + 0.2 == d * 3", "true"), ("d * 3 == 0.1 + 0.2", "true"), ("d == \"0.10\"", "true"), ("d == 0.1", "true"),
        ("d / 2 == 0.05", "true"), ("i / d == 70", "true"), ("abs(0.0 - d) == d", "true"), ("-d == -0.1", "true"),
        ("99999999999999999999 > d", "true"), ("coalesce(i, d) / 2 == 3.5", "true"),
        ("d == 1 / 2", "false"), ("d > 1 / 2", "true"), ("d * 5 == 1 / 2.0", "true"), ("d < 7 / 2 + 0.5", "true"), ("coalesce(d, f) == 0.1", "true"), ("coalesce(f, d) == 0.5", "true"),
        ("f == 0.5", "true"), ("f + d == 0.6", "true"), ("i * f == 3.5", "true"), ("i / f == 14", "true"), ("abs(-f) == f", "true"), ("f < i", "true"), ("1e3 > i", "true"),
        ("i.between(7, 7)", "true"), ("i.between(1, 6.5)", "false"), ("d.between(0.1, 0.1)", "true"), ("d.in_([0.1])", "true"), ("d.in_([0.2, i])", "false"),
    ]);
    assert_eq!(truth("coalesce(d, f) == 0.1", r#"{"f": null}"#), "true");
    assert_eq!(truth("coalesce(d, f) == 1.7976931348623157", r#"{"d": "1.7976931348623157"}"#), "true");
    // A comparison takes the exact value of the binary float.
    let exact = |f: &str, expression: &str| truth(expression, &format!("{{\"f\": {f}}}"));
    assert_eq!(exact("0.1", "f == d"), "false");
    assert_eq!(exact("0.1", "f > d"), "true");
    assert_eq!(exact("0.1", "f == 0.1"), "true");
    assert_eq!(exact("9223372036854775808.0", "f == big"), "false");
    assert_eq!(exact("9223372036854775808.0", "f > big"), "true");
    assert_eq!(exact("9223372036854775808.0", "f == big + 1"), "true");
    assert_eq!(exact("5e-324", "f > d * 0"), "true");
    assert_eq!(exact("-0.0", "f == 0"), "true");
}

#[test]
fn a_number_of_the_schema_is_exact_next_to_an_exact_number() {
    for (expression, json, expected) in [
        ("d == i * 0.1", r#"{"i": 3, "d": "0.3"}"#, "true"),
        ("d == i * 0.1", r#"{"i": 3, "d": "0.30000000000000004"}"#, "false"),
        ("f == i * 0.5", r#"{"i": 3, "f": 1.5}"#, "true"),
        ("f * 0.1 == 0.30000000000000004", r#"{"f": 3}"#, "true"),
        ("f == 0.1 + 0.2", r#"{"f": 0.3}"#, "true"),
        ("d == 0.12345678901234567890123", r#"{"d": "0.12345678901234567890123"}"#, "true"),
        ("d == 1.5e3", r#"{"d": "1500"}"#, "true"),
        ("f > 100000000000000000000", r#"{"f": 1e21}"#, "true"),
        ("f == 100000000000000000001", r#"{"f": 1e20}"#, "true"),
        ("big <= 9223372036854775808", "{}", "true"),
        ("big == 9223372036854775808", "{}", "false"),
        ("i < 9223372036854775808", "{}", "true"),
        ("i.in_([9223372036854775808, 7])", "{}", "true"),
        ("i.between(-9223372036854775809, 9223372036854775808)", "{}", "true"),
        ("d > 9223372036854775808", r#"{"d": "9223372036854775808.5"}"#, "true"),
    ] {
        assert_eq!(truth(expression, json), expected, "{expression} {json}");
    }
}

#[test]
fn coalesce_gives_the_value_that_it_finds() {
    all(&[("coalesce(d, f) == d", "true"), ("coalesce(d, f) != d", "false"), ("coalesce(d, f) + f == 0.6", "true")]);
    assert_eq!(truth("coalesce(big, f) == big", r#"{"big": 9007199254740993}"#), "true");
    assert_eq!(truth("coalesce(d, f) == f", r#"{"d": null}"#), "true");
}

#[test]
fn an_expression_has_a_limit_of_nested_levels() {
    // Half of the 2 MB of a thread, because the caller can have used the other half. The frames of a debug build are larger.
    std::thread::Builder::new().stack_size(if cfg!(debug_assertions) { 8 << 20 } else { 1 << 20 }).spawn(levels).unwrap().join().unwrap();
}

fn levels() {
    let chain = |terms: usize| vec!["i == 7"; terms].join(" | ");
    let sum = |terms: usize| format!("{} > 0", vec!["i"; terms].join(" + "));
    let not = |levels: usize| format!("{}t", "~".repeat(levels));
    let group = |levels: usize| format!("{}t{}", "(".repeat(levels), ")".repeat(levels));
    let minus = |levels: usize| format!("{}i > -100", "- ".repeat(levels));
    assert_eq!(truth(&chain(MAX_NESTING - 1), "{}"), "true");
    for expression in [chain(MAX_NESTING), sum(MAX_NESTING), not(MAX_NESTING), group(MAX_NESTING), minus(MAX_NESTING - 1)] {
        assert!(passes(&expression, "{}"), "{expression}");
    }
    for expression in [chain(MAX_NESTING + 1), sum(MAX_NESTING + 1), not(MAX_NESTING + 1), group(MAX_NESTING + 1), minus(MAX_NESTING)] {
        assert_eq!(parse(&with(&expression)).expect_err(&expression).msg, "the expression has more than 200 nested levels");
    }
    // A form that has no type in an expression is an error, and uses the stack before it.
    let list = format!("{}i{} == t", "[".repeat(MAX_NESTING - 1), "]".repeat(MAX_NESTING - 1));
    parse(&with(&list)).unwrap_err();
    let operator = |levels: usize| format!("type A {{\n  x Int\n}}\ntype B = {}A{}", "Partial<".repeat(levels), ">".repeat(levels));
    parse(&operator(MAX_NESTING)).unwrap();
    assert_eq!(parse(&operator(MAX_NESTING + 1)).unwrap_err().msg, "the type operator has more than 200 nested levels");
}

#[test]
fn a_division_by_zero_fails_and_does_not_panic() {
    all(&[
        ("i / 0 == 1", "fault"), ("d / 0 == 1", "fault"), ("i / (d - d) == 1", "fault"), ("f / 0 == 1", "fault"), ("0 / 0 == 1", "fault"), ("f * 1e308 * 1e10 > 0", "fault"),
        ("i / 0 == null", "fault"), ("coalesce(i / 0, 1) == 1", "fault"), ("i.in_([1, i / 0])", "fault"),
        ("j == 2 | i / 0 == 1", "true"), ("j != 2 & i / 0 == 1", "false"), ("i / 0 == 1 | j == 2", "fault"),
    ]);
    // A `Decimal` that is too large for a `Float`.
    let large = format!("{{\"d\": \"1{}\", \"f\": 1}}", "0".repeat(400));
    assert_eq!(truth("d + f <= i", &large), "fault");
    assert_eq!(truth("coalesce(d, f) <= i", &large), "false");
    assert_eq!(truth("coalesce(d, f) == 1.5", &large), "false");
    assert_eq!(truth("d > f", &large), "true");
}

#[test]
fn text_compares_by_code_point() {
    all(&[
        ("s == \"Straße\"", "true"), ("s == \"straße\"", "false"), ("s < \"straße\"", "true"), ("s > \"Strasse\"", "true"),
        ("char_length(s) == 6", "true"), ("lower(s) == \"straße\"", "true"), ("upper(s) == \"STRASSE\"", "true"), ("lower(\"ÄB\") == \"äb\"", "true"),
        ("s.contains(\"aß\")", "true"), ("s.contains(\"SS\")", "false"), ("s.icontains(\"AßE\")", "true"), ("s.contains(\"\")", "true"), ("s.contains(\"%\")", "false"),
        ("s.startswith(\"Str\")", "true"), ("s.startswith(\"str\")", "false"), ("s.endswith(\"ße\")", "true"), ("s.endswith(\"E\")", "false"),
        ("lower(s).contains(\"str\")", "true"), ("s.between(\"A\", \"T\")", "true"), ("s.in_([\"a\", \"Straße\"])", "true"),
        ("coalesce(\"ΟΔΟΣ\", s).icontains(\"Σ\")", "true"), ("coalesce(\"ΟΔΟΣ\", s).icontains(\"οδοσ\")", "true"),
        ("\"\u{ffff}\" < \"\u{10000}\"", "true"),
    ]);
}

#[test]
fn a_literal_takes_the_type_of_the_other_side() {
    all(&[
        ("r == admin", "true"), ("admin == r", "true"), ("r != guest", "true"), ("r.in_([guest])", "false"), ("r.not_in([guest])", "true"), ("coalesce(r, guest) == admin", "true"),
        ("k == \"gift\"", "true"), ("\"sale\" == k", "false"), ("k.in_([\"sale\"])", "false"), ("lit == \"one\"", "true"), ("t", "true"), ("t == false", "false"),
        ("at == \"2026-01-31T10:30:00+01:00\"", "true"), ("\"2026-01-31T09:30:00Z\" == at", "true"), ("at < now()", "true"), ("made == now()", "true"), ("at < \"2026-01-31T09:30:00.0000009Z\"", "false"),
        ("day == \"2026-01-31\"", "true"), ("day.between(\"2026-01-01\", \"2026-02-01\")", "true"), ("clock > \"09:29:59.999999\"", "true"),
        ("id == \"6f9619ff-8b86-d011-b42d-00cf4fc964ff\"", "true"), ("id == \"6F9619FF-8B86-D011-B42D-00CF4FC964FF\"", "true"), ("dur == \"PT1H30M\"", "true"), ("dur > \"00:30:00\"", "true"),
        ("raw != null", "true"), ("list == null", "false"),
    ]);
}

#[test]
fn an_enum_value_can_have_the_name_true() {
    for check in ["e == true", "true == e", "e.in_([true])"] {
        let source = format!("enum E {{\n true\n other\n}}\ntype A {{\n e E\n @@check({check}, \"m\")\n}}");
        assert!(issues(&source, "A", r#"{"e": "true"}"#).is_empty(), "{check}");
        assert_eq!(issues(&source, "A", r#"{"e": "other"}"#), [" check m"], "{check}");
    }
}

#[test]
fn a_wrong_expression_is_a_build_error() {
    for (expression, expected) in [
        ("i", "1: a check must be a boolean expression, found Int"),
        ("\"i > 0\"", "1: a check must be a boolean expression, found String"),
        ("null", "1: a check must be a boolean expression, found null"),
        ("i == s", "3: type mismatch: cannot compare Int with String"),
        ("i == \"7\"", "3: type mismatch: cannot compare Int with String"),
        ("day < now()", "5: type mismatch: cannot compare Date with DateTime"),
        ("s == k", "3: type mismatch: cannot compare String with Kind"),
        ("i.in_([1, \"a\"])", "11: type mismatch: cannot compare Int with String"),
        ("i.between(1, null)", "14: type mismatch: cannot compare Int with null"),
        ("coalesce(i, s) == 1", "13: type mismatch: cannot compare Int with String"),
        ("s + 1 == 2", "3: type mismatch: cannot apply `+` to String and Int"),
        ("at - at == 0", "4: type mismatch: cannot apply `-` to DateTime and DateTime"),
        ("t < true", "3: `<` does not order Boolean"),
        ("r < admin", "3: `<` does not order Role"),
        ("k > \"gift\"", "3: `>` does not order Kind"),
        ("t.between(true, false)", "3: `between` does not order Boolean"),
        ("i < null", "3: `null` only goes with `==` and `!=`; use `==` or `!=`"),
        ("null == null", "6: both sides are `null`"),
        ("i & t", "1: `&` takes boolean operands, found Int"),
        ("t | s", "5: `|` takes boolean operands, found String"),
        ("~i", "2: `~` takes boolean operands, found Int"),
        ("-s == \"a\"", "1: `-` takes a number, found String"),
        ("foo == 1", "1: unknown field `foo` on type `A`"),
        ("foo == bar", "1: unknown field `foo` on type `A`"),
        ("r == boss", "6: enum `Role` has no member `boss`"),
        ("r == \"boss\"", "6: enum `Role` has no member `boss`"),
        ("r == \"admin\"", "6: write the member `admin`, not a string"),
        ("k == \"swap\"", "6: \"swap\" is not a value of the type `Kind`"),
        ("at > \"2026-01-31\"", "6: \"2026-01-31\" must be a date and time with an offset, such as 2026-01-31T09:30:00Z"),
        ("b.y == 1", "1: a check reads only the fields of its own type, not `b.y`"),
        ("b.y.in_([1])", "1: a check reads only the fields of its own type, not `b.y`"),
        ("scope.x == i", "1: a check reads only the fields of its own type, not `scope.x`"),
        ("sql(\"i > 0\")", "1: unknown function `sql`"),
        ("trim(s) == \"\"", "1: unknown function `trim`"),
        ("s.like(\"a%\")", "3: `like` is not supported in a check; use `contains`, `icontains` or `@pattern`"),
        ("lower(s).ilike(\"a%\")", "10: `ilike` is not supported in a check; use `contains`, `icontains` or `@pattern`"),
        ("s.is_null()", "3: unknown method `is_null`"),
        ("lower(i) == \"a\"", "7: `lower` takes a string, found Int"),
        ("lower(k) == \"a\"", "7: `lower` takes a string, found Kind"),
        ("abs(s) == 1", "5: `abs` takes a number, found String"),
        ("abs(i, j) == 1", "1: `abs` takes 1 argument, found 2"),
        ("coalesce() == 1", "1: `coalesce` takes at least 1 argument, found 0"),
        ("now(1) == at", "1: `now` takes 0 arguments, found 1"),
        ("abs(x: 1) == 1", "1: `abs` takes no named arguments"),
        ("i.contains(\"a\")", "3: `contains` takes a string, found Int"),
        ("s.contains(1)", "12: `contains` takes a string, found Int"),
        ("s.contains()", "3: `contains` takes 1 argument, found 0"),
        ("i.in_(1)", "3: `in_` takes a list"),
        ("i.between(1)", "3: `between` takes 2 arguments, found 1"),
        ("raw == \"aGk=\"", "5: Bytes only goes with `== null` and `!= null`"),
        ("list == list", "6: Int[] only goes with `== null` and `!= null`"),
        ("list.in_([])", "6: Int[] only goes with `== null` and `!= null`"),
        ("coalesce(raw, raw) == null", "10: Bytes only goes with `== null` and `!= null`"),
        ("f < 1e999999999", "5: the number 1e999999999 does not fit in a Float"),
        ("d < 1e999999999", "5: the exponent of the number 1e999999999 has more than 3 digits"),
        ("i == [1]", "6: this expression is not supported here"),
    ] {
        assert_eq!(build_error(expression), expected, "{expression}");
    }
}

#[test]
fn the_arguments_of_a_check_are_an_expression_and_a_message() {
    for (attribute, expected) in [
        ("@check()", "A.x: `@check` takes an expression and an optional message"),
        ("@check(x > 1, \"a\", \"b\")", "A.x: `@check` takes an expression and an optional message"),
        ("@check(x > 1, name: \"a\")", "A.x: `@check` takes an expression and an optional message"),
        ("@check(x > 1, \"\")", "A.x: the message of `@check` must be a string that is not empty"),
        ("@check(x > 1, x)", "A.x: the message of `@check` must be a string that is not empty"),
        ("@check(y > 1)", "A.x: unknown field `y` on type `A`"),
    ] {
        assert_eq!(parse(&format!("type A {{\n x Int {attribute}\n}}")).unwrap_err().msg, expected, "{attribute}");
    }
    assert_eq!(parse("type A {\n x Int\n @@check(x > 1, 2)\n}").unwrap_err().msg, "type A: the message of `@@check` must be a string that is not empty");
}

#[test]
fn an_object_a_union_and_json_take_a_null_test_only() {
    let source = |check: &str| format!("type C {{\n kind \"c\"\n}}\ntype D {{\n kind \"d\"\n}}\ntype U = C | D\ntype A {{\n c C?\n u U?\n j Json?\n l C[]?\n @@check({check})\n}}");
    let null = r#"{"c": null, "u": null, "j": null, "l": null}"#;
    for field in ["c", "u", "j", "l"] {
        assert_eq!(issues(&source(&format!("{field} != null, \"m\"")), "A", null), [" check m"]);
        assert!(issues(&source(&format!("{field} == null")), "A", null).is_empty());
        let e = parse(&source(&format!("{field} == {field}"))).unwrap_err();
        assert!(e.msg.ends_with("only goes with `== null` and `!= null`"), "{}", e.msg);
    }
}

#[test]
fn checks_run_in_one_order_after_the_fields() {
    let source = "type A {\n a Int @check(b > 0, \"a1\") @check(a > 0, \"a2\") @range(min: 0)\n @@check(a > b, \"o1\")\n b Int @check(a > 5, \"b1\")\n c Int\n @@check(c > 0, \"o2\")\n}";
    assert_eq!(issues(source, "A", r#"{"a": 0, "b": 0, "c": 0}"#), ["a check a1", "a check a2", "b check b1", " check o1", " check o2"]);
    // A field with an error stops the checks that name it, and no other.
    assert_eq!(issues(source, "A", r#"{"a": -1, "b": 0, "c": 0}"#), ["a range must be 0 or more", "a check a1", " check o2"]);
    assert_eq!(issues(source, "A", r#"{"a": 0, "b": "x"}"#), ["b type must be a whole number in 32 bits", "c required is required", "a check a2", "b check b1"]);
}

#[test]
fn a_nested_object_is_checked_before_the_object_around_it() {
    let source = "type In {\n x Int @check(x > 0, \"in\")\n}\ntype Out {\n one In?\n many In[]\n y Int\n @@check(one != null, \"one\")\n @@check(many != null, \"many\")\n @@check(y > 0, \"y\")\n}";
    assert_eq!(issues(source, "Out", r#"{"one": null, "many": [{"x": 1}, {"x": 0}], "y": 0}"#), ["many.1.x check in", " check one", " check y"]);
    assert_eq!(issues(source, "Out", r#"{"one": {"x": 0}, "many": [], "y": 0}"#), ["one.x check in", " check y"]);
}

#[test]
fn a_union_runs_the_checks_of_the_selected_member() {
    let source = "type C {\n kind \"c\"\n n Int\n @@check(n > 0, \"c\")\n}\ntype D {\n kind \"d\"\n n Int\n @@check(n < 0, \"d\")\n}\ntype U = C | D";
    assert_eq!(issues(source, "U", r#"{"kind": "c", "n": 0}"#), [" check c"]);
    assert_eq!(issues(source, "U", r#"{"kind": "d", "n": 0}"#), [" check d"]);
}

#[test]
fn a_check_sees_a_default_and_a_static_default_must_pass() {
    assert_eq!(issues("type A {\n x Int @default(1)\n y Int\n @@check(x > y, \"m\")\n}", "A", r#"{"y": 5}"#), [" check m"]);
    let error = |field: &str| parse(&format!("type A {{\n y Int\n {field}\n}}")).map(|_| ()).map_err(|e| format!("{}: {}", e.pos, e.msg));
    assert_eq!(error("x Int @default(1) @check(x > 1, \"too small\")"), Err("3:17: A.x: the default does not pass `@check`: too small".into()));
    assert_eq!(error("x Int @check(1 / x > 0) @default(0)"), Err("3:35: A.x: the default does not pass `@check`: must pass the check `1 / x > 0`".into()));
    for good in ["x Int @default(1) @check(x > y)", "x Int @default(2) @check(x > 1)", "x DateTime @default(\"2020-01-01T00:00:00Z\") @check(x > now())", "x DateTime @default(now()) @check(x > \"2999-01-01T00:00:00Z\")"] {
        assert_eq!(error(good), Ok(()), "{good}");
    }
}

/// The native `@@check` of `docs/schema/schema.md`, and its raw checks as expressions.
#[test]
fn the_examples_of_the_schema_guide_run() {
    let post = "type Post {\n views Int @check(views >= 0)\n nick String\n @@check(views > 0)\n @@check(char_length(nick) > 0)\n}";
    assert!(issues(post, "Post", r#"{"views": 1, "nick": "a"}"#).is_empty());
    assert_eq!(issues(post, "Post", r#"{"views": -1, "nick": ""}"#), ["views check must pass the check `views >= 0`", " check must pass the check `views > 0`", " check must pass the check `char_length(nick) > 0`"]);
    let booking = "type Booking {\n starts_at DateTime\n ends_at DateTime\n @@check(starts_at < ends_at)\n}";
    assert_eq!(issues(booking, "Booking", r#"{"starts_at": "2026-01-01T00:00:00Z", "ends_at": "2026-01-01T00:00:00Z"}"#), [" check must pass the check `starts_at < ends_at`"]);
    let braces = "type A {\n x String\n @@check(x != \"{{views}}\")\n}";
    assert_eq!(issues(braces, "A", r#"{"x": "{{views}}"}"#).len(), 1);
}
