//! The expressions of `@check` and `@@check`: from the syntax to a typed tree, and the value of the tree for one object.

mod build;
mod eval;

use bigdecimal::BigDecimal;
use chrono::{DateTime, Utc};
use schema_syntax::BinOp;

use crate::Value;
pub(crate) use build::{read, source};
pub(crate) use eval::order;

/// One `@check` or `@@check`, compiled.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Check {
    /// The field that has the `@check`; `None` for a `@@check`.
    pub field: Option<usize>,
    /// The text of the schema.
    pub expression: String,
    pub message: String,
    /// The fields that the expression names, by first use.
    pub names: Vec<String>,
    uses: Vec<usize>,
    uses_now: bool,
    root: Node,
}

impl Check {
    /// True when each field that the check names has a value.
    pub fn can_run(&self, values: &[Option<Value>]) -> bool {
        self.uses.iter().all(|i| values[*i].is_some())
    }

    /// The indexes of the fields that the check names.
    pub fn uses(&self) -> &[usize] {
        &self.uses
    }

    /// An unknown result passes, as in SQL. `values` are the fields of the object by index.
    pub fn passes(&self, values: &[Option<Value>], now: DateTime<Utc>) -> bool {
        matches!(eval::Scope { values, now }.truth(&self.root), Ok(None | Some(true)))
    }

    /// True when a static default of the field `index` decides the result.
    pub fn is_static(&self, index: usize) -> bool {
        !self.uses_now && self.uses.iter().all(|i| *i == index)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Const(Value),
    /// A number of the schema, with its exact digits.
    Literal(BigDecimal),
    Field(usize),
    Now,
    Null { operand: Box<Node>, negated: bool },
    Compare(BinOp, Box<Node>, Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Not(Box<Node>),
    Arithmetic(BinOp, Kind, Box<Node>, Box<Node>),
    Negative(Box<Node>),
    Call(Function, Box<Node>),
    Coalesce(Vec<Node>),
    In { operand: Box<Node>, items: Vec<Node>, negated: bool },
    Between(Box<[Node; 3]>),
    Search(Search, Box<Node>, Box<Node>),
}

/// How a calculation runs. The types of the operands select it, not their values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Whole,
    Decimal,
    Float,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Function {
    Lower,
    Upper,
    CharLength,
    Abs,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Search {
    Contains,
    IContains,
    StartsWith,
    EndsWith,
}

#[cfg(test)]
mod tests;
