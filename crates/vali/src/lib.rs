//! A validator: `parse` reads the text of one file of types and gives a [`Schema`] or the first error.
//! [`json::read`] reads JSON text to a [`Tree`]; a host can also build the tree from its own objects.
//! [`Schema::check`] reads a tree as one of the types and gives a typed [`Value`] or a list of [`Issue`]s.
//! [`json::write`] gives the JSON text of a typed value, which the strict mode reads to an equal value.
//! It cuts a time to microseconds, writes a `Uuid` in lower case, and takes a `Json` that holds `null` as `null`.
//! [`json::schema`] gives the JSON Schema of a type, and a list of the rules that the schema cannot say.
//! [`settings`] reads the settings file, [`codegen`] writes the source code of a language, and [`cli`] is the commands of its package.
//! A `Schema` is the compiled form: build it once, then share it between threads.
//!
//! In strict mode no text becomes a number, and no number becomes text. The input for each scalar in strict mode:
//!
//! | Scalar | Input |
//! |---|---|
//! | `Int` | a whole number in 32 bits; `1.0` is an error |
//! | `BigInt` | a whole number in 64 bits; `1.0` is an error |
//! | `Float` | a number, as the nearest value; one that is too large is an error |
//! | `Decimal` | a number with an exponent of at most 3 digits, or a string of digits such as `"-12.50"` with no exponent. The value has the exact digits of the source, and at most 1,000 digits when it is written without an exponent |
//! | `Boolean` | `true` or `false` |
//! | `String` | a string |
//! | `DateTime` | a string, RFC 3339 with an offset; the value is in UTC, in the years 1 to 9999, cut to microseconds; second 60 is an error |
//! | `Date` | a string `YYYY-MM-DD`, in the years 1 to 9999; a date with a time is an error |
//! | `Time` | a string `HH:MM:SS[.ffffff]`, cut to microseconds; an offset is an error |
//! | `Uuid` | a string of 36 characters with hyphens, in upper or lower case; the value is in lower case |
//! | `Duration` | a string `[-][D ]HH:MM:SS[.ffffff]`, or ISO 8601 with hours, minutes and seconds (`PT1H30M`) |
//! | `Bytes` | a string, standard base64 with padding |
//! | `Json` | anything, kept as it is, with the digits of the numbers and the order of the keys; `null` only with `?` |
//!
//! A host can give a scalar that already has its type, as [`Tree::Scalar`]. It passes in both modes for a field of the same type and is an error for each other field.
//!
//! For each field the check reads the key, the default, the type and then the rules.
//! `null` skips the rules, but not a check. A key that the type does not have is dropped, it is an issue with `@@extra(forbid)`, or the value keeps it with `@@extra(allow)`. The name of a field with an `@alias` is always an issue, so that no value is lost.
//! A list counts first, at each level of a list of lists: with too many items for a `@length` it has only the issues of its count, and its items are not checked.
//! A map counts its entries in the same way before it checks its values. The path of an issue has the key.
//! A key that one object of a JSON text has two times is an error of the text, in both modes.
//! [`Options::shape_only`] checks no rule, and drops an extra key also with `@@extra(forbid)`. `@@extra(allow)` keeps it.
//!
//! # Lax mode
//!
//! Lax mode accepts all that strict mode accepts, with the same value, and also:
//!
//! | Scalar | More input in lax mode |
//! |---|---|
//! | `Int`, `BigInt` | a string of digits with an optional sign; a number with a zero fraction such as `1.0` or `1e3` |
//! | `Float` | a string that holds a number in the form of JSON |
//! | `Decimal` | a string with an exponent of at most 3 digits |
//! | `Boolean` | the strings `true`, `false`, `1`, `0`, `yes`, `no`, `on`, `off` in any case; the numbers `1` and `0` |
//! | `DateTime` | a space in place of the `T`; no offset, which means UTC |
//! | `Date` | a date with a time that is midnight in UTC, in each form of a `DateTime` |
//! | `Time` | `HH:MM` |
//! | `Duration` | a number of seconds, with at most 6 digits after the point |
//! | `Uuid` | 32 digits with no hyphens |
//! | `Bytes` | the URL alphabet; no padding, but not a part of it |
//! | `String`, `Json`, an enum, a literal, a list, a map, an object | nothing more |
//!
//! Lax mode removes the white space at both ends of a string before it reads one of the scalars, but not for a `String` or a `Json`.
//! An empty string is not `null`.
//!
//! The first of these that is there gives the mode of a type: [`Options::mode`], `@@mode(lax)` or `@@mode(strict)`, the mode of the object around it, [`Schema::with_mode`].
//! With none of them the mode is strict.
//!
//! # Shapes
//!
//! | Syntax | Meaning |
//! |---|---|
//! | `...Base` | copies the fields of an object type with their attributes, each `@@check` and each `@@hook`, but not `@@extra` and `@@mode`. The copied fields come first. An own field takes the place of a copied one with its name, and the copied `@@check`s then read the own field. A copied check cannot read a field that its own type does not have |
//! | `@optional` | the key can be absent, and then the value does not have the field. A check reads it as `null`. The key takes a `null` only with `?` |
//! | `@alias("key")` | the key in the input and in the path of an issue; the value and the expressions use the name of the field, which is an issue as a key |
//! | `@trim`, `@lower` | change a `String`, or each innermost item of a list or a map, before the rules: first `@trim`, then `@lower` |
//! | `@@extra(forbid)` | an issue for each key that is not a field, after the issues of the fields. They have the order of the input. `@@extra(ignore)` has an issue only for the name of a field with an `@alias`. A type with neither takes the one of its schema, [`Schema::with_extra`], which is `ignore` when nothing sets it |
//! | `@@extra(allow)` | the value keeps each key that is not a field, after the fields and in the order of the input. Its content is a JSON value with no rule, also `null`, and [`MAX_DEPTH`] and [`MAX_VALUES`] count it. The name of a field with an `@alias` stays an issue. It is only for a type, and not a value of [`Schema::with_extra`] in the settings |
//!
//! # Named types and lists
//!
//! `type Sku = String @length(max: 8)` and `type Tags = String[]` give a name to a built-in type, an enum, a type of literals, another named type, a list of any type or a map ([`TypeKind::Named`]).
//! `type One = Extra` with an object type is a union with one member.
//!
//! The marks after the name of a type read from left to right: `Int?[]` is a list with null items, `Int[]?` is a list that can be null, `Int[][]` is a list of lists.
//! A `type` line cannot end in `?`: the field says if it takes `null`.
//!
//! `Map<V>` is an object with free keys and values of the type `V` ([`FieldType::Map`]). `V` is each type that a field can have, with its marks: `Map<Int?>`, `Map<Decimal[]>`, `Map<Map<Int>>`.
//! A map stands on a field and in a `type` line, and it takes the marks `[]` and `?`. A key is a text with no rule, and the entries keep their order.
//!
//! A named type has `@length`, `@range`, `@pattern`, `@trim` and `@lower`, on the same types as a field, and no other attribute.
//! A field adds its rules to them. Each `@trim` and `@lower` runs first, then each other rule, and in both steps the innermost name is first and the field is last. Each rule that fails gives its own issue.
//! The build checks a default against all these rules.
//! In an expression a named type is its target. It is not a member of a union, and not the target of a spread or an operator.
//! A named type that reaches itself with no object type between is a build error.
//!
//! # Type operators
//!
//! `type UserPatch = Partial<Omit<User, id>>` makes a new object type from another one. The target is an object type, after its spreads, or an operator.
//! The result has the fields of the target in their order with their attributes, each `@@check`, each `@@hook`, `@@extra` and `@@mode`.
//! With `@@extra(allow)` a field that `Omit` or `Pick` removes is a key that is not a field, so the value keeps it.
//!
//! | Operator | Meaning |
//! |---|---|
//! | `Partial<T>` | each field is `@optional` and has no default. A field takes a `null` only with `?`, as before |
//! | `Omit<T, a, ...>` | without these fields |
//! | `Pick<T, a, ...>` | only these fields |
//!
//! A `@check` and a `@hook` of a removed field go away with it. Each other check of `T` that names a removed field is a build error.
//! An operator stands only in a `type` line.
//!
//! # Descriptions
//!
//! The `///` lines directly above a type, an enum, a union, a named type, an operator line, a field or an enum value are its description ([`TypeDecl::description`], [`Field::description`]).
//! An empty line or a `//` line ends the link, and a `///` after code on a line is a plain comment.
//! A spread and an operator keep the description of each field, but not the one of the target type.
//! No check reads a description. [`json::schema`] writes it as `description`, and [`codegen`] writes it as a docstring or a comment.
//! The values of an enum have their descriptions only in the generated code.
//! [`json::SchemaOptions::openapi`] adds the `discriminator` of OpenAPI next to the `oneOf` of a union.
//! [`json::SchemaOptions::target`] selects draft 2020-12, the default, or draft-07.
//!
//! # Built-in names
//!
//! `Int`, `BigInt`, `Float`, `Boolean` and `String` are part of the language: each file has them, and no type can have their name.
//! Each other scalar, `Map` and each type operator is a default import: a file has the name, and a type with this name is an error.
//! [`Imports`] says which of them a file has: `std.exclude` and `std.import` of the settings give it, a generated module holds it, and [`parse_with`] takes it.
//! `std.Date` and `std.Partial<User>` always mean the built-in ones. An excluded name is free for a type, which has nothing of the built-in one.
//! An error text and an [`Issue`] have the name of a built-in type with no `std.`.
//!
//! # Rules
//!
//! | Rule | Type of the field |
//! |---|---|
//! | `@length(min, max)` | a list (the items of the outer list), a map (its entries), `String` (Unicode scalar values), `Bytes` (bytes) |
//! | `@range(min, max)` | `Int`, `BigInt`, `Float`, `Decimal`, or each innermost item of a list or a map of them; both ends are included |
//! | `@pattern("...")` | `String`, or each innermost item of a list or a map; the syntax of the `regex` crate, found anywhere in the text |
//! | `@default(value)` | a literal, an enum value, `[]` for a list, `{}` for a map, or `now()` for a `DateTime` and a `Date`; it fills an absent key only. A `Json` field and a field with an object type take none |
//!
//! `@length` and `@range` take one side by name: `@length(max: 40)`.
//!
//! # Checks
//!
//! `@check(expression, "message")` on a field and `@@check(expression, "message")` on an object type compare the fields of one object.
//! The message is optional. A type can have more than one check. They run after all its fields: each `@check` in the order of the fields,
//! then each `@@check`. A check does not run when a field that it names has an error. An unknown result passes, as in SQL.
//!
//! | Part | Meaning |
//! |---|---|
//! | operand | a field of the same type, a literal, `null` or a call |
//! | `\|`, `&`, `~` | or, and, not, with three values; the right side does not run when the left side decides |
//! | `==`, `!=`, `<`, `<=`, `>`, `>=` | two values of one type, or two numbers by their exact values; text by code point. `== null` and `!= null` take each field, and a list, a map, an object, `Json` and `Bytes` take nothing else. A `Boolean`, an enum and a type of literals have no order |
//! | `+`, `-`, `*`, `/` | numbers: whole with no limit, `Decimal` (a quotient has up to 100 digits), and `Float` when one side is a `Float`. Whole / whole cuts to a whole number. A division by zero, or a `Float` that is not finite, makes the check fail |
//! | `lower(x)`, `upper(x)`, `char_length(x)`, `abs(x)`, `coalesce(x, ...)`, `now()` | `now()` is one instant for the whole checked value, and `@default(now())` gives the same one |
//! | `x.in_([...])`, `x.not_in([...])`, `x.between(low, high)` | as in SQL; both ends are included |
//! | `x.contains(y)`, `x.icontains(y)`, `x.startswith(y)`, `x.endswith(y)` | parts of a text; `icontains` ignores case |
//!
//! A literal takes the type of the other side: an enum value is a name (`role == admin`), and a date, a time, a UUID, a duration or a `Decimal` can be a string.
//! A number keeps its exact digits, so `price == count * 0.1` calculates exactly. It becomes a `Float` only when it meets a `Float` in the same operation or comparison.
//! A whole number can have any size, and an exponent has at most 3 digits. `coalesce` gives the value that it finds, with its own type.
//! An expression, and a chain of type operators, has at most 200 nested levels; the chain `a | b | c` has one level for each operator.
//!
//! # Hooks
//!
//! `@hook("name")` on a field and `@@hook("name")` on an object type name a function of the user.
//! It gets the value of the field or the object, and gives a list of issues or nothing. It cannot change the value. A place can have more than one hook.
//!
//! The hooks of an object run after its rules and its checks.
//! The hooks of the objects in it are first, then each `@hook` in the order of the fields, then each `@@hook`. A hook does not run when its value has an issue, and a `@hook` does not run for `null` or for an absent key, also when the field has a default.
//! A list field gives the whole list, and a map field the whole map. This crate calls no function: the host does that, with [`Schema::check_with_hooks`].
//!
//! # Limits
//!
//! | Limit | Result |
//! |---|---|
//! | [`MAX_DEPTH`], 128 levels of objects, maps and lists | the one issue `depth` |
//! | [`MAX_VALUES`], 10,000,000 values in an object of a host | the one issue `size`; JSON text has no such limit, because its length is the limit |
//! | [`MAX_VALUES`] in the values of all the hook calls of one check, where a value in two calls counts two times | the one issue `size`, and no hook runs; this is also for JSON text |
//! | [`MAX_ISSUES`], 1,000 issues | the check and the hooks stop, and the result has these issues |

mod check;
pub mod cli;
pub mod codegen;
mod expr;
mod hooks;
pub mod host;
mod issue;
pub mod json;
mod names;
mod operator;
mod resolve;
mod rules;
mod scalar;
pub mod settings;
pub mod shared;
mod spread;
mod tree;

use std::sync::Arc;

use bigdecimal::BigDecimal;
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};

pub use check::{Options, MAX_DEPTH, MAX_ISSUES, MAX_VALUES};
pub use hooks::{Found, Hook, HookCall, Hooked};
pub use issue::{Code, Issue, PathPart};
pub use names::Imports;
pub use resolve::{parse, parse_with};
pub use rules::{Bounds, FieldDefault, Pattern, Rules};
pub use schema_syntax::{Error, Pos, Result};
pub use tree::{Number, Tree};

/// The name of the tool in error texts.
pub const TOOL: &str = "vali";

/// A checked value. A clone shares the parts below it.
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
    /// It holds no [`Tree::Scalar`].
    Json(Arc<Tree>),
    List(Arc<Vec<Value>>),
    /// An object by the name of the field, in the order of the type; a field with `@optional` whose key is absent is not there.
    /// The extra keys of a type with `@@extra(allow)` come after the fields.
    /// Or a map by the key, in the order of the input.
    Object(Arc<Vec<(String, Value)>>),
}

/// The types of one file, in source order.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    types: Vec<TypeDecl>,
    /// For a type with no `@@mode` that has no object around it.
    mode: Mode,
    /// For a type with no `@@extra`.
    extra: Extra,
    /// The built-in names that the file has with no label.
    imports: Imports,
}

/// The key of a type in its `Schema`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeId(usize);

/// How much input a scalar accepts; the crate docs have the table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Strict,
    Lax,
}

impl Mode {
    pub fn from_name(name: &str) -> Option<Self> {
        [Mode::Strict, Mode::Lax].into_iter().find(|mode| mode.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Strict => "strict",
            Mode::Lax => "lax",
        }
    }
}

/// What a type does with a key that is not one of its fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Extra {
    /// Drop it.
    #[default]
    Ignore,
    /// Report it.
    Forbid,
    /// Keep it with its JSON value. Only `@@extra(allow)` of a type gives it, and no setting does.
    Allow,
}

impl Extra {
    /// The value of a setting.
    pub fn from_name(name: &str) -> Option<Self> {
        [Extra::Ignore, Extra::Forbid].into_iter().find(|extra| extra.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Extra::Ignore => "ignore",
            Extra::Forbid => "forbid",
            Extra::Allow => "allow",
        }
    }
}

impl Schema {
    /// The schema with the mode of the host for each type that has no `@@mode`.
    pub fn with_mode(self, mode: Mode) -> Self {
        Schema { mode, ..self }
    }

    /// The schema with the `extra` of the host for each type that has no `@@extra`.
    pub fn with_extra(self, extra: Extra) -> Self {
        Schema { extra, ..self }
    }

    pub fn imports(&self) -> &Imports {
        &self.imports
    }

    pub fn extra_of(&self, target: &TypeDecl) -> Extra {
        target.extra.unwrap_or(self.extra)
    }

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

    /// The type behind the names: a [`TypeKind::Named`] is what it names.
    pub fn target<'a>(&'a self, mut ty: &'a FieldType) -> &'a FieldType {
        while let FieldType::Type(id) = ty {
            let TypeKind::Named { ty: next, .. } = &self.get(*id).kind else { break };
            ty = next;
        }
        ty
    }

    /// The type in all the lists and maps, behind the names.
    pub fn innermost<'a>(&'a self, ty: &'a FieldType) -> &'a FieldType {
        let mut at = self.target(ty);
        while let Some(items) = at.items() {
            at = self.target(&items.ty);
        }
        at
    }

    /// The type as a file writes it.
    pub(crate) fn written(&self, ty: &FieldType) -> String {
        match ty {
            FieldType::Scalar(scalar) => scalar.name().into(),
            FieldType::Literal(text) => schema_syntax::quoted(text),
            FieldType::Type(id) => self.get(*id).name.clone(),
            FieldType::List(items) => format!("{}{}[]", self.written(&items.ty), if items.nullable { "?" } else { "" }),
            FieldType::Map(items) => format!("Map<{}{}>", self.written(&items.ty), if items.nullable { "?" } else { "" }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeDecl {
    pub pos: Pos,
    pub name: String,
    /// The `///` lines above the type.
    pub description: Option<String>,
    pub kind: TypeKind,
    /// `@@extra` of an object type. With `None` it takes the value of the schema.
    pub extra: Option<Extra>,
    /// `@@mode` of an object type. With `None` it takes the mode of the object around it.
    pub mode: Option<Mode>,
    /// The checks of an object type, in the order in which they run.
    pub(crate) checks: Vec<expr::Check>,
    /// The hooks of an object type, in the order of their calls.
    pub(crate) hooks: Vec<Hook>,
    /// The type or a type below it has a hook.
    pub(crate) reaches_hooks: bool,
    /// The place of each value of an enum.
    pub(crate) value_places: Vec<Pos>,
    /// The `///` lines above each value of an enum, in the order of the values.
    pub value_descriptions: Vec<Option<String>>,
}

impl TypeDecl {
    /// The fields of an object type, and none for another type.
    pub(crate) fn fields(&self) -> &[Field] {
        match &self.kind {
            TypeKind::Object(fields) => fields,
            _ => &[],
        }
    }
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
    /// `type Sku = String @length(max: 8)` `type Tags = String[]` or `type Prices = Map<Decimal>`: a name for a type that is not one object type.
    Named { ty: FieldType, rules: Rules },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Discriminator {
    pub field: String,
    /// The key in the input: the alias of the field, or its name.
    pub key: String,
    /// The literal of each member, in the order of the members.
    pub literals: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub pos: Pos,
    pub name: String,
    /// The `///` lines above the field.
    pub description: Option<String>,
    /// `@alias`: the key in the input, in place of the name.
    pub alias: Option<String>,
    pub ty: FieldType,
    /// `?` at the end of the type: the value can be `null`.
    pub nullable: bool,
    /// `@optional`: the key can be absent.
    pub optional: bool,
    /// The rules of the field only; a named type has its own.
    pub rules: Rules,
    pub default: Option<FieldDefault>,
}

impl Field {
    /// The key in the input and in the path of an issue.
    pub fn wire_name(&self) -> &str {
        self.alias.as_ref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType {
    Scalar(Scalar),
    Literal(String),
    Type(TypeId),
    List(Box<Items>),
    /// `Map<V>`: an object with free keys.
    Map(Box<Items>),
}

/// The items of a list, or the values of a map.
#[derive(Clone, Debug, PartialEq)]
pub struct Items {
    pub ty: FieldType,
    /// `Int?[]` and `Map<Int?>`: an item can be `null`.
    pub nullable: bool,
}

impl FieldType {
    /// The items of a list or the values of a map.
    pub fn items(&self) -> Option<&Items> {
        match self {
            FieldType::List(items) | FieldType::Map(items) => Some(items),
            _ => None,
        }
    }

    /// The type in all the lists and maps. It can be the name of a list again: [`Schema::innermost`] goes through the names too.
    pub(crate) fn in_lists(&self) -> &FieldType {
        self.items().map_or(self, |items| items.ty.in_lists())
    }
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

    /// No file can exclude or declare the name of one of these.
    pub(crate) fn is_part_of_the_language(self) -> bool {
        matches!(self, Scalar::Int | Scalar::BigInt | Scalar::Float | Scalar::Boolean | Scalar::String)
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
            Scalar::Decimal => "a decimal number, or a string with one",
            Scalar::Bytes => "a base64 string",
        }
    }
}
