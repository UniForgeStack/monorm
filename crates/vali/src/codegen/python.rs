//! The Python module: one file with the types and the code.

use std::fmt::Write;

use chrono::{Datelike, Timelike};

use super::{argument, check_names, escaped, functions, imports, string, Argument, Function, Names, FORMAT};
use crate::{scalar, Error, Extra, Field, FieldType, Result, Scalar, Schema, TypeDecl, TypeKind, Value, TOOL};

pub(crate) const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "finally",
    "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

/// The types that an annotation names with no module. A field with such a name hides the type in its class.
const BUILTINS: [&str; 7] = ["bool", "bytes", "dict", "float", "int", "list", "str"];

/// What the module itself defines or imports; a field with such a name hides it in its class.
const OWN: [&str; 9] = ["_builtins", "_datetime", "_decimal", "_enum", "_hooks", "_module", "_typing", "_uuid", "_runtime"];

/// The methods of a generated class.
const METHODS: [&str; 5] = ["dump", "dump_json", "json_schema", "parse", "parse_json"];

/// The public methods of `str` in Python 3.14, which an enum has too.
const STR_METHODS: [&str; 47] = [
    "capitalize", "casefold", "center", "count", "encode", "endswith", "expandtabs", "find", "format", "format_map", "index", "isalnum", "isalpha",
    "isascii", "isdecimal", "isdigit", "isidentifier", "islower", "isnumeric", "isprintable", "isspace", "istitle", "isupper", "join", "ljust", "lower",
    "lstrip", "maketrans", "partition", "removeprefix", "removesuffix", "replace", "rfind", "rindex", "rjust", "rpartition", "rsplit", "rstrip", "split",
    "splitlines", "startswith", "strip", "swapcase", "title", "translate", "upper", "zfill",
];

const NAMES: Names = Names {
    any: |name| match name {
        _ if KEYWORDS.contains(&name) => Some("is a keyword of Python"),
        _ if OWN.contains(&name) => Some("is used by the generated module"),
        _ if name.starts_with("__") => Some("starts with two underscores, which Python keeps for itself"),
        // Python changes some letters of an identifier, so the attribute could have another name than the field.
        _ if !name.is_ascii() => Some("has a letter that is not ASCII"),
        _ => None,
    },
    types: |name| BUILTINS.contains(&name).then_some("is a type of Python"),
    fields: |name| match name {
        "self" => Some("is the first argument of each method in Python"),
        _ if METHODS.contains(&name) => Some("is a method of the generated class"),
        _ => None,
    },
    enum_values: |name| match name {
        "mro" => Some("is not allowed in an enum of Python"),
        _ if name.len() > 2 && name.starts_with('_') && name.ends_with('_') => Some("is not allowed in an enum of Python"),
        _ => None,
    },
    second_is: "generated object",
    second: |_, target| (!matches!(target.kind, TypeKind::Object(_))).then(|| runtime_name(&target.name)),
    fields_hide_types: true,
    extra: Some("extra"),
};

/// The object at run time for a type that is not a class.
fn runtime_name(name: &str) -> String {
    format!("{name}Type")
}

/// The module for `schema`, which `text` is the source of. The file holds the settings of the schema.
/// `hooks` is the module with the functions of the hooks.
pub fn generate(schema: &Schema, text: &str, hooks: Option<&str>) -> Result<String> {
    check_names(schema, &NAMES)?;
    let functions = functions(schema, hooks, "python.hooks", |field| annotation(schema, &[], field))?;
    if let Some(function) = functions.iter().find(|function| KEYWORDS.contains(&function.snake_name.as_str())) {
        let hook = schema.types().iter().flat_map(|t| &t.hooks).find(|hook| hook.name == function.name).expect("each function has a hook");
        return Err(Error { pos: hook.pos, msg: format!("the hook `{}`: the name `{}` is a keyword of Python; give the hook another name", hook.name, function.snake_name) });
    }
    let mut out = String::new();
    write(&mut out, schema, text, &functions, hooks.unwrap_or_default()).expect("a string takes all text");
    Ok(out)
}

fn write(out: &mut String, schema: &Schema, text: &str, functions: &[Function], hooks: &str) -> std::fmt::Result {
    let mut body = String::new();
    let of_kind = |wanted: fn(&TypeKind) -> bool| schema.types().iter().filter(move |t| wanted(&t.kind));
    // A default argument reads an enum, and a union reads its classes, when Python loads the module.
    for target in schema.types() {
        match &target.kind {
            TypeKind::Enum(values) => write_enum(&mut body, target, values)?,
            TypeKind::Literals(values) => {
                let values: Vec<_> = values.iter().map(|value| string(value)).collect();
                write!(body, "\n{}: _typing.TypeAlias = _typing.Literal[{}]\n", target.name, values.join(", "))?;
                write_docstring(&mut body, "", &target.description)?;
            }
            _ => {}
        }
    }
    for target in of_kind(|kind| matches!(kind, TypeKind::Object(_))) {
        write_class(&mut body, schema, target)?;
    }
    for target in schema.types() {
        if let TypeKind::Union { members, .. } = &target.kind {
            let members: Vec<_> = members.iter().map(|id| schema.get(*id).name.as_str()).collect();
            write!(body, "\n{}: _typing.TypeAlias = {}\n", target.name, members.join(" | "))?;
            write_docstring(&mut body, "", &target.description)?;
        }
    }
    for target in named_in_order(schema) {
        if let TypeKind::Named { ty, .. } = &target.kind {
            write!(body, "\n{}: _typing.TypeAlias = {}\n", target.name, annotation_of(schema, &[], ty))?;
            write_docstring(&mut body, "", &target.description)?;
        }
    }
    if !functions.is_empty() {
        write_hooks(&mut body, schema, functions, hooks)?;
    }
    body += "\n_module = _runtime.Module(\n";
    write!(body, "    format={FORMAT},\n    mode=\"{}\",\n    extra=\"{}\",\n    imports=[{}],\n    classes=[", schema.mode.name(), schema.extra.name(), imports(schema))?;
    let classes: Vec<_> = of_kind(|kind| matches!(kind, TypeKind::Object(_) | TypeKind::Enum(_))).map(|t| t.name.as_str()).collect();
    write!(body, "{}],\n    schema={},\n", classes.join(", "), block(text))?;
    body += if functions.is_empty() { ")\n" } else { "    hooks=_hooks,\n)\n" };
    for target in of_kind(|kind| !matches!(kind, TypeKind::Object(_))) {
        let name = &target.name;
        writeln!(body, "{}: _typing.Final[_runtime.Type[{name}]] = _module.type(\"{name}\")", runtime_name(name))?;
    }
    body += "\n__types__: _typing.Final[dict[str, _runtime.Type[_typing.Any]]] = {\n";
    for target in schema.types() {
        let name = &target.name;
        match target.kind {
            TypeKind::Object(_) => writeln!(body, "    \"{name}\": {name}.__type__,")?,
            _ => writeln!(body, "    \"{name}\": {},", runtime_name(name))?,
        }
    }
    body += "}\n";

    write!(out, "# Generated by {TOOL}. Do not edit: change the schema and generate again.\n\nfrom __future__ import annotations\n\n")?;
    for module in ["builtins", "datetime", "decimal", "enum", "typing", "uuid"] {
        if body.contains(&format!("_{module}.")) {
            writeln!(out, "import {module} as _{module}")?;
        }
    }
    write!(out, "\nimport {TOOL} as _runtime\n{body}")
}

/// The named types; one that another one names comes before it, because Python reads an alias when it loads the module.
fn named_in_order(schema: &Schema) -> Vec<&TypeDecl> {
    let mut out: Vec<&TypeDecl> = vec![];
    for mut target in schema.types() {
        let mut chain = vec![];
        while let TypeKind::Named { ty, .. } = &target.kind {
            if out.iter().chain(&chain).any(|other| other.name == target.name) {
                break;
            }
            chain.push(target);
            let FieldType::Type(id) = ty.in_lists() else { break };
            target = schema.get(*id);
        }
        out.extend(chain.into_iter().rev());
    }
    out
}

/// The type of each function, and a function that imports them at the first use, because their module can import this one.
fn write_hooks(out: &mut String, schema: &Schema, functions: &[Function], module: &str) -> std::fmt::Result {
    let object = if schema.find("object").is_some() { "_builtins.object" } else { "object" };
    out.push('\n');
    for Function { type_name, values, .. } in functions {
        let value = values.join(" | ");
        writeln!(out, "{type_name}: _typing.TypeAlias = _typing.Callable[[{value}, {object}], _typing.Iterable[_runtime.Issue] | None]")?;
    }
    writeln!(out, "\n\ndef _hooks() -> dict[str, {object}]:")?;
    for Function { snake_name, .. } in functions {
        writeln!(out, "    from {module} import {snake_name}")?;
    }
    out.push('\n');
    // No function has a name such as `F0`, because each one is in snake case.
    for (i, Function { snake_name, type_name, .. }) in functions.iter().enumerate() {
        writeln!(out, "    F{i}: {type_name} = {snake_name}")?;
    }
    let entries: Vec<_> = functions.iter().enumerate().map(|(i, function)| format!("\"{}\": F{i}", function.name)).collect();
    writeln!(out, "    return {{{}}}\n", entries.join(", "))
}

fn write_enum(out: &mut String, target: &TypeDecl, values: &[String]) -> std::fmt::Result {
    writeln!(out, "{}class {}(_enum.StrEnum):", gap(out), target.name)?;
    if target.description.is_some() {
        write_docstring(out, "    ", &target.description)?;
        out.push('\n');
    }
    for (value, description) in values.iter().zip(&target.value_descriptions) {
        // The value works at run time, but it takes the place of a member of the base class.
        let ignore = match value.as_str() {
            "name" | "value" => "  # pyright: ignore[reportAssignmentType, reportIncompatibleMethodOverride]",
            value if STR_METHODS.contains(&value) => "  # type: ignore[assignment]",
            _ => "",
        };
        writeln!(out, "    {value} = \"{value}\"{ignore}")?;
        write_docstring(out, "    ", description)?;
    }
    out.push('\n');
    Ok(())
}

fn write_class(out: &mut String, schema: &Schema, target: &TypeDecl) -> std::fmt::Result {
    let fields = target.fields();
    writeln!(out, "{}class {}(_runtime.Object):", gap(out), target.name)?;
    if target.description.is_some() {
        write_docstring(out, "    ", &target.description)?;
        out.push('\n');
    }
    let keeps_extra = schema.extra_of(target) == Extra::Allow;
    let names = fields.iter().map(|field| field.name.as_str()).chain(keeps_extra.then_some("extra"));
    let slots: String = names.clone().map(|name| format!("\"{name}\", ")).collect();
    // A tuple with one item keeps its comma.
    let slots = if names.count() == 1 { slots.trim_end() } else { slots.trim_end_matches(", ") };
    writeln!(out, "    __slots__ = ({slots})")?;
    if fields.is_empty() && !keeps_extra {
        out.push('\n');
        return Ok(());
    }
    out.push('\n');
    let types: Vec<_> = fields.iter().map(|field| annotation(schema, fields, field)).collect();
    for (field, ty) in fields.iter().zip(&types) {
        writeln!(out, "    {}: {ty}", field.name)?;
        write_docstring(out, "    ", &field.description)?;
    }
    let extra = format!("{}[{}, _typing.Any]", builtin(fields, "dict"), builtin(fields, "str"));
    if keeps_extra {
        writeln!(out, "    extra: {extra}")?;
    }
    out.push_str("\n    def __init__(\n        self,\n        *,\n");
    let mut lines = String::new();
    for (field, ty) in fields.iter().zip(&types) {
        let name = &field.name;
        // Such a default is a new value for each call.
        let mut fresh = |value: &str| {
            writeln!(lines, "        self.{name} = {value} if {name} is _runtime.UNSET else {name}").map(|()| format!("{ty} | _runtime.Unset = _runtime.UNSET"))
        };
        let parameter = match argument(field) {
            Argument::EmptyList => fresh("[]")?,
            Argument::EmptyMap => fresh("{}")?,
            Argument::Now => fresh("_datetime.datetime.now(_datetime.timezone.utc)")?,
            Argument::Today => fresh("_datetime.datetime.now(_datetime.timezone.utc).date()")?,
            argument => {
                writeln!(lines, "        self.{name} = {name}")?;
                match argument {
                    Argument::Absent => format!("{ty} = _runtime.UNSET"),
                    Argument::Literal(text) => format!("{ty} = {}", string(text)),
                    Argument::Value(value) => format!("{ty} = {}", constant(schema, schema.target(&field.ty), value)),
                    _ => ty.clone(),
                }
            }
        };
        writeln!(out, "        {name}: {parameter},")?;
    }
    if keeps_extra {
        writeln!(out, "        extra: {extra} | _runtime.Unset = _runtime.UNSET,")?;
        writeln!(lines, "        self.extra = {{}} if extra is _runtime.UNSET else extra")?;
    }
    write!(out, "    ) -> None:\n{lines}\n")
}

fn annotation(schema: &Schema, fields: &[Field], field: &Field) -> String {
    let mut out = annotation_of(schema, fields, &field.ty);
    if field.nullable {
        out += " | None";
    }
    if field.optional {
        out += " | _runtime.Unset";
    }
    out
}

/// A type of Python in a class with `fields`, which can hide it.
fn builtin(fields: &[Field], name: &str) -> String {
    if fields.iter().any(|field| field.name == name) { format!("_builtins.{name}") } else { name.into() }
}

/// `fields` are those of the class around the annotation.
fn annotation_of(schema: &Schema, fields: &[Field], ty: &FieldType) -> String {
    let builtin = |name| builtin(fields, name);
    match ty {
        FieldType::Literal(text) => format!("_typing.Literal[{}]", string(text)),
        FieldType::Type(id) => schema.get(*id).name.clone(),
        FieldType::Scalar(scalar) => match scalar {
            Scalar::Int | Scalar::BigInt => builtin("int"),
            Scalar::Float => builtin("float"),
            Scalar::Boolean => builtin("bool"),
            Scalar::String => builtin("str"),
            Scalar::Bytes => builtin("bytes"),
            Scalar::DateTime => "_datetime.datetime".into(),
            Scalar::Date => "_datetime.date".into(),
            Scalar::Time => "_datetime.time".into(),
            Scalar::Duration => "_datetime.timedelta".into(),
            Scalar::Uuid => "_uuid.UUID".into(),
            Scalar::Decimal => "_decimal.Decimal".into(),
            Scalar::Json => "_typing.Any".into(),
        },
        FieldType::List(items) | FieldType::Map(items) => {
            let null = if items.nullable { " | None" } else { "" };
            let of = if matches!(ty, FieldType::Map(_)) { format!("{}[{}, ", builtin("dict"), builtin("str")) } else { builtin("list") + "[" };
            format!("{of}{}{null}]", annotation_of(schema, fields, &items.ty))
        }
    }
}

/// The expression for a default that does not change. `ty` is the type behind the names.
fn constant(schema: &Schema, ty: &FieldType, value: &Value) -> String {
    match (value, ty) {
        (Value::Int(n), _) => n.to_string(),
        (Value::BigInt(n), _) => n.to_string(),
        (Value::Float(n), _) => format!("{n:?}"),
        (Value::Boolean(b), _) => if *b { "True" } else { "False" }.into(),
        (Value::String(text), FieldType::Type(id)) if matches!(schema.get(*id).kind, TypeKind::Enum(_)) => format!("{}.{text}", schema.get(*id).name),
        (Value::String(text), _) => string(text),
        (Value::DateTime(at), _) => {
            let time = at.time();
            let (day, clock) = (at.date_naive(), [time.hour(), time.minute(), time.second(), time.nanosecond() / 1_000].map(|n| n.to_string()).join(", "));
            format!("_datetime.datetime({}, {}, {}, {clock}, tzinfo=_datetime.timezone.utc)", day.year(), day.month(), day.day())
        }
        (Value::Date(day), _) => format!("_datetime.date({}, {}, {})", day.year(), day.month(), day.day()),
        (Value::Time(time), _) => format!("_datetime.time({}, {}, {}, {})", time.hour(), time.minute(), time.second(), time.nanosecond() / 1_000),
        (Value::Duration(micros), _) => format!("_datetime.timedelta(microseconds={micros})"),
        (Value::Uuid(text), _) => format!("_uuid.UUID(\"{text}\")"),
        (Value::Decimal(_), _) => format!("_decimal.Decimal(\"{}\")", scalar::to_text(Scalar::Decimal, value).unwrap_or_default()),
        (Value::Bytes(bytes), _) => format!("b\"{}\"", bytes.iter().map(|b| format!("\\x{b:02x}")).collect::<String>()),
        (Value::Null | Value::Json(_) | Value::List(_) | Value::Object(_), _) => "None".into(),
    }
}

/// The empty lines before a class: a class before it has one at its end.
fn gap(out: &str) -> &'static str {
    if out.ends_with("\n\n") { "\n" } else { "\n\n" }
}

/// `text` as a string of Python that keeps its lines.
fn block(text: &str) -> String {
    format!("\"\"\"\\\n{}\"\"\"", quoted(text))
}

/// `text` as the content of a string in triple quotes.
fn quoted(text: &str) -> String {
    let body = text.trim_end_matches('"');
    let end = "\\\"".repeat(text.len() - body.len());
    escaped(body).replace("\"\"\"", "\\\"\\\"\\\"") + &end
}

/// The docstring of the class, the attribute or the alias above it.
fn write_docstring(out: &mut String, indent: &str, description: &Option<String>) -> std::fmt::Result {
    let Some(description) = description else { return Ok(()) };
    let lines: Vec<_> = quoted(description).split('\n').enumerate().map(|(i, line)| if i == 0 || line.is_empty() { line.into() } else { format!("{indent}{line}") }).collect();
    writeln!(out, "{indent}\"\"\"{}\"\"\"", lines.join("\n"))
}

#[cfg(test)]
mod tests;
