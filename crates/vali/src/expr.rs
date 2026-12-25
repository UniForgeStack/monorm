//! The expressions of `@check` and `@@check`: from the syntax to a typed tree, and the value of the tree for one object.

use std::borrow::Cow;
use std::cmp::Ordering;

use bigdecimal::num_bigint::BigInt;
use bigdecimal::{BigDecimal, Signed, ToPrimitive, Zero};
use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use schema_syntax::{err, quoted, Args, Attr, BinOp, Path, Pos, Result, Value as Syntax};

use crate::{scalar, Field, FieldType, Scalar, Schema, TypeKind, Value};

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

    /// An unknown result passes, as in SQL. `values` are the fields of the object by index.
    pub fn passes(&self, values: &[Option<Value>], now: DateTime<Utc>) -> bool {
        matches!(Scope { values, now }.truth(&self.root), Ok(None | Some(true)))
    }

    /// True when a static default of the field `index` decides the result.
    pub fn is_static(&self, index: usize) -> bool {
        !self.uses_now && self.uses.iter().all(|i| *i == index)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Const(Value),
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
    /// `float`: a value that is not a `Float` becomes one.
    Coalesce { args: Vec<Node>, float: bool },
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

/// The type of an expression.
#[derive(Clone, Debug, PartialEq)]
enum Ty<'a> {
    Scalar(Scalar),
    /// An enum or string literals.
    Choice { name: Cow<'a, str>, values: &'a [String], is_enum: bool },
    /// A list, an object, a union, `Json` or `Bytes`: only a null test takes it.
    Opaque(String),
    Null,
}

impl std::fmt::Display for Ty<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Ty::Scalar(scalar) => scalar.name(),
            Ty::Choice { name, .. } => name,
            Ty::Opaque(name) => name,
            Ty::Null => "null",
        })
    }
}

impl Ty<'_> {
    fn number(&self) -> Option<Kind> {
        match self {
            Ty::Scalar(Scalar::Int | Scalar::BigInt) => Some(Kind::Whole),
            Ty::Scalar(Scalar::Decimal) => Some(Kind::Decimal),
            Ty::Scalar(Scalar::Float) => Some(Kind::Float),
            _ => None,
        }
    }

    fn is_ordered(&self) -> bool {
        matches!(self, Ty::Scalar(scalar) if *scalar != Scalar::Boolean)
    }
}

const BOOLEAN: Ty<'static> = Ty::Scalar(Scalar::Boolean);
const STRING: Ty<'static> = Ty::Scalar(Scalar::String);

/// The type of a calculation with both types.
fn wider<'a>(a: &Ty<'a>, b: &Ty<'a>) -> Ty<'a> {
    let rank = |ty: &Ty| (ty.number(), *ty == Ty::Scalar(Scalar::BigInt));
    if rank(b) > rank(a) { b.clone() } else { a.clone() }
}

/// Read a `@check` of the field with the index `field`, or a `@@check` for `None`.
pub(crate) fn read(schema: &Schema, lines: &[&str], owner: &str, type_name: &str, fields: &[Field], field: Option<usize>, a: &Attr) -> Result<Check> {
    let sign = if field.is_some() { "@" } else { "@@" };
    let (root, message) = match a.args.positional.as_slice() {
        [root] if a.args.named.is_empty() => (root, None),
        [root, message] if a.args.named.is_empty() => (root, Some(message)),
        _ => return err(a.pos, format!("{owner}: `{sign}check` takes an expression and an optional message")),
    };
    let expression: String = lines[root.0.line as usize - 1].chars().skip(root.0.col as usize - 1).take(root.0.len as usize).collect();
    let message = match message {
        None => format!("must pass the check `{expression}`"),
        Some((_, Syntax::Str(text))) if !text.is_empty() => text.clone(),
        Some((pos, _)) => return err(*pos, format!("{owner}: the message of `{sign}check` must be a string that is not empty")),
    };
    let mut builder = Builder { schema, owner, type_name, fields, uses: vec![], uses_now: false };
    let (node, ty) = builder.node(root, None)?;
    if ty != BOOLEAN {
        return builder.fail(root.0, format!("a check must be a boolean expression, found {ty}"));
    }
    builder.uses.sort();
    let mut uses = vec![];
    for (_, _, i) in builder.uses {
        if !uses.contains(&i) {
            uses.push(i);
        }
    }
    let names = uses.iter().map(|i| fields[*i].name.clone()).collect();
    Ok(Check { field, expression, message, names, uses, uses_now: builder.uses_now, root: node })
}

type Operand = (Pos, Syntax);
type Typed<'a> = (Node, Ty<'a>);

struct Builder<'a> {
    schema: &'a Schema,
    owner: &'a str,
    type_name: &'a str,
    fields: &'a [Field],
    /// The line, the column and the index of each field name.
    uses: Vec<(u32, u32, usize)>,
    uses_now: bool,
}

impl<'a> Builder<'a> {
    fn fail<T>(&self, pos: Pos, text: impl std::fmt::Display) -> Result<T> {
        err(pos, format!("{}: {text}", self.owner))
    }

    /// `hint` is the type of the other side; it gives a literal its type.
    fn node(&mut self, (pos, value): &Operand, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        match value {
            Syntax::Str(text) => self.text(*pos, text, hint),
            Syntax::Num(digits) => self.number(*pos, digits, hint),
            Syntax::Bool(b) => match hint {
                // `true` and `false` can be the names of enum values.
                Some(Ty::Choice { is_enum: true, .. }) => self.member(*pos, &b.to_string(), hint),
                _ => Ok((Node::Const(Value::Boolean(*b)), BOOLEAN)),
            },
            Syntax::Path(path, None) if path.len() == 1 => match path[0].as_str() {
                "null" => Ok((Node::Const(Value::Null), Ty::Null)),
                name => self.member(*pos, name, hint),
            },
            Syntax::Path(path, None) => self.nested(*pos, path, path.len()),
            Syntax::Path(path, Some(args)) => match path.len() {
                1 => self.call(position(path, 0, *pos), &path[0], args, hint),
                2 => {
                    let at = position(path, 0, *pos);
                    let receiver = self.node(&(at, Syntax::Path(Path::new(path[..1].to_vec()), None)), None)?;
                    self.method(receiver, &path[1], position(path, 1, *pos), args)
                }
                n => self.nested(*pos, path, n - 1),
            },
            Syntax::Method(receiver, name, at, args) => {
                let receiver = self.node(receiver, None)?;
                self.method(receiver, name, *at, args)
            }
            Syntax::Binary(op, at, l, r) => self.binary(*op, *at, l, r, hint),
            Syntax::Not(_, operand) => Ok((Node::Not(self.boolean(operand, "~")?), BOOLEAN)),
            Syntax::Desc(operand) | Syntax::Neg(_, operand) => {
                let (node, ty) = self.node(operand, hint)?;
                if ty.number().is_none() {
                    return self.fail(*pos, format!("`-` takes a number, found {ty}"));
                }
                Ok((Node::Negative(node.into()), ty))
            }
            Syntax::List(_) | Syntax::Object(_) => self.fail(*pos, "this expression is not supported here"),
        }
    }

    fn nested<T>(&self, start: Pos, path: &Path, names: usize) -> Result<T> {
        self.fail(position(path, 0, start), format!("a check reads only the fields of its own type, not `{}`", path[..names].join(".")))
    }

    /// The name of a field, or of an enum value next to an enum.
    fn member(&mut self, pos: Pos, name: &str, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        if let Some(i) = self.fields.iter().position(|f| f.name == name) {
            self.uses.push((pos.line, pos.col, i));
            return Ok((Node::Field(i), self.field_type(&self.fields[i])));
        }
        match hint {
            Some(ty @ Ty::Choice { name: owner, values, is_enum: true }) => {
                if values.iter().any(|v| v == name) {
                    return Ok((Node::Const(Value::String(name.into())), ty.clone()));
                }
                self.fail(pos, format!("enum `{owner}` has no member `{name}`"))
            }
            _ => self.fail(pos, format!("unknown field `{name}` on type `{}`", self.type_name)),
        }
    }

    fn field_type(&self, field: &'a Field) -> Ty<'a> {
        let (name, ty) = match &field.ty {
            FieldType::Scalar(scalar @ (Scalar::Json | Scalar::Bytes)) => (scalar.name(), None),
            FieldType::Scalar(scalar) => (scalar.name(), Some(Ty::Scalar(*scalar))),
            FieldType::Literal(text) => {
                let name = quoted(text);
                return if field.list { Ty::Opaque(format!("{name}[]")) } else { Ty::Choice { name: name.into(), values: std::slice::from_ref(text), is_enum: false } };
            }
            FieldType::Type(id) => {
                let target = self.schema.get(*id);
                let choice = |values, is_enum| Some(Ty::Choice { name: target.name.as_str().into(), values, is_enum });
                (target.name.as_str(), match &target.kind {
                    TypeKind::Enum(values) => choice(values, true),
                    TypeKind::Literals(values) => choice(values, false),
                    TypeKind::Object(_) | TypeKind::Union { .. } => None,
                })
            }
        };
        match ty {
            _ if field.list => Ty::Opaque(format!("{name}[]")),
            Some(ty) => ty,
            None => Ty::Opaque(name.into()),
        }
    }

    fn text(&self, pos: Pos, text: &str, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        match hint {
            Some(Ty::Choice { values, is_enum: true, .. }) if values.iter().any(|v| v == text) => self.fail(pos, format!("write the member `{text}`, not a string")),
            Some(Ty::Choice { name, is_enum: true, .. }) => self.fail(pos, format!("enum `{name}` has no member `{text}`")),
            Some(ty @ Ty::Choice { values, .. }) => {
                if values.iter().any(|v| v == text) {
                    return Ok((Node::Const(Value::String(text.into())), ty.clone()));
                }
                self.fail(pos, format!("{} is not a value of the type `{ty}`", quoted(text)))
            }
            Some(ty @ Ty::Scalar(scalar @ (Scalar::Decimal | Scalar::DateTime | Scalar::Date | Scalar::Time | Scalar::Uuid | Scalar::Duration))) => match scalar::from_text(*scalar, text) {
                Some(value) => Ok((Node::Const(value), ty.clone())),
                None => self.fail(pos, format!("{} must be {}", quoted(text), scalar.form())),
            },
            _ => Ok((Node::Const(Value::String(text.into())), STRING)),
        }
    }

    /// A whole number stays whole next to a `Decimal`, so that `1 / 2` cuts there too.
    /// A number with a fraction keeps its exact digits next to a `Decimal`, and is a `Float` elsewhere.
    fn number(&self, pos: Pos, digits: &str, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        let (value, scalar) = if let Ok(n) = digits.parse() {
            (Value::BigInt(n), Scalar::Int)
        } else if hint == Some(&Ty::Scalar(Scalar::Decimal)) {
            match scalar::decimal(digits) {
                Some(n) => (Value::Decimal(n), Scalar::Decimal),
                None => return self.fail(pos, format!("the number {digits} next to a Decimal must have no exponent")),
            }
        } else if digits.contains(['.', 'e', 'E']) {
            match digits.parse() {
                Ok(n) if f64::is_finite(n) => (Value::Float(n), Scalar::Float),
                _ => return self.fail(pos, format!("the number {digits} does not fit in a Float")),
            }
        } else {
            return self.fail(pos, format!("the number {digits} does not fit in 64 bits"));
        };
        Ok((Node::Const(value), Ty::Scalar(scalar)))
    }

    /// True when the other side gives the type: there are only literals and names of enum values.
    fn is_untyped(&self, value: &Syntax) -> bool {
        match value {
            Syntax::Str(_) | Syntax::Num(_) | Syntax::Bool(_) => true,
            Syntax::Path(path, None) => path.len() == 1 && !is_null(value) && !self.fields.iter().any(|f| f.name == path[0]),
            Syntax::Path(path, Some(args)) => path.len() == 1 && matches!(path[0].as_str(), "abs" | "coalesce") && args.positional.iter().all(|(_, v)| self.is_untyped(v)),
            Syntax::Desc(operand) | Syntax::Neg(_, operand) => self.is_untyped(&operand.1),
            Syntax::Binary(BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, _, l, r) => self.is_untyped(&l.1) && self.is_untyped(&r.1),
            _ => false,
        }
    }

    /// Both sides. A side without a type takes the type of the other side, and `hint` when both have none.
    fn sides(&mut self, l: &Operand, r: &Operand, hint: Option<&Ty<'a>>) -> Result<(Typed<'a>, Typed<'a>)> {
        match (self.is_untyped(&l.1), self.is_untyped(&r.1)) {
            (true, false) => match self.node(r, None) {
                Ok(right) => Ok((self.node(l, Some(&right.1))?, right)),
                Err(error) => Err(self.node(l, None).err().unwrap_or(error)),
            },
            (both, _) => {
                let hint = hint.filter(|_| both);
                let left = self.node(l, hint)?;
                let right = self.node(r, Some(hint.unwrap_or(&left.1)))?;
                Ok((left, right))
            }
        }
    }

    fn boolean(&mut self, operand: &Operand, operator: &str) -> Result<Box<Node>> {
        let (node, ty) = self.node(operand, None)?;
        if ty != BOOLEAN {
            return self.fail(operand.0, format!("`{operator}` takes boolean operands, found {ty}"));
        }
        Ok(node.into())
    }

    fn binary(&mut self, op: BinOp, at: Pos, l: &Operand, r: &Operand, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        let symbol = op.symbol();
        if matches!(op, BinOp::And | BinOp::Or) {
            let (l, r) = (self.boolean(l, symbol)?, self.boolean(r, symbol)?);
            return Ok((if op == BinOp::And { Node::And(l, r) } else { Node::Or(l, r) }, BOOLEAN));
        }
        let is_arithmetic = matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div);
        let ((l, a), (r, b)) = self.sides(l, r, hint.filter(|_| is_arithmetic))?;
        if is_arithmetic {
            let (Some(x), Some(y)) = (a.number(), b.number()) else {
                return self.fail(at, format!("type mismatch: cannot apply `{symbol}` to {a} and {b}"));
            };
            return Ok((Node::Arithmetic(op, x.max(y), l.into(), r.into()), wider(&a, &b)));
        }
        let is_equality = matches!(op, BinOp::Eq | BinOp::Ne);
        let node = match (&a, &b) {
            (Ty::Null, Ty::Null) => return self.fail(at, "both sides are `null`"),
            (Ty::Null, _) | (_, Ty::Null) if !is_equality => return self.fail(at, "`null` only goes with `==` and `!=`; use `==` or `!=`"),
            (Ty::Null, _) => Node::Null { operand: r.into(), negated: op == BinOp::Ne },
            (_, Ty::Null) => Node::Null { operand: l.into(), negated: op == BinOp::Ne },
            _ => {
                self.comparable(at, &a, &b)?;
                if !is_equality && !a.is_ordered() {
                    return self.fail(at, format!("`{symbol}` does not order {a}"));
                }
                Node::Compare(op, l.into(), r.into())
            }
        };
        Ok((node, BOOLEAN))
    }

    fn comparable(&self, at: Pos, a: &Ty, b: &Ty) -> Result<()> {
        if let Some(ty @ Ty::Opaque(_)) = [a, b].into_iter().find(|ty| matches!(ty, Ty::Opaque(_))) {
            return self.fail(at, format!("{ty} only goes with `== null` and `!= null`"));
        }
        if a == b && *a != Ty::Null || a.number().is_some() && b.number().is_some() {
            return Ok(());
        }
        self.fail(at, format!("type mismatch: cannot compare {a} with {b}"))
    }

    fn call(&mut self, at: Pos, name: &str, args: &Args, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        let function = match name {
            "lower" => Some(Function::Lower),
            "upper" => Some(Function::Upper),
            "char_length" => Some(Function::CharLength),
            "abs" => Some(Function::Abs),
            "now" | "coalesce" => None,
            _ => return self.fail(at, format!("unknown function `{name}`")),
        };
        if !args.named.is_empty() {
            return self.fail(at, format!("`{name}` takes no named arguments"));
        }
        let given = args.positional.len();
        let Some(function) = function else {
            if name == "coalesce" {
                return self.coalesce(at, &args.positional, hint);
            }
            if given != 0 {
                return self.fail(at, format!("`now` takes 0 arguments, found {given}"));
            }
            self.uses_now = true;
            return Ok((Node::Now, Ty::Scalar(Scalar::DateTime)));
        };
        let [arg] = args.positional.as_slice() else {
            return self.fail(at, format!("`{name}` takes 1 argument, found {given}"));
        };
        let is_number = function == Function::Abs;
        let (node, ty) = self.node(arg, if is_number { hint } else { Some(&STRING) })?;
        if is_number && ty.number().is_none() {
            return self.fail(arg.0, format!("`{name}` takes a number, found {ty}"));
        }
        if !is_number && ty != STRING {
            return self.fail(arg.0, format!("`{name}` takes a string, found {ty}"));
        }
        let ty = if function == Function::CharLength { Ty::Scalar(Scalar::Int) } else { ty };
        Ok((Node::Call(function, node.into()), ty))
    }

    fn coalesce(&mut self, at: Pos, args: &[Operand], hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        let Some(first) = args.iter().position(|(_, v)| !self.is_untyped(v)).or((!args.is_empty()).then_some(0)) else {
            return self.fail(at, "`coalesce` takes at least 1 argument, found 0");
        };
        // The first argument with a type gives the literals their type.
        let typed = self.node(&args[first], hint)?;
        let mut ty = typed.1.clone();
        let mut nodes = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let (node, found) = if i == first { typed.clone() } else { self.node(arg, Some(&typed.1))? };
            self.comparable(arg.0, &typed.1, &found)?;
            ty = wider(&ty, &found);
            nodes.push(node);
        }
        Ok((Node::Coalesce { args: nodes, float: ty.number() == Some(Kind::Float) }, ty))
    }

    fn method(&mut self, (receiver, ty): Typed<'a>, name: &str, at: Pos, args: &Args) -> Result<Typed<'a>> {
        let search = match name {
            "contains" => Some(Search::Contains),
            "icontains" => Some(Search::IContains),
            "startswith" => Some(Search::StartsWith),
            "endswith" => Some(Search::EndsWith),
            "in_" | "not_in" | "between" => None,
            "like" | "ilike" => return self.fail(at, format!("`{name}` is not supported in a check; use `contains`, `icontains` or `@pattern`")),
            _ => return self.fail(at, format!("unknown method `{name}`")),
        };
        if !args.named.is_empty() {
            return self.fail(at, format!("`{name}` takes no named arguments"));
        }
        let given = args.positional.len();
        let node = if let Some(search) = search {
            if ty != STRING {
                return self.fail(at, format!("`{name}` takes a string, found {ty}"));
            }
            let [arg] = args.positional.as_slice() else {
                return self.fail(at, format!("`{name}` takes 1 argument, found {given}"));
            };
            let (node, found) = self.node(arg, Some(&STRING))?;
            if found != STRING {
                return self.fail(arg.0, format!("`{name}` takes a string, found {found}"));
            }
            Node::Search(search, receiver.into(), node.into())
        } else if name == "between" {
            let [low, high] = args.positional.as_slice() else {
                return self.fail(at, format!("`between` takes 2 arguments, found {given}"));
            };
            if !ty.is_ordered() {
                return self.fail(at, format!("`between` does not order {ty}"));
            }
            Node::Between(Box::new([receiver, self.argument(low, &ty)?, self.argument(high, &ty)?]))
        } else {
            let [(_, Syntax::List(list))] = args.positional.as_slice() else {
                return self.fail(at, format!("`{name}` takes a list"));
            };
            if matches!(ty, Ty::Null | Ty::Opaque(_)) {
                self.comparable(at, &ty, &ty)?;
            }
            let mut items = Vec::with_capacity(list.len());
            for item in list {
                items.push(if is_null(&item.1) { Node::Const(Value::Null) } else { self.argument(item, &ty)? });
            }
            Node::In { operand: receiver.into(), items, negated: name == "not_in" }
        };
        Ok((node, BOOLEAN))
    }

    /// An argument that a method compares with its receiver.
    fn argument(&mut self, arg: &Operand, ty: &Ty<'a>) -> Result<Node> {
        let (node, found) = self.node(arg, Some(ty))?;
        self.comparable(arg.0, ty, &found)?;
        Ok(node)
    }
}

fn is_null(value: &Syntax) -> bool {
    matches!(value, Syntax::Path(path, None) if path.len() == 1 && path[0] == "null")
}

fn position(path: &Path, i: usize, start: Pos) -> Pos {
    path.position(i).unwrap_or(start)
}

/// A division by zero, or a `Float` result that is not finite.
#[derive(Debug)]
struct CalculationError;

type Found<T> = std::result::Result<Option<T>, CalculationError>;

/// A value that is not null.
#[derive(Clone)]
enum Known<'v> {
    Boolean(bool),
    Whole(BigInt),
    Decimal(Cow<'v, BigDecimal>),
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
            Known::Decimal(n) => Some(Cow::Borrowed(n)),
            Known::Float(n) => BigDecimal::try_from(*n).ok().map(Cow::Owned),
            _ => None,
        }
    }

    /// `None` for a number that is too large for a `Float`; an infinity has no exact value to compare.
    fn float(&self) -> Option<f64> {
        let n = match self {
            Known::Whole(n) => n.to_f64(),
            Known::Decimal(n) => n.to_f64(),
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

/// What the names of an expression stand for.
struct Scope<'v> {
    values: &'v [Option<Value>],
    now: DateTime<Utc>,
}

impl<'v> Scope<'v> {
    fn value(&self, node: &'v Node) -> Found<Known<'v>> {
        Ok(match node {
            Node::Const(value) => Known::of(value),
            Node::Field(i) => self.values[*i].as_ref().and_then(Known::of),
            Node::Now => Some(Known::DateTime(self.now)),
            Node::Arithmetic(op, kind, l, r) => match (self.value(l)?, self.value(r)?) {
                (Some(l), Some(r)) => Some(calculate(*op, *kind, &l, &r)?),
                _ => None,
            },
            Node::Negative(operand) => self.value(operand)?.map(|n| match n {
                Known::Whole(n) => Known::Whole(-n),
                Known::Decimal(n) => Known::Decimal(Cow::Owned(-n.into_owned())),
                Known::Float(n) => Known::Float(-n),
                other => other,
            }),
            Node::Call(function, arg) => self.value(arg)?.map(|arg| call(*function, arg)),
            Node::Coalesce { args, float } => {
                for arg in args {
                    if let Some(value) = self.value(arg)? {
                        return Ok(Some(if *float { Known::Float(value.float().ok_or(CalculationError)?) } else { value }));
                    }
                }
                None
            }
            _ => self.truth(node)?.map(Known::Boolean),
        })
    }

    /// The value of a boolean node; `None` is unknown.
    fn truth(&self, node: &'v Node) -> Found<bool> {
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
        (Function::Abs, Known::Float(n)) => Known::Float(n.abs()),
        (_, other) => other,
    }
}

fn calculate<'v>(op: BinOp, kind: Kind, l: &Known, r: &Known) -> std::result::Result<Known<'v>, CalculationError> {
    match (kind, l, r) {
        (Kind::Whole, Known::Whole(l), Known::Whole(r)) => Ok(Known::Whole(match op {
            BinOp::Add => l + r,
            BinOp::Sub => l - r,
            BinOp::Mul => l * r,
            _ if r.is_zero() => return Err(CalculationError),
            _ => l / r,
        })),
        (Kind::Float, l, r) => {
            let (l, r) = (l.float().ok_or(CalculationError)?, r.float().ok_or(CalculationError)?);
            let n = match op {
                BinOp::Add => l + r,
                BinOp::Sub => l - r,
                BinOp::Mul => l * r,
                _ => l / r,
            };
            if n.is_finite() { Ok(Known::Float(n)) } else { Err(CalculationError) }
        }
        _ => {
            let (l, r) = (l.exact().ok_or(CalculationError)?, r.exact().ok_or(CalculationError)?);
            let (l, r) = (&*l, &*r);
            Ok(Known::Decimal(Cow::Owned(match op {
                BinOp::Add => l + r,
                BinOp::Sub => l - r,
                BinOp::Mul => l * r,
                _ if r.is_zero() => return Err(CalculationError),
                _ => l / r,
            })))
        }
    }
}

#[cfg(test)]
mod tests;
