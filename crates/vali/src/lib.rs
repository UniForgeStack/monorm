//! A validator: `parse` reads the text of one file of types and gives a [`Schema`] or the first error.
//! [`Schema::check`] reads a JSON value as one of the types and gives a typed [`Value`] or a list of [`Issue`]s.
//! A `Schema` is the compiled form: build it once, then share it between threads.
//!
//! No text becomes a number, and no number becomes text. The JSON for each scalar:
//!
//! | Scalar | JSON |
//! |---|---|
//! | `Int` | a whole number in 32 bits; `1.0` is an error |
//! | `BigInt` | a whole number in 64 bits; `1.0` is an error |
//! | `Float` | a number |
//! | `Decimal` | a string of digits such as `"-12.50"` with no exponent and at most 1,000 digits, or a whole number in 64 bits (with or without a sign). JSON with a fraction is a binary float before the check, so it has no exact digits |
//! | `Boolean` | `true` or `false` |
//! | `String` | a string |
//! | `DateTime` | a string, RFC 3339 with an offset; the value is in UTC, in the years 1 to 9999, cut to microseconds; second 60 is an error |
//! | `Date` | a string `YYYY-MM-DD`, in the years 1 to 9999; a date with a time is an error |
//! | `Time` | a string `HH:MM:SS[.ffffff]`, cut to microseconds; an offset is an error |
//! | `Uuid` | a string of 36 characters with hyphens, in upper or lower case; the value is in lower case |
//! | `Duration` | a string `[-][D ]HH:MM:SS[.ffffff]`, or ISO 8601 with hours, minutes and seconds (`PT1H30M`) |
//! | `Bytes` | a string, standard base64 with padding |
//! | `Json` | anything, kept as it is; `null` only with `?` |
//!
//! For each field the check reads the key, the default, the type and then the rules.
//! `null` skips the rules, but not a check. A key that the type does not have is dropped.
//!
//! | Rule | Type of the field |
//! |---|---|
//! | `@length(min, max)` | a list (items), `String` (Unicode scalar values), `Bytes` (bytes) |
//! | `@range(min, max)` | `Int`, `BigInt`, `Float`, `Decimal`, or each item of a list of them; both ends are included |
//! | `@pattern("...")` | `String`, or each item of a list; the syntax of the `regex` crate, found anywhere in the text |
//! | `@default(value)` | a literal, an enum value, `[]`, or `now()` for a `DateTime` and a `Date`; it fills an absent key only. A `Json` field and a field with an object type take none |
//!
//! `@length` and `@range` take one side by name: `@length(max: 40)`.
//!
//! `@check(expression, "message")` on a field and `@@check(expression, "message")` on an object type compare the fields of one object.
//! The message is optional. A type can have more than one check. They run after all its fields: each `@check` in the order of the fields,
//! then each `@@check`. A check does not run when a field that it names has an error. An unknown result passes, as in SQL.
//!
//! | Part | Meaning |
//! |---|---|
//! | operand | a field of the same type, a literal, `null` or a call |
//! | `\|`, `&`, `~` | or, and, not, with three values; the right side does not run when the left side decides |
//! | `==`, `!=`, `<`, `<=`, `>`, `>=` | two values of one type, or two numbers by their exact values; text by code point. `== null` and `!= null` take each field, and a list, an object, `Json` and `Bytes` take nothing else. A `Boolean`, an enum and a type of literals have no order |
//! | `+`, `-`, `*`, `/` | numbers: whole with no limit, `Decimal` (a quotient has up to 100 digits), and `Float` when one side is a `Float`. Whole / whole cuts to a whole number. A division by zero, or a `Float` that is not finite, makes the check fail |
//! | `lower(x)`, `upper(x)`, `char_length(x)`, `abs(x)`, `coalesce(x, ...)`, `now()` | `now()` is one instant for the whole checked value, and `@default(now())` gives the same one |
//! | `x.in_([...])`, `x.not_in([...])`, `x.between(low, high)` | as in SQL; both ends are included |
//! | `x.contains(y)`, `x.icontains(y)`, `x.startswith(y)`, `x.endswith(y)` | parts of a text; `icontains` ignores case |
//!
//! A literal takes the type of the other side: an enum value is a name (`role == admin`), and a date, a time, a UUID, a duration or a `Decimal` can be a string.
//! A number keeps its exact digits, so `price == count * 0.1` calculates exactly. It becomes a `Float` only when it meets a `Float` in the same operation or comparison.
//! A whole number can have any size, and an exponent has at most 3 digits. `coalesce` gives the value that it finds, with its own type.
//! An expression has at most 500 nested levels; the chain `a | b | c` has one level for each operator.

mod check;
mod expr;
mod issue;
mod resolve;
mod rules;
mod scalar;

use bigdecimal::BigDecimal;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};

pub use check::{Options, MAX_DEPTH};
pub use issue::{Code, Issue, PathPart};
pub use resolve::parse;
pub use rules::{Bounds, FieldDefault, Pattern, Rules};
pub use schema_syntax::{Error, Pos, Result};

/// The name of the tool in error texts.
pub const TOOL: &str = "vali";

/// A checked value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i32),
    BigInt(i64),
    Float(f64),
    Decimal(BigDecimal),
    Boolean(bool),
    /// A `String`, a string literal or an enum value.
    String(String),
    DateTime(DateTime<Utc>),
    Date(NaiveDate),
    Time(NaiveTime),
    /// 36 characters in lower case.
    Uuid(String),
    /// Microseconds.
    Duration(i64),
    Bytes(Vec<u8>),
    Json(serde_json::Value),
    List(Vec<Value>),
    /// Each field of the type, in the order of the type.
    Object(Vec<(String, Value)>),
}

/// The types of one file, in source order.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    types: Vec<TypeDecl>,
}

/// The key of a type in its `Schema`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(usize);

impl Schema {
    pub fn types(&self) -> &[TypeDecl] {
        &self.types
    }

    pub fn get(&self, id: TypeId) -> &TypeDecl {
        &self.types[id.0]
    }

    /// The key of a type, for `check`.
    pub fn id(&self, name: &str) -> Option<TypeId> {
        self.types.iter().position(|t| t.name == name).map(TypeId)
    }

    pub fn find(&self, name: &str) -> Option<&TypeDecl> {
        self.types.iter().find(|t| t.name == name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeDecl {
    pub pos: Pos,
    pub name: String,
    pub kind: TypeKind,
    /// The checks of an object type, in the order in which they run.
    pub(crate) checks: Vec<expr::Check>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeKind {
    Object(Vec<Field>),
    /// The values in source order.
    Enum(Vec<String>),
    /// `type Pet = Cat | Dog`: each member is an object type.
    Union {
        members: Vec<TypeId>,
        /// The field whose literal selects the member. Only a union with one member can have none.
        discriminator: Option<Discriminator>,
    },
    /// `type Status = "active" | "blocked"`.
    Literals(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Discriminator {
    pub field: String,
    /// The literal of each member, in the order of the members.
    pub literals: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub pos: Pos,
    pub name: String,
    pub ty: FieldType,
    pub list: bool,
    pub optional: bool,
    pub rules: Rules,
    pub default: Option<FieldDefault>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType {
    Scalar(Scalar),
    Literal(String),
    Type(TypeId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    BigInt,
    Int,
    Float,
    Boolean,
    String,
    DateTime,
    Date,
    Time,
    Duration,
    Uuid,
    Json,
    Decimal,
    Bytes,
}

impl Scalar {
    const ALL: [Scalar; 13] = [
        Scalar::BigInt,
        Scalar::Int,
        Scalar::Float,
        Scalar::Boolean,
        Scalar::String,
        Scalar::DateTime,
        Scalar::Date,
        Scalar::Time,
        Scalar::Duration,
        Scalar::Uuid,
        Scalar::Json,
        Scalar::Decimal,
        Scalar::Bytes,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scalar| scalar.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Scalar::BigInt => "BigInt",
            Scalar::Int => "Int",
            Scalar::Float => "Float",
            Scalar::Boolean => "Boolean",
            Scalar::String => "String",
            Scalar::DateTime => "DateTime",
            Scalar::Date => "Date",
            Scalar::Time => "Time",
            Scalar::Duration => "Duration",
            Scalar::Uuid => "Uuid",
            Scalar::Json => "Json",
            Scalar::Decimal => "Decimal",
            Scalar::Bytes => "Bytes",
        }
    }

    /// What the value must be, for an error text.
    pub(crate) fn form(self) -> &'static str {
        match self {
            Scalar::BigInt => "a whole number in 64 bits",
            Scalar::Int => "a whole number in 32 bits",
            Scalar::Float => "a number",
            Scalar::Boolean => "true or false",
            Scalar::String => "a string",
            Scalar::DateTime => "a date and time with an offset, such as 2026-01-31T09:30:00Z",
            Scalar::Date => "a date, YYYY-MM-DD",
            Scalar::Time => "a time, HH:MM:SS[.ffffff]",
            Scalar::Duration => "a duration, [-][D ]HH:MM:SS[.ffffff] or PT1H30M",
            Scalar::Uuid => "a UUID of 36 characters with hyphens",
            Scalar::Json => "a JSON value",
            Scalar::Decimal => "a string with a decimal number, or a whole number",
            Scalar::Bytes => "a base64 string",
        }
    }
}
