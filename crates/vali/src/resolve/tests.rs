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
    let owner: Vec<_> = fields(&schema, "Owner").iter().map(|f| (f.pos.line, f.name.as_str(), schema.written(&f.ty), f.nullable)).collect();
    assert_eq!(owner, [
        (16, "pets", "Pet[]".into(), false),
        (17, "status", "Status".into(), true),
        (18, "role", "Role".into(), false),
        (19, "tags", "String[]".into(), true),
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
        let FieldType::Type(id) = *field.ty.in_lists() else { panic!() };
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
        ("type U = Cat | Role", "12:16: type U: `Role` is an enum; a member of a union is an object type or a string literal"),
        ("type U = Cat | V\ntype V = Dog", "12:16: type U: `V` is a union; a member of a union is an object type or a string literal"),
        ("type U = U", "12:1: type U: the named types have no end: U -> U; only an object type can hold itself"),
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

const TARGETS: &str = "enum Role {\n a\n b\n}\ntype Lit = \"x\" | \"y\"\ntype Cat {\n n Int\n}\n";

fn check_after_targets(cases: &[(&str, &str)]) {
    for (source, message) in cases {
        let e = parse(&format!("{TARGETS}{source}")).expect_err(source);
        assert_eq!(format!("{}:{}: {}", e.pos.line - 8, e.pos.col, e.msg), *message, "{source}");
    }
}

#[test]
fn a_named_type_is_a_name_for_each_kind_of_type() {
    let source = format!("{TARGETS}type S = String\ntype R = Role\ntype L = Lit\ntype N = S\ntype C = Cat[]\ntype M = Float?[][]\ntype P = One[]\ntype One = Cat");
    let schema = parse(&source).unwrap();
    for (name, target, innermost) in [("S", "String", "String"), ("R", "Role", "Role"), ("L", "Lit", "Lit"), ("N", "S", "String"), ("C", "Cat[]", "Cat"), ("M", "Float?[][]", "Float"), ("P", "One[]", "One")] {
        let TypeKind::Named { ty, .. } = &schema.find(name).unwrap().kind else { panic!("{name}") };
        assert_eq!((schema.written(ty).as_str(), schema.written(schema.innermost(ty)).as_str()), (target, innermost), "{name}");
    }
    // An object type with no `[]` is a union with one member.
    assert!(matches!(&schema.find("One").unwrap().kind, TypeKind::Union { members, .. } if members.len() == 1));
}

#[test]
fn the_marks_of_a_type_read_from_left_to_right() {
    let schema = parse("type A {\n a Int?[]\n b Int[]?\n c Int[][]\n d Int?[]?[]?\n}").unwrap();
    let found: Vec<_> = fields(&schema, "A").iter().map(|f| (schema.written(&f.ty), f.nullable)).collect();
    assert_eq!(found, [("Int?[]".into(), false), ("Int[]".into(), true), ("Int[][]".into(), false), ("Int?[]?[]".into(), true)]);
    let twice = "`?` stands two times at the same level; write it one time";
    let end = "a `type` line cannot end in `?`; write `?` after the name of the type at the field";
    check(&[
        ("type A {\n x Int??\n}", &format!("2:8: A.x: {twice}")),
        ("type A {\n x Int?[]??\n}", &format!("2:11: A.x: {twice}")),
        ("type T = Int??[]", &format!("1:14: type T: {twice}")),
        ("type T = Int?", &format!("1:13: type T: {end}")),
        ("type T = Int[]?", &format!("1:15: type T: {end}")),
        ("type T = \"a\"[]", "1:13: type T: a list of a string literal needs a named type; add a line `type Name = \"a\"` and write `Name` here"),
    ]);
}

#[test]
fn a_named_type_has_the_rules_of_its_target() {
    parse(&format!("{TARGETS}type A = String @length(1, 2) @pattern(\"a\") @trim @lower\ntype B = Int[] @length(max: 1) @range(max: 3)\ntype C = Cat[] @length(max: 1)\ntype D = A[][] @trim")).unwrap();
    let object = "is only for a field and for a named type of a value that is not an object";
    let field = "is only for a field of an object type";
    check_after_targets(&[
        ("type T = Int @length(1, 2)", "1:14: type T: `@length` is only for a `String`, a `Bytes`, a list or a map"),
        ("type T = Int @pattern(\"a\")", "1:14: type T: `@pattern` is only for a `String` or a list of them"),
        ("type T = String @range(1, 2)", "1:17: type T: `@range` is only for an `Int`, a `BigInt`, a `Float`, a `Decimal` or a list of them"),
        ("type T = Json @trim", "1:15: type T: `@trim` is only for a `String` or a list of them"),
        ("type T = Role @lower", "1:15: type T: `@lower` is only for a `String` or a list of them"),
        ("type T = Lit @length(1, 2)", "1:14: type T: `@length` is only for a `String`, a `Bytes`, a list or a map"),
        ("type T = String @trim @trim", "1:23: type T: `@trim` is written twice"),
        ("type T = Cat @length(max: 3)", &format!("1:14: type T: `@length` {object}")),
        ("type T = \"a\" @trim", &format!("1:14: type T: `@trim` {object}")),
        ("type T = String @default(\"a\")", &format!("1:17: type T: `@default` {field}")),
        ("type T = String @optional", &format!("1:17: type T: `@optional` {field}")),
        ("type T = String @alias(\"a\")", &format!("1:17: type T: `@alias` {field}")),
        ("type T = String @check(T == \"a\")", &format!("1:17: type T: `@check` {field}")),
        ("type T = Cat[] @hook(\"a\")", &format!("1:16: type T: `@hook` {field}")),
    ]);
}

#[test]
fn a_named_type_that_reaches_itself_is_an_error_with_the_chain() {
    let end = "only an object type can hold itself";
    check(&[
        ("type T = T[]", &format!("1:1: type T: the named types have no end: T -> T; {end}")),
        ("type A = B[]\ntype B = C\ntype C = A[]", &format!("1:1: type A: the named types have no end: A -> B -> C -> A; {end}")),
        ("type X = A[]\ntype A = B[]\ntype B = A[]", &format!("2:1: type A: the named types have no end: A -> B -> A; {end}")),
    ]);
    parse("type T = Nodes[]\ntype Nodes = Node[]\ntype Node {\n next T\n}").unwrap();
}

#[test]
fn a_named_type_of_a_scalar_or_a_list_is_not_an_object_type() {
    let not = "is a named type that is not an object type";
    check_after_targets(&[
        ("type S = String\ntype U = S | Cat", &format!("2:10: type U: `S` {not}; a member of a union is an object type or a string literal")),
        ("type S = Cat[]\ntype U = Cat | S", &format!("2:16: type U: `S` {not}; a member of a union is an object type or a string literal")),
        ("type S = Cat[]\ntype A {\n ...S\n}", &format!("3:2: type A: `S` {not}; a spread copies an object type")),
        ("type S = Cat[]\ntype A = Partial<S>", &format!("2:18: type A: `S` {not}; a type operator takes an object type")),
        ("type T = Cat[] | Cat", "1:13: type T: a member of a union has no `[]` and no `?`"),
    ]);
}

#[test]
fn a_check_reads_a_named_type_as_its_target() {
    parse("type T = String\ntype L = Int[]\ntype A {\n x T\n y String\n l L?\n @@check(x == y & l != null)\n}").unwrap();
    check(&[
        ("type T = Int\ntype A {\n x T\n y String\n @@check(x == y)\n}", "5:12: type A: type mismatch: cannot compare Int with String"),
        ("type T = Int[]\ntype A {\n x T\n @@check(x == 1)\n}", "4:12: type A: Int[] only goes with `== null` and `!= null`"),
    ]);
}

#[test]
fn a_map_stands_on_a_field_and_in_a_type_line() {
    let forms = ["Map<Cat>", "Map<Map<Int>>", "Map<Int?>", "Map<Decimal[]>", "Map<Role>", "Map<Lit>", "Map<Int?>?[]", "std.Map<std.Int>", "Map<Map<Int?[]>?>[]"];
    for form in forms {
        let schema = parse(&format!("{TARGETS}type T = {form}\ntype A {{\n x {form}\n y {form}?\n z T\n}}")).unwrap_or_else(|e| panic!("{form}: {} {}", e.pos, e.msg));
        let plain = form.replace("std.", "");
        let TypeKind::Named { ty, .. } = &schema.find("T").unwrap().kind else { panic!("{form}") };
        assert_eq!(schema.written(ty), plain);
        let found: Vec<_> = fields(&schema, "A").iter().map(|f| (schema.written(&f.ty), f.nullable)).collect();
        assert_eq!(found, [(plain.clone(), false), (plain, true), ("T".into(), false)]);
    }
    parse(&format!("{TARGETS}type T = Map<String> @length(max: 3) @trim\ntype A {{\n x Map<String> @length(max: 3) @trim\n y Map<\"a\">\n}}")).unwrap();
}

#[test]
fn a_wrong_map_is_an_error_at_its_position() {
    check_after_targets(&[
        ("type A {\n x Map\n}", "2:4: A.x: `Map` needs the type of its values: `Map<String>`"),
        ("type T = Map[]", "1:10: type T: `Map` needs the type of its values: `Map<String>`"),
        ("type T = Map<Map>", "1:14: type T: `Map` needs the type of its values: `Map<String>`"),
        ("type T = Map<Map<Dog>>", "1:18: type T: unknown type `Dog`"),
        ("type A {\n x Map<Dog>\n}", "2:8: A.x: unknown type `Dog`"),
        ("type T = Map<String, Int>", "1:22: type T: `Map` takes only the type of its values: `Map<String>`"),
        ("type A {\n x Cat<Int>\n}", "2:4: A.x: `Cat` takes no type between `<` and `>`"),
        ("type A {\n x Partial<Cat>\n}", "2:4: A.x: `Partial` is a type operator; it stands only in a `type` line: `type Name = Partial<...>`"),
        ("type T = Map<Partial<Cat>>", "1:14: type T: `Partial` is a type operator; it stands only in a `type` line: `type Name = Partial<...>`"),
        ("type T = Partial<Map<Int>>", "1:18: type T: `Map<...>` is a map; a type operator takes an object type"),
        ("type M = Map<Int>\ntype T = Partial<M>", "2:18: type T: `M` is a named type that is not an object type; a type operator takes an object type"),
        ("type M = Map<Int>\ntype T = M | Cat", "2:10: type T: `M` is a named type that is not an object type; a member of a union is an object type or a string literal"),
        ("type M = Map<Int>\ntype T {\n ...M\n}", "3:2: type T: `M` is a named type that is not an object type; a spread copies an object type"),
        ("type T = Map<Int>?", "1:18: type T: a `type` line cannot end in `?`; write `?` after the name of the type at the field"),
        ("type T = Map<T>", "1:1: type T: the named types have no end: T -> T; only an object type can hold itself"),
        ("type T = Map<Int> @pattern(\"a\")", "1:19: type T: `@pattern` is only for a `String` or a list of them"),
        ("type A {\n x Map<Int> @default({\"a\": 1})\n}", "2:22: A.x: the default must be `{}`"),
        ("type A {\n x Map<Int> @default([])\n}", "2:22: A.x: the default must be `{}`"),
        ("type A {\n x Int[] @default({})\n}", "2:19: A.x: the default must be `[]`"),
        ("type A {\n x Map<Int> @check(x == 1)\n}", "2:22: A.x: Map<Int> only goes with `== null` and `!= null`"),
    ]);
}

#[test]
fn a_type_of_the_user_can_be_the_name_map() {
    let schema = crate::parse_with("type Map {\n a Int\n}\ntype A {\n x Map\n y std.Map<Map>\n}", crate::Imports::without(["Map"]).unwrap()).unwrap();
    let found: Vec<_> = fields(&schema, "A").iter().map(|f| schema.written(&f.ty)).collect();
    assert_eq!(found, ["Map", "Map<Map>"]);
}
