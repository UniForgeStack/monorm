use serde_json::json;

use super::*;

#[test]
fn a_number_has_the_form_of_json() {
    for text in ["0", "-0", "10", "-1.50", "1e5", "1E+05", "0.0e-0", &"9".repeat(5_000)] {
        assert_eq!(Number::new(text).map(|n| n.as_str().to_string()).as_deref(), Some(text));
    }
    for text in ["", "-", "+1", "01", "-01", ".5", "1.", "1.e1", "1e", "1e+", "0x1", "1 ", " 1", "NaN", "Infinity", "-Infinity", "1_000", "١"] {
        assert_eq!(Number::new(text), None, "{text}");
    }
    let floats = [1.0, -0.0, 0.1, 1e300, 5e-324, f64::MAX].map(|n| Number::from_f64(n).unwrap());
    assert_eq!(floats.each_ref().map(Number::as_str), ["1.0", "-0.0", "0.1", "1e+300", "5e-324", "1.7976931348623157e+308"]);
    assert!(floats.iter().all(|n| Number::new(n.as_str()).as_ref() == Some(n)));
    assert_eq!([f64::NAN, f64::INFINITY].map(Number::from_f64), [None, None]);
    assert_eq!((Number::from(i64::MIN).as_str(), Number::from(u64::MAX).as_str()), ("-9223372036854775808", "18446744073709551615"));
}

#[test]
fn a_value_of_serde_json_goes_both_ways() {
    let value = json!({"a": [null, true, [], {}, [1, -2.5, u64::MAX]], "b": {"c": "é", "d": [[]]}, "e": 1e300});
    let tree = Tree::from(value.clone());
    assert_eq!(tree.to_serde(), Some(value));
    let Tree::Object(keys) = &tree else { panic!("{tree:?}") };
    assert_eq!(keys.iter().map(|(key, _)| key.as_str()).collect::<Vec<_>>(), ["a", "b", "e"]);
    for value in [json!(null), json!([]), json!({}), json!("a")] {
        assert_eq!(Tree::from(value.clone()).to_serde(), Some(value));
    }
    assert_eq!(Tree::Number(Number::new("1e999").unwrap()).to_serde(), None);
    assert_eq!(Tree::List(vec![Tree::Scalar(Value::Int(1))]).to_serde(), None);
}
