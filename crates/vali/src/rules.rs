//! The rules and the default of a field: from the attributes to the compiled form, and the check of a value.

use std::borrow::Cow;
use std::cmp::Ordering;

use chrono::{DateTime, Utc};
use regex::Regex;
use schema_syntax::{err, quoted, Args, Attr, Pos, Result, Value as Literal};

use crate::expr::order;
use crate::resolve::refuse_attribute;
use crate::{scalar, Code, Field, FieldType, Issue, Scalar, Schema, TypeKind, Value};

/// One and more of what a `@length` counts.
type Unit = (&'static str, &'static str);
pub(crate) const ITEM: Unit = ("item", "items");
pub(crate) const ENTRY: Unit = ("entry", "entries");

/// The rules of one field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    /// Items of a list, entries of a map, characters of a `String` or bytes of a `Bytes`.
    pub length: Option<Bounds<u32>>,
    /// Values of the scalar of the field.
    pub range: Option<Bounds<Value>>,
    pub pattern: Option<Pattern>,
    /// `@trim`: remove the white space at both ends of a `String`, before the other rules.
    pub trim: bool,
    /// `@lower`: write a `String` in lower case, after `trim` and before the other rules.
    pub lower: bool,
}

/// One or both ends of a rule; both are included.
#[derive(Clone, Debug, PartialEq)]
pub struct Bounds<T> {
    pub min: Option<T>,
    pub max: Option<T>,
}

impl Bounds<u32> {
    pub fn holds(&self, count: usize) -> bool {
        count >= self.min.unwrap_or(0) as usize && self.max.is_none_or(|max| count <= max as usize)
    }
}

impl Bounds<Value> {
    pub fn holds(&self, value: &Value) -> bool {
        let outside = |end: &Option<Value>, wrong| end.as_ref().is_some_and(|end| order(value, end) == Some(wrong));
        !outside(&self.min, Ordering::Less) && !outside(&self.max, Ordering::Greater)
    }
}

/// A compiled regular expression. Two patterns are equal when their texts are equal.
#[derive(Clone, Debug)]
pub struct Pattern(Regex);

impl Pattern {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn holds(&self, text: &str) -> bool {
        self.0.is_match(text)
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

/// What fills an absent key.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldDefault {
    Value(Value),
    /// The time of the check, for a `DateTime`.
    Now,
    /// The UTC date of the check, for a `Date`.
    Today,
}

impl FieldDefault {
    /// The value for a check at the time `now`, which has no more than microseconds.
    pub fn value(&self, now: DateTime<Utc>) -> Value {
        match self {
            FieldDefault::Value(value) => value.clone(),
            FieldDefault::Now => Value::DateTime(now),
            FieldDefault::Today => Value::Date(now.date_naive()),
        }
    }
}

impl Rules {
    fn clean(&self, text: String) -> String {
        let text = if self.trim { text.trim().to_string() } else { text };
        if self.lower { text.to_lowercase() } else { text }
    }

    /// The issues of a value that is not a list.
    fn of_value(&self, value: &Value) -> Vec<Issue> {
        let length = self.length.as_ref().and_then(|bounds| match value {
            Value::String(text) => length_issue(bounds, text.chars().count(), ("character", "characters")),
            Value::Bytes(bytes) => length_issue(bounds, bytes.len(), ("byte", "bytes")),
            _ => None,
        });
        length.into_iter().chain(self.of_item(value)).collect()
    }

    /// The issue of a list or a map with `count` items.
    fn of_count(&self, count: usize, unit: Unit) -> Option<Issue> {
        length_issue(self.length.as_ref()?, count, unit)
    }

    fn is_above(&self, count: usize) -> bool {
        self.length.as_ref().and_then(|bounds| bounds.max).is_some_and(|max| count > max as usize)
    }

    /// The issues of one item, when `length` is for the list around it.
    fn of_item(&self, value: &Value) -> Vec<Issue> {
        let mut issues = vec![];
        if let Some(bounds) = &self.range {
            if !bounds.holds(value) {
                let message = match (&bounds.min, &bounds.max) {
                    (Some(min), Some(max)) => format!("must be from {} to {}", shown(min), shown(max)),
                    (Some(min), None) => format!("must be {} or more", shown(min)),
                    (_, max) => format!("must be {} or less", max.as_ref().map(shown).unwrap_or_default()),
                };
                issues.push(Issue::new(Code::Range, ends(bounds, Value::clone), message));
            }
        }
        if let (Some(pattern), Value::String(text)) = (&self.pattern, value) {
            if !pattern.holds(text) {
                issues.push(Issue::new(Code::Pattern, vec![("pattern", Value::String(pattern.as_str().into()))], format!("must match the pattern `{}`", pattern.as_str())));
            }
        }
        issues
    }
}

/// The rules that hold at one place: of the field, then of each named type that leads to the type there.
#[derive(Clone, Default)]
pub struct Layers<'a>(Vec<Layer<'a>>);

#[derive(Clone)]
struct Layer<'a> {
    rules: Cow<'a, Rules>,
    /// `length` is for the value at this place, not for a list around it.
    has_length: bool,
}

impl<'a> Layers<'a> {
    /// The type behind the names of `ty`, with `rules` and the rules of these names.
    pub fn new(schema: &'a Schema, rules: &'a Rules, ty: &'a FieldType) -> (&'a FieldType, Self) {
        let mut layers = Layers::default();
        layers.push(rules);
        (layers.follow(schema, ty), layers)
    }

    /// The same for the items of a list that has these rules.
    pub fn items(&self, schema: &'a Schema, ty: &'a FieldType) -> (&'a FieldType, Self) {
        let mut layers = Layers(self.0.iter().map(|layer| Layer { has_length: false, ..layer.clone() }).collect());
        (layers.follow(schema, ty), layers)
    }

    fn follow(&mut self, schema: &'a Schema, mut ty: &'a FieldType) -> &'a FieldType {
        while let FieldType::Type(id) = ty {
            let TypeKind::Named { ty: next, rules } = &schema.get(*id).kind else { break };
            self.push(rules);
            ty = next;
        }
        ty
    }

    fn push(&mut self, rules: &'a Rules) {
        if *rules != Rules::default() {
            self.0.push(Layer { rules: Cow::Borrowed(rules), has_length: true });
        }
    }

    /// The same layers with no borrow of the schema.
    pub fn into_owned(self) -> Layers<'static> {
        Layers(self.0.into_iter().map(|layer| Layer { rules: Cow::Owned(layer.rules.into_owned()), ..layer }).collect())
    }

    /// No rule is for this value. The length of an outer list is not for its items.
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|layer| !layer.has_length && *layer.rules == Rules { length: layer.rules.length.clone(), ..Rules::default() })
    }

    /// There is a `@trim` or a `@lower`.
    pub fn cleans(&self) -> bool {
        self.0.iter().any(|layer| layer.rules.trim || layer.rules.lower)
    }

    /// True when [`Layers::of_count`] has no issue.
    pub fn holds_count(&self, count: usize) -> bool {
        self.0.iter().filter(|layer| layer.has_length).all(|layer| layer.rules.length.as_ref().is_none_or(|bounds| bounds.holds(count)))
    }

    /// True when [`Layers::of_value`] has no issue for this text. `count` gives its count of characters.
    pub fn holds_text(&self, text: &str, count: impl Fn() -> usize) -> bool {
        self.0.iter().all(|layer| {
            (!layer.has_length || layer.rules.length.as_ref().is_none_or(|bounds| bounds.holds(count()))) && layer.rules.pattern.as_ref().is_none_or(|pattern| pattern.holds(text))
        })
    }

    /// True when [`Layers::of_value`] has no issue for this number.
    pub fn holds_number(&self, number: &Value) -> bool {
        self.0.iter().all(|layer| layer.rules.range.as_ref().is_none_or(|bounds| bounds.holds(number)))
    }

    /// From the innermost name to the field: this is the order in which the rules run.
    fn in_order(&self) -> impl Iterator<Item = &Layer<'a>> {
        self.0.iter().rev()
    }

    /// The value after each `@trim` and `@lower`.
    pub fn clean(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.in_order().fold(text, |text, layer| layer.rules.clean(text))),
            other => other,
        }
    }

    /// The issues of a value that is not a list.
    pub fn of_value(&self, value: &Value) -> Vec<Issue> {
        self.in_order().flat_map(|layer| if layer.has_length { layer.rules.of_value(value) } else { layer.rules.of_item(value) }).collect()
    }

    /// The issues of a list or a map with `count` items.
    pub fn of_count(&self, count: usize, unit: Unit) -> Vec<Issue> {
        self.in_order().filter(|layer| layer.has_length).filter_map(|layer| layer.rules.of_count(count, unit)).collect()
    }

    pub fn is_above(&self, count: usize) -> bool {
        self.0.iter().any(|layer| layer.has_length && layer.rules.is_above(count))
    }
}

fn length_issue(bounds: &Bounds<u32>, count: usize, unit: Unit) -> Option<Issue> {
    if bounds.holds(count) {
        return None;
    }
    let least = bounds.min.unwrap_or(0);
    let units = |n: u32| format!("{n} {}", if n == 1 { unit.0 } else { unit.1 });
    let limit = match (bounds.min, bounds.max) {
        (Some(min), Some(max)) => format!("from {min} to {}", units(max)),
        (_, None) => format!("{} or more", units(least)),
        (None, Some(max)) => format!("{} or fewer", units(max)),
    };
    let mut parameters = ends(bounds, |end| Value::BigInt((*end).into()));
    parameters.push(("actual", Value::BigInt(count as i64)));
    Some(Issue::new(Code::Length, parameters, format!("must have {limit}, and has {count}")))
}

fn ends<T>(bounds: &Bounds<T>, value: impl Fn(&T) -> Value) -> Vec<(&'static str, Value)> {
    [("min", &bounds.min), ("max", &bounds.max)].into_iter().filter_map(|(name, end)| Some((name, value(end.as_ref()?)))).collect()
}

fn shown(number: &Value) -> String {
    match number {
        Value::Int(n) => n.to_string(),
        Value::BigInt(n) => n.to_string(),
        Value::Float(n) => n.to_string(),
        Value::Decimal(n) => n.to_plain_string(),
        _ => String::new(),
    }
}

/// Read one of the attributes that a field and a named type have.
fn rule(schema: &Schema, owner: &str, ty: &FieldType, rules: &mut Rules, a: &Attr) -> Result<()> {
    match a.name.as_str() {
        "length" => rules.length = Some(length(schema, owner, ty, a)?),
        "range" => rules.range = Some(range(schema, owner, ty, a)?),
        "pattern" => rules.pattern = Some(pattern(schema, owner, ty, a)?),
        "trim" => rules.trim = text_flag(schema, owner, ty, a)?,
        "lower" => rules.lower = text_flag(schema, owner, ty, a)?,
        _ => return refuse_attribute(owner, a),
    }
    Ok(())
}

/// Read the attributes of a named type.
pub(crate) fn read_named(schema: &Schema, owner: &str, ty: &FieldType, attrs: &[Attr]) -> Result<Rules> {
    let mut rules = Rules::default();
    for (i, a) in attrs.iter().enumerate() {
        rule(schema, owner, ty, &mut rules, a)?;
        if attrs[..i].iter().any(|b| b.name == a.name) {
            return err(a.pos, format!("{owner}: `@{}` is written twice", a.name));
        }
    }
    Ok(rules)
}

/// Read the attributes of a field into it.
pub(crate) fn read(schema: &Schema, owner: &str, field: &mut Field, attrs: &[Attr]) -> Result<()> {
    let mut rules = Rules::default();
    let (mut written, mut optional) = (None, None);
    for (i, a) in attrs.iter().enumerate() {
        let repeated = attrs[..i].iter().any(|b| b.name == a.name);
        match a.name.as_str() {
            // `resolve` reads the checks and the hooks when each field of the type has its rules.
            "check" | "hook" => {}
            _ if repeated => return err(a.pos, format!("{owner}: `@{}` is written twice", a.name)),
            "default" => written = Some(default(schema, owner, field, a)?),
            "alias" => field.alias = Some(alias(owner, a)?),
            "optional" => {
                flag(owner, a)?;
                optional = Some(a.pos);
            }
            _ => rule(schema, owner, &field.ty, &mut rules, a)?,
        }
    }
    field.optional = optional.is_some();
    let Some((pos, default)) = written else {
        field.rules = rules;
        return Ok(());
    };
    if let Some(pos) = optional {
        return err(pos, format!("{owner}: `@optional` has no use with `@default`, which already fills an absent key"));
    }
    let (_, layers) = Layers::new(schema, &rules, &field.ty);
    if let FieldDefault::Value(value @ Value::String(text)) = &default {
        match layers.clean(value.clone()) {
            Value::String(clean) if clean != *text => return err(pos, format!("{owner}: `@trim` or `@lower` would change the default; write {}", quoted(&clean))),
            _ => {}
        }
    }
    let issues = match &default {
        FieldDefault::Value(Value::List(items)) => layers.of_count(items.len(), ITEM),
        FieldDefault::Value(Value::Object(keys)) => layers.of_count(keys.len(), ENTRY),
        FieldDefault::Value(value) => layers.of_value(value),
        FieldDefault::Now | FieldDefault::Today => vec![],
    };
    match issues.first() {
        Some(issue) => err(pos, format!("{owner}: the default does not pass `@{}`: it {}", issue.code, issue.message)),
        None => {
            (field.rules, field.default) = (rules, Some(default));
            Ok(())
        }
    }
}

fn flag(owner: &str, a: &Attr) -> Result<bool> {
    if a.args.positional.is_empty() && a.args.named.is_empty() {
        return Ok(true);
    }
    err(a.pos, format!("{owner}: `@{}` takes no arguments", a.name))
}

fn text_flag(schema: &Schema, owner: &str, ty: &FieldType, a: &Attr) -> Result<bool> {
    if *schema.innermost(ty) != FieldType::Scalar(Scalar::String) {
        return err(a.pos, format!("{owner}: `@{}` is only for a `String` or a list of them", a.name));
    }
    flag(owner, a)
}

fn alias(owner: &str, a: &Attr) -> Result<String> {
    match single(&a.args) {
        Some((_, Literal::Str(text))) if !text.is_empty() => Ok(text.clone()),
        _ => err(a.pos, format!("{owner}: `@alias` takes one string that is not empty: `@alias(\"created_at\")`")),
    }
}

fn length(schema: &Schema, owner: &str, ty: &FieldType, a: &Attr) -> Result<Bounds<u32>> {
    if !matches!(schema.target(ty), FieldType::List(_) | FieldType::Map(_) | FieldType::Scalar(Scalar::String | Scalar::Bytes)) {
        return err(a.pos, format!("{owner}: `@length` is only for a `String`, a `Bytes`, a list or a map"));
    }
    let read = |literal: &Literal| match literal {
        Literal::Num(text) => text.parse().ok(),
        _ => None,
    };
    bounds(owner, a, "a whole number from 0 to 4294967295", read, u32::partial_cmp)
}

fn range(schema: &Schema, owner: &str, ty: &FieldType, a: &Attr) -> Result<Bounds<Value>> {
    match schema.innermost(ty) {
        FieldType::Scalar(scalar @ (Scalar::Int | Scalar::BigInt | Scalar::Float | Scalar::Decimal)) => bounds(owner, a, scalar.form(), |literal| scalar_literal(*scalar, literal), order),
        _ => err(a.pos, format!("{owner}: `@range` is only for an `Int`, a `BigInt`, a `Float`, a `Decimal` or a list of them")),
    }
}

fn bounds<T>(owner: &str, a: &Attr, form: &str, read: impl Fn(&Literal) -> Option<T>, order: impl Fn(&T, &T) -> Option<Ordering>) -> Result<Bounds<T>> {
    let end = |pos: Pos, literal: &Literal| match read(literal) {
        Some(end) => Ok(Some(end)),
        None => err(pos, format!("{owner}: an end of `@{}` must be {form}", a.name)),
    };
    let mut out = Bounds { min: None, max: None };
    match a.args.positional.as_slice() {
        [] if !a.args.named.is_empty() => {}
        [(min_pos, min), (max_pos, max)] => out = Bounds { min: end(*min_pos, min)?, max: end(*max_pos, max)? },
        _ => return err(a.pos, format!("{owner}: `@{0}` takes two ends, or one by name: `@{0}(1, 40)`, `@{0}(max: 40)`", a.name)),
    }
    for ((name, pos, literal), value_pos) in a.args.named.iter().zip(&a.args.named_values) {
        let side = match name.as_str() {
            "min" => &mut out.min,
            "max" => &mut out.max,
            _ => return err(*pos, format!("{owner}: `@{}` has no argument `{name}`; it has `min` and `max`", a.name)),
        };
        if side.is_some() {
            return err(*pos, format!("{owner}: `{name}` of `@{}` is written twice", a.name));
        }
        *side = end(*value_pos, literal)?;
    }
    match (&out.min, &out.max) {
        (Some(min), Some(max)) if order(min, max) == Some(Ordering::Greater) => err(a.pos, format!("{owner}: the minimum of `@{}` is above the maximum", a.name)),
        _ => Ok(out),
    }
}

/// The one argument without a name.
fn single(args: &Args) -> Option<&(Pos, Literal)> {
    match (args.positional.as_slice(), args.named.as_slice()) {
        ([one], []) => Some(one),
        _ => None,
    }
}

fn pattern(schema: &Schema, owner: &str, ty: &FieldType, a: &Attr) -> Result<Pattern> {
    if *schema.innermost(ty) != FieldType::Scalar(Scalar::String) {
        return err(a.pos, format!("{owner}: `@pattern` is only for a `String` or a list of them"));
    }
    let Some((pos, Literal::Str(text))) = single(&a.args) else {
        return err(a.pos, format!("{owner}: `@pattern` takes one string: `@pattern(\"^[a-z]+$\")`"));
    };
    match Regex::new(text) {
        Ok(regex) => Ok(Pattern(regex)),
        Err(e) => {
            // The text of a syntax error shows the pattern on more lines; the last one has the reason.
            let text = e.to_string();
            let reason = text.lines().last().unwrap_or_default().trim_start_matches("error: ");
            err(*pos, format!("{owner}: bad pattern: {reason}"))
        }
    }
}

fn default(schema: &Schema, owner: &str, field: &Field, a: &Attr) -> Result<(Pos, FieldDefault)> {
    let Some((pos, literal)) = single(&a.args) else {
        return err(a.pos, format!("{owner}: `@default` takes one value"));
    };
    let (found, form) = match schema.target(&field.ty) {
        FieldType::List(_) => (matches!(literal, Literal::List(items) if items.is_empty()).then(|| Value::List(vec![].into())), "`[]`".into()),
        FieldType::Map(_) => (matches!(literal, Literal::Object(keys) if keys.is_empty()).then(|| Value::Object(vec![].into())), "`{}`".into()),
        FieldType::Scalar(Scalar::Json) => return err(a.pos, format!("{owner}: a `Json` field takes no default")),
        FieldType::Scalar(scalar) => {
            if let Some(default) = clock_default(*scalar, literal) {
                return Ok((*pos, default));
            }
            (scalar_literal(*scalar, literal), scalar.form().into())
        }
        FieldType::Literal(text) => (text_literal(std::slice::from_ref(text), literal), quoted(text)),
        FieldType::Type(id) => {
            let target = schema.get(*id);
            match &target.kind {
                TypeKind::Enum(values) => (enum_literal(values, literal), format!("a value of the enum `{}`", target.name)),
                TypeKind::Literals(texts) => (text_literal(texts, literal), format!("a string of the type `{}`", target.name)),
                TypeKind::Object(_) | TypeKind::Union { .. } => return err(a.pos, format!("{owner}: a field with an object type takes no default")),
                TypeKind::Named { .. } => unreachable!("`target` goes through the names"),
            }
        }
    };
    match found {
        Some(value) => Ok((*pos, FieldDefault::Value(value))),
        None => err(*pos, format!("{owner}: the default must be {form}")),
    }
}

/// `now()`, for the scalars that take it.
fn clock_default(scalar: Scalar, literal: &Literal) -> Option<FieldDefault> {
    match literal {
        Literal::Path(path, Some(args)) if path.len() == 1 && path[0] == "now" && args.positional.is_empty() && args.named.is_empty() => match scalar {
            Scalar::DateTime => Some(FieldDefault::Now),
            Scalar::Date => Some(FieldDefault::Today),
            _ => None,
        },
        _ => None,
    }
}

fn scalar_literal(scalar: Scalar, literal: &Literal) -> Option<Value> {
    match (scalar, literal) {
        (Scalar::Int, Literal::Num(n)) => n.parse().ok().map(Value::Int),
        (Scalar::BigInt, Literal::Num(n)) => n.parse().ok().map(Value::BigInt),
        (Scalar::Float, Literal::Num(n)) => n.parse().ok().filter(|n: &f64| n.is_finite()).map(Value::Float),
        (Scalar::Decimal, Literal::Num(n)) => scalar::from_text(scalar, n),
        (Scalar::Boolean, Literal::Bool(b)) => Some(Value::Boolean(*b)),
        (Scalar::String, Literal::Str(text)) => Some(Value::String(text.clone())),
        (_, Literal::Str(text)) => scalar::from_text(scalar, text),
        _ => None,
    }
}

fn text_literal(accepted: &[String], literal: &Literal) -> Option<Value> {
    match literal {
        Literal::Str(text) if accepted.contains(text) => Some(Value::String(text.clone())),
        _ => None,
    }
}

fn enum_literal(values: &[String], literal: &Literal) -> Option<Value> {
    let name = match literal {
        Literal::Path(path, None) if path.len() == 1 => path[0].clone(),
        // `true` and `false` can be the names of enum values.
        Literal::Bool(b) => b.to_string(),
        _ => return None,
    };
    values.contains(&name).then_some(Value::String(name))
}
