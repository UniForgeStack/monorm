//! The one list of the raw-SQL slots of a model: field expressions and defaults, index keys and filters, check and exclusion
//! constraints, trigger and policy texts, and the view body.
//! Placeholder resolution, dialect tags and the error of a foreign fragment all walk this list, so a new slot needs one edit here.

use serde_json::{Map, Value};

/// One raw-SQL text of a model, found by [`walk`].
pub struct Slot {
    /// The collection of the model that holds the item: `fields`, `indexes`, `constraints`, `triggers`, `policies` or `sql_view`.
    pub collection: &'static str,
    /// The position of the item in its collection (0 for `sql_view`).
    pub item: usize,
    /// The attribute in words: `default`, `check`, `write_sql`, `where`, `body`...
    pub what: &'static str,
    /// The slot in words for an error: `field title check`, `index 0 key 1`, `trigger audit body`.
    pub label: String,
    /// The slot name in `native_expression_slots`, for a slot that the compiler can render natively.
    pub path: Option<String>,
}

fn str_slots(
    item: &mut Value,
    keys: &[(&'static str, &'static str)],
    mut at: impl FnMut(&'static str, &mut String) -> Result<(), String>,
) -> Result<(), String> {
    for (key, what) in keys {
        if let Some(Value::String(s)) = item.get_mut(*key) { at(what, s)?; }
    }
    Ok(())
}

/// Calls `f` for each raw-SQL text of the model object, in a fixed order.
/// The model is in the JSON form of the IR, with or without a `dialect` key on its items.
pub fn walk(model: &mut Map<String, Value>, mut f: impl FnMut(&Slot, &mut String) -> Result<(), String>) -> Result<(), String> {
    let name = |item: &Value| item.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    let items = |model: &mut Map<String, Value>, key: &str| -> Vec<usize> {
        model.get(key).and_then(Value::as_array).map(|a| (0..a.len()).collect()).unwrap_or_default()
    };
    for i in items(model, "fields") {
        let item = &mut model.get_mut("fields").and_then(Value::as_array_mut).expect("fields")[i];
        let n = name(item);
        let mut slot = |what: &'static str, path: Option<String>, label: String, text: &mut String| f(&Slot { collection: "fields", item: i, what, label, path }, text);
        if let Some(Value::String(s)) = item.get_mut("check") { slot("check", Some(format!("field:{n}")), format!("field {n} check"), s)?; }
        if let Some(Value::String(s)) = item.get_mut("generated").and_then(|g| g.get_mut("sql")) { slot("generated", Some(format!("generated:{n}")), format!("field {n} generated"), s)?; }
        for (key, what) in [("default_sql", "default"), ("read_sql", "read_sql"), ("write_sql", "write_sql")] {
            if let Some(Value::String(s)) = item.get_mut(key) { slot(what, None, format!("field {n} {what}"), s)?; }
        }
    }
    for i in items(model, "indexes") {
        let item = &mut model.get_mut("indexes").and_then(Value::as_array_mut).expect("indexes")[i];
        for (k, key) in item.get_mut("columns").and_then(Value::as_array_mut).into_iter().flatten().enumerate() {
            if let Some(Value::String(s)) = key.get_mut("expr") {
                f(&Slot { collection: "indexes", item: i, what: "key", label: format!("index {i} key {k}"), path: Some(format!("index:{i}:key:{k}")) }, s)?;
            }
        }
        if let Some(Value::String(s)) = item.get_mut("where") {
            f(&Slot { collection: "indexes", item: i, what: "where", label: format!("index {i} where"), path: Some(format!("index:{i}:where")) }, s)?;
        }
    }
    for i in items(model, "constraints") {
        let item = &mut model.get_mut("constraints").and_then(Value::as_array_mut).expect("constraints")[i];
        match item.get("kind").and_then(Value::as_str) {
            Some("check") => {
                if let Some(Value::String(s)) = item.get_mut("expr") {
                    f(&Slot { collection: "constraints", item: i, what: "expr", label: format!("check {i}"), path: Some(format!("check:{i}")) }, s)?;
                }
            }
            Some("exclude") => {
                for (k, e) in item.get_mut("elements").and_then(Value::as_array_mut).into_iter().flatten().enumerate() {
                    if let Some(Value::String(s)) = e.get_mut("expr") {
                        f(&Slot { collection: "constraints", item: i, what: "key", label: format!("exclude {i} key {k}"), path: Some(format!("exclude:{i}:key:{k}")) }, s)?;
                    }
                }
                if let Some(Value::String(s)) = item.get_mut("where") {
                    f(&Slot { collection: "constraints", item: i, what: "where", label: format!("exclude {i} where"), path: Some(format!("exclude:{i}:where")) }, s)?;
                }
            }
            _ => {}
        }
    }
    for i in items(model, "triggers") {
        let item = &mut model.get_mut("triggers").and_then(Value::as_array_mut).expect("triggers")[i];
        let n = name(item);
        str_slots(item, &[("when", "when"), ("body", "body")], |what, s| f(&Slot { collection: "triggers", item: i, what, label: format!("trigger {n} {what}"), path: None }, s))?;
    }
    for i in items(model, "policies") {
        let item = &mut model.get_mut("policies").and_then(Value::as_array_mut).expect("policies")[i];
        let n = name(item);
        str_slots(item, &[("using", "using"), ("with_check", "with check")], |what, s| f(&Slot { collection: "policies", item: i, what, label: format!("policy {n} {what}"), path: None }, s))?;
    }
    if let Some(Value::String(s)) = model.get_mut("sql_view").and_then(|v| v.get_mut("body")) {
        f(&Slot { collection: "sql_view", item: 0, what: "view body", label: "view body".into(), path: None }, s)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn it_visits_each_raw_text_once_with_its_label_and_path() {
        let mut m = json!({
            "fields": [{"name": "a", "check": "x", "generated": {"sql": "g"}, "default_sql": "d", "read_sql": "r", "write_sql": "w", "db_type": "t"}],
            "indexes": [{"columns": [{"field": "a"}, {"expr": "e"}], "where": "w"}],
            "constraints": [{"kind": "unique", "fields": ["a"]}, {"kind": "check", "expr": "c"}, {"kind": "exclude", "elements": [{"expr": "k", "operator": "="}], "where": "ew"}],
            "triggers": [{"name": "t", "when": "tw", "body": "tb"}],
            "policies": [{"name": "p", "using": "u", "with_check": "wc"}],
            "sql_view": {"body": "v"},
        });
        let mut seen = vec![];
        walk(m.as_object_mut().unwrap(), |s, text| { seen.push((s.label.clone(), s.path.clone(), text.clone())); Ok(()) }).unwrap();
        let labels: Vec<&str> = seen.iter().map(|(l, _, _)| l.as_str()).collect();
        assert_eq!(labels, [
            "field a check", "field a generated", "field a default", "field a read_sql", "field a write_sql",
            "index 0 key 1", "index 0 where", "check 1", "exclude 2 key 0", "exclude 2 where",
            "trigger t when", "trigger t body", "policy p using", "policy p with check", "view body",
        ]);
        assert_eq!(seen[0].1.as_deref(), Some("field:a"));
        assert_eq!(seen[8].1.as_deref(), Some("exclude:2:key:0"));
    }

    #[test]
    fn a_visit_can_change_a_text() {
        let mut m = json!({"triggers": [{"name": "t", "body": "old"}]});
        walk(m.as_object_mut().unwrap(), |_, text| { *text = "new".into(); Ok(()) }).unwrap();
        assert_eq!(m["triggers"][0]["body"], "new");
    }
}
