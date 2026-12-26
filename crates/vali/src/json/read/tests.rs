use serde_json::Value as Json;

use super::*;
use crate::{Code, Value};

fn number(text: &str) -> Tree {
    Tree::Number(Number::new(text).unwrap())
}

/// `line:column reason`
fn error(input: &[u8]) -> String {
    let issue = read(input).expect_err(&String::from_utf8_lossy(input));
    assert_eq!((issue.code, issue.path.len()), (Code::Json, 0));
    let [("line", Value::BigInt(line)), ("column", Value::BigInt(column))] = issue.parameters[..] else { panic!("{:?}", issue.parameters) };
    let start = format!("is not valid JSON at line {line}, column {column}: ");
    format!("{line}:{column} {}", issue.message.strip_prefix(&start).unwrap_or_else(|| panic!("{}", issue.message)))
}

/// Cases in the style of JSONTestSuite.
const GOOD: [&str; 44] = [
    "null", "true", " false ", "\t\r\n0\n", "-0", "-0.0", "1", "-12", "0.5", "1e5", "1E5", "1e+05", "1e-7", "-1.25E-3", "0e1", "0.0000000000000000001",
    "123456789012345678", "\"\"", "\"é👍\"", "\"\u{7f}\u{2028}\u{feff}\u{ffff}\"", r#""\"\\\/\b\f\n\r\t""#, r#""\u0000\u001F\u00e9\uFFFF""#, r#""\uD83D\uDE00""#, r#""\ud83d\ude00x""#,
    r#""\\u0041""#, r#""\\""#, "[]", "[ ]", "[[]]", "[null, 1, \"a\", {}]", "[1\n,2]", "[\"a\",0,-1.0]", "{}", "{ }", r#"{"a":1}"#, r#"{"a" : [ 1 , 2 ] , "b" : { "c" : null } }"#,
    r#"{"":0}"#, r#"{"\u0061b":0}"#, r#"{"a":{"a":{"a":{}}}}"#, "[true,false,null]", "[\"\u{0080}\"]", "[1.0,1.00]", "[[[[[[[[[[1]]]]]]]]]]", "[\"# // /* */\"]",
];

const BAD: [&str; 98] = [
    "", " ", "\n", "[", "]", "{", "}", ",", ":", "[1", "[1,", "[1,]", "[,1]", "[1,,2]", "[1 2]", "[1}", "[\"a\"", "[\"a\",\n", "[1:2]", "[][]", "[]]", "[],", "1 2", "1,", "\"a\" \"b\"", "{}x", "[1] // a",
    "/* a */ 1", "# a\n1", "[1 /* a */]", "{,}", "{\"a\"}", "{\"a\":}", "{\"a\":1,}", "{\"a\":1,,\"b\":2}", "{\"a\":1 \"b\":2}", "{\"a\" 1}", "{\"a\"::1}", "{\"a\":1", "{\"a\":", "{\"a\"", "{\"a", "{a:1}", "{'a':1}", "{1:1}",
    "{null:1}", "{[]:1}", "{\"a\":1]", "{\"a\",1}", "nul", "nulll", "Null", "TRUE", "True", "tru", "falsey", "undefined", "NaN", "-NaN", "Infinity", "-Infinity", "+1", "-", "--1", "- 1", "01", "-01", "00", "1.", "-1.", ".5", "-.5",
    "1.e1", "1e", "1e+", "1E-", "1e1.5", "1ea", "1.2.3", "0x1F", "1_000", "1a", "１", "\"", "\"a", "\"\\", "\"\\\"", "'a'", "\"\\x41\"", "\"\\a\"", "\"\\U0041\"", "\"\\u12\"", "\"\\u12G4\"", "\"\\u+123\"",
    "\"a\tb\"", "\"a\nb\"", "\u{a0}1", "[1\u{c}]",
];

#[test]
fn the_reader_agrees_with_serde_json() {
    for json in GOOD {
        let reference: Json = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
        assert_eq!(read(json.as_bytes()).unwrap_or_else(|e| panic!("{json}: {e:?}")).to_serde(), Some(reference), "{json}");
    }
    for json in BAD {
        assert!(serde_json::from_str::<Json>(json).is_err(), "{json}");
        error(json.as_bytes());
    }
}

/// Each prefix of a text, and the text with one byte changed.
#[test]
fn a_changed_text_has_the_same_result_as_in_serde_json() {
    let json = r#" {"a": [1.5e3, -0, "x\ud83d\ude00\n"], "é": {"b": null, "cde": true}} "#.as_bytes();
    let agree = |input: &[u8]| {
        let reference = serde_json::from_slice::<Json>(input).ok();
        let tree = read(input).ok();
        // `serde_json` refuses a number that is too large for an `f64`; the tree keeps it.
        if let (None, Some(tree)) = (&reference, &tree) {
            assert_eq!(tree.to_serde(), None, "{}", String::from_utf8_lossy(input));
        } else {
            assert_eq!(tree.map(|tree| tree.to_serde()), reference.map(Some), "{}", String::from_utf8_lossy(input));
        }
    };
    for end in 0..json.len() {
        agree(&json[..end]);
        for byte in *b"\"\\,:[]{}09-+.eEu/ \n\x00\x1f\x7f\x80\xc3\xff" {
            agree(&[&json[..end], &[byte], &json[end + 1..]].concat());
            agree(&[&json[..end], &[byte], &json[end..]].concat());
        }
    }
}

#[test]
fn a_lone_surrogate_and_bytes_that_are_not_utf_8_are_errors() {
    for json in [r#""\ud800""#, r#""\udc00""#, r#""\ud800\ud800""#, r#""\ud800x""#, r#""\ud800\n""#, r#""\ude00\ud83d""#, r#""\ud800\u00""#] {
        assert!(error(json.as_bytes()).ends_with("one half of a surrogate pair"), "{json}");
        assert!(serde_json::from_str::<Json>(json).is_err(), "{json}");
    }
    let bytes: [(&[u8], &str); 6] = [
        (b"\"\xff\"", "1:2"), (b"[\n\"\xc3\xa9\xc3\"]", "2:3"), (b"\"\xc0\x80\"", "1:2"), (b"\"\xed\xa0\x80\"", "1:2"), (b"\xff\xfe1\x00", "1:1"), (b"\"\xf4\x90\x80\x80\"", "1:2"),
    ];
    for (input, place) in bytes {
        assert_eq!(error(input), format!("{place} the text is not UTF-8"));
    }
}

#[test]
fn an_error_has_the_line_and_the_column() {
    for (json, place) in [
        ("", "1:1 expected a value"),
        ("\u{feff}1", "1:1 expected a value"),
        ("[1,]", "1:4 expected a value"),
        ("{\"a\": 1,\n \"é\" 2}", "2:6 expected `:`"),
        ("[\"é👍\" 1]", "1:7 expected `,` or `]`"),
        ("{\"a\": 1 \"b\"", "1:9 expected `,` or `}`"),
        ("{\"a\": 1, }", "1:10 expected a key in double quotes"),
        ("{} // a", "1:4 text after the value"),
        ("01", "1:2 text after the value"),
        ("[\r\n-]", "2:2 expected a digit"),
        ("1.x", "1:3 expected a digit"),
        ("1e+", "1:4 expected a digit"),
        ("\"ab", "1:4 a string has no end"),
        ("\"a\nb\"", "1:3 a control character in a string"),
        ("\"a\\x\"", "1:3 an unknown escape in a string"),
        ("\"\\u12G4\"", "1:2 expected 4 hexadecimal digits after `\\u`"),
        ("NaN", "1:1 expected a value"),
    ] {
        assert_eq!(error(json.as_bytes()), place, "{json}");
    }
    assert!(!format!("{:?}", read(b"{\"SECRET\": SECRET}")).contains("SECRET"));
}

#[test]
fn the_reader_stops_at_the_depth_limit() {
    let lists = |levels: usize| "[".repeat(levels) + &"]".repeat(levels);
    assert!(read(lists(128).as_bytes()).is_ok());
    let objects = "{\"a\":".repeat(128) + "1" + &"}".repeat(128);
    assert!(read(objects.as_bytes()).is_ok());
    // The second part of the rows is not valid, but the limit comes first.
    for json in [lists(129), "[".repeat(1_000_000), "{\"a\":".repeat(129), "[{\"a\":".repeat(100_000), format!("{{\"a\":{objects}}}")] {
        assert_eq!(read(json.as_bytes()), Err(Issue::depth()));
    }
}

#[test]
fn a_number_keeps_its_text_and_an_object_the_order_of_its_keys() {
    let digits = "9".repeat(100_000);
    let json = format!(r#"{{"z": 1.50, "a": [-0, 1E+05, {digits}], "m": 0.1000}}"#);
    let expected = Tree::Object(vec![
        ("z".into(), number("1.50")),
        ("a".into(), Tree::List(vec![number("-0"), number("1E+05"), number(&digits)])),
        ("m".into(), number("0.1000")),
    ]);
    assert_eq!(read(json.as_bytes()), Ok(expected));
}

#[test]
fn a_key_that_an_object_has_twice_is_an_error_at_the_second_one() {
    let place = |json: &str| {
        let issue = read(json.as_bytes()).unwrap_err();
        assert_eq!(issue.code, crate::Code::Json);
        issue.message
    };
    let twice = |line: usize, column: usize| Issue::json(line, column, "the object has this key twice").message;
    assert_eq!(place(r#"{"a": 1, "b": 2, "a": "x"}"#), twice(1, 18));
    assert_eq!(place("{\"secret\": 1,\n \"\\u0073ecret\": 2}"), twice(2, 2));
    assert_eq!(place(r#"{"a": {"b": 1, "b": 1}}"#), twice(1, 16));
    assert_eq!(place(r#"[{"a": 1}, {"é": 1, "é": 2, "é": 3}]"#), twice(1, 21));
    assert!(read(br#"[{"a": {"a": 1}}, {"a": 1, "A": 2}]"#).is_ok());
}

#[test]
fn many_keys_take_linear_time() {
    let keys = |last: usize| format!("{{{},\"k{last}\": 0}}", (0..100_000).map(|i| format!("\"k{i}\": {i}")).collect::<Vec<_>>().join(","));
    let start = std::time::Instant::now();
    assert!(read(keys(100_000).as_bytes()).is_ok());
    assert!(read(keys(99_999).as_bytes()).unwrap_err().message.contains("twice"));
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
}
