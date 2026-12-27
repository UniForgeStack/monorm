use super::*;
use crate::{parse, Extra, Mode};

const SHOP: &str = include_str!("shop.vali.prisma");

fn module(text: &str) -> String {
    generate(&parse(text).unwrap(), text, None).unwrap()
}

fn refused(text: &str) -> String {
    let e = generate(&parse(text).unwrap(), text, None).unwrap_err();
    format!("{}:{} {}", e.pos.line, e.pos.col, e.msg)
}

#[test]
fn the_module_of_a_schema_with_each_kind_of_type() {
    assert_eq!(module(SHOP), include_str!("shop.py"));
}

#[test]
fn the_mode_of_the_settings_is_in_the_module() {
    let text = "type A {\n}\n";
    assert!(generate(&parse(text).unwrap().with_mode(Mode::Lax), text, None).unwrap().contains("    mode=\"lax\",\n"));
    assert!(generate(&parse(text).unwrap().with_extra(Extra::Forbid), text, None).unwrap().contains("    extra=\"forbid\",\n"));
}

#[test]
fn a_string_of_python_gives_the_text_back() {
    assert_eq!(string("a\"b\\c\nd\re\u{2028}é"), r#""a\"b\\c\nd\u000de\u2028é""#);
    assert_eq!(block("a\"\"\"b\"c\\\n\r\n\"\""), "\"\"\"\\\na\\\"\\\"\\\"b\"c\\\\\n\\u000d\n\\\"\\\"\"\"\"");
}

#[test]
fn a_name_that_breaks_the_module_is_an_error() {
    for (text, message) in [
        ("type A {\n  from Int\n}", "2:3 A.from: the name `from` is a keyword of Python; give the field another name and add `@alias(\"from\")`"),
        ("type A {\n  self Int @alias(\"me\")\n}", "2:3 A.self: the name `self` is the first argument of each method in Python; give the field another name and add `@alias(\"me\")`"),
        ("type A {\n  dump Int\n}", "2:3 A.dump: the name `dump` is a method of the generated class; give the field another name and add `@alias(\"dump\")`"),
        ("type A {\n  __x Int\n}", "2:3 A.__x: the name `__x` starts with two underscores, which Python keeps for itself; give the field another name and add `@alias(\"__x\")`"),
        ("type A {\n  größe Int\n}", "2:3 A.größe: the name `größe` has a letter that is not ASCII; give the field another name and add `@alias(\"größe\")`"),
        ("type A {\n  B B\n}\ntype B {\n}", "2:3 A.B: the name `B` is also the name of a type; give the field another name and add `@alias(\"B\")`"),
        ("type A {\n  extra Int\n  @@extra(allow)\n}", "2:3 A.extra: the name `extra` is the attribute with the keys that `@@extra(allow)` keeps; give the field another name and add `@alias(\"extra\")`"),
        ("type extra {\n}\ntype A {\n  @@extra(allow)\n}", "3:1 type `A`: the attribute `extra` with the keys that `@@extra(allow)` keeps is also the name of a type; give the type `extra` another name"),
        ("type A {\n  _uuid Int\n}", "2:3 A._uuid: the name `_uuid` is used by the generated module; give the field another name and add `@alias(\"_uuid\")`"),
        ("type None {\n}", "1:1 type `None`: the name is a keyword of Python; give the type another name"),
        ("type str {\n}", "1:1 type `str`: the name is a type of Python; give the type another name"),
        ("type Pet = \"a\" | \"b\"\ntype PetType {\n}", "2:1 type `PetType`: the generated object of the type `Pet` has this name; give one of them another name"),
        ("type Sku = String\ntype SkuType {\n}", "2:1 type `SkuType`: the generated object of the type `Sku` has this name; give one of them another name"),
        ("enum E {\n  class\n}", "2:3 E.class: the name `class` is a keyword of Python; use a type of string literals for this value"),
        ("enum E {\n  mro\n}", "2:3 E.mro: the name `mro` is not allowed in an enum of Python; use a type of string literals for this value"),
        ("enum E {\n  _name_\n}", "2:3 E._name_: the name `_name_` is not allowed in an enum of Python; use a type of string literals for this value"),
    ] {
        assert_eq!(refused(text), message);
    }
    // Only a type that is not a class has a second object.
    module("type Pet {\n}\ntype PetType {\n}");
}

const HOOKS: &str = "type A {\n  x Int? @hook(\"isEven\") @optional\n  y String[] @hook(\"noHTTP\") @hook(\"isEven\")\n  @@hook(\"ready\")\n}\ntype B {\n  ...A\n}\n";

#[test]
fn the_module_imports_the_functions_of_the_hooks_at_their_first_use() {
    let text = generate(&parse(HOOKS).unwrap(), HOOKS, Some("app.hooks")).unwrap();
    let start = text.find("\nIsEvenHook").unwrap();
    let end = text.find("\n_module").unwrap();
    assert_eq!(&text[start..end], r#"
IsEvenHook: _typing.TypeAlias = _typing.Callable[[int | list[str], object], _typing.Iterable[_runtime.Issue] | None]
NoHttpHook: _typing.TypeAlias = _typing.Callable[[list[str], object], _typing.Iterable[_runtime.Issue] | None]
ReadyHook: _typing.TypeAlias = _typing.Callable[[A | B, object], _typing.Iterable[_runtime.Issue] | None]


def _hooks() -> dict[str, object]:
    from app.hooks import is_even
    from app.hooks import no_http
    from app.hooks import ready

    F0: IsEvenHook = is_even
    F1: NoHttpHook = no_http
    F2: ReadyHook = ready
    return {"isEven": F0, "noHTTP": F1, "ready": F2}

"#);
    assert!(text.contains("\"\"\",\n    hooks=_hooks,\n)\n"), "{text}");
}

#[test]
fn the_hook_of_an_operator_gets_the_new_class() {
    let text = "type A {\n  x Int\n  y Int\n  @@hook(\"ready\")\n}\ntype B = Partial<Omit<A, y>>\n";
    let out = generate(&parse(text).unwrap(), text, Some("app.hooks")).unwrap();
    assert!(out.contains("ReadyHook: _typing.TypeAlias = _typing.Callable[[A | B, object],"), "{out}");
}

#[test]
fn a_name_of_a_hook_that_breaks_the_module_is_an_error() {
    for (text, message) in [
        ("type A {\n  x Int @hook(\"isEven\") @hook(\"is_even\")\n}", "2:25 the hook `is_even`: the hook `isEven` has the same name in snake case, `is_even`; give one of them another name"),
        ("type A {\n  @@hook(\"Return\")\n}", "2:3 the hook `Return`: the name `return` is a keyword of Python; give the hook another name"),
        ("type A {\n  @@hook(\"is\")\n}\ntype IsHook {\n}", "2:3 the hook `is`: the type `IsHook` has the name of the type of its function; give one of them another name"),
    ] {
        let e = generate(&parse(text).unwrap(), text, Some("hooks")).unwrap_err();
        assert_eq!(format!("{}:{} {}", e.pos.line, e.pos.col, e.msg), message);
    }
}

#[test]
fn a_description_is_a_docstring() {
    let out = module("/// A user.\ntype User {\n  /// The name.\n  ///\n  /// \"\"\" \\ \"\n  name String\n}\n/// Kinds.\nenum Kind {\n  /// One.\n  a\n}\n/// On or off.\ntype Status = \"on\" | \"off\"\n/// Either.\ntype Any = User\n");
    for part in [
        "class User(_runtime.Object):\n    \"\"\"A user.\"\"\"\n\n    __slots__",
        "    name: str\n    \"\"\"The name.\n\n    \\\"\\\"\\\" \\\\ \\\"\"\"\"\n",
        "class Kind(_enum.StrEnum):\n    \"\"\"Kinds.\"\"\"\n\n    a = \"a\"\n    \"\"\"One.\"\"\"\n",
        "_typing.Literal[\"on\", \"off\"]\n\"\"\"On or off.\"\"\"\n",
        "Any: _typing.TypeAlias = User\n\"\"\"Either.\"\"\"\n",
    ] {
        assert!(out.contains(part), "{part}\n{out}");
    }
}

#[test]
fn a_type_that_keeps_its_extra_keys_has_an_attribute_for_them() {
    let made = module("type A {\n  dict Int\n  @@extra(allow)\n}\ntype B {\n  @@extra(allow)\n}\ntype C {\n  extra Int\n}");
    for line in [
        "    __slots__ = (\"dict\", \"extra\")\n",
        "    extra: _builtins.dict[str, _typing.Any]\n",
        "        extra: _builtins.dict[str, _typing.Any] | _runtime.Unset = _runtime.UNSET,\n",
        "        self.extra = {} if extra is _runtime.UNSET else extra\n",
        "    __slots__ = (\"extra\",)\n\n    extra: dict[str, _typing.Any]\n",
    ] {
        assert!(made.contains(line), "{line}\n{made}");
    }
}
