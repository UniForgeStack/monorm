//! MonOrm reads the `///` lines of the shared parser and does nothing with them.
use monorm_core::{codegen::{python, typescript}, dsl, schema::Schema};

const SOURCE: &str = r#"
/// The doc of an enum.
enum Role {
  /// The doc of a value.
  admin
}

/// The doc of a type.
type Profile {
  /// The doc of a key.
  nickname String
}

/// The doc of a model.
model User {
  /// The doc of a column.
  id      Int     @id
  /// The doc of an enum column.
  role    Role
  /// The doc of a typed JSON column.
  profile Profile
}
"#;

/// The IR and each generated file. The IR holds all that the migrations read.
fn made(source: &str) -> Vec<String> {
    let ir = dsl::compile(source, None).unwrap();
    let json = serde_json::to_value(&ir).unwrap();
    let schema = Schema::from_ir(serde_json::from_value(json.clone()).unwrap()).unwrap();
    let python = python::generate(&ir, &schema, "schema.prisma").unwrap();
    vec![
        json.to_string(),
        python.module,
        python.stub,
        typescript::generate(&ir, &schema, "schema.prisma", "monorm").unwrap(),
        #[cfg(feature = "generate-rust")]
        monorm_core::codegen::rust::generate(&ir, &schema).unwrap(),
    ]
}

#[test]
fn doc_comments_change_no_ir_and_no_generated_code() {
    let plain: String = SOURCE.lines().filter(|line| !line.trim_start().starts_with("///")).map(|line| format!("{line}\n")).collect();
    assert_eq!(made(SOURCE), made(&plain));
}
