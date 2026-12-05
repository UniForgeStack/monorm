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

const ENUMS: &str = r#"
enum Grade {
  fair @label("Fair play")
  foul @comment("A foul.\nSecond line.")
  @@storage(text)
  @@label("Verdict")
  @@comment("How the match went.")
}

enum Rank {
  low  @value(1) @label("Low */ rank") @comment("Rank one")
  high @value(300)
  @@storage(int)
}

model Match {
  id    Int   @id
  grade Grade
  rank  Rank
}
"#;

fn compile_enums() -> (monorm_core::ir::SchemaIr, Schema) {
    let ir = dsl::compile(ENUMS, None).unwrap();
    let schema = Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
    (ir, schema)
}

#[test]
fn python_enums_carry_the_labels_as_docstrings() {
    let (ir, schema) = compile_enums();
    let stub = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
    let grade = stub.split("class Grade(StrEnum):").nth(1).unwrap().split("class ").next().unwrap();
    assert!(grade.starts_with("\n    \"\"\"Verdict\n\n    How the match went.\"\"\"\n    fair = \"fair\"\n    \"\"\"Fair play\"\"\"\n    foul = \"foul\"\n    \"\"\"A foul.\n    Second line.\"\"\"\n"), "{grade}");
    let rank = stub.split("class Rank(IntEnum):").nth(1).unwrap().split("class ").next().unwrap();
    assert!(rank.starts_with("\n    low = 1\n    \"\"\"Low */ rank\n\n    Rank one\"\"\"\n    high = 300\n"), "{rank}");
}

#[test]
fn typescript_enums_carry_the_labels_as_jsdoc() {
    let (ir, schema) = compile_enums();
    let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
    assert!(ts.contains("/**\n * Verdict\n *\n * How the match went.\n */\nexport const Grade = {\n  /**\n   * Fair play\n   */\n  fair: \"fair\",\n  /**\n   * A foul.\n   * Second line.\n   */\n  foul: \"foul\",\n} as const;"), "{ts}");
    assert!(ts.contains("export const Rank = {\n  /**\n   * Low *\\/ rank\n   *\n   * Rank one\n   */\n  low: 1,\n  high: 300,\n} as const;"), "{ts}");
}

#[test]
fn nested_types_and_relations_carry_display_labels() {
    let ir = dsl::compile(r#"
type Address {
  city String @label("City name")
  @@label("Postal address")
}
model Author {
  id Int @id
  address Address @label("Home address")
  books Book[] @label("Published books")
}
model Book {
  id Int @id
  author_id Int
  author Author @relation(fields: [author_id], references: [id]) @label("Written by")
}
"#, None).unwrap();
    let schema = Schema::from_ir(ir.clone()).unwrap();
    let stub = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
    let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
    assert!(stub.contains("class Address(NestedValue):\n    \"\"\"Postal address\"\"\""));
    assert!(stub.contains("def city(self) -> str:\n        \"\"\"City name\"\"\""));
    assert!(stub.contains("address: f.Nested[Address, _AddressRef]\n    \"\"\"Home address\"\"\""));
    assert!(stub.contains("books: f.HasMany[Book, _BookPath]\n    \"\"\"Published books\"\"\""));
    assert!(stub.contains("author: f.BelongsTo[Author, _AuthorPath]\n    \"\"\"Written by\"\"\""));
    assert!(ts.contains("Postal address\n */\nexport interface Address"));
    assert!(ts.contains("City name\n   */\n  readonly city: string"));
    assert!(ts.contains("Home address\n   */\n  readonly address: Address"));
    assert!(ts.contains("Published books\n   */\n  readonly books: RelatedSet"));
    assert!(ts.contains("Written by\n   */\n  readonly author: AuthorPath"));
}

#[test]
fn a_blank_comment_writes_no_docstring_and_no_empty_jsdoc() {
    let ir = dsl::compile("model Quiet {\n  id   Int    @id\n  note String @comment(\"  \")\n  @@comment(\"\")\n}\n", None).unwrap();
    let schema = Schema::from_ir(serde_json::from_value(serde_json::to_value(&ir).unwrap()).unwrap()).unwrap();
    let ts = typescript::generate(&ir, &schema, "schema.prisma", "@ufstack/monorm").unwrap();
    assert!(ts.contains("/** A Quiet row. To-one relations are typed on rows of queries that load them. */\nexport interface Quiet "), "{ts}");
    assert!(ts.contains("  readonly note: string;"), "{ts}");
    assert!(!ts.contains("/**\n */") && !ts.contains("/**\n   */"), "{ts}");
    let stub = python::generate(&ir, &schema, "schema.prisma").unwrap().stub;
    assert!(!stub.contains("\"\"\"\"\"\"") && !stub.contains("\"\"\"  \"\"\""), "{stub}");
}
