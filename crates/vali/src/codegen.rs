//! Source code for the types of a schema. This module holds what each language shares; a language has its own module.
//!
//! The generated file holds the text of the schema and [`FORMAT`]. The package of the language reads the text again at run time,
//! so the file has no rule in it.

pub mod python;
pub mod typescript;

use crate::{Error, Field, FieldDefault, FieldType, Pos, Result, Schema, TypeDecl, TypeKind, Value};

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
    Now,
    Today,
}

pub(crate) fn argument(field: &Field) -> Argument<'_> {
    match (&field.default, &field.ty) {
        (Some(FieldDefault::Now), _) => Argument::Now,
        (Some(FieldDefault::Today), _) => Argument::Today,
        (Some(FieldDefault::Value(Value::List(_))), _) => Argument::EmptyList,
        (Some(FieldDefault::Value(value)), _) => Argument::Value(value),
        (None, _) if field.optional => Argument::Absent,
        (None, FieldType::Literal(text)) if !field.list && !field.nullable => Argument::Literal(text),
        (None, _) => Argument::Required,
    }
}

/// The fields of an object type, and none for another type.
pub(crate) fn fields(target: &TypeDecl) -> &[Field] {
    match &target.kind {
        TypeKind::Object(fields) => fields,
        _ => &[],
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
    pub second: fn(&TypeDecl) -> Option<String>,
    /// A field hides a type with the same name.
    pub fields_hide_types: bool,
}

/// Refuse a schema with a name that breaks the generated file.
pub(crate) fn check_names(schema: &Schema, names: &Names) -> Result<()> {
    let wrong = |pos: Pos, text: String| Err(Error { pos, msg: text });
    for target in schema.types() {
        let name = &target.name;
        if let Some(reason) = (names.any)(name).or_else(|| (names.types)(name)) {
            return wrong(target.pos, format!("type `{name}`: the name {reason}; give the type another name"));
        }
        if let Some(other) = schema.types().iter().find(|other| (names.second)(other).as_ref() == Some(name)) {
            return wrong(target.pos, format!("type `{name}`: the {} of the type `{}` has this name; give one of them another name", names.second_is, other.name));
        }
        for field in fields(target) {
            let reason = (names.any)(&field.name).or_else(|| (names.fields)(&field.name)).map(String::from);
            let reason = reason.or_else(|| schema.find(&field.name).filter(|_| names.fields_hide_types).map(|_| "is also the name of a type".into()));
            if let Some(reason) = reason {
                let key = field.wire_name();
                return wrong(field.pos, format!("{name}.{0}: the name `{0}` {reason}; give the field another name and add `@alias(\"{key}\")`", field.name));
            }
        }
        if let TypeKind::Enum(values) = &target.kind {
            for value in values {
                if let Some(reason) = (names.any)(value).or_else(|| (names.enum_values)(value)) {
                    return wrong(target.pos, format!("{name}.{value}: the name `{value}` {reason}; use a type of string literals for this value"));
                }
            }
        }
    }
    Ok(())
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
