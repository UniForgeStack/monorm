//! The `@label` and `@comment` of a schema reach the generated models as docstrings and JSDoc.
use monorm_core::{codegen::{python, typescript}, dsl, schema::Schema};

const SOURCE: &str = r#"
model Item {
  id    Int    @id
  title String @label("Headline") @comment("The \"public\" title")
  note  String @comment("Ends a block */ and a \\ docstring \"\"\"")
  plain String
  @@label("Catalog item")
  @@comment("One thing for sale.\nSecond line.")
}
"#;

fn compile() -> (monorm_core::ir::SchemaIr, Schema) {
    let ir = dsl::compile(SOURCE, None).unwrap();
    let schema = Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
    (ir, schema)
}

#[test]
fn python_stub_carries_docstrings() {
    let (ir, schema) = compile();
    let stub = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
    let class = stub.split("class Item(Model):").nth(1).unwrap().split("class ").next().unwrap();
    assert!(class.starts_with("\n    \"\"\"Catalog item\n\n    One thing for sale.\n    Second line.\"\"\"\n"), "{class}");
    assert!(class.contains("    title: f.String[str]\n    \"\"\"Headline\n\n    The \\\"public\\\" title\"\"\"\n"), "{class}");
    assert!(class.contains("\\\\ docstring \\\"\\\"\\\"\"\"\""), "{class}");
    assert!(class.contains("    plain: f.String[str]\n"), "{class}");
    assert!(!class.contains("plain: f.String[str]\n    \"\"\""), "{class}");
}

#[test]
fn typescript_declarations_carry_jsdoc() {
    let (ir, schema) = compile();
    let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
    assert!(ts.contains("  /**\n   * Headline\n   *\n   * The \"public\" title\n   */\n  readonly title: string;"), "{ts}");
    assert!(ts.contains("Ends a block *\\/ and a"), "{ts}");
    assert!(ts.contains("/**\n * A Item row. To-one relations are typed on rows of queries that load them.\n *\n * Catalog item\n *\n * One thing for sale.\n * Second line.\n */\nexport interface Item "), "{ts}");
    assert!(ts.contains("  readonly plain: string;"), "{ts}");
    assert!(!ts.contains("*/\n  readonly plain"), "{ts}");
}
