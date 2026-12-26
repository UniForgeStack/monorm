use super::*;

const PETS: &str = "type Cat {\n kind \"cat\"\n lives Int\n}\ntype Dog {\n kind \"dog\"\n breed String\n}\n";

fn error(source: &str) -> String {
    match parse(source) {
        Ok(schema) => panic!("{source}: no error, {schema:?}"),
        Err(e) => format!("{}: {}", e.pos, e.msg),
    }
}

fn check(cases: &[(&str, &str)]) {
    for (source, message) in cases {
        assert_eq!(error(source), *message, "{source}");
    }
}

fn fields<'a>(schema: &'a Schema, name: &str) -> &'a [Field] {
    match &schema.find(name).unwrap().kind {
        TypeKind::Object(fields) => fields,
        other => panic!("{other:?}"),
    }
}

fn selected(source: &str, name: &str) -> Option<String> {
    match &parse(source).unwrap().find(name).unwrap().kind {
        TypeKind::Union { discriminator, .. } => discriminator.as_ref().map(|d| d.field.clone()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_file_gives_the_resolved_model() {
    let source = format!("{PETS}type Pet = Cat | Dog\ntype Status = \"active\" | \"blocked\"\nenum Role {{\n admin\n guest\n}}\ntype Owner {{\n pets Pet[]\n status Status?\n role Role\n tags String[]?\n}}");
    let schema = parse(&source).unwrap();
    let names: Vec<_> = schema.types().iter().map(|t| (t.name.as_str(), t.pos.line)).collect();
    assert_eq!(names, [("Cat", 1), ("Dog", 5), ("Pet", 9), ("Status", 10), ("Role", 11), ("Owner", 15)]);
    assert_eq!(fields(&schema, "Cat")[0].ty, FieldType::Literal("cat".into()));
    assert_eq!(schema.find("Status").unwrap().kind, TypeKind::Literals(vec!["active".into(), "blocked".into()]));
    assert_eq!(schema.find("Role").unwrap().kind, TypeKind::Enum(vec!["admin".into(), "guest".into()]));
    let TypeKind::Union { members, discriminator } = &schema.find("Pet").unwrap().kind else { panic!() };
    assert_eq!(members.iter().map(|id| schema.get(*id).name.as_str()).collect::<Vec<_>>(), ["Cat", "Dog"]);
    assert_eq!(discriminator, &Some(Discriminator { field: "kind".into(), key: "kind".into(), literals: vec!["cat".into(), "dog".into()] }));
    let owner: Vec<_> = fields(&schema, "Owner").iter().map(|f| {
        let ty = match &f.ty {
            FieldType::Type(id) => schema.get(*id).name.clone(),
            other => format!("{other:?}"),
        };
        (f.pos.line, f.name.as_str(), ty, f.list, f.nullable)
    }).collect();
    assert_eq!(owner, [
        (16, "pets", "Pet".into(), true, false),
        (17, "status", "Status".into(), false, true),
        (18, "role", "Role".into(), false, false),
        (19, "tags", "Scalar(String)".into(), true, true),
    ]);
    assert!(parse("").unwrap().types().is_empty());
}

#[test]
fn a_syntax_error_has_its_position() {
    check(&[("type A {\n x\n}", "3:1: expected a type, found `}`")]);
}

#[test]
fn a_recursive_type_refers_to_itself() {
    let schema = parse("type Node {\n children Node[]\n parent Node?\n}").unwrap();
    for field in fields(&schema, "Node") {
        let FieldType::Type(id) = field.ty else { panic!() };
        assert_eq!(schema.get(id).name, "Node");
    }
}

#[test]
fn a_type_that_needs_itself_without_end_is_an_error() {
    check(&[
        ("type A {\n a A\n}", "2:2: type A has no end: A.a needs A; give a field `?` or `@optional`, or make it a list (`[]`)"),
        ("type A {\n x Int\n b B\n}\ntype B {\n a A\n}", "3:2: type A has no end: A.b needs B, B.a needs A; give a field `?` or `@optional`, or make it a list (`[]`)"),
        // `A` only leads to the cycle.
        ("type A {\n b B\n}\ntype B {\n b B\n}", "5:2: type B has no end: B.b needs B; give a field `?` or `@optional`, or make it a list (`[]`)"),
        ("type P = A\ntype A {\n p P\n}", "1:1: type P has no end: P needs A, A.p needs P; give a field `?` or `@optional`, or make it a list (`[]`)"),
        ("type P = A | B\ntype A {\n k \"a\"\n p P\n}\ntype B {\n k \"b\"\n p P\n}", "1:1: type P has no end: P needs A, A.p needs P; give a field `?` or `@optional`, or make it a list (`[]`)"),
    ]);
    // One member of the union ends.
    parse("type A {\n k \"a\"\n p P\n}\ntype B {\n k \"b\"\n}\ntype P = A | B").unwrap();
    parse("type A {\n b B\n}\ntype B {\n a A?\n}\ntype C {\n d D\n}\ntype D {\n c C[]\n}").unwrap();
}

#[test]
fn the_scalars_have_their_names() {
    let names = ["BigInt", "Int", "Float", "Boolean", "String", "DateTime", "Date", "Time", "Duration", "Uuid", "Json", "Decimal", "Bytes"];
    let source: String = names.iter().map(|n| format!(" f{n} {n}\n")).collect();
    let schema = parse(&format!("type A {{\n{source}}}")).unwrap();
    let read: Vec<_> = fields(&schema, "A").iter().map(|f| match f.ty {
        FieldType::Scalar(s) => format!("{s:?}"),
        _ => panic!("{f:?}"),
    }).collect();
    assert_eq!(read, names);
    check(&[
        ("type A {\n x Unsupported(\"point\")\n}", "2:4: A.x: `Unsupported` is a database type and has no use in a vali file"),
        ("type A {\n x Text\n}", "2:4: A.x: unknown type `Text`"),
        ("type A {\n x lib.B\n}", "2:4: A.x: unknown label `lib` of `lib.B`; a vali file has no apps, only `std.` for the built-in names"),
        ("type Int {\n x String\n}", "1:1: `Int` is part of the language; use another name for the type"),
        ("enum Unsupported {\n x\n}", "1:1: `Unsupported` is the name of a scalar; use another name for the type"),
    ]);
}

#[test]
fn a_union_holds_only_object_types_or_only_literals() {
    let with_pets = |line: &str| format!("{PETS}enum Role {{\n admin\n}}\n{line}");
    for (line, message) in [
        ("type U = Cat | \"cat\"", "12:16: type U: a union holds only object types or only string literals, not both"),
        ("type U = \"Cat\" | Cat", "12:18: type U: a union holds only object types or only string literals, not both"),
        ("type U = Cat | Int", "12:16: type U: `Int` is a scalar; a member of a union is an object type or a string literal"),
        ("type U = Role", "12:10: type U: `Role` is an enum; a member of a union is an object type or a string literal"),
        ("type U = Cat | V\ntype V = Dog", "12:16: type U: `V` is a union; a member of a union is an object type or a string literal"),
        ("type U = U", "12:10: type U: `U` is a union; a member of a union is an object type or a string literal"),
        ("type U = Cat | Cat", "12:16: type U: `Cat` is a member twice"),
        ("type U = \"a\" | \"a\"", "12:16: type U: \"a\" is a member twice"),
        ("type U = Cat | Bird", "12:16: type U: unknown type `Bird`"),
        ("type U = Unsupported", "12:10: type U: `Unsupported` is a database type and has no use in a vali file"),
        ("type U = Cat | null", "12:16: type U: `null` is not a member of a union; write `U?` as the type of the field"),
    ] {
        assert_eq!(error(&with_pets(line)), message, "{line}");
    }
    assert_eq!(selected(&with_pets("type U = Cat"), "U"), None);
    let one = parse("type U = \"null\"").unwrap();
    assert_eq!(one.types()[0].kind, TypeKind::Literals(vec!["null".into()]));
}

#[test]
fn a_union_without_a_discriminator_says_what_is_missing() {
    let start = "1:1: type U: a union needs a discriminator, a required field with a different string literal in each member; ";
    for (a, b, message) in [
        ("x Int", "x Int", "A has no field with a string literal, B has no field with a string literal"),
        ("k \"a\"", "x Int", "`k`: B has no field `k`"),
        ("k \"a\"", "k \"b\"?", "`k`: B.k can be `null`"),
        ("k \"a\"", "k String", "`k`: B.k is not a string literal"),
        ("k \"a\"", "k L", "`k`: B.k is not a string literal"),
        ("k \"a\"", "k \"a\"", "`k`: B.k has the same literal as A.k"),
        ("k \"a\"", "l \"b\"", "`k`: B has no field `k`; `l`: A has no field `l`"),
    ] {
        let source = format!("type U = A | B\ntype A {{\n {a}\n}}\ntype B {{\n {b}\n}}\ntype L = \"b\"");
        assert_eq!(error(&source), format!("{start}{message}"), "{source}");
    }
}

#[test]
fn a_written_discriminator_selects_one_field() {
    let types = "\ntype A {\n k \"a\"\n l \"a\"\n x Int\n}\ntype B {\n k \"b\"\n l \"b\"\n x Int\n}";
    assert_eq!(selected(&format!("type U = A | B @discriminator(l){types}"), "U").as_deref(), Some("l"));
    assert_eq!(selected(&format!("type U = A @discriminator(l){types}"), "U").as_deref(), Some("l"));
    for (line, message) in [
        ("type U = A | B", "1:1: type U: more than one field can be the discriminator: `k`, `l`; select one at the end of the line, for example `@discriminator(k)`"),
        ("type U = A | B @discriminator(x)", "1:31: type U: `x` is not a discriminator: A.x is not a string literal, B.x is not a string literal"),
        ("type U = A | B @discriminator(z)", "1:31: type U: `z` is not a discriminator: A has no field `z`, B has no field `z`"),
        ("type U = A @discriminator(x)", "1:27: type U: `x` is not a discriminator: A.x is not a string literal"),
        ("type U = A | B @discriminator", "1:16: type U: `@discriminator` takes one field name: `@discriminator(kind)`"),
        ("type U = A | B @discriminator(\"k\")", "1:16: type U: `@discriminator` takes one field name: `@discriminator(kind)`"),
        ("type U = A | B @discriminator(k, l)", "1:16: type U: `@discriminator` takes one field name: `@discriminator(kind)`"),
        ("type U = A | B @discriminator(field: k)", "1:16: type U: `@discriminator` takes one field name: `@discriminator(kind)`"),
        ("type U = A | B @discriminator(k) @discriminator(l)", "1:34: type U: `@discriminator` is written twice"),
        ("type U = \"a\" @discriminator(k)", "1:14: type U: `@discriminator` is only for a union of object types"),
    ] {
        assert_eq!(error(&format!("{line}{types}")), message, "{line}");
    }
}

#[test]
fn an_item_of_a_database_schema_is_an_error() {
    for (source, keyword) in [
        ("model A {\n id Int\n}", "model"),
        ("view A {\n id Int\n}", "view"),
        ("datasource db {\n provider = \"x\"\n}", "datasource"),
        ("generator g {\n extensions = []\n}", "generator"),
        ("app settings {\n label = \"a\"\n}", "app settings"),
        ("function f {\n x = \"y\"\n}", "function"),
        ("partition p {\n x = \"y\"\n}", "partition"),
        ("import \"./a.prisma\"", "import"),
    ] {
        assert_eq!(error(&format!("enum E {{\n x\n}}\n{source}")), format!("4:1: `{keyword}` has no use in a vali file; it holds only `type` and `enum`"));
    }
}

#[test]
fn an_attribute_with_no_use_and_type_arguments_are_errors() {
    check(&[
        ("type A {\n x Int @id\n}", "2:8: A.x: `@id` is not supported yet"),
        ("type A {\n x String @db.Text\n}", "2:11: A.x: `@db.Text` is not supported yet"),
        ("enum E {\n a\n @@hook(\"x\")\n}", "3:2: enum E: `@@hook` is only for an object type"),
        ("type U = \"a\" @hook(\"x\")", "1:14: type U: `@hook` is only for a field of an object type"),
        ("type A {\n x Int @hook(even)\n}", "2:8: A.x: `@hook` takes the name of one function: `@hook(\"allowedDomain\")`"),
        ("type A {\n x Int @hook(\"a.b\")\n}", "2:8: A.x: `@hook` takes the name of one function: `@hook(\"allowedDomain\")`"),
        ("type A {\n x Int @hook(\"a\", \"b\")\n}", "2:8: A.x: `@hook` takes the name of one function: `@hook(\"allowedDomain\")`"),
        ("type A {\n @@hook(\"\")\n}", "2:2: type A: `@@hook` takes the name of one function: `@@hook(\"allowedDomain\")`"),
        ("enum E {\n a\n @@check(a)\n}", "3:2: enum E: `@@check` is only for an object type"),
        ("type A {\n x Int\n @@map(\"a\")\n}", "3:2: type A: `@@map` is not supported yet"),
        ("enum E {\n a @map(\"b\")\n}", "2:4: E.a: `@map` is not supported yet"),
        ("enum E {\n a\n @@map(\"b\")\n}", "3:2: enum E: `@@map` is not supported yet"),
        ("type U = \"a\" @check(x)", "1:14: type U: `@check` is only for a field of an object type"),
        ("type A {\n x \"a\" @discriminator(x)\n}", "2:8: A.x: `@discriminator` is only for a union of object types"),
        ("type A {\n ...Base\n}", "2:2: type A: unknown type `Base`"),
        ("type A {\n x String(3)\n}", "2:10: A.x: arguments of the type `String` are not supported yet"),
        ("type A {\n x String()\n}", "2:10: A.x: arguments of the type `String` are not supported yet"),
    ]);
}

#[test]
fn a_repeated_name_and_an_empty_enum_are_errors() {
    check(&[
        ("type A {\n x Int\n}\nenum A {\n x\n}", "4:1: A is declared twice; the first declaration is at 1:1"),
        ("type A = \"a\"\ntype A = \"b\"", "2:1: A is declared twice; the first declaration is at 1:1"),
        ("type A {\n x Int\n x \"a\"\n}", "3:2: A.x is declared twice; the first declaration is at 2:2"),
        ("enum E {\n}", "1:1: enum E has no values"),
        ("enum E {\n a\n a\n}", "3:2: E.a is declared twice; the first declaration is at 2:2"),
    ]);
}
