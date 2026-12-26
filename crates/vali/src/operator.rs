//! The type operators `Partial`, `Omit` and `Pick`: which parts of the target the result has.

use std::iter::successors;

use schema_syntax::{err, Item, Operator, OperatorDecl, OperatorTarget, Pos, Result};

use crate::spread::{self, Part, Shape};

const PARTIAL: &str = "Partial";
const OMIT: &str = "Omit";
const PICK: &str = "Pick";

pub(crate) fn is_operator(name: &str) -> bool {
    [PARTIAL, OMIT, PICK].contains(&name)
}

/// The operators of a line, the outer one first.
fn chain(o: &OperatorDecl) -> Vec<&Operator> {
    successors(Some(&o.operator), |operator| match &operator.target {
        OperatorTarget::Operator(inner) => Some(&**inner),
        OperatorTarget::Name(..) => None,
    }).collect()
}

/// The declared type that the innermost operator takes.
pub(crate) fn target(o: &OperatorDecl) -> (Pos, &str) {
    let mut at = &o.operator;
    loop {
        match &at.target {
            OperatorTarget::Name(pos, name) => return (*pos, name),
            OperatorTarget::Operator(inner) => at = inner,
        }
    }
}

/// Refuse an unknown operator and a wrong count of fields.
pub(crate) fn check_form(o: &OperatorDecl) -> Result<()> {
    for operator in chain(o) {
        let (owner, name) = (&o.name, operator.name.as_str());
        if !is_operator(name) {
            return err(operator.pos, format!("type {owner}: unknown type operator `{name}`; the operators are `{PARTIAL}`, `{OMIT}` and `{PICK}`"));
        }
        match operator.fields.first() {
            Some((pos, _)) if name == PARTIAL => return err(*pos, format!("type {owner}: `{PARTIAL}` takes only a type: `{PARTIAL}<User>`")),
            None if name != PARTIAL => return err(operator.pos, format!("type {owner}: `{name}` takes a type and one or more fields: `{name}<User, id>`")),
            _ => {}
        }
    }
    Ok(())
}

/// The shape of the result, from the shape of the target.
pub(crate) fn shape(items: &[Item], item: usize, o: &OperatorDecl, target: &Shape) -> Result<Shape> {
    let copied = |parts: &[Part]| parts.iter().map(|part| Part { spread: Some(0), ..*part }).collect();
    let mut shape = Shape { item, fields: copied(&target.fields), checks: copied(&target.checks), hooks: copied(&target.hooks), removed: vec![] };
    for operator in chain(o).into_iter().rev() {
        if operator.name == PARTIAL {
            for part in &mut shape.fields {
                part.partial |= !spread::member(items, part).attrs.iter().any(|a| a.name == "optional");
            }
        } else {
            select(items, o, operator, &mut shape)?;
        }
    }
    Ok(shape)
}

/// `Omit` and `Pick`.
fn select(items: &[Item], o: &OperatorDecl, operator: &Operator, shape: &mut Shape) -> Result<()> {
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
        .partition(|part| operator.fields.iter().any(|(_, field)| *field == spread::member(items, part).name) == (name == PICK));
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
