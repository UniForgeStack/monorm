//! A value of a type, or a tree, as JSON text with no white space.

use std::fmt::Display;
use std::io::Write;

use crate::shared::{is_special, special};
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
    let mut writer = Writer { schema, out: vec![] };
    writer.declared(id, value, MAX_DEPTH)?;
    Ok(writer.out)
}

/// The JSON text of a tree. The error is a [`Tree::Scalar`], which has no text without a type, or more than [`MAX_DEPTH`] levels.
pub fn write_tree(tree: &Tree) -> Result<Vec<u8>, Issue> {
    let mut out = vec![];
    put_tree(&mut out, tree, MAX_DEPTH)?;
    Ok(out)
}

/// A default, in the form that the writer gives it.
pub(super) fn field_tree(schema: &Schema, field: &Field, default: &Value) -> Tree {
    let mut writer = Writer { schema, out: vec![] };
    writer.value(&field.ty, field.nullable, default, MAX_DEPTH).expect("the build of the schema checked the default");
    super::read(&writer.out).expect("the reader takes what the writer gives")
}

struct Writer<'a> {
    schema: &'a Schema,
    out: Vec<u8>,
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
        let mut separator = b'{';
        for field in fields {
            let written = match entry(entries, &field.name) {
                None if field.optional => continue,
                None => Err(Issue::required()),
                Some(value) => {
                    self.out.push(separator);
                    separator = b',';
                    put_text(&mut self.out, field.wire_name());
                    self.out.push(b':');
                    self.value(&field.ty, field.nullable, value, levels)
                }
            };
            under(|| PathPart::Key(field.wire_name().into()), written)?;
        }
        for (key, item) in entries.iter().filter(|(key, _)| keeps_extra && fields.iter().all(|field| field.name != *key)) {
            self.out.push(separator);
            separator = b',';
            put_text(&mut self.out, key);
            self.out.push(b':');
            let is_taken = fields.iter().any(|field| field.wire_name() == key);
            let written = if is_taken { Err(Issue::extra()) } else { self.value(&FieldType::Scalar(Scalar::Json), true, item, levels) };
            under(|| PathPart::Key(key.clone()), written)?;
        }
        self.out.extend_from_slice(if separator == b'{' { b"{}".as_slice() } else { b"}" });
        Ok(())
    }

    fn value(&mut self, ty: &FieldType, nullable: bool, value: &Value, levels: usize) -> Written {
        match ty {
            _ if is_null(value) && nullable => {
                self.out.extend_from_slice(b"null");
                Ok(())
            }
            _ if is_null(value) => Err(Issue::null_not_allowed()),
            FieldType::List(items) => {
                let Value::List(values) = value else { return Err(Issue::list()) };
                let levels = below(levels)?;
                self.out.push(b'[');
                for (i, item) in values.iter().enumerate() {
                    if i > 0 {
                        self.out.push(b',');
                    }
                    under(|| PathPart::Index(i), self.value(&items.ty, items.nullable, item, levels))?;
                }
                self.out.push(b']');
                Ok(())
            }
            FieldType::Map(items) => {
                let Value::Object(entries) = value else { return Err(Issue::object()) };
                let levels = below(levels)?;
                self.out.push(b'{');
                for (i, (key, item)) in entries.iter().enumerate() {
                    if i > 0 {
                        self.out.push(b',');
                    }
                    put_text(&mut self.out, key);
                    self.out.push(b':');
                    under(|| PathPart::Key(key.clone()), self.value(&items.ty, items.nullable, item, levels))?;
                }
                self.out.push(b'}');
                Ok(())
            }
            FieldType::Scalar(scalar) => put_scalar(&mut self.out, *scalar, value, levels),
            FieldType::Literal(text) => self.one_of(std::slice::from_ref(text), value),
            FieldType::Type(id) => self.declared(*id, value, levels),
        }
    }
}

/// `levels` is the count of nested levels that a `Json` can have.
pub fn put_scalar(out: &mut Vec<u8>, scalar: Scalar, value: &Value, levels: usize) -> Result<(), Issue> {
    match (scalar, value) {
        (Scalar::Int, Value::Int(n)) => put_int(out, *n),
        (Scalar::BigInt, Value::BigInt(n)) => put(out, n),
        (Scalar::Boolean, Value::Boolean(b)) => put(out, b),
        (Scalar::Float, Value::Float(n)) if n.is_finite() => put_float(out, *n),
        (Scalar::String, Value::String(text)) => put_text(out, text),
        (Scalar::Json, Value::Json(tree)) => return put_tree(out, tree, levels),
        _ => put_text(out, &scalar::to_text(scalar, value).ok_or_else(|| Issue::scalar(scalar))?),
    }
    Ok(())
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

fn put_tree(out: &mut Vec<u8>, tree: &Tree, levels: usize) -> Written {
    match tree {
        Tree::Null => out.extend_from_slice(b"null"),
        Tree::Boolean(b) => put(out, b),
        Tree::Number(n) => out.extend_from_slice(n.as_str().as_bytes()),
        Tree::Text(text) => put_text(out, text),
        Tree::List(items) => {
            let levels = below(levels)?;
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                under(|| PathPart::Index(i), put_tree(out, item, levels))?;
            }
            out.push(b']');
        }
        Tree::Object(keys) => {
            let levels = below(levels)?;
            out.push(b'{');
            for (i, (key, item)) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                put_text(out, key);
                out.push(b':');
                under(|| PathPart::Key(key.clone()), put_tree(out, item, levels))?;
            }
            out.push(b'}');
        }
        Tree::Scalar(_) => return Err(Issue::scalar(Scalar::Json)),
    }
    Ok(())
}

fn put(out: &mut Vec<u8>, value: impl Display) {
    write!(out, "{value}").expect("a `Vec` takes each text");
}

pub fn put_int(out: &mut Vec<u8>, n: i32) {
    out.extend_from_slice(itoa::Buffer::new().format(n).as_bytes());
}

/// A finite `Float`: the shortest text that gives `n` back, in the form of `repr` in Python.
pub fn put_float(out: &mut Vec<u8>, n: f64) {
    let mut buffer = zmij::Buffer::new();
    let text = buffer.format_finite(n);
    if n == 0.0 || (1e-4..1e16).contains(&n.abs()) {
        out.extend_from_slice(text.as_bytes());
        return;
    }
    let (sign, text) = text.strip_prefix('-').map_or(("", text), |rest| ("-", rest));
    let (digits, exponent) = match text.split_once('e') {
        Some((digits, exponent)) => (digits.replace('.', ""), exponent.parse::<i32>().expect("`zmij` writes a number")),
        // `zmij` has no exponent for `0.00001`.
        None => {
            let digits = text.trim_start_matches(['0', '.']);
            (digits.to_owned(), digits.len() as i32 - text.len() as i32 + 1)
        }
    };
    let digits = digits.trim_end_matches('0');
    let (first, rest) = digits.split_at(1);
    let point = if rest.is_empty() { "" } else { "." };
    put(out, format_args!("{sign}{first}{point}{rest}e{exponent:+03}"));
}

/// Copy the bytes before the first quote, backslash or control character, and give their count.
/// The search and the copy are one step, because most texts are short.
#[inline(always)]
fn copy_plain(out: &mut Vec<u8>, text: &[u8]) -> usize {
    let (length, start) = (text.len(), out.len());
    // The quote after the text has room too.
    out.reserve(length + 1);
    let (from, to) = (text.as_ptr(), out.spare_capacity_mut().as_mut_ptr().cast::<u8>());
    let mut at = 0;
    if length >= 8 {
        loop {
            // SAFETY: `at + 8 <= length`, so the 8 bytes are in the text and in the reserved room.
            let word = unsafe {
                let word = from.add(at).cast::<[u8; 8]>().read();
                to.add(at).cast::<[u8; 8]>().write(word);
                word
            };
            if let Some(place) = special(word) {
                at += place;
                break;
            }
            if at + 8 == length {
                at = length;
                break;
            }
            // The last 8 bytes can have some bytes of the word before them.
            at = (at + 8).min(length - 8);
        }
    } else {
        while at < length && !is_special(text[at]) {
            // SAFETY: `at < length`, and `length` bytes are reserved.
            unsafe { to.add(at).write(text[at]) };
            at += 1;
        }
    }
    // SAFETY: the loops wrote each byte before `at`, and `at <= length`.
    unsafe { out.set_len(start + at) };
    at
}

/// A text with its quotes.
pub fn put_text(out: &mut Vec<u8>, text: &str) {
    out.push(b'"');
    let mut rest = text;
    loop {
        let place = copy_plain(out, rest.as_bytes());
        if place == rest.len() {
            break;
        }
        match rest.as_bytes()[place] {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            control => put(out, format_args!("\\u{control:04x}")),
        }
        rest = &rest[place + 1..];
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests;
