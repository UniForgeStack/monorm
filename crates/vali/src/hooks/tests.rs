use std::sync::Arc;

use super::*;
use crate::{json, parse, Mode};

const TREE: &str = r#"
type Item {
  size  Int @alias("s") @range(min: 1) @hook("f1") @hook("f2")
  @@check(size != 13)
  @@hook("item")
}
type Box {
  label String? @hook("label")
  items Item[]  @alias("list") @hook("items") @length(max: 3)
  @@hook("box1")
  @@hook("box2")
}
"#;

fn shown(path: &[PathPart]) -> String {
    path.iter().map(|part| match part {
        PathPart::Key(key) => key.clone(),
        PathPart::Index(i) => i.to_string(),
    }).collect::<Vec<_>>().join(".")
}

fn path(text: &str) -> Vec<PathPart> {
    text.split('.').filter(|part| !part.is_empty()).map(|part| part.parse().map_or(PathPart::Key(part.into()), PathPart::Index)).collect()
}

/// The names of the hooks that ran, and each issue. `wrong` has the path that a hook gives in its issue.
fn run_with(types: &str, name: &str, input: &str, options: Options, wrong: &[(&str, &str)]) -> (String, Vec<String>) {
    let schema = parse(types).unwrap_or_else(|e| panic!("{}: {}", e.pos, e.msg));
    let mut hooked = schema.check_with_hooks(schema.id(name).unwrap(), json::read(input.as_bytes()).unwrap(), options);
    let mut ran = vec![];
    while let Some(call) = hooked.next_call() {
        let hook = &schema.hooks(call.id)[call.hook].name;
        ran.push(format!("{hook}@{}", shown(&call.path)));
        for (_, given) in wrong.iter().filter(|(name, _)| name == hook) {
            let place = schema.place(&call, path(given));
            hooked.add(place.clone(), format!("{hook} {}", shown(&place)));
        }
    }
    let issues = hooked.finish().map_or_else(|found| found, |_| vec![]).into_iter().map(|found| match found {
        Found::Core(issue) => format!("{} {}", issue.code, shown(&issue.path)),
        Found::Hook(text) => text,
    });
    (ran.join(" "), issues.collect())
}

fn run(input: &str, wrong: &[(&str, &str)]) -> (String, Vec<String>) {
    run_with(TREE, "Box", input, Options::default(), wrong)
}

const GOOD: &str = r#"{"label": "a", "list": [{"s": 1}, {"s": 2}]}"#;

#[test]
fn the_hooks_of_a_part_run_before_those_around_it() {
    let (ran, issues) = run(GOOD, &[]);
    assert_eq!(ran, "f1@list.0.s f2@list.0.s item@list.0 f1@list.1.s f2@list.1.s item@list.1 label@label items@list box1@ box2@");
    assert!(issues.is_empty());
}

#[test]
fn the_value_is_the_one_of_the_check() {
    let schema = parse(TREE).unwrap();
    let id = schema.id("Box").unwrap();
    let mut hooked = schema.check_with_hooks::<()>(id, json::read(GOOD.as_bytes()).unwrap(), Options::default());
    let last = std::iter::from_fn(|| hooked.next_call()).last().unwrap();
    let wanted = schema.check(id, json::read(GOOD.as_bytes()).unwrap(), Options::default()).unwrap();
    assert_eq!(last.value, wanted);
    assert_eq!(hooked.finish(), Ok(wanted));
}

#[test]
fn a_hook_runs_only_for_a_value_with_no_issue_of_the_core() {
    // A rule of a field, a check of an object, and a rule of the list around clean items.
    let (ran, issues) = run(r#"{"list": [{"s": 0}, {"s": 13}, {"s": 2}], "label": "a"}"#, &[]);
    assert_eq!(ran, "f1@list.1.s f2@list.1.s f1@list.2.s f2@list.2.s item@list.2 label@label");
    assert_eq!(issues, ["range list.0.s", "check list.1"]);
    let few = TREE.replace("max: 3", "min: 5");
    let (ran, _) = run_with(&few, "Box", r#"{"list": [{"s": 1}, {"s": 1}, {"s": 1}, {"s": 1}], "label": 5}"#, Options::default(), &[]);
    assert!(ran.ends_with("item@list.3"), "{ran}");
    let own = "type A {\n x Int @check(x > 1) @hook(\"h\")\n y Int @hook(\"h\")\n @@hook(\"all\")\n}";
    assert_eq!(run_with(own, "A", r#"{"x": 1, "y": 1}"#, Options::default(), &[]), ("h@y".into(), vec!["check x".into()]));
}

#[test]
fn a_hook_does_not_run_after_an_issue_of_another_hook_in_its_value() {
    let skipped = |wrong: &[(&str, &str)]| run(GOOD, wrong).0;
    // The second hook of the field, the object, the list and the box.
    assert_eq!(skipped(&[("f1", "")]), "f1@list.0.s f1@list.1.s label@label");
    assert_eq!(skipped(&[("label", "")]), "f1@list.0.s f2@list.0.s item@list.0 f1@list.1.s f2@list.1.s item@list.1 label@label items@list");
    assert!(skipped(&[("box1", "label")]).ends_with("items@list box1@"));
}

#[test]
fn the_issues_have_the_order_of_the_places() {
    let few = TREE.replace("max: 3", "min: 5");
    let (_, issues) = run_with(&few, "Box", r#"{"list": [{"s": 1}, {"s": 0}, {"s": 2}, {"s": 2}], "label": "a"}"#, Options::default(), &[("item", "size"), ("label", "")]);
    assert_eq!(issues, ["length list", "item list.0.s", "range list.1.s", "item list.2.s", "item list.3.s", "label label"]);
}

#[test]
fn null_and_an_absent_field_have_no_call() {
    let types = "type A {\n a Int? @hook(\"h\")\n b Int @optional @hook(\"h\")\n c Int @default(1) @hook(\"h\")\n d Int[] @hook(\"h\")\n}";
    assert_eq!(run_with(types, "A", r#"{"a": null, "d": []}"#, Options::default(), &[]).0, "h@d");
    assert_eq!(run_with(types, "A", r#"{"a": 2, "b": 2, "c": 1, "d": []}"#, Options::default(), &[]).0, "h@a h@b h@c h@d");
}

const NODES: &str = "type Node {\n  next Node? @optional\n  items Int[] @default([])\n  note Json? @optional\n  @@hook(\"node\")\n}";

/// Nodes in nodes, with `inner` as the deepest one.
fn nested(levels: usize, inner: &str) -> String {
    format!("{}{inner}{}", r#"{"next":"#.repeat(levels - 1), "}".repeat(levels - 1))
}

#[test]
fn the_values_of_the_calls_share_their_parts() {
    let schema = parse(NODES).unwrap();
    let mut hooked = schema.check_with_hooks::<()>(schema.id("Node").unwrap(), json::read(nested(2, r#"{"items":[1]}"#).as_bytes()).unwrap(), Options::default());
    let (inner, outer) = (hooked.next_call().unwrap(), hooked.next_call().unwrap());
    let result = hooked.finish().unwrap();
    let keys = |value: &Value| match value {
        Value::Object(keys) => keys.clone(),
        other => panic!("{other:?}"),
    };
    assert!(Arc::ptr_eq(&keys(&outer.value), &keys(&result)));
    assert!(Arc::ptr_eq(&keys(&inner.value), &keys(&keys(&result)[0].1)));
}

#[test]
fn the_values_of_all_calls_have_one_limit() {
    let schema = parse(NODES).unwrap();
    let run = |input: String| {
        let mut hooked = schema.check_with_hooks::<()>(schema.id("Node").unwrap(), json::read(input.as_bytes()).unwrap(), Options::default());
        let calls = std::iter::from_fn(|| hooked.next_call()).count();
        (calls, hooked.finish())
    };
    // An object, its list and the items of the list; each object around it has one more object and an empty list.
    let node = |items: usize| format!(r#"{{"items":[{}]}}"#, vec!["1"; items].join(","));
    let items = 199_998;
    assert!(matches!(run(nested(1, &node(items))), (1, Ok(_))));
    let around: usize = (0..49).map(|n| (n + 1) * 2).sum();
    assert!(matches!(run(nested(50, &node(items - around / 50))), (50, Ok(_))));
    assert_eq!(run(nested(50, &node(items - around / 50 + 1))), (0, Err(vec![Found::Core(Issue::size())])));
    // The content of a `Json` field counts too.
    let json = format!(r#"{{"note":[{}]}}"#, vec![r#"{"a":1}"#; 100_000].join(","));
    assert!(matches!(run(nested(40, &json)), (40, Ok(_))));
    assert_eq!(run(nested(60, &json)).1, Err(vec![Found::Core(Issue::size())]));
}

#[test]
fn a_check_of_the_shape_has_no_call() {
    assert_eq!(run_with(TREE, "Box", GOOD, Options { shape_only: true, mode: Some(Mode::Lax) }, &[("item", "")]), (String::new(), vec![]));
}

#[test]
fn a_path_gets_the_names_of_the_input() {
    let place = |given: &str| run(GOOD, &[("box1", given)]).1;
    assert_eq!(place(""), ["box1 "]);
    assert_eq!(place("items.1.size"), ["box1 list.1.s"]);
    assert_eq!(place("items.9.size"), ["box1 list.9.s"]);
    assert_eq!(place("list.0.size"), ["box1 list.0.s"]);
    assert_eq!(place("nope.size"), ["box1 nope.size"]);
    assert_eq!(place("items.size"), ["box1 list.size"]);
    assert_eq!(place("label.x"), ["box1 label.x"]);
    assert_eq!(run(GOOD, &[("items", "1.size")]).1, ["items list.1.s"]);
    let absent = "type A {\n b B?\n @@hook(\"h\")\n}\ntype B {\n x Int @alias(\"y\")\n}";
    assert_eq!(run_with(absent, "A", r#"{"b": null}"#, Options::default(), &[("h", "b.x")]).1, ["h b.y"]);
    // The value selects the member of a union.
    let union = "type A {\n kind \"a\" @alias(\"k\")\n x Int @alias(\"ax\")\n}\ntype B {\n kind \"b\" @alias(\"k\")\n x Int @alias(\"bx\")\n}\ntype U = A | B\ntype O {\n us U[]\n @@hook(\"o\")\n}";
    let input = r#"{"us": [{"k": "a", "ax": 1}, {"k": "b", "bx": 1}]}"#;
    assert_eq!(run_with(union, "O", input, Options::default(), &[("o", "us.0.x"), ("o", "us.1.x"), ("o", "us.2.x")]).1, ["o us.0.ax", "o us.1.bx", "o us.2.x"]);
}

#[test]
fn a_spread_copies_the_hooks_of_the_fields_and_of_the_object() {
    let base = "type Base {\n a Int @hook(\"field\")\n b Int @hook(\"field\")\n @@hook(\"base\")\n}\n";
    let types = format!("{base}type C {{\n ...Base\n}}\ntype A {{\n ...Base\n ...C\n b Int\n @@hook(\"own\")\n}}");
    assert_eq!(run_with(&types, "A", r#"{"a": 1, "b": 1}"#, Options::default(), &[]).0, "field@a base@ own@");
}

#[test]
fn only_the_types_that_lead_to_a_hook_have_hooks() {
    let schema = parse("type A {\n a A?\n u U[]\n}\ntype B {\n k \"b\"\n x Int @hook(\"h\")\n}\ntype U = B | D\ntype D {\n k \"d\"\n}\ntype C {\n c C?\n}").unwrap();
    let found: Vec<_> = schema.types().iter().map(|t| (t.name.as_str(), schema.has_hooks(schema.id(&t.name).unwrap()))).collect();
    assert_eq!(found, [("A", true), ("B", true), ("U", true), ("D", false), ("C", false)]);
}

#[test]
fn the_hooks_stop_at_the_most_issues() {
    let types = TREE.replace("max: 3", "min: 0");
    let run = |input: &str, wrong: &[(&str, &str)]| run_with(&types, "Box", input, Options::default(), wrong);
    let list = |count: usize, size: usize| format!(r#"{{"label": "a", "list": [{}]}}"#, vec![format!(r#"{{"s": {size}}}"#); count].join(", "));
    let count = |text: String| text.split(' ').count();
    let (ran, issues) = run(&list(MAX_ISSUES + 5, 1), &[("f1", ""), ("f1", "")]);
    assert_eq!((count(ran), issues.len()), (MAX_ISSUES / 2, MAX_ISSUES));
    let (ran, issues) = run(&list(MAX_ISSUES, 1), &[("f1", "")]);
    assert_eq!((count(ran), issues.len(), issues[MAX_ISSUES - 1].as_str()), (MAX_ISSUES, MAX_ISSUES, "f1 list.999.s"));
    let (ran, issues) = run(&list(MAX_ISSUES + 5, 0), &[]);
    assert_eq!((ran.as_str(), issues.len()), ("", MAX_ISSUES));
}

#[test]
fn a_value_that_is_too_deep_has_no_call() {
    // A default list makes the last level, after the calls of the parts before it.
    let types = "type A {\n first B?\n next A?\n list Int[] @default([])\n}\ntype B {\n x Int @hook(\"h\")\n}";
    let deep = (0..crate::MAX_DEPTH - 1).fold(r#"{"first": null, "next": null}"#.to_string(), |inner, _| format!(r#"{{"first": null, "next": {inner}}}"#));
    let input = deep.replacen("\"first\": null", r#""first": {"x": 1}"#, 1);
    assert_eq!(run_with(types, "A", &input, Options::default(), &[]), (String::new(), vec!["depth ".into()]));
}

#[test]
fn a_hook_runs_in_each_level_of_a_named_list() {
    let types = "type Cell {\n n Int @hook(\"n\")\n}\ntype Row = Cell?[]\ntype Grid = Row[]\ntype A {\n grid Grid @hook(\"grid\")\n}";
    let input = r#"{"grid": [[{"n": 1}, null], [{"n": 2}]]}"#;
    let (ran, issues) = run_with(types, "A", input, Options::default(), &[("n", "")]);
    assert_eq!(ran, "n@grid.0.0.n n@grid.1.0.n");
    assert_eq!(issues.len(), 2, "{issues:?}");
    let (ran, _) = run_with(types, "A", input, Options::default(), &[]);
    assert_eq!(ran, "n@grid.0.0.n n@grid.1.0.n grid@grid");
    let (ran, _) = run_with(types, "Grid", r#"[[], [{"n": 2}]]"#, Options::default(), &[]);
    assert_eq!(ran, "n@1.0.n");
}

#[test]
fn a_hook_gets_the_kept_keys_and_can_name_one() {
    let types = "type A {\n x Int @alias(\"ex\")\n @@extra(allow)\n @@hook(\"f\")\n}";
    let schema = parse(types).unwrap();
    let mut hooked = schema.check_with_hooks::<()>(schema.id("A").unwrap(), json::read(br#"{"ex": 1, "y": [2]}"#).unwrap(), Options::default());
    let call = hooked.next_call().unwrap();
    assert!(matches!(&call.value, Value::Object(keys) if keys.iter().map(|(key, _)| key.as_str()).eq(["x", "y"])));
    let place = |at: &str| run_with(types, "A", r#"{"ex": 1, "y": [2]}"#, Options::default(), &[("f", at)]).1;
    assert_eq!((place("x"), place("y.0")), (vec!["f ex".to_string()], vec!["f y.0".to_string()]));
}

#[test]
fn the_kept_keys_count_in_the_size_of_the_hook_values() {
    let hooks = |count| (0..count).map(|n| format!(" @@hook(\"h{n}\")\n")).collect::<String>();
    let json = format!(r#"{{"y":[{}]}}"#, vec!["1"; 200_000].join(","));
    let issues = |count| run_with(&format!("type A {{\n @@extra(allow)\n{}}}", hooks(count)), "A", &json, Options::default(), &[]).1.len();
    assert_eq!((issues(49), issues(50)), (0, 1));
}
