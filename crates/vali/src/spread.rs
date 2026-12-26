//! The spreads of the object types: which fields, checks and hooks each type has.

use std::collections::HashMap;

use schema_syntax::{err, quoted, Item, Member, ModelDecl, Pos, Result};

use crate::resolve::{Declared, Names};
use crate::{Field, Scalar};

/// A field or a block attribute, by the type that declares it and the index there.
#[derive(Clone, Copy)]
pub(crate) struct Part {
    pub item: usize,
    pub index: usize,
    /// The index of the spread that copies it; `None` for an own part.
    pub spread: Option<usize>,
}

/// The parts of one object type: the copied ones in the order of the spreads, and then the own ones.
pub(crate) struct Shape {
    pub item: usize,
    pub fields: Vec<Part>,
    /// The `@@check`s.
    pub checks: Vec<Part>,
    /// The `@@hook`s.
    pub hooks: Vec<Part>,
}

/// The type at an index that holds one.
pub(crate) fn object(items: &[Item], index: usize) -> &ModelDecl {
    match &items[index] {
        Item::Type(t) => t,
        _ => unreachable!("a shape holds only the indexes of object types"),
    }
}

pub(crate) fn member<'a>(items: &'a [Item], part: &Part) -> &'a Member {
    &object(items, part.item).members[part.index]
}

/// The shape of each object type. A base comes before each type that spreads it.
pub(crate) fn shapes(items: &[Item], names: &Names) -> Result<Vec<Shape>> {
    let mut waiting = vec![];
    for (i, item) in items.iter().enumerate() {
        if let Item::Type(t) = item {
            waiting.push((i, bases(t, names)?));
        }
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
                let shape = shape(items, i, &bases)?;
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

fn bases(t: &ModelDecl, names: &Names) -> Result<Vec<usize>> {
    let owner = format!("type {}", t.name);
    t.spreads.iter().map(|(pos, name)| {
        let what = if Scalar::from_name(name).is_some() {
            "a scalar"
        } else {
            match names.get(&owner, *pos, name)? {
                (id, Declared::Object) => return Ok(id.0),
                (_, Declared::Enum) => "an enum",
                (_, Declared::Union) => "a union",
            }
        };
        err(*pos, format!("{owner}: `{name}` is {what}; a spread copies an object type"))
    }).collect()
}

fn shape(items: &[Item], item: usize, bases: &[&Shape]) -> Result<Shape> {
    let t = object(items, item);
    let own = |index| Part { item, index, spread: None };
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
            if let Some(before) = first.spread.filter(|_| (first.item, first.index) != (part.item, part.index)) {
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
    Ok(Shape { item, fields, checks, hooks })
}

/// The error for the first cycle; each type in `waiting` has a base that is there too.
fn cycle<T>(items: &[Item], waiting: &[(usize, Vec<usize>)]) -> Result<T> {
    let waiting: HashMap<usize, &Vec<usize>> = waiting.iter().map(|(i, bases)| (*i, bases)).collect();
    let mut path: Vec<(usize, Pos)> = vec![];
    let mut at = *waiting.keys().min().expect("a cycle has a type");
    // The first type can lead to a cycle that does not hold it: report the cycle only.
    while !path.iter().any(|(i, _)| *i == at) {
        let (spread, base) = waiting[&at].iter().enumerate().find(|(_, base)| waiting.contains_key(base)).expect("a waiting type waits for a base");
        path.push((at, object(items, at).spreads[spread].0));
        at = *base;
    }
    let start = path.iter().position(|(i, _)| *i == at).expect("the loop ends at a type of the path");
    let names: Vec<_> = path[start..].iter().map(|(i, _)| *i).chain([at]).map(|i| object(items, i).name.as_str()).collect();
    err(path[start].1, format!("type {}: the spreads have no end: {}", names[0], names.join(" -> ")))
}

/// Refuse two fields with one name in the input, and an alias that is the name of another field.
pub(crate) fn refuse_shared_names(items: &[Item], shape: &Shape, fields: &[Field]) -> Result<()> {
    let t = object(items, shape.item);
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
            (Some(a), Some(b)) => t.spreads[a.max(b)].0,
        };
        return err(pos, format!("{}.{}: the alias {} is also the {what} of `{}`", t.name, field.name, quoted(alias), fields[other].name));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
