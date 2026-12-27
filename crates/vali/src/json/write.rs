//! A value of a type, or a tree, as JSON text with no white space.

use std::fmt::{Display, Write};

use crate::{scalar, Code, Field, FieldType, Issue, PathPart, Scalar, Schema, Tree, TypeId, TypeKind, Value, MAX_DEPTH};

type Written = Result<(), Issue>;

/// The JSON text of a value of the type `id`: the fields in the order of the type, by their keys in the input.
/// The text does not have an absent field with `@optional`.
/// The keys that `@@extra(allow)` keeps are after the fields, and a key that another type does not have is not in the text.
/// The error is the first part that does not have its type. The rules and the checks do not run.
///
/// `Int`, `BigInt`, `Float` and `Boolean` have the form of JSON. Each other scalar is a string that the strict mode reads:
/// `Decimal` as `12.50`, `DateTime` as `2026-01-31T09:30:00Z`, `Date` as `2026-01-31`, `Time` as `09:30:00`, `Duration` as `PT1H30M`,
/// `Uuid` in lower case, and `Bytes` as base64 with padding. A second has 6 digits after the point, or none when they are zero.
pub fn write(schema: &Schema, id: TypeId, value: &Value) -> Result<Vec<u8>, Issue> {
    let mut writer = Writer { schema, out: String::new() };
    writer.declared(id, value, MAX_DEPTH)?;
    Ok(writer.out.into_bytes())
}

/// The JSON text of a tree. The error is a [`Tree::Scalar`], which has no text without a type, or more than [`MAX_DEPTH`] levels.
pub fn write_tree(tree: &Tree) -> Result<Vec<u8>, Issue> {
    let mut out = String::new();
    put_tree(&mut out, tree, MAX_DEPTH)?;
    Ok(out.into_bytes())
}

/// A default, in the form that the writer gives it.
pub(super) fn field_tree(schema: &Schema, field: &Field, default: &Value) -> Tree {
    let mut writer = Writer { schema, out: String::new() };
    writer.value(&field.ty, field.nullable, default, MAX_DEPTH).expect("the build of the schema checked the default");
    super::read(writer.out.as_bytes()).expect("the reader takes what the writer gives")
}

struct Writer<'a> {
    schema: &'a Schema,
    out: String,
}

impl Writer<'_> {
    /// `levels` is the count of nested levels that the value can have.
    fn declared(&mut self, id: TypeId, value: &Value, levels: usize) -> Written {
        let schema = self.schema;
        match &schema.get(id).kind {
            TypeKind::Object(fields) => self.object(fields, schema.keeps_extra(id), value, levels),
            TypeKind::Enum(accepted) | TypeKind::Literals(accepted) => self.one_of(accepted, value),
            TypeKind::Union { .. } if !matches!(value, Value::Object(_)) => Err(Issue::object()),
            TypeKind::Union { .. } => self.declared(schema.member_of(id, value)?, value, levels),
            TypeKind::Named { ty, .. } => self.value(ty, false, value, levels),
        }
    }

    fn one_of(&mut self, accepted: &[String], value: &Value) -> Written {
        match value {
            Value::String(text) if accepted.contains(text) => put_text(&mut self.out, text),
            _ => return Err(Issue::not_one_of(Code::NotAccepted, accepted)),
        }
        Ok(())
    }

    fn object(&mut self, fields: &[Field], keeps_extra: bool, value: &Value, levels: usize) -> Written {
        let Value::Object(entries) = value else { return Err(Issue::object()) };
        let levels = below(levels)?;
        let mut separator = '{';
        for field in fields {
            let written = match entry(entries, &field.name) {
                None if field.optional => continue,
                None => Err(Issue::required()),
                Some(value) => {
                    self.out.push(separator);
                    separator = ',';
                    put_text(&mut self.out, field.wire_name());
                    self.out.push(':');
                    self.value(&field.ty, field.nullable, value, levels)
                }
            };
            under(|| PathPart::Key(field.wire_name().into()), written)?;
        }
        for (key, item) in entries.iter().filter(|(key, _)| keeps_extra && fields.iter().all(|field| field.name != *key)) {
            self.out.push(separator);
            separator = ',';
            put_text(&mut self.out, key);
            self.out.push(':');
            let is_taken = fields.iter().any(|field| field.wire_name() == key);
            let written = if is_taken { Err(Issue::extra()) } else { self.value(&FieldType::Scalar(Scalar::Json), true, item, levels) };
            under(|| PathPart::Key(key.clone()), written)?;
        }
        self.out.push_str(if separator == '{' { "{}" } else { "}" });
        Ok(())
    }

    fn value(&mut self, ty: &FieldType, nullable: bool, value: &Value, levels: usize) -> Written {
        match ty {
            _ if is_null(value) && nullable => {
                self.out.push_str("null");
                Ok(())
            }
            _ if is_null(value) => Err(Issue::null_not_allowed()),
            FieldType::List(items) => {
                let Value::List(values) = value else { return Err(Issue::list()) };
                let levels = below(levels)?;
                self.out.push('[');
                for (i, item) in values.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    under(|| PathPart::Index(i), self.value(&items.ty, items.nullable, item, levels))?;
                }
                self.out.push(']');
                Ok(())
            }
            FieldType::Map(items) => {
                let Value::Object(entries) = value else { return Err(Issue::object()) };
                let levels = below(levels)?;
                self.out.push('{');
                for (i, (key, item)) in entries.iter().enumerate() {
                    if i > 0 {
                        self.out.push(',');
                    }
                    put_text(&mut self.out, key);
                    self.out.push(':');
                    under(|| PathPart::Key(key.clone()), self.value(&items.ty, items.nullable, item, levels))?;
                }
                self.out.push('}');
                Ok(())
            }
            FieldType::Scalar(scalar) => self.scalar(*scalar, value, levels),
            FieldType::Literal(text) => self.one_of(std::slice::from_ref(text), value),
            FieldType::Type(id) => self.declared(*id, value, levels),
        }
    }

    fn scalar(&mut self, scalar: Scalar, value: &Value, levels: usize) -> Written {
        match (scalar, value) {
            (Scalar::Int, Value::Int(n)) => put(&mut self.out, n),
            (Scalar::BigInt, Value::BigInt(n)) => put(&mut self.out, n),
            (Scalar::Boolean, Value::Boolean(b)) => put(&mut self.out, b),
            (Scalar::Float, Value::Float(n)) if n.is_finite() => put(&mut self.out, format_args!("{n:?}")),
            (Scalar::String, Value::String(text)) => put_text(&mut self.out, text),
            (Scalar::Json, Value::Json(tree)) => return put_tree(&mut self.out, tree, levels),
            _ => put_text(&mut self.out, &scalar::to_text(scalar, value).ok_or_else(|| Issue::scalar(scalar))?),
        }
        Ok(())
    }
}

/// A check never gives a `Json` that holds a `null`, but a host can build one.
fn is_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Json(tree) => **tree == Tree::Null,
        _ => false,
    }
}

fn entry<'v>(entries: &'v [(String, Value)], name: &str) -> Option<&'v Value> {
    entries.iter().find(|(key, _)| key == name).map(|(_, value)| value)
}

fn under(step: impl FnOnce() -> PathPart, written: Written) -> Written {
    written.map_err(|mut issue| {
        // The limit is on the whole value.
        if issue.code != Code::Depth {
            issue.path.insert(0, step());
        }
        issue
    })
}

fn below(levels: usize) -> Result<usize, Issue> {
    levels.checked_sub(1).ok_or_else(Issue::depth)
}

fn put_tree(out: &mut String, tree: &Tree, levels: usize) -> Written {
    match tree {
        Tree::Null => out.push_str("null"),
        Tree::Boolean(b) => put(out, b),
        Tree::Number(n) => out.push_str(n.as_str()),
        Tree::Text(text) => put_text(out, text),
        Tree::List(items) => {
            let levels = below(levels)?;
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                under(|| PathPart::Index(i), put_tree(out, item, levels))?;
            }
            out.push(']');
        }
        Tree::Object(keys) => {
            let levels = below(levels)?;
            out.push('{');
            for (i, (key, item)) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                put_text(out, key);
                out.push(':');
                under(|| PathPart::Key(key.clone()), put_tree(out, item, levels))?;
            }
            out.push('}');
        }
        Tree::Scalar(_) => return Err(Issue::scalar(Scalar::Json)),
    }
    Ok(())
}

fn put(out: &mut String, value: impl Display) {
    write!(out, "{value}").expect("a `String` takes each text");
}

fn put_text(out: &mut String, text: &str) {
    out.push('"');
    let mut rest = text;
    while let Some(place) = rest.bytes().position(|b| matches!(b, b'"' | b'\\' | 0..=0x1f)) {
        out.push_str(&rest[..place]);
        match rest.as_bytes()[place] {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            control => put(out, format_args!("\\u{control:04x}")),
        }
        rest = &rest[place + 1..];
    }
    out.push_str(rest);
    out.push('"');
}

#[cfg(test)]
mod tests;
