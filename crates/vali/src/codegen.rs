//! Source code for the types of a schema. This module holds what each language shares; a language has its own module.
//!
//! The generated file holds the text of the schema and [`FORMAT`]. The package of the language reads the text again at run time,
//! so the file has no rule in it.

pub mod python;
pub mod typescript;

use crate::{Error, Extra, Field, FieldDefault, FieldType, Pos, Result, Schema, TypeDecl, TypeKind, Value};

/// The form of the generated file. It gets a new number when an older file does not work with the package any more.
pub const FORMAT: u32 = 1;

/// What the constructor does for a field that its call leaves out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Argument<'a> {
    Required,
    /// `@optional`: the object does not have the field.
    Absent,
    /// The one text that the field accepts.
    Literal(&'a str),
    Value(&'a Value),
    EmptyList,
    EmptyMap,
    Now,
    Today,
}

pub(crate) fn argument(field: &Field) -> Argument<'_> {
    match (&field.default, &field.ty) {
        (Some(FieldDefault::Now), _) => Argument::Now,
        (Some(FieldDefault::Today), _) => Argument::Today,
        (Some(FieldDefault::Value(Value::List(_))), _) => Argument::EmptyList,
        (Some(FieldDefault::Value(Value::Object(_))), _) => Argument::EmptyMap,
        (Some(FieldDefault::Value(value)), _) => Argument::Value(value),
        (None, _) if field.optional => Argument::Absent,
        (None, FieldType::Literal(text)) if !field.nullable => Argument::Literal(text),
        (None, _) => Argument::Required,
    }
}

/// The names that a language does not allow. Each function gives the reason for a name, such as "is a keyword of Python".
pub(crate) struct Names {
    pub any: fn(&str) -> Option<&'static str>,
    pub types: fn(&str) -> Option<&'static str>,
    pub fields: fn(&str) -> Option<&'static str>,
    pub enum_values: fn(&str) -> Option<&'static str>,
    /// What the other name of [`Names::second`] is, such as "generated object".
    pub second_is: &'static str,
    /// The other name that the file defines for a type.
    pub second: fn(&Schema, &TypeDecl) -> Option<String>,
    /// A field hides a type with the same name.
    pub fields_hide_types: bool,
    /// The member of the generated class with the keys that `@@extra(allow)` keeps.
    pub extra: Option<&'static str>,
}

/// Refuse a schema with a name that breaks the generated file.
pub(crate) fn check_names(schema: &Schema, names: &Names) -> Result<()> {
    let is_type = |name: &str| schema.find(name).filter(|_| names.fields_hide_types).map(|_| "is also the name of a type");
    let wrong = |pos: Pos, text: String| Err(Error { pos, msg: text });
    for target in schema.types() {
        let name = &target.name;
        if let Some(reason) = (names.any)(name).or_else(|| (names.types)(name)) {
            return wrong(target.pos, format!("type `{name}`: the name {reason}; give the type another name"));
        }
        if let Some(other) = schema.types().iter().find(|other| (names.second)(schema, other).as_ref() == Some(name)) {
            return wrong(target.pos, format!("type `{name}`: the {} of the type `{}` has this name; give one of them another name", names.second_is, other.name));
        }
        let keeps_extra = schema.extra_of(target) == Extra::Allow;
        if let Some((extra, reason)) = names.extra.filter(|_| keeps_extra).and_then(|extra| Some((extra, is_type(extra)?))) {
            return wrong(target.pos, format!("type `{name}`: the attribute `{extra}` with the keys that `@@extra(allow)` keeps {reason}; give the type `{extra}` another name"));
        }
        for field in target.fields() {
            let is_extra = names.extra.filter(|name| keeps_extra && *name == field.name).map(|_| "is the attribute with the keys that `@@extra(allow)` keeps");
            if let Some(reason) = (names.any)(&field.name).or_else(|| (names.fields)(&field.name)).or(is_extra).or_else(|| is_type(&field.name)) {
                let key = field.wire_name();
                return wrong(field.pos, format!("{name}.{0}: the name `{0}` {reason}; give the field another name and add `@alias(\"{key}\")`", field.name));
            }
        }
        if let TypeKind::Enum(values) = &target.kind {
            for (value, pos) in values.iter().zip(&target.value_places) {
                if let Some(reason) = (names.any)(value).or_else(|| (names.enum_values)(value)) {
                    return wrong(*pos, format!("{name}.{value}: the name `{value}` {reason}; use a type of string literals for this value"));
                }
            }
        }
    }
    Ok(())
}

/// A hook of the schema and the function that it names.
pub(crate) struct Function {
    /// As the schema writes it.
    pub name: String,
    pub snake_name: String,
    /// The name of the type of the function in the generated file.
    pub type_name: String,
    /// The types of the first argument, one for each kind of place with the hook.
    pub values: Vec<String>,
}

/// The functions that the generated file imports. `module` is the setting `key`, and `annotation` is the type of a field.
pub(crate) fn functions(schema: &Schema, module: Option<&str>, key: &str, annotation: impl Fn(&Field) -> String) -> Result<Vec<Function>> {
    let mut out: Vec<Function> = vec![];
    for (target, hook) in schema.types().iter().flat_map(|t| t.hooks.iter().map(move |hook| (t, hook))) {
        let name = &hook.name;
        let wrong = |text: String| Err(Error { pos: hook.pos, msg: format!("the hook `{name}`: {text}") });
        if module.is_none() {
            return wrong(format!("the setting `{key}` is required: the module that has its function"));
        }
        let value = match hook.field {
            // A hook gets no null and no absent field.
            Some(i) => annotation(&Field { nullable: false, optional: false, ..target.fields()[i].clone() }),
            None => target.name.clone(),
        };
        let snake_name = snake_case(name);
        match out.iter_mut().find(|other| other.snake_name == snake_name) {
            Some(other) if other.name != *name => return wrong(format!("the hook `{}` has the same name in snake case, `{snake_name}`; give one of them another name", other.name)),
            Some(other) if other.values.contains(&value) => {}
            Some(other) => other.values.push(value),
            None => {
                let type_name = format!("{}Hook", pascal_case(&snake_name));
                if schema.find(&type_name).is_some() {
                    return wrong(format!("the type `{type_name}` has the name of the type of its function; give one of them another name"));
                }
                out.push(Function { name: name.clone(), snake_name, type_name, values: vec![value] });
            }
        }
    }
    Ok(out)
}

/// `noHTTPName` is `no_http_name`.
fn snake_case(name: &str) -> String {
    let letters: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, c) in letters.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| letters[i]);
        let ends_capitals = before.is_some_and(|b| b.is_uppercase()) && letters.get(i + 1).is_some_and(|c| c.is_lowercase());
        if c.is_uppercase() && (ends_capitals || before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit())) {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Two names in snake case never give one name here: an underscore stays where no letter follows it.
fn pascal_case(name: &str) -> String {
    let mut out = String::new();
    for (i, word) in name.split('_').enumerate() {
        match word.chars().next() {
            Some(first) if first.is_ascii_lowercase() => out += &format!("{}{}", first.to_ascii_uppercase(), &word[1..]),
            _ if i > 0 || word.is_empty() => out += &format!("_{word}"),
            _ => out += word,
        }
    }
    out
}

/// The items of the list `imports`; Python and TypeScript have the same form.
pub(crate) fn imports(schema: &Schema) -> String {
    schema.imports().names().iter().map(|name| string(name)).collect::<Vec<_>>().join(", ")
}

/// `text` as a string on one line; Python and TypeScript have the same form.
pub(crate) fn string(text: &str) -> String {
    format!("\"{}\"", escaped(text).replace('\n', "\\n").replace('"', "\\\""))
}

/// Python reads `\r` in a source file as the end of a line, and an editor can lose another control character.
pub(crate) fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out += "\\\\",
            '\n' => out.push(c),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') => out += &format!("\\u{:04x}", c as u32),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests;
