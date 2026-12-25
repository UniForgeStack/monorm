//! The value of an expression for one object.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ops::{Add, Div, Mul, Sub};

use bigdecimal::num_bigint::{BigInt, ToBigInt};
use bigdecimal::{BigDecimal, Signed, ToPrimitive, Zero};
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use schema_syntax::BinOp;

use super::{Function, Kind, Node, Search};
use crate::Value;

/// A division by zero, or a `Float` result that is not finite.
#[derive(Debug)]
pub(super) struct CalculationError;

pub(super) type Found<T> = std::result::Result<Option<T>, CalculationError>;

/// A value that is not null.
#[derive(Clone)]
enum Known<'v> {
    Boolean(bool),
    Whole(BigInt),
    Decimal(Cow<'v, BigDecimal>),
    /// A number of the schema, or a calculation with only such numbers. Next to a `Float` it is one.
    Literal(Cow<'v, BigDecimal>),
    Float(f64),
    Text(Cow<'v, str>),
    DateTime(DateTime<Utc>),
    Date(NaiveDate),
    Time(NaiveTime),
    Duration(i64),
    Opaque,
}

impl<'v> Known<'v> {
    fn of(value: &'v Value) -> Option<Self> {
        Some(match value {
            Value::Null => return None,
            Value::Int(n) => Known::Whole((*n).into()),
            Value::BigInt(n) => Known::Whole((*n).into()),
            Value::Float(n) => Known::Float(*n),
            Value::Decimal(n) => Known::Decimal(Cow::Borrowed(n)),
            Value::Boolean(b) => Known::Boolean(*b),
            Value::String(text) | Value::Uuid(text) => Known::Text(Cow::Borrowed(text)),
            Value::DateTime(at) => Known::DateTime(*at),
            Value::Date(date) => Known::Date(*date),
            Value::Time(time) => Known::Time(*time),
            Value::Duration(micros) => Known::Duration(*micros),
            Value::Bytes(_) | Value::Json(_) | Value::List(_) | Value::Object(_) => Known::Opaque,
        })
    }

    /// The exact value, for a comparison and for a `Decimal` calculation.
    fn exact(&self) -> Option<Cow<'_, BigDecimal>> {
        match self {
            Known::Whole(n) => Some(Cow::Owned(n.clone().into())),
            Known::Decimal(n) | Known::Literal(n) => Some(Cow::Borrowed(n)),
            Known::Float(n) => BigDecimal::try_from(*n).ok().map(Cow::Owned),
            _ => None,
        }
    }

    /// The operand of a calculation with whole numbers.
    fn whole(&self) -> Option<Cow<'_, BigInt>> {
        match self {
            Known::Whole(n) => Some(Cow::Borrowed(n)),
            Known::Literal(n) => n.to_bigint().map(Cow::Owned),
            _ => None,
        }
    }

    /// `None` for a number that is too large for a `Float`; an infinity has no exact value to compare.
    fn float(&self) -> Option<f64> {
        let n = match self {
            Known::Whole(n) => n.to_f64(),
            // The text gives the nearest `Float`; `BigDecimal::to_f64` can be one step away.
            Known::Decimal(n) | Known::Literal(n) => n.to_string().parse().ok(),
            Known::Float(n) => Some(*n),
            _ => None,
        };
        n.filter(|n| n.is_finite())
    }

    /// `None` for two types that the build of the schema does not compare.
    fn order(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Known::Boolean(a), Known::Boolean(b)) => Some(a.cmp(b)),
            (Known::Whole(a), Known::Whole(b)) => Some(a.cmp(b)),
            (Known::Float(a), Known::Float(b)) => a.partial_cmp(b),
            (Known::Literal(_), Known::Float(b)) if self.float().is_some() => self.float()?.partial_cmp(b),
            (Known::Float(a), Known::Literal(_)) if other.float().is_some() => a.partial_cmp(&other.float()?),
            // The byte order of UTF-8 is the order of the code points.
            (Known::Text(a), Known::Text(b)) => Some(a.cmp(b)),
            (Known::DateTime(a), Known::DateTime(b)) => Some(a.cmp(b)),
            (Known::Date(a), Known::Date(b)) => Some(a.cmp(b)),
            (Known::Time(a), Known::Time(b)) => Some(a.cmp(b)),
            (Known::Duration(a), Known::Duration(b)) => Some(a.cmp(b)),
            _ => Some(self.exact()?.cmp(&other.exact()?)),
        }
    }
}

/// The order of two values of one type, or of two numbers by their exact values.
pub(crate) fn order(a: &Value, b: &Value) -> Option<Ordering> {
    Known::of(a)?.order(&Known::of(b)?)
}

/// What the names of an expression stand for.
pub(super) struct Scope<'v> {
    pub values: &'v [Option<Value>],
    pub now: DateTime<Utc>,
}

impl<'v> Scope<'v> {
    fn value(&self, node: &'v Node) -> Found<Known<'v>> {
        Ok(match node {
            Node::Const(value) => Known::of(value),
            Node::Literal(n) => Some(Known::Literal(Cow::Borrowed(n))),
            Node::Field(i) => self.values[*i].as_ref().and_then(Known::of),
            Node::Now => Some(Known::DateTime(self.now)),
            Node::Arithmetic(op, kind, l, r) => match (self.value(l)?, self.value(r)?) {
                (Some(l), Some(r)) => Some(calculate(*op, *kind, &l, &r)?),
                _ => None,
            },
            Node::Negative(operand) => self.value(operand)?.map(|n| match n {
                Known::Whole(n) => Known::Whole(-n),
                Known::Decimal(n) => Known::Decimal(Cow::Owned(-n.into_owned())),
                Known::Literal(n) => Known::Literal(Cow::Owned(-n.into_owned())),
                Known::Float(n) => Known::Float(-n),
                other => other,
            }),
            Node::Call(function, arg) => self.value(arg)?.map(|arg| call(*function, arg)),
            Node::Coalesce(args) => {
                for arg in args {
                    if let Some(value) = self.value(arg)? {
                        return Ok(Some(value));
                    }
                }
                None
            }
            _ => self.truth(node)?.map(Known::Boolean),
        })
    }

    /// The value of a boolean node; `None` is unknown.
    pub fn truth(&self, node: &'v Node) -> Found<bool> {
        Ok(match node {
            Node::Null { operand, negated } => Some(self.value(operand)?.is_none() != *negated),
            Node::And(l, r) => self.join(l, r, false)?,
            Node::Or(l, r) => self.join(l, r, true)?,
            Node::Not(operand) => self.truth(operand)?.map(|b| !b),
            Node::Compare(op, l, r) => holds(*op, &self.value(l)?, &self.value(r)?),
            Node::Between(parts) => {
                let [value, low, high] = &**parts;
                let value = self.value(value)?;
                let above = holds(BinOp::Ge, &value, &self.value(low)?);
                let below = holds(BinOp::Le, &value, &self.value(high)?);
                join(above, below, false)
            }
            Node::In { operand, items, negated } => {
                let value = self.value(operand)?;
                let mut found = Some(false);
                for item in items {
                    found = join(found, holds(BinOp::Eq, &value, &self.value(item)?), true);
                    if found == Some(true) {
                        break;
                    }
                }
                found.map(|b| b != *negated)
            }
            Node::Search(search, text, part) => match (self.value(text)?, self.value(part)?) {
                (Some(Known::Text(text)), Some(Known::Text(part))) => Some(match search {
                    Search::Contains => text.contains(&*part),
                    Search::IContains => fold(&text).contains(&fold(&part)),
                    Search::StartsWith => text.starts_with(&*part),
                    Search::EndsWith => text.ends_with(&*part),
                }),
                _ => None,
            },
            _ => match self.value(node)? {
                Some(Known::Boolean(b)) => Some(b),
                _ => None,
            },
        })
    }

    /// `|` for `decisive: true`, `&` for `decisive: false`. The right side does not run when the left side decides.
    fn join(&self, l: &'v Node, r: &'v Node, decisive: bool) -> Found<bool> {
        let left = self.truth(l)?;
        if left == Some(decisive) {
            return Ok(left);
        }
        Ok(join(left, self.truth(r)?, decisive))
    }
}

/// Each character by itself: `str::to_lowercase` writes a sigma at the end of a word in another way.
fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn join(l: Option<bool>, r: Option<bool>, decisive: bool) -> Option<bool> {
    if l == Some(decisive) || r == Some(decisive) {
        return Some(decisive);
    }
    l.and(r)
}

fn holds(op: BinOp, l: &Option<Known>, r: &Option<Known>) -> Option<bool> {
    let order = l.as_ref()?.order(r.as_ref()?)?;
    Some(match op {
        BinOp::Eq => order.is_eq(),
        BinOp::Ne => order.is_ne(),
        BinOp::Lt => order.is_lt(),
        BinOp::Le => order.is_le(),
        BinOp::Gt => order.is_gt(),
        _ => order.is_ge(),
    })
}

fn call<'v>(function: Function, arg: Known<'v>) -> Known<'v> {
    match (function, arg) {
        (Function::Lower, Known::Text(text)) => Known::Text(text.to_lowercase().into()),
        (Function::Upper, Known::Text(text)) => Known::Text(text.to_uppercase().into()),
        (Function::CharLength, Known::Text(text)) => Known::Whole(text.chars().count().into()),
        (Function::Abs, Known::Whole(n)) => Known::Whole(n.abs()),
        (Function::Abs, Known::Decimal(n)) => Known::Decimal(Cow::Owned(n.abs())),
        (Function::Abs, Known::Literal(n)) => Known::Literal(Cow::Owned(n.abs())),
        (Function::Abs, Known::Float(n)) => Known::Float(n.abs()),
        (_, other) => other,
    }
}

fn calculate<'v>(op: BinOp, kind: Kind, l: &Known, r: &Known) -> std::result::Result<Known<'v>, CalculationError> {
    let found = match kind {
        Kind::Whole => l.whole().zip(r.whole()).and_then(|(l, r)| exactly(op, &*l, &*r)).map(Known::Whole),
        Kind::Decimal => l.exact().zip(r.exact()).and_then(|(l, r)| exactly(op, &*l, &*r)).map(|n| Known::Decimal(Cow::Owned(n))),
        Kind::Float => l.float().zip(r.float()).map(|(l, r)| match op {
            BinOp::Add => l + r,
            BinOp::Sub => l - r,
            BinOp::Mul => l * r,
            _ => l / r,
        }).filter(|n| n.is_finite()).map(Known::Float),
    };
    Ok(match (l, r, found.ok_or(CalculationError)?) {
        (Known::Literal(_), Known::Literal(_), Known::Whole(n)) => Known::Literal(Cow::Owned(n.into())),
        (Known::Literal(_), Known::Literal(_), Known::Decimal(n)) => Known::Literal(n),
        (_, _, found) => found,
    })
}

/// `None` for a division by zero. A whole number cuts.
fn exactly<T: Zero>(op: BinOp, l: &T, r: &T) -> Option<T>
where
    for<'n> &'n T: Add<Output = T> + Sub<Output = T> + Mul<Output = T> + Div<Output = T>,
{
    Some(match op {
        BinOp::Add => l + r,
        BinOp::Sub => l - r,
        BinOp::Mul => l * r,
        _ if r.is_zero() => return None,
        _ => l / r,
    })
}
