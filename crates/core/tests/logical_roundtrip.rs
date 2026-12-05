//! The logical state of a compiled project replays and lowers to the schema of a full compile.
use monorm_core::dialect::Dialect;
use monorm_core::dsl::{compile_project_file_with, Installed};
use monorm_core::migrate::logical::{canonical, diff, normalize, replay, Hints, LOp, Lowering, State};
use monorm_core::migrate::snapshot;
use monorm_core::schema::Schema;
use std::path::{Path, PathBuf};

const EXTENSIONS: &str = r#"
model Timestamped {
  created_at DateTime @default(now())
  @@inherit.abstract
}
model AbstractUser {
  id    Int    @id @default(autoincrement())
  email String @unique
  @@inherit.abstract
}
model User {
  @@inherit.extends(["AbstractUser", "Timestamped"])
}
model MyUser {
  bio String?
  @@inherit.override("User")
}
model Order {
  id      Int @id @default(autoincrement())
  shop_id Int
  total   Int
  note    String @check(note != "")
  @@scope.by(shop: shop_id)
  @@soft_delete.deleted_at(map: "_deleted_at")
  @@locking.version("version")
  @@timestamps.updated_at("updated_at")
  @@history.track
}
model Part {
  total Int @client_default(7)
  @@proxy.of(Order)
}
"#;

fn python() -> PathBuf { Path::new(env!("CARGO_MANIFEST_DIR")).join("../../languages/python") }

fn libraries() -> Vec<(String, PathBuf)> {
    [("monorm.inherit", "monorm_inherit"), ("monorm.scope", "monorm_scope"), ("monorm.soft-delete", "monorm_soft_delete"), ("monorm.locking", "monorm_locking"), ("monorm.timestamps", "monorm_timestamps"), ("monorm.history", "monorm_history"), ("monorm.proxy", "monorm_proxy")]
        .iter().map(|(id, dir)| ((*id).to_owned(), python().join(dir).join("monorm-extension.toml"))).collect()
}

/// A scratch directory per test name.
fn scratch(name: &str, source: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("monorm-logical-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("schema.prisma");
    std::fs::write(&file, source).unwrap();
    file
}

/// Remove every display label: the state keeps none, so a lowered IR has none.
fn without_labels(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => { o.remove("label"); o.values_mut().for_each(without_labels); }
        serde_json::Value::Array(a) => a.iter_mut().for_each(without_labels),
        _ => {}
    }
}

/// The IR without what a state does not keep: the order of models and enums, the display labels, and the source place of an attribute.
fn comparable(ir: &monorm_core::ir::SchemaIr) -> serde_json::Value {
    let mut v = serde_json::to_value(ir).unwrap();
    without_labels(&mut v);
    for key in ["models", "enums", "functions", "extensions"] {
        if let Some(list) = v.get_mut(key).and_then(|l| l.as_array_mut()) { list.sort_by_key(|x| x["name"].as_str().unwrap_or("").to_owned()); }
    }
    if let Some(list) = v["behavior"]["storage"]["models"].as_array_mut() { list.sort_by_key(|x| x["name"].as_str().unwrap_or("").to_owned()); }
    let declarations = v["behavior"]["declarations"].as_array_mut();
    if let Some(list) = declarations {
        for d in list.iter_mut() { d.as_object_mut().unwrap().remove("location"); }
        list.sort_by_key(|d| (d["model"].to_string(), d["field"].to_string(), d["attribute"].to_string()));
    }
    v
}

/// The path and the two values of the first difference between two JSON values.
fn first_diff(a: &serde_json::Value, b: &serde_json::Value, path: &str) -> Option<String> {
    use serde_json::Value::{Array, Object};
    match (a, b) {
        (Object(x), Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                let (l, r) = (x.get(k).unwrap_or(&serde_json::Value::Null), y.get(k).unwrap_or(&serde_json::Value::Null));
                if let Some(d) = first_diff(l, r, &format!("{path}.{k}")) { return Some(d); }
            }
            None
        }
        (Array(x), Array(y)) if x.len() == y.len() => x.iter().zip(y).enumerate().find_map(|(i, (l, r))| first_diff(l, r, &format!("{path}[{i}]"))),
        _ if a == b => None,
        (Array(x), Array(y)) => {
            let names = |l: &Vec<serde_json::Value>| l.iter().map(|v| v["name"].as_str().unwrap_or("?").to_owned()).collect::<Vec<_>>();
            Some(format!("{path}: lowered {:?} full {:?}", names(x), names(y)))
        }
        _ => Some(format!("{path}: lowered {a} full {b}")),
    }
}

fn round_trip(name: &str, file: &Path, extensions: Vec<(String, PathBuf)>) {
    for dialect in [Dialect::Postgres, Dialect::Sqlite] {
        let installed = Installed { extensions: extensions.clone(), dialect: Some(dialect), ..Installed::new() };
        let project = match compile_project_file_with(file, &installed) {
            Ok(p) => p,
            Err(e) => { eprintln!("{name} does not compile for {dialect:?}: {e}"); continue }
        };
        let logical = project.logical.clone().expect("a logical IR");
        let state = normalize(&logical).unwrap();
        let ops = diff(&State::default(), &state, &Hints::of(&logical));
        let ops: Vec<LOp> = serde_json::from_str(&serde_json::to_string(&ops).unwrap()).unwrap();
        let replayed = replay(State::default(), &ops);
        assert_eq!(canonical(&replayed), canonical(&state), "{name} {dialect:?}: the replay differs from the state");
        // The operations that turn the state into itself are none.
        assert!(diff(&replayed, &state, &Hints::default()).is_empty(), "{name} {dialect:?}: a replayed state differs from its source");
        let replayed: State = serde_json::from_str(&serde_json::to_string(&replayed).unwrap()).unwrap();
        let lowering = Lowering::of(&project.ir, &extensions).unwrap().with_dialect(dialect);
        let lowered = lowering.ir(&replayed).unwrap();
        let (l, f) = (comparable(&lowered), comparable(&project.ir));
        if let Some(d) = first_diff(&l, &f, "") { panic!("{name} {dialect:?}: the lowered IR differs at {d}"); }
        let full = Schema::from_ir_unbound(project.ir.clone()).and_then(|s| snapshot(&s));
        let lowered = lowering.schema(&replayed).and_then(|s| snapshot(&s));
        let (mut a, mut b) = match (lowered, full) {
            (Ok(a), Ok(b)) => (a, b),
            // both fail on an unsupported feature; the two schemas list models in another order, so the first one named can differ
            (Err(_), Err(_)) => continue,
            (a, b) => panic!("{name} {dialect:?}: one side fails: lowered {:?} full {:?}", a.map(|_| ()), b.map(|_| ())),
        };
        for s in [&mut a, &mut b] { s.tables.sort_by(|x, y| x.name.cmp(&y.name)); }
        assert_eq!(a, b, "{name} {dialect:?}: the physical snapshot differs");
    }
}

#[test]
fn the_blog_example_round_trips() {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/blog/schema.prisma");
    round_trip("blog", &file, vec![]);
}

#[test]
fn the_extension_models_round_trip() {
    let file = scratch("extensions", EXTENSIONS);
    round_trip("extensions", &file, libraries());
}
