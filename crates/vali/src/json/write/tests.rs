use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Timelike};

use super::*;
use crate::{json, parse, Mode, Number, Options};

const TYPES: &str = "enum Role {\n admin\n guest\n}\ntype Status = \"on\" | \"off\"\ntype Cat {\n kind \"cat\" @alias(\"k\")\n lives Int?\n}\ntype Dog {\n kind \"dog\" @alias(\"k\")\n}\ntype Pet = Cat | Dog\ntype One = Dog\ntype Owner {\n name String @alias(\"full-name\")\n note String? @optional\n role Role\n status Status @default(\"on\")\n pets Pet[]\n one One?\n any Json?\n next Owner? @optional\n}\n";

fn text(json: Result<Vec<u8>, Issue>) -> String {
    String::from_utf8(json.unwrap_or_else(|issue| panic!("{issue:?}"))).unwrap()
}

fn read_strict(schema: &Schema, name: &str, json: &[u8]) -> Value {
    let options = Options { mode: Some(Mode::Strict), ..Default::default() };
    schema.check(schema.id(name).unwrap(), json::read(json).unwrap(), options).unwrap_or_else(|issues| panic!("{}: {issues:?}", String::from_utf8_lossy(json)))
}

#[test]
fn a_value_has_the_order_and_the_keys_of_the_type() {
    let schema = parse(TYPES).unwrap();
    let json = r#" {"next": {"full-name": "", "role": "guest", "pets": [], "one": {"k": "dog"}, "any": null, "note": null},
        "any": {"z": 1.50, "a": [1E+2, true, {}, []]}, "one": null, "pets": [{"lives": 1, "k": "cat"}, {"k": "dog", "x": 1}, {"k": "cat", "lives": null}], "role": "admin", "full-name": "é\u0001", "x": 1} "#;
    let value = read_strict(&schema, "Owner", json.as_bytes());
    let written = text(write(&schema, schema.id("Owner").unwrap(), &value));
    assert_eq!(written, concat!(
        r#"{"full-name":"é\u0001","role":"admin","status":"on","pets":[{"k":"cat","lives":1},{"k":"dog"},{"k":"cat","lives":null}],"one":null,"any":{"z":1.50,"a":[1E+2,true,{},[]]},"#,
        r#""next":{"full-name":"","note":null,"role":"guest","status":"on","pets":[],"one":{"k":"dog"},"any":null}}"#
    ));
    assert_eq!(read_strict(&schema, "Owner", written.as_bytes()), value);
    assert_eq!(text(write(&schema, schema.id("Status").unwrap(), &Value::String("off".into()))), "\"off\"");
    let empty = parse("type A {\n x Int @optional\n}").unwrap();
    assert_eq!(text(write(&empty, empty.id("A").unwrap(), &Value::Object(vec![("other".into(), Value::Int(1))].into()))), "{}");
}

/// The JSON of a field `x`.
fn field(ty: &str, value: Value) -> Result<String, Issue> {
    let schema = parse(&format!("{TYPES}type A {{\n x {ty}\n}}")).unwrap();
    let json = String::from_utf8(write(&schema, schema.id("A").unwrap(), &Value::Object(vec![("x".into(), value)].into()))?).unwrap();
    Ok(json.strip_prefix("{\"x\":").and_then(|json| json.strip_suffix('}')).unwrap().into())
}

#[test]
fn each_scalar_has_one_form() {
    let day = NaiveDate::from_ymd_opt(1, 2, 3).unwrap();
    let time = |micros| NaiveTime::from_hms_micro_opt(4, 5, 6, micros).unwrap();
    let decimal = |text: &str| Value::Decimal(text.parse().unwrap());
    for (ty, value, json) in [
        ("Int", Value::Int(i32::MIN), "-2147483648"),
        ("BigInt", Value::BigInt(i64::MAX), "9223372036854775807"),
        ("Float", Value::Float(1.0), "1.0"),
        ("Float", Value::Float(-0.0), "-0.0"),
        ("Float", Value::Float(1e300), "1e+300"),
        ("Float", Value::Float(5e-324), "5e-324"),
        ("Boolean", Value::Boolean(true), "true"),
        ("Decimal", decimal("-12.50"), "\"-12.50\""),
        ("Decimal", decimal("0.00"), "\"0.00\""),
        ("Decimal", decimal("0e5"), "\"0\""),
        ("Decimal", decimal("15e2"), "\"1500\""),
        ("Decimal", decimal("1e-7"), "\"0.0000001\""),
        ("String", Value::String("\"\\/\n\r\t\u{8}\u{c}\0\u{1f}\u{7f}é👍\u{2028}".into()), "\"\\\"\\\\/\\n\\r\\t\\u0008\\u000c\\u0000\\u001f\u{7f}é👍\u{2028}\""),
        ("DateTime", Value::DateTime(day.and_time(time(0)).and_utc()), "\"0001-02-03T04:05:06Z\""),
        ("DateTime", Value::DateTime(day.and_time(time(120)).and_utc()), "\"0001-02-03T04:05:06.000120Z\""),
        ("Date", Value::Date(day), "\"0001-02-03\""),
        ("Time", Value::Time(time(0)), "\"04:05:06\""),
        ("Time", Value::Time(time(500_000)), "\"04:05:06.500000\""),
        ("Duration", Value::Duration(0), "\"PT0S\""),
        ("Duration", Value::Duration(5_400_000_000), "\"PT1H30M\""),
        ("Duration", Value::Duration(3_600_000_000), "\"PT1H\""),
        ("Duration", Value::Duration(3_601_000_000), "\"PT1H0M1S\""),
        ("Duration", Value::Duration(90_000_000), "\"PT1M30S\""),
        ("Duration", Value::Duration(-500_000), "\"-PT0.500000S\""),
        ("Duration", Value::Duration(i64::MIN), "\"-PT2562047788H0M54.775808S\""),
        ("Uuid", Value::Uuid("A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11".into()), "\"a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11\""),
        ("Bytes", Value::Bytes(vec![0xfb, 0xff]), "\"+/8=\""),
        ("Json?", Value::Json(Tree::Null.into()), "null"),
        ("Int[]", Value::List(vec![Value::Int(1), Value::Int(2)].into()), "[1,2]"),
        ("Int[]", Value::List(vec![].into()), "[]"),
    ] {
        assert_eq!(field(ty, value).as_deref(), Ok(json), "{ty}");
    }
}

#[test]
fn a_value_that_does_not_have_the_type_is_an_error_with_its_path() {
    let text = |text: &str| Value::String(text.into());
    let object = |entries: &[(&str, Value)]| Value::Object(entries.iter().map(|(key, value)| (key.to_string(), value.clone())).collect::<Vec<_>>().into());
    for (ty, value, path, code) in [
        ("Int", Value::BigInt(1), "x", Code::Type),
        ("Int", Value::Null, "x", Code::NullNotAllowed),
        ("Int[]", Value::Int(1), "x", Code::Type),
        ("Int[]", Value::List(vec![Value::Int(1), text("SECRET")].into()), "x.1", Code::Type),
        ("Int[]", Value::List(vec![Value::Null].into()), "x.0", Code::NullNotAllowed),
        ("Float", Value::Float(f64::NAN), "x", Code::Type),
        ("Uuid", Value::Uuid("SECRET".into()), "x", Code::Type),
        ("Date", Value::Date(NaiveDate::from_ymd_opt(10_000, 1, 1).unwrap()), "x", Code::Type),
        ("Decimal", Value::Decimal("1e1000".parse().unwrap()), "x", Code::Type),
        ("Role", text("SECRET"), "x", Code::NotAccepted),
        ("\"a\"", text("SECRET"), "x", Code::NotAccepted),
        ("Dog", Value::Int(1), "x", Code::Type),
        ("Dog", object(&[]), "x.k", Code::Required),
        ("Pet", object(&[]), "x.k", Code::Discriminator),
        ("Pet", object(&[("kind", text("SECRET"))]), "x.k", Code::Discriminator),
        ("Pet", Value::Null, "x", Code::NullNotAllowed),
        ("Pet", object(&[("kind", text("cat")), ("lives", text("SECRET"))]), "x.lives", Code::Type),
        ("Json", Value::Json(Tree::Object(vec![("a".into(), Tree::List(vec![Tree::Scalar(Value::Int(1))]))]).into()), "x.a.0", Code::Type),
    ] {
        let issue = field(ty, value.clone()).expect_err(ty);
        let shown: Vec<_> = issue.path.iter().map(|part| match part {
            PathPart::Key(key) => key.clone(),
            PathPart::Index(i) => i.to_string(),
        }).collect();
        assert_eq!((shown.join(".").as_str(), issue.code), (path, code), "{ty} {value:?}");
        assert!(!format!("{issue:?}").contains("SECRET"));
    }
}

#[test]
fn a_value_has_at_most_128_levels() {
    let lists = |levels: usize| (0..levels).fold(Tree::Null, |inner, _| Tree::List(vec![inner]));
    assert_eq!(text(write_tree(&lists(128))), "[".repeat(128) + "null" + &"]".repeat(128));
    assert_eq!(write_tree(&lists(129)), Err(Issue::depth()));
    assert!(field("Json", Value::Json(lists(127).into())).is_ok());
    assert_eq!(field("Json", Value::Json(lists(128).into())), Err(Issue::depth()));
    let schema = parse("type Node {\n next Node[]\n}").unwrap();
    let node = |levels: usize| (1..levels).fold(Value::Object(vec![("next".into(), Value::List(vec![].into()))].into()), |inner, _| Value::Object(vec![("next".into(), Value::List(vec![inner].into()))].into()));
    let write_node = |levels| write(&schema, schema.id("Node").unwrap(), &node(levels));
    assert!(json::read(&write_node(64).unwrap()).is_ok());
    assert_eq!(write_node(65), Err(Issue::depth()));
}

/// xorshift64
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: u64) -> u64 {
        self.next() % end
    }

    /// Small and large values, and the ends.
    fn whole(&mut self) -> i64 {
        match self.below(8) {
            0 => i64::MIN,
            1 => i64::MAX,
            2 => 0,
            _ => self.next() as i64 >> self.below(64),
        }
    }

    fn time(&mut self) -> NaiveTime {
        let nanos = match self.below(3) {
            0 => 0,
            1 => self.below(1_000) as u32 * 1_000_000,
            _ => self.below(1_000_000_000) as u32,
        };
        NaiveTime::from_num_seconds_from_midnight_opt(self.below(86_400) as u32, nanos).unwrap()
    }

    fn date(&mut self) -> NaiveDate {
        let ends = [NaiveDate::from_ymd_opt(1, 1, 1).unwrap(), NaiveDate::from_ymd_opt(9999, 12, 31).unwrap()];
        match self.below(20) {
            i @ 0..=1 => ends[i as usize],
            _ => NaiveDate::from_num_days_from_ce_opt(1 + self.below(ends[1].num_days_from_ce() as u64) as i32).unwrap(),
        }
    }

    fn text(&mut self) -> String {
        let count = self.below(12);
        (0..count).map(|_| {
            let end = [0x20, 0x80, 0x800, 0x11_0000][self.below(4) as usize];
            char::from_u32(self.below(end) as u32).unwrap_or('"')
        }).collect()
    }

    fn number(&mut self) -> String {
        let mut digits = |least: u64, most: u64| (0..least + self.below(most)).map(|_| char::from(b'0' + self.below(10) as u8)).collect::<String>();
        let (whole, fraction) = (digits(1, 25), digits(0, 25));
        let sign = ["", "-"][self.below(2) as usize];
        let whole = match whole.trim_start_matches('0') {
            "" => "0",
            rest => rest,
        };
        let exponent = match self.below(3) {
            0 => format!("e{}", self.below(1_600) as i64 - 800),
            _ => String::new(),
        };
        if fraction.is_empty() { format!("{sign}{whole}{exponent}") } else { format!("{sign}{whole}.{fraction}{exponent}") }
    }

    fn tree(&mut self, levels: u64) -> Tree {
        match self.below(if levels == 0 { 4 } else { 6 }) {
            0 => Tree::Null,
            1 => Tree::Boolean(self.below(2) == 0),
            2 => Tree::Number(Number::new(self.number()).unwrap()),
            3 => Tree::Text(self.text()),
            4 => Tree::List((0..self.below(4)).map(|_| self.tree(levels - 1)).collect()),
            // The index makes each key different.
            _ => Tree::Object((0..self.below(4)).map(|i| (self.text() + &i.to_string(), self.tree(levels - 1))).collect()),
        }
    }

    fn value(&mut self, scalar: Scalar) -> Value {
        match scalar {
            Scalar::Int => Value::Int([self.whole() as i32, i32::MIN, i32::MAX][(self.below(20) as usize).saturating_sub(17)]),
            Scalar::BigInt => Value::BigInt(self.whole()),
            Scalar::Float => Value::Float(match self.below(3) {
                0 => self.whole() as f64,
                1 => self.whole() as f64 / 1000.0,
                _ => Some(f64::from_bits(self.next())).filter(|n| n.is_finite()).unwrap_or(f64::MAX),
            }),
            Scalar::Boolean => Value::Boolean(self.below(2) == 0),
            Scalar::String => Value::String(self.text()),
            Scalar::DateTime => Value::DateTime(DateTime::from_naive_utc_and_offset(self.date().and_time(self.time()), chrono::Utc)),
            Scalar::Date => Value::Date(self.date()),
            Scalar::Time => Value::Time(self.time()),
            Scalar::Duration => Value::Duration(self.whole()),
            Scalar::Uuid => {
                let hex = format!("{:016x}{:016X}", self.next(), self.next());
                Value::Uuid([&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-"))
            }
            Scalar::Json => Value::Json(self.tree(3).into()),
            Scalar::Decimal => Value::Decimal(self.number().parse().unwrap()),
            Scalar::Bytes => Value::Bytes((0..self.below(20)).map(|_| self.next() as u8).collect()),
        }
    }
}

#[test]
fn a_json_null_is_a_null() {
    let null = Value::Json(Tree::Null.into());
    for (ty, value) in [("Json", null.clone()), ("Json[]", null.clone()), ("Json[]", Value::List(vec![null].into()))] {
        assert_eq!(field(ty, value).unwrap_err().code, Code::NullNotAllowed, "{ty}");
    }
}

#[test]
fn the_strict_reader_gives_each_written_value_back() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let scalars: Vec<Scalar> = ["Int", "BigInt", "Float", "Boolean", "String", "DateTime", "Date", "Time", "Duration", "Uuid", "Json", "Decimal", "Bytes"].map(|name| Scalar::from_name(name).unwrap()).into();
    for scalar in scalars {
        let schema = parse(&format!("type A {{\n x {}[]\n}}", scalar.name())).unwrap();
        let values: Vec<Value> = (0..3_000).map(|_| random.value(scalar)).filter(|value| *value != Value::Json(Tree::Null.into())).collect();
        let json = write(&schema, schema.id("A").unwrap(), &Value::Object(vec![("x".into(), Value::List(values.clone().into()))].into())).unwrap();
        let Value::Object(keys) = read_strict(&schema, "A", &json) else { panic!() };
        let Value::List(back) = &keys[0].1 else { panic!() };
        assert_eq!(back.len(), values.len());
        for (value, back) in values.iter().zip(back.iter()) {
            match (value, back) {
                (Value::Float(a), Value::Float(b)) => assert_eq!(a.to_bits(), b.to_bits()),
                (Value::Decimal(a), Value::Decimal(b)) if a.sign() != bigdecimal::num_bigint::Sign::NoSign => assert_eq!(a.to_plain_string(), b.to_plain_string()),
                (Value::Uuid(a), Value::Uuid(b)) => assert_eq!(a.to_lowercase(), *b),
                // The writer cuts to microseconds.
                (Value::Time(a), Value::Time(b)) => assert_eq!(a.with_nanosecond(a.nanosecond() / 1_000 * 1_000), Some(*b)),
                (Value::DateTime(a), Value::DateTime(b)) => assert_eq!(a.with_nanosecond(a.nanosecond() / 1_000 * 1_000), Some(*b)),
                _ => assert_eq!(value, back),
            }
        }
    }
}

#[test]
fn a_named_type_has_the_form_of_its_target() {
    let schema = parse(&format!("{TYPES}type Pets = Pet?[][]\ntype Day = Date")).unwrap();
    let json = r#"[[{"k":"cat","lives":1},null],[],[{"k":"dog"}]]"#;
    let value = read_strict(&schema, "Pets", json.as_bytes());
    assert_eq!(text(write(&schema, schema.id("Pets").unwrap(), &value)), json);
    assert_eq!(text(write(&schema, schema.id("Day").unwrap(), &read_strict(&schema, "Day", b"\"2026-01-31\""))), "\"2026-01-31\"");
    let nulls = || Value::List(vec![Value::Null].into());
    assert_eq!(field("Date?[]", nulls()).unwrap(), "[null]");
    assert_eq!(field("Date[]", nulls()).unwrap_err().path, vec![crate::PathPart::Key("x".into()), crate::PathPart::Index(0)]);
}

#[test]
fn the_kept_keys_are_after_the_fields() {
    let schema = parse("type A {\n a Int @alias(\"b\") @optional\n c Int\n @@extra(allow)\n}").unwrap();
    let id = schema.id("A").unwrap();
    let json = r#"{"z":[1.50,{"y":null}],"":null,"c":1,"10":"x","__proto__":{}}"#;
    let written = text(write(&schema, id, &read_strict(&schema, "A", json.as_bytes())));
    assert_eq!(written, r#"{"c":1,"z":[1.50,{"y":null}],"":null,"10":"x","__proto__":{}}"#);
    // A host can build a value that no check gives.
    let with = |key: &str, item| write(&schema, id, &Value::Object(vec![("c".into(), Value::Int(1)), (key.into(), item)].into())).unwrap_err();
    assert_eq!(with("b", Value::Null), Issue { path: vec![PathPart::Key("b".into())], ..Issue::extra() });
    assert_eq!(with("z", Value::Int(1)), Issue { path: vec![PathPart::Key("z".into())], ..Issue::scalar(Scalar::Json) });
    let nested = |levels| Value::Json((0..levels).fold(crate::Tree::Null, |inner, _| crate::Tree::List(vec![inner])).into());
    assert_eq!(with("z", nested(MAX_DEPTH)), Issue::depth());
    assert!(write(&schema, id, &Value::Object(vec![("c".into(), Value::Int(1)), ("z".into(), nested(MAX_DEPTH - 1))].into())).is_ok());
}

#[test]
fn a_float_has_the_form_of_python() {
    let cases = [
        (0.0, "0.0"), (-0.0, "-0.0"), (100.0, "100.0"), (0.0001, "0.0001"), (0.00001, "1e-05"), (-0.000_012_5, "-1.25e-05"),
        (1e15, "1000000000000000.0"), (1e16, "1e+16"), (-1.5e300, "-1.5e+300"), (5e-324, "5e-324"),
    ];
    for (n, text) in cases {
        let mut out = vec![];
        put_float(&mut out, n);
        assert_eq!(String::from_utf8(out).unwrap(), text);
    }
}

#[test]
fn a_float_has_the_shortest_text() {
    let mut bits = 1u64;
    let random = std::iter::repeat_with(|| {
        bits = bits.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        f64::from_bits(bits ^ (bits >> 29))
    });
    let edges = [0.0, 1.0, 1.5, 0.1, 1e-4, 1e-5, 9.999e-5, 1e15, 1e16, 1e17, 9_007_199_254_740_993.0, 123_456.789, f64::MAX, f64::MIN_POSITIVE, 5e-324];
    let near = edges.into_iter().flat_map(|n: f64| [n, n.next_up(), n.next_down()]);
    let small = (0..20_000).map(|n| f64::from(n) / 100.0);
    for n in near.chain(small).chain(random.take(200_000)).filter(|n| n.is_finite()).flat_map(|n| [n, -n, n % 1e6]) {
        let mut out = vec![];
        put_float(&mut out, n);
        let (written, rust) = (String::from_utf8(out).unwrap(), format!("{n:e}"));
        assert_eq!(written.parse(), Ok(n), "{written}");
        // Two texts can be equally near to `n`, so only the count of digits is the same.
        let digits = |text: &str| text.split('e').next().unwrap().replace(['-', '.'], "").trim_matches('0').len();
        assert_eq!(digits(&written), digits(&rust), "{written} {rust}");
    }
}

#[test]
fn a_text_has_an_escape_at_each_place() {
    let slow = |text: &str| {
        let escape = |c| match c {
            '"' => "\\\"".into(),
            '\\' => "\\\\".into(),
            '\n' => "\\n".into(),
            '\r' => "\\r".into(),
            '\t' => "\\t".into(),
            '\0'..='\x1f' => format!("\\u{:04x}", u32::from(c)),
            c => c.to_string(),
        };
        format!("x\"{}\"", text.chars().map(escape).collect::<String>())
    };
    let check = |text: &str| {
        let mut out = b"x".to_vec();
        put_text(&mut out, text);
        assert_eq!(String::from_utf8(out).unwrap(), slow(text), "{text:?}");
    };
    for filler in ["a !#[]~\u{7f}", "é漢👍\u{80}"] {
        for length in 0..=40 {
            let plain: Vec<char> = filler.chars().cycle().take(length).collect();
            check(&plain.iter().collect::<String>());
            for special in ('\0'..=' ').chain(['"', '\\']) {
                for place in 0..length {
                    let mut text = plain.clone();
                    text[place] = special;
                    check(&text.iter().collect::<String>());
                    text[length - 1] = '"';
                    check(&text.iter().collect::<String>());
                }
            }
        }
    }
}
