use super::*;
use crate::{parse, Extra, Mode};

const SHOP: &str = include_str!("../python/shop.vali.prisma");

fn module(text: &str) -> String {
    generate(&parse(text).unwrap(), text, None).unwrap()
}

fn refused(text: &str) -> String {
    let e = generate(&parse(text).unwrap(), text, None).unwrap_err();
    format!("{}:{} {}", e.pos.line, e.pos.col, e.msg)
}

#[test]
fn the_module_of_a_schema_with_each_kind_of_type() {
    assert_eq!(module(SHOP), include_str!("shop.ts"));
}

#[test]
fn the_mode_of_the_settings_is_in_the_module() {
    let text = "type A {\n}\n";
    assert!(generate(&parse(text).unwrap().with_mode(Mode::Lax), text, None).unwrap().contains("  mode: \"lax\",\n"));
    assert!(generate(&parse(text).unwrap().with_extra(Extra::Forbid), text, None).unwrap().contains("  extra: \"forbid\",\n"));
}

#[test]
fn the_input_type_has_the_names_of_the_data() {
    let out = module("type A {\n  first Int @alias(\"a-b\")\n  last Int @alias(\"z\")\n}");
    assert!(out.contains("export type A = {\n  first: number;\n  last: number;\n};\n"), "{out}");
    assert!(out.contains("export type AInput = {\n  \"a-b\": number;\n  z: number;\n};\n"), "{out}");
}

#[test]
fn a_name_that_breaks_the_module_is_an_error() {
    for (text, message) in [
        ("type class {\n}", "1:1 type `class`: the name is a reserved word of JavaScript; give the type another name"),
        ("type string {\n}", "1:1 type `string`: the name is a type of TypeScript; give the type another name"),
        ("type readonly {\n}", "1:1 type `readonly`: the name is a keyword of TypeScript; give the type another name"),
        ("type types {\n}", "1:1 type `types`: the name is used by the generated module; give the type another name"),
        ("type Größe {\n}", "1:1 type `Größe`: the name has a letter that is not ASCII; give the type another name"),
        ("type A {\n}\ntype AInput {\n}", "3:1 type `AInput`: the input type of the type `A` has this name; give one of them another name"),
        ("type B {\n}\ntype A = B[]\ntype AInput {\n}", "4:1 type `AInput`: the input type of the type `A` has this name; give one of them another name"),
        ("type A {\n  __proto__ Int\n}", "2:3 A.__proto__: the name `__proto__` sets the prototype of an object in JavaScript; give the field another name and add `@alias(\"__proto__\")`"),
        ("enum E {\n  __proto__\n}", "2:3 E.__proto__: the name `__proto__` sets the prototype of an object in JavaScript; use a type of string literals for this value"),
    ] {
        assert_eq!(refused(text), message);
    }
    // A field is a property, an enum has no input type, and the module takes the types of the package from a namespace.
    module("enum E {\n  class\n}\ntype EInput {\n  class Int\n  E Int\n}\ntype Issue {\n}\ntype Type {\n}\ntype Uint8Array {\n}\ntype Tags = Int[]\ntype TagsInput {\n}");
}

#[test]
fn the_module_imports_the_functions_of_the_hooks() {
    let text = "type A {\n  x Int? @hook(\"isEven\") @optional\n  y String[] @hook(\"isEven\")\n  @@hook(\"ready\")\n}\ntype B {\n  ...A\n}\n";
    let out = generate(&parse(text).unwrap(), text, Some("./hooks.js")).unwrap();
    let start = out.find("import").unwrap();
    let end = out.find("  mode").unwrap();
    assert_eq!(&out[start..end], r#"import * as $vali from "vali";
import * as $hooks from "./hooks.js";

export type IsEvenHook = (value: number | string[], context: unknown) => globalThis.Iterable<$vali.Issue> | null | undefined | void;
export type ReadyHook = (value: A | B, context: unknown) => globalThis.Iterable<$vali.Issue> | null | undefined | void;

const $functions: {
  isEven: IsEvenHook;
  ready: ReadyHook;
} = $hooks;

const $module = $vali.load({
  format: 1,
"#);
    assert!(out.contains("  ].join(\"\\n\"),\n  hooks: $functions,\n});\n"), "{out}");
}

#[test]
fn the_hook_of_an_operator_gets_the_new_type() {
    let text = "type A {\n  x Int\n  y Int\n  @@hook(\"ready\")\n}\ntype B = Partial<Omit<A, y>>\n";
    let out = generate(&parse(text).unwrap(), text, Some("./hooks.js")).unwrap();
    assert!(out.contains("export type ReadyHook = (value: A | B, context: unknown)"), "{out}");
}

#[test]
fn a_description_is_a_comment() {
    let out = module("/// A user.\ntype User {\n  /// The name.\n  ///\n  /// /** a */ end\n  name String\n}\n/// Kinds.\nenum Kind {\n  /// One.\n  a\n}\n/// On or off.\ntype Status = \"on\" | \"off\"\n/// Either.\ntype Any = User\n");
    for part in [
        "/** A user. */\nexport type User = {\n",
        "/** A user. */\nexport type UserInput = {\n",
        "  /**\n   * The name.\n   *\n   * /** a *\\/ end\n   */\n  name: string;\n",
        "/** Kinds. */\nexport const Kind = {\n  /** One. */\n  a: \"a\",\n} as const;\n/** Kinds. */\nexport type Kind = ",
        "/** On or off. */\nexport type Status = ",
        "/** Either. */\nexport type Any = User;\n/** Either. */\nexport type AnyInput = UserInput;\n",
    ] {
        assert!(out.contains(part), "{part}\n{out}");
    }
}

#[test]
fn a_type_that_keeps_its_extra_keys_has_an_index_signature() {
    let made = module("type A {\n  x Int @default(1)\n  @@extra(allow)\n}\ntype B {\n  @@extra(allow)\n}");
    for text in ["type A = {\n  x: number;\n} & { [key: string]: unknown };\n", "type AInput = {\n  x?: number;\n} & { [key: string]: unknown };\n", "type B = { [key: string]: unknown };\n", "type BInput = { [key: string]: unknown };\n"] {
        assert!(made.contains(text), "{text}\n{made}");
    }
}
