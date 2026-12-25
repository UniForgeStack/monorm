use std::collections::HashMap;

use chrono::DateTime;
use schema_syntax::{err, quoted, Attr, EnumDecl, Item, Member, ModelDecl, Pos, Result, UnionDecl, UnionMember, Value};

use crate::expr::{self, Check};
use crate::{rules, Discriminator, Field, FieldDefault, FieldType, Rules, Scalar, Schema, TypeDecl, TypeId, TypeKind, TOOL};

/// A scalar of the schema language that names a database type.
const DATABASE_SCALAR: &str = "Unsupported";

/// Read the text of one file.
pub fn parse(source: &str) -> Result<Schema> {
    let items = schema_syntax::parse(source)?;
    let names = Names::of(&items)?;
    let lines: Vec<_> = source.lines().collect();
    let types = items.iter().map(|item| names.resolve(item)).collect::<Result<_>>()?;
    let mut schema = Schema { types };
    // A default reads the values of an enum, and a discriminator reads the fields of the members.
    for (i, item) in items.iter().enumerate() {
        match item {
            Item::Type(t) => {
                let TypeKind::Object(fields) = &schema.types[i].kind else { unreachable!("`Names::resolve` gives an object for `Item::Type`") };
                let read = fields.iter().zip(&t.members).map(|(f, m)| rules::read(&schema, &format!("{}.{}", t.name, f.name), f, &m.attrs)).collect::<Result<Vec<_>>>()?;
                let TypeKind::Object(fields) = &mut schema.types[i].kind else { unreachable!() };
                for (field, (rules, default)) in fields.iter_mut().zip(read) {
                    (field.rules, field.default) = (rules, default);
                }
                schema.types[i].checks = checks(&schema, &lines, t, i)?;
            }
            Item::Union(u) => {
                let selected = discriminator(&schema, u, &schema.types[i].kind)?;
                if let TypeKind::Union { discriminator, .. } = &mut schema.types[i].kind {
                    *discriminator = selected;
                }
            }
            _ => {}
        }
    }
    check_ends(&schema)?;
    Ok(schema)
}

#[derive(Clone, Copy)]
enum Declared {
    Object,
    Enum,
    Union,
}

/// The declared types by name. The key of a type is the index of its item.
struct Names<'a>(HashMap<&'a str, (TypeId, Declared)>);

impl<'a> Names<'a> {
    fn of(items: &'a [Item]) -> Result<Self> {
        let mut names = HashMap::new();
        let mut first = HashMap::new();
        for (i, item) in items.iter().enumerate() {
            let (pos, name, kind) = match item {
                Item::Type(t) => (t.pos, &t.name, Declared::Object),
                Item::Enum(e) => (e.pos, &e.name, Declared::Enum),
                Item::Union(u) => (u.pos, &u.name, Declared::Union),
                Item::Model(m) => return refuse_item(m.pos, if m.is_view { "view" } else { "model" }),
                Item::Datasource { pos } => return refuse_item(*pos, "datasource"),
                Item::AppSettings { pos, .. } => return refuse_item(*pos, "app settings"),
                Item::Generator { pos, .. } => return refuse_item(*pos, "generator"),
                Item::Function { pos, .. } => return refuse_item(*pos, "function"),
                Item::Partition { pos, .. } => return refuse_item(*pos, "partition"),
                Item::Import { pos, .. } => return refuse_item(*pos, "import"),
            };
            if name == DATABASE_SCALAR || Scalar::from_name(name).is_some() {
                return err(pos, format!("`{name}` is the name of a scalar; use another name for the type"));
            }
            declare(&mut first, name, pos, name)?;
            names.insert(name.as_str(), (TypeId(i), kind));
        }
        Ok(Names(names))
    }

    fn resolve(&self, item: &Item) -> Result<TypeDecl> {
        let (pos, name, kind) = match item {
            Item::Type(t) => (t.pos, &t.name, self.object(t)?),
            Item::Enum(e) => (e.pos, &e.name, enum_values(e)?),
            Item::Union(u) => (u.pos, &u.name, self.union(u)?),
            _ => unreachable!("`Names::of` refuses each other item"),
        };
        Ok(TypeDecl { pos, name: name.clone(), kind, checks: vec![] })
    }

    fn object(&self, t: &ModelDecl) -> Result<TypeKind> {
        if let Some((pos, name)) = t.spreads.first() {
            return err(*pos, format!("type {}: the spread `...{name}` is not supported yet", t.name));
        }
        refuse_blocks(&format!("type {}", t.name), t.blocks.iter().filter(|b| b.name != "check"))?;
        let mut first = HashMap::new();
        let mut fields = vec![];
        for m in &t.members {
            let owner = format!("{}.{}", t.name, m.name);
            declare(&mut first, &m.name, m.pos, &owner)?;
            let ty = self.field_type(&owner, m)?;
            fields.push(Field { pos: m.pos, name: m.name.clone(), ty, list: m.ty.list, optional: m.ty.optional, rules: Rules::default(), default: None });
        }
        Ok(TypeKind::Object(fields))
    }

    fn field_type(&self, owner: &str, m: &Member) -> Result<FieldType> {
        if let Some(text) = &m.ty.literal {
            return Ok(FieldType::Literal(text.clone()));
        }
        let (pos, name) = (m.ty.pos, m.ty.name.as_str());
        let ty = if let Some(scalar) = Scalar::from_name(name) {
            FieldType::Scalar(scalar)
        } else {
            FieldType::Type(self.get(owner, pos, name)?.0)
        };
        // The parser gives the position of the type when the source has no `(`.
        if m.ty.args.pos != pos {
            return err(m.ty.args.pos, format!("{owner}: arguments of the type `{name}` are not supported yet"));
        }
        Ok(ty)
    }

    fn get(&self, owner: &str, pos: Pos, name: &str) -> Result<(TypeId, Declared)> {
        if name == DATABASE_SCALAR {
            return err(pos, format!("{owner}: `{name}` is a database type and has no use in a {TOOL} file"));
        }
        match self.0.get(name) {
            Some(found) => Ok(*found),
            None => err(pos, format!("{owner}: unknown type `{name}`")),
        }
    }

    fn union(&self, u: &UnionDecl) -> Result<TypeKind> {
        let owner = format!("type {}", u.name);
        let (mut members, mut literals) = (vec![], vec![]);
        for (i, (pos, member)) in u.members.iter().enumerate() {
            match member {
                UnionMember::Literal(text) => literals.push(text.clone()),
                UnionMember::Name(name) => {
                    let refused = if Scalar::from_name(name).is_some() {
                        Some("a scalar")
                    } else {
                        match self.get(&owner, *pos, name)? {
                            (id, Declared::Object) => {
                                members.push(id);
                                None
                            }
                            (_, Declared::Enum) => Some("an enum"),
                            (_, Declared::Union) => Some("a union"),
                        }
                    };
                    if let Some(what) = refused {
                        return err(*pos, format!("{owner}: `{name}` is {what}; a member of a union is an object type or a string literal"));
                    }
                }
            }
            if !members.is_empty() && !literals.is_empty() {
                return err(*pos, format!("{owner}: a union holds only object types or only string literals, not both"));
            }
            if u.members[..i].iter().any(|(_, m)| m == member) {
                return err(*pos, format!("{owner}: {} is a member twice", shown(member)));
            }
        }
        Ok(if literals.is_empty() { TypeKind::Union { members, discriminator: None } } else { TypeKind::Literals(literals) })
    }
}

fn shown(member: &UnionMember) -> String {
    match member {
        UnionMember::Name(name) => format!("`{name}`"),
        UnionMember::Literal(text) => quoted(text),
    }
}

fn refuse_item<T>(pos: Pos, keyword: &str) -> Result<T> {
    err(pos, format!("`{keyword}` has no use in a {TOOL} file; it holds only `type` and `enum`"))
}

/// The error for an attribute that has no use at its place.
pub(crate) fn refuse_attribute<T>(owner: &str, a: &Attr) -> Result<T> {
    if a.name == "discriminator" {
        return err(a.pos, format!("{owner}: `@discriminator` is only for a union of object types"));
    }
    err(a.pos, format!("{owner}: `@{}` is not supported yet", a.name))
}

/// The checks of an object type in the order in which they run.
fn checks(schema: &Schema, lines: &[&str], t: &ModelDecl, index: usize) -> Result<Vec<Check>> {
    let TypeKind::Object(fields) = &schema.types[index].kind else { return Ok(vec![]) };
    let is_check = |a: &&Attr| a.name == "check";
    let mut out = vec![];
    for (i, m) in t.members.iter().enumerate() {
        let owner = format!("{}.{}", t.name, m.name);
        for a in m.attrs.iter().filter(is_check) {
            let check = expr::read(schema, lines, &owner, &t.name, fields, Some(i), a)?;
            if let (Some(FieldDefault::Value(value)), true) = (&fields[i].default, check.is_static(i)) {
                let mut values = vec![None; fields.len()];
                values[i] = Some(value.clone());
                // The check has no `now()`, so the time does not matter.
                if !check.passes(&values, DateTime::UNIX_EPOCH) {
                    let at = m.attrs.iter().find(|a| a.name == "default").and_then(|a| a.args.positional.first()).map_or(a.pos, |(pos, _)| *pos);
                    return err(at, format!("{owner}: the default does not pass `@check`: {}", check.message));
                }
            }
            out.push(check);
        }
    }
    for a in t.blocks.iter().filter(is_check) {
        out.push(expr::read(schema, lines, &format!("type {}", t.name), &t.name, fields, None, a)?);
    }
    Ok(out)
}

fn refuse_blocks<'a>(owner: &str, mut blocks: impl Iterator<Item = &'a Attr>) -> Result<()> {
    match blocks.next() {
        Some(b) => err(b.pos, format!("{owner}: `@@{}` is not supported yet", b.name)),
        None => Ok(()),
    }
}

fn declare<'a>(first: &mut HashMap<&'a str, Pos>, name: &'a str, pos: Pos, owner: &str) -> Result<()> {
    match first.insert(name, pos) {
        Some(before) => err(pos, format!("{owner} is declared twice; the first declaration is at {before}")),
        None => Ok(()),
    }
}

fn enum_values(e: &EnumDecl) -> Result<TypeKind> {
    refuse_blocks(&format!("enum {}", e.name), e.blocks.iter())?;
    if e.values.is_empty() {
        return err(e.pos, format!("enum {} has no values", e.name));
    }
    let mut first = HashMap::new();
    for (pos, name, attrs) in &e.values {
        let owner = format!("{}.{name}", e.name);
        declare(&mut first, name, *pos, &owner)?;
        if let Some(a) = attrs.first() {
            return refuse_attribute(&owner, a);
        }
    }
    Ok(TypeKind::Enum(e.values.iter().map(|(_, name, _)| name.clone()).collect()))
}

/// The discriminator of a union: the written one, or the one field that qualifies.
fn discriminator(schema: &Schema, u: &UnionDecl, kind: &TypeKind) -> Result<Option<Discriminator>> {
    let owner = format!("type {}", u.name);
    let mut written = None;
    for a in &u.attrs {
        if a.name != "discriminator" {
            return refuse_attribute(&owner, a);
        }
        if written.is_some() {
            return err(a.pos, format!("{owner}: `@discriminator` is written twice"));
        }
        written = match (a.args.positional.as_slice(), a.args.named.as_slice()) {
            ([(pos, Value::Path(path, None))], []) if path.len() == 1 => Some((a, *pos, path[0].as_str())),
            _ => return err(a.pos, format!("{owner}: `@discriminator` takes one field name: `@discriminator(kind)`")),
        };
    }
    let TypeKind::Union { members, .. } = kind else {
        return match written {
            Some((a, ..)) => refuse_attribute(&owner, a),
            None => Ok(None),
        };
    };
    let members: Vec<(&str, &[Field])> = members.iter().map(|id| {
        let member = schema.get(*id);
        let TypeKind::Object(fields) = &member.kind else { unreachable!("`Names::union` takes only object types") };
        (member.name.as_str(), fields.as_slice())
    }).collect();
    if let Some((_, pos, name)) = written {
        return match select_by(&members, name) {
            Ok(selected) => Ok(Some(selected)),
            Err(reasons) => err(pos, format!("{owner}: `{name}` is not a discriminator: {}", reasons.join(", "))),
        };
    }
    if members.len() == 1 {
        return Ok(None);
    }
    let mut candidates: Vec<&str> = vec![];
    for field in members.iter().flat_map(|(_, fields)| *fields) {
        if matches!(field.ty, FieldType::Literal(_)) && !candidates.contains(&field.name.as_str()) {
            candidates.push(&field.name);
        }
    }
    let (mut good, mut bad) = (vec![], vec![]);
    for name in candidates {
        match select_by(&members, name) {
            Ok(selected) => good.push(selected),
            Err(reasons) => bad.push(format!("`{name}`: {}", reasons.join(", "))),
        }
    }
    if good.len() > 1 {
        let names: Vec<_> = good.iter().map(|d| format!("`{}`", d.field)).collect();
        return err(u.pos, format!("{owner}: more than one field can be the discriminator: {}; select one at the end of the line, for example `@discriminator({})`", names.join(", "), good[0].field));
    }
    if let Some(selected) = good.pop() {
        return Ok(Some(selected));
    }
    let missing = if bad.is_empty() {
        members.iter().map(|(member, _)| format!("{member} has no field with a string literal")).collect::<Vec<_>>().join(", ")
    } else {
        bad.join("; ")
    };
    err(u.pos, format!("{owner}: a union needs a discriminator, a required field with a different string literal in each member; {missing}"))
}

/// The field `name` as the discriminator of the members, or the reasons why it cannot be that.
fn select_by(members: &[(&str, &[Field])], name: &str) -> std::result::Result<Discriminator, Vec<String>> {
    let mut seen: Vec<(&str, &str)> = vec![];
    let mut reasons = vec![];
    for (member, fields) in members {
        let Some(field) = fields.iter().find(|f| f.name == name) else {
            reasons.push(format!("{member} has no field `{name}`"));
            continue;
        };
        let FieldType::Literal(text) = &field.ty else {
            reasons.push(format!("{member}.{name} is not a string literal"));
            continue;
        };
        if field.optional {
            reasons.push(format!("{member}.{name} is optional"));
        }
        if let Some((other, _)) = seen.iter().find(|(_, t)| t == text) {
            reasons.push(format!("{member}.{name} has the same literal as {other}.{name}"));
        }
        seen.push((member, text));
    }
    if reasons.is_empty() { Ok(Discriminator { field: name.into(), literals: seen.iter().map(|(_, t)| (*t).into()).collect() }) } else { Err(reasons) }
}

/// Refuse a type whose value needs a value of the same type without end.
fn check_ends(schema: &Schema) -> Result<()> {
    let mut ends = vec![false; schema.types.len()];
    // A type ends when what it needs ends, so the set grows until it is stable.
    loop {
        let mut changed = false;
        for (i, t) in schema.types.iter().enumerate() {
            if !ends[i] && next_endless(t, &ends).is_none() {
                ends[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let Some(mut at) = ends.iter().position(|e| !e) else { return Ok(()) };
    let mut path: Vec<(usize, Pos, String)> = vec![];
    // The first type can lead to a cycle that does not hold it: report the cycle only.
    let start = loop {
        if let Some(start) = path.iter().position(|(i, ..)| *i == at) {
            break start;
        }
        let t = &schema.types[at];
        let Some((pos, from, next)) = next_endless(t, &ends) else { unreachable!("an endless type needs an endless type") };
        path.push((at, pos, format!("{from} needs {}", schema.get(next).name)));
        at = next.0;
    };
    let steps: Vec<_> = path[start..].iter().map(|(.., step)| step.as_str()).collect();
    err(path[start].1, format!("type {} has no end: {}; make a field optional (`?`) or a list (`[]`)", schema.types[at].name, steps.join(", ")))
}

/// The first need of `t` that does not end: its position, its owner and the needed type.
fn next_endless(t: &TypeDecl, ends: &[bool]) -> Option<(Pos, String, TypeId)> {
    match &t.kind {
        TypeKind::Object(fields) => fields.iter().find_map(|f| match f.ty {
            FieldType::Type(id) if !f.list && !f.optional && !ends[id.0] => Some((f.pos, format!("{}.{}", t.name, f.name), id)),
            _ => None,
        }),
        TypeKind::Union { members, .. } if members.iter().all(|id| !ends[id.0]) => Some((t.pos, t.name.clone(), members[0])),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
