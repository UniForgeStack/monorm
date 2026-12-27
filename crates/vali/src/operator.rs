//! The type operators `Partial`, `Omit` and `Pick`: which parts of the target the result has.

use std::iter::successors;

use schema_syntax::{err, Item, Operator, OperatorDecl, OperatorTarget, Pos, Result};

use crate::names::Names;
use crate::resolve::refuse_attribute;
use crate::spread::{self, Part, Shape};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Partial,
    Omit,
    Pick,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Partial, Kind::Omit, Kind::Pick];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Partial => "Partial",
            Kind::Omit => "Omit",
            Kind::Pick => "Pick",
        }
    }
}

/// The operators of a line, the outer one first.
fn chain(o: &OperatorDecl) -> Vec<&Operator> {
    successors(Some(&o.operator), |operator| match &operator.target {
        OperatorTarget::Operator(inner) => Some(&**inner),
        OperatorTarget::Name(..) | OperatorTarget::Literal(..) => None,
    }).collect()
}

/// The declared type that the innermost operator takes.
pub(crate) fn target(o: &OperatorDecl) -> (Pos, &str) {
    let mut at = &o.operator;
    loop {
        match &at.target {
            OperatorTarget::Name(pos, name) => return (*pos, name),
            OperatorTarget::Operator(inner) => at = inner,
            OperatorTarget::Literal(..) => unreachable!("`check_form` refuses a literal"),
        }
    }
}

/// Refuse an unknown operator, a wrong count of fields, and what only a `Map<...>` takes.
pub(crate) fn check_form(o: &OperatorDecl, names: &Names) -> Result<()> {
    for operator in chain(o) {
        let (owner, name) = (&o.name, operator.name.as_str());
        let kind = names.operator(&format!("type {owner}"), operator.pos, name)?;
        match operator.fields.first() {
            Some((pos, _)) if kind == Kind::Partial => return err(*pos, format!("type {owner}: `{name}` takes only a type: `{name}<User>`")),
            None if kind != Kind::Partial => return err(operator.pos, format!("type {owner}: `{name}` takes a type and one or more fields: `{name}<User, id>`")),
            _ => {}
        }
        if let OperatorTarget::Literal(pos, _) = &operator.target {
            return err(*pos, format!("type {owner}: a type operator takes an object type, not a string literal"));
        }
    }
    if let Some((pos, _)) = chain(o).into_iter().flat_map(|operator| &operator.marks).chain(&o.marks).next() {
        return err(*pos, format!("type {}: a type operator takes and gives an object type; write `[]` and `?` where you use `{0}`", o.name));
    }
    match o.attrs.first() {
        Some(a) => refuse_attribute(&format!("type {}", o.name), a),
        None => Ok(()),
    }
}

/// The shape of the result, from the shape of the target.
pub(crate) fn shape(items: &[Item], item: usize, o: &OperatorDecl, target: &Shape, names: &Names) -> Result<Shape> {
    let copied = |parts: &[Part]| parts.iter().map(|part| Part { spread: Some(0), ..*part }).collect();
    let mut shape = Shape { item, fields: copied(&target.fields), checks: copied(&target.checks), hooks: copied(&target.hooks), removed: vec![] };
    for operator in chain(o).into_iter().rev() {
        match names.operator(&o.name, operator.pos, &operator.name)? {
            Kind::Partial => {
                for part in &mut shape.fields {
                    part.partial |= !spread::member(items, part).attrs.iter().any(|a| a.name == "optional");
                }
            }
            kind => select(items, o, operator, kind == Kind::Pick, &mut shape)?,
        }
    }
    Ok(shape)
}

/// `Pick` keeps the fields that it names, and `Omit` the other ones.
fn select(items: &[Item], o: &OperatorDecl, operator: &Operator, keeps: bool, shape: &mut Shape) -> Result<()> {
    let (owner, name) = (&o.name, &operator.name);
    for (i, (pos, field)) in operator.fields.iter().enumerate() {
        if operator.fields[..i].iter().any(|(_, other)| other == field) {
            return err(*pos, format!("type {owner}: `{name}` has the field `{field}` twice"));
        }
        if !shape.fields.iter().any(|part| spread::member(items, part).name == *field) {
            return err(*pos, format!("type {owner}: the target of `{name}` has no field `{field}`"));
        }
    }
    let (kept, removed): (Vec<_>, Vec<_>) = std::mem::take(&mut shape.fields).into_iter()
        .partition(|part| operator.fields.iter().any(|(_, field)| *field == spread::member(items, part).name) == keeps);
    shape.fields = kept;
    shape.removed.extend(removed.iter().map(|part| {
        let field = &spread::member(items, part).name;
        // `Pick` does not write the fields that it removes.
        let pos = operator.fields.iter().find(|(_, written)| written == field).map_or(operator.pos, |(pos, _)| *pos);
        (field.clone(), pos, name.clone())
    }));
    Ok(())
}

#[cfg(test)]
mod tests;
