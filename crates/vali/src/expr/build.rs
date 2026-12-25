//! The type checker of an expression: from the syntax to a `Check`.

use std::borrow::Cow;

use schema_syntax::{err, quoted, Args, Attr, BinOp, Path, Pos, Result, Value as Syntax};

use super::{Check, Function, Kind, Node, Search};
use crate::{scalar, Field, FieldType, Scalar, Schema, TypeKind, Value};

/// The most operators, calls and lists around one part of an expression, so that a thread does not run out of stack: a release build needs less than 1 MB.
const MAX_NESTING: usize = 500;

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

/// The text of the schema at a position.
pub(crate) fn source(lines: &[&str], pos: Pos) -> String {
    lines[pos.line as usize - 1].chars().skip(pos.col as usize - 1).take(pos.len as usize).collect()
}

/// Read a `@check` of the field with the index `field`, or a `@@check` for `None`.
pub(crate) fn read(schema: &Schema, lines: &[&str], owner: &str, type_name: &str, fields: &[Field], field: Option<usize>, a: &Attr) -> Result<Check> {
    let sign = if field.is_some() { "@" } else { "@@" };
    let (root, message) = match a.args.positional.as_slice() {
        [root] if a.args.named.is_empty() => (root, None),
        [root, message] if a.args.named.is_empty() => (root, Some(message)),
        _ => return err(a.pos, format!("{owner}: `{sign}check` takes an expression and an optional message")),
    };
    if is_deeper(&root.1, MAX_NESTING) {
        return err(root.0, format!("{owner}: the expression has more than {MAX_NESTING} nested levels; write more than one check"));
    }
    let expression = source(lines, root.0);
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
    /// The evaluator keeps the exact digits, and compares and calculates with a `Float` only next to one.
    fn number(&self, pos: Pos, digits: &str, hint: Option<&Ty<'a>>) -> Result<Typed<'a>> {
        if hint == Some(&Ty::Scalar(Scalar::Float)) && !digits.parse().is_ok_and(f64::is_finite) {
            return self.fail(pos, format!("the number {digits} does not fit in a Float"));
        }
        let Some(number) = scalar::with_exponent(digits) else {
            return self.fail(pos, format!("the exponent of the number {digits} has more than 3 digits"));
        };
        let is_whole = !digits.contains(['.', 'e', 'E']);
        Ok((Node::Literal(number), Ty::Scalar(if is_whole { Scalar::Int } else { Scalar::Decimal })))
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
        Ok((Node::Coalesce(nodes), ty))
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

/// True when an expression has more than `levels` levels. It has its own stack, because the expression can have any depth.
fn is_deeper(value: &Syntax, levels: usize) -> bool {
    let mut rest = vec![(value, 0)];
    while let Some((value, level)) = rest.pop() {
        if level > levels {
            return true;
        }
        let parts: Vec<&Operand> = match value {
            Syntax::Path(_, Some(args)) => args.positional.iter().collect(),
            Syntax::Method(receiver, _, _, args) => args.positional.iter().chain([&**receiver]).collect(),
            Syntax::Binary(_, _, l, r) => vec![l, r],
            Syntax::Not(_, operand) | Syntax::Neg(_, operand) | Syntax::Desc(operand) => vec![operand],
            Syntax::List(items) => items.iter().collect(),
            // No check takes the other forms, and the type checker does not go into them.
            _ => vec![],
        };
        rest.extend(parts.into_iter().map(|(_, part)| (part, level + 1)));
    }
    false
}
