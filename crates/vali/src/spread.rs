//! The spreads of the object types, and the types that copy others: which fields, checks and hooks each type has.

use std::collections::HashMap;

use schema_syntax::{err, quoted, Attr, Item, Member, ModelDecl, Pos, Result};

use crate::resolve::{Declared, Names};
use crate::{operator, Field, Scalar};

/// A field or a block attribute, by the type that declares it and the index there.
#[derive(Clone, Copy)]
pub(crate) struct Part {
    pub item: usize,
    pub index: usize,
    /// The index of the spread that copies it, 0 for the target of an operator; `None` for an own part.
    pub spread: Option<usize>,
    /// `Partial` changes the field.
    pub partial: bool,
}

/// The parts of one object type: the copied ones in the order of the spreads, and then the own ones.
pub(crate) struct Shape {
    pub item: usize,
    pub fields: Vec<Part>,
    /// The `@@check`s.
    pub checks: Vec<Part>,
    /// The `@@hook`s.
    pub hooks: Vec<Part>,
    /// The fields that an operator removes: the name, where the operator does it, and the operator.
    pub removed: Vec<(String, Pos, String)>,
}

/// The declaration with the fields and blocks of a part.
fn block(items: &[Item], index: usize) -> &ModelDecl {
    match &items[index] {
        Item::Type(t) => t,
        _ => unreachable!("a part is from a type with a block"),
    }
}

pub(crate) fn member<'a>(items: &'a [Item], part: &Part) -> &'a Member {
    &block(items, part.item).members[part.index]
}

/// The `@@check` or `@@hook` of a part.
pub(crate) fn attribute<'a>(items: &'a [Item], part: &Part) -> &'a Attr {
    &block(items, part.item).blocks[part.index]
}

/// The name of an object type.
pub(crate) fn name(items: &[Item], index: usize) -> &str {
    match &items[index] {
        Item::Operator(o) => &o.name,
        _ => &block(items, index).name,
    }
}

/// The types that an object type copies: the names of the spreads, or the target of the operators.
fn sources(items: &[Item], index: usize) -> Vec<(Pos, &str)> {
    match &items[index] {
        Item::Operator(o) => vec![operator::target(o)],
        _ => block(items, index).spreads.iter().map(|(pos, name)| (*pos, name.as_str())).collect(),
    }
}

/// The place that copies a part, and its text for an error.
pub(crate) fn origin(items: &[Item], index: usize, spread: usize) -> (Pos, String) {
    let (pos, base) = sources(items, index)[spread];
    (pos, if matches!(items[index], Item::Operator(_)) { format!("the target `{base}`") } else { format!("the spread `...{base}`") })
}

/// The shape of each object type. A base comes before each type that spreads it.
pub(crate) fn shapes(items: &[Item], names: &Names) -> Result<Vec<Shape>> {
    let mut waiting = vec![];
    for (i, item) in items.iter().enumerate() {
        match item {
            Item::Type(_) => {}
            Item::Operator(o) => operator::check_form(o)?,
            _ => continue,
        }
        waiting.push((i, bases(items, i, names)?));
    }
    let mut out: Vec<Shape> = vec![];
    // The place in `out` of each type.
    let mut done = HashMap::new();
    while !waiting.is_empty() {
        let before = waiting.len();
        let mut rest = vec![];
        for (i, bases) in waiting {
            if bases.iter().all(|base| done.contains_key(base)) {
                let bases: Vec<_> = bases.iter().map(|base| &out[done[base]]).collect();
                let shape = match &items[i] {
                    Item::Operator(o) => operator::shape(items, i, o, bases[0])?,
                    _ => shape(items, i, &bases)?,
                };
                done.insert(i, out.len());
                out.push(shape);
            } else {
                rest.push((i, bases));
            }
        }
        if rest.len() == before {
            return cycle(items, &rest);
        }
        waiting = rest;
    }
    Ok(out)
}

fn bases(items: &[Item], index: usize, names: &Names) -> Result<Vec<usize>> {
    let owner = format!("type {}", name(items, index));
    let copies = if matches!(items[index], Item::Operator(_)) { "a type operator takes" } else { "a spread copies" };
    sources(items, index).into_iter().map(|(pos, name)| {
        let what = if Scalar::from_name(name).is_some() {
            "a scalar"
        } else {
            match names.get(&owner, pos, name)? {
                (id, Declared::Object) => return Ok(id.0),
                (_, Declared::Enum) => "an enum",
                (_, Declared::Union) => "a union",
            }
        };
        err(pos, format!("{owner}: `{name}` is {what}; {copies} an object type"))
    }).collect()
}

fn shape(items: &[Item], item: usize, bases: &[&Shape]) -> Result<Shape> {
    let t = block(items, item);
    let own = |index| Part { item, index, spread: None, partial: false };
    let mut origins: HashMap<&str, Part> = t.members.iter().enumerate().map(|(i, m)| (m.name.as_str(), own(i))).collect();
    let mut fields = vec![];
    for (s, base) in bases.iter().enumerate() {
        for part in &base.fields {
            let part = Part { spread: Some(s), ..*part };
            let name = member(items, &part).name.as_str();
            let Some(first) = origins.get(name) else {
                origins.insert(name, part);
                fields.push(part);
                continue;
            };
            if let Some(before) = first.spread.filter(|_| (first.item, first.index, first.partial) != (part.item, part.index, part.partial)) {
                let (pos, second) = &t.spreads[s];
                return err(*pos, format!("type {}: the field `{name}` comes from `...{}` and from `...{second}`; declare it in the type to replace both", t.name, t.spreads[before].1));
            }
        }
    }
    fields.extend((0..t.members.len()).map(own));
    // Two bases can copy one block of a common base.
    let blocks = |name: &str, copied: fn(&Shape) -> &[Part]| {
        let mut out: Vec<Part> = vec![];
        for (s, base) in bases.iter().enumerate() {
            for part in copied(base) {
                if !out.iter().any(|other| (other.item, other.index) == (part.item, part.index)) {
                    out.push(Part { spread: Some(s), ..*part });
                }
            }
        }
        out.extend(t.blocks.iter().enumerate().filter(|(_, b)| b.name == name).map(|(i, _)| own(i)));
        out
    };
    let (checks, hooks) = (blocks("check", |base| &base.checks), blocks("hook", |base| &base.hooks));
    Ok(Shape { item, fields, checks, hooks, removed: vec![] })
}

/// The error for the first cycle; each type in `waiting` has a base that is there too.
fn cycle<T>(items: &[Item], waiting: &[(usize, Vec<usize>)]) -> Result<T> {
    let waiting: HashMap<usize, &Vec<usize>> = waiting.iter().map(|(i, bases)| (*i, bases)).collect();
    let mut path: Vec<(usize, Pos)> = vec![];
    let mut at = *waiting.keys().min().expect("a cycle has a type");
    // The first type can lead to a cycle that does not hold it: report the cycle only.
    while !path.iter().any(|(i, _)| *i == at) {
        let (spread, base) = waiting[&at].iter().enumerate().find(|(_, base)| waiting.contains_key(base)).expect("a waiting type waits for a base");
        path.push((at, sources(items, at)[spread].0));
        at = *base;
    }
    let start = path.iter().position(|(i, _)| *i == at).expect("the loop ends at a type of the path");
    let names: Vec<_> = path[start..].iter().map(|(i, _)| *i).chain([at]).map(|i| name(items, i)).collect();
    let copies = if path[start..].iter().any(|(i, _)| matches!(items[*i], Item::Operator(_))) { "type operators" } else { "spreads" };
    err(path[start].1, format!("type {}: the {copies} have no end: {}", names[0], names.join(" -> ")))
}

/// Refuse two fields with one name in the input, and an alias that is the name of another field.
pub(crate) fn refuse_shared_names(items: &[Item], shape: &Shape, fields: &[Field]) -> Result<()> {
    let names: HashMap<&str, usize> = fields.iter().enumerate().map(|(i, f)| (f.name.as_str(), i)).collect();
    let mut aliases = HashMap::new();
    for (i, field) in fields.iter().enumerate() {
        let Some(alias) = &field.alias else { continue };
        let (other, what) = match (aliases.insert(alias, i), names.get(alias.as_str())) {
            (Some(other), _) => (other, "alias"),
            (_, Some(other)) if *other != i => (*other, "name"),
            _ => continue,
        };
        let part = &shape.fields[i];
        let pos = match (part.spread, shape.fields[other].spread) {
            (None, _) => member(items, part).attrs.iter().find(|a| a.name == "alias").map_or(field.pos, |a| a.pos),
            (Some(_), None) => fields[other].pos,
            (Some(a), Some(b)) => origin(items, shape.item, a.max(b)).0,
        };
        return err(pos, format!("{}.{}: the alias {} is also the {what} of `{}`", name(items, shape.item), field.name, quoted(alias), fields[other].name));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
