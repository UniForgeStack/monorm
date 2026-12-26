//! What a check reports about a value.

use std::fmt;

use schema_syntax::quoted;

use crate::{expr, Scalar, Value, MAX_DEPTH, MAX_VALUES};

/// The kind of an issue. Its text form is stable, so that a host can translate by code and parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Code {
    /// The key of a field is absent and the field has no default. No parameters.
    Required,
    /// The value is `null` and the type has no `?`. No parameters.
    NullNotAllowed,
    /// The value does not have the type. `expected`: the name of a scalar, `List` or `Object`.
    Type,
    /// The value is not one of a fixed set of texts. `accepted`: the list of them.
    NotAccepted,
    /// The key that selects the member of a union is absent or has an unknown value. `accepted`: the list of the known values.
    Discriminator,
    /// `@length` does not permit the count. `min` and `max`: the written limits; `actual`: the count.
    Length,
    /// `@range` does not permit the number. `min` and `max`: the written limits.
    Range,
    /// The text does not match `@pattern`. `pattern`: the regular expression.
    Pattern,
    /// The value has too many levels of objects and lists; nothing else of it is checked. `max`: the limit.
    Depth,
    /// An object of a host has too many values; nothing of it is checked. `max`: the limit.
    Size,
    /// The value does not pass a `@check` or `@@check`. `expression`: the text of the schema; `fields`: the names that it uses.
    Check,
    /// No field has this key, and the type has `@@extra(forbid)` or the key is the name of a field with an `@alias`. No parameters.
    Extra,
    /// The text is not JSON, so there is no value to check. `line` and `column`: the place of the error, from 1; a column is a character.
    Json,
}

impl Code {
    pub const ALL: [Code; 13] =
        [Code::Required, Code::NullNotAllowed, Code::Type, Code::NotAccepted, Code::Discriminator, Code::Length, Code::Range, Code::Pattern, Code::Depth, Code::Size, Code::Check, Code::Extra, Code::Json];

    pub fn as_str(self) -> &'static str {
        match self {
            Code::Required => "required",
            Code::NullNotAllowed => "null_not_allowed",
            Code::Type => "type",
            Code::NotAccepted => "not_accepted",
            Code::Discriminator => "discriminator",
            Code::Length => "length",
            Code::Range => "range",
            Code::Pattern => "pattern",
            Code::Depth => "depth",
            Code::Size => "size",
            Code::Check => "check",
            Code::Extra => "extra",
            Code::Json => "json",
        }
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PathPart {
    Key(String),
    Index(usize),
}

/// One thing that is wrong with a value. It never holds the value itself: an issue goes to logs and to clients.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    /// The keys and indexes from the checked value to the wrong part; empty for the checked value.
    pub path: Vec<PathPart>,
    pub code: Code,
    /// By name, in a fixed order for each code.
    pub parameters: Vec<(&'static str, Value)>,
    /// English text, without the path.
    pub message: String,
}

impl Issue {
    pub(crate) fn new(code: Code, parameters: Vec<(&'static str, Value)>, message: impl Into<String>) -> Self {
        Issue { path: vec![], code, parameters, message: message.into() }
    }

    pub(crate) fn required() -> Self {
        Self::new(Code::Required, vec![], "is required")
    }

    pub fn extra() -> Self {
        Self::new(Code::Extra, vec![], "is not a key of the type")
    }

    pub(crate) fn null_not_allowed() -> Self {
        Self::new(Code::NullNotAllowed, vec![], "must not be null")
    }

    pub(crate) fn scalar(scalar: Scalar) -> Self {
        Self::wrong_type(scalar.name(), scalar.form())
    }

    pub(crate) fn list() -> Self {
        Self::wrong_type("List", "a list")
    }

    pub(crate) fn object() -> Self {
        Self::wrong_type("Object", "an object")
    }

    fn wrong_type(expected: &str, form: &str) -> Self {
        Self::new(Code::Type, vec![("expected", Value::String(expected.into()))], format!("must be {form}"))
    }

    pub(crate) fn not_one_of(code: Code, accepted: &[String]) -> Self {
        let shown: Vec<_> = accepted.iter().map(|text| quoted(text)).collect();
        let message = match shown.as_slice() {
            [one] => format!("must be {one}"),
            _ => format!("must be one of {}", shown.join(", ")),
        };
        let accepted: Vec<_> = accepted.iter().cloned().map(Value::String).collect();
        Self::new(code, vec![("accepted", Value::List(accepted.into()))], message)
    }

    pub(crate) fn check(check: &expr::Check) -> Self {
        let fields: Vec<_> = check.names.iter().cloned().map(Value::String).collect();
        Self::new(Code::Check, vec![("expression", Value::String(check.expression.clone())), ("fields", Value::List(fields.into()))], check.message.clone())
    }

    /// A value has more than [`MAX_DEPTH`] levels. It has no path, because the limit is on the whole value.
    /// A host gives it when it stops while it builds a [`Tree`](crate::Tree).
    pub fn depth() -> Self {
        Self::new(Code::Depth, vec![("max", Value::BigInt(MAX_DEPTH as i64))], format!("must have {MAX_DEPTH} levels of objects and lists or fewer"))
    }

    /// The walk of a host object found more than [`MAX_VALUES`] values. It has no path, because the limit is on the whole value.
    pub fn size() -> Self {
        Self::new(Code::Size, vec![("max", Value::BigInt(MAX_VALUES as i64))], format!("must have {MAX_VALUES} values or fewer"))
    }

    pub(crate) fn json(line: usize, column: usize, reason: &str) -> Self {
        let parameters = vec![("line", Value::BigInt(line as i64)), ("column", Value::BigInt(column as i64))];
        Self::new(Code::Json, parameters, format!("is not valid JSON at line {line}, column {column}: {reason}"))
    }
}
