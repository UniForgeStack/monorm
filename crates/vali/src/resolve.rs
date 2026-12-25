use std::collections::HashMap;

use schema_syntax::{err, quoted, Attr, EnumDecl, Item, Member, ModelDecl, Pos, Result, UnionDecl, UnionMember, Value};

use crate::{Field, FieldType, Scalar, Schema, TypeDecl, TypeId, TypeKind, TOOL};

/// A scalar of the schema language that names a database type.
const DATABASE_SCALAR: &str = "Unsupported";

/// Read the text of one file.
pub fn parse(source: &str) -> Result<Schema> {
    let items = schema_syntax::parse(source)?;
    let names = Names::of(&items)?;
    let types = items.iter().map(|item| names.resolve(item)).collect::<Result<_>>()?;
    let mut schema = Schema { types };
    // A discriminator reads the resolved fields of the members.
    for (i, item) in items.iter().enumerate() {
        if let Item::Union(u) = item {
            let selected = discriminator(&schema, u, &schema.types[i].kind)?;
            if let TypeKind::Union { discriminator, .. } = &mut schema.types[i].kind {
                *discriminator = selected;
            }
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
        Ok(TypeDecl { pos, name: name.clone(), kind })
    }

    fn object(&self, t: &ModelDecl) -> Result<TypeKind> {
        if let Some((pos, name)) = t.spreads.first() {
            return err(*pos, format!("type {}: the spread `...{name}` is not supported yet", t.name));
        }
        refuse_attributes(&format!("type {}", t.name), "@@", &t.blocks)?;
        let mut first = HashMap::new();
        let mut fields = vec![];
        for m in &t.members {
            let owner = format!("{}.{}", t.name, m.name);
            declare(&mut first, &m.name, m.pos, &owner)?;
            fields.push(Field { pos: m.pos, name: m.name.clone(), ty: self.field_type(&owner, m)?, list: m.ty.list, optional: m.ty.optional });
            refuse_attributes(&owner, "@", &m.attrs)?;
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

fn refuse_attributes(owner: &str, mark: &str, attrs: &[Attr]) -> Result<()> {
    match attrs.first() {
        Some(a) if mark == "@" && a.name == "discriminator" => err(a.pos, format!("{owner}: `@discriminator` is only for a union of object types")),
        Some(a) => err(a.pos, format!("{owner}: `{mark}{}` is not supported yet", a.name)),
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
    refuse_attributes(&format!("enum {}", e.name), "@@", &e.blocks)?;
    if e.values.is_empty() {
        return err(e.pos, format!("enum {} has no values", e.name));
    }
    let mut first = HashMap::new();
    for (pos, name, attrs) in &e.values {
        let owner = format!("{}.{name}", e.name);
        declare(&mut first, name, *pos, &owner)?;
        refuse_attributes(&owner, "@", attrs)?;
    }
    Ok(TypeKind::Enum(e.values.iter().map(|(_, name, _)| name.clone()).collect()))
}

/// The discriminator of a union: the written one, or the one field that qualifies.
fn discriminator(schema: &Schema, u: &UnionDecl, kind: &TypeKind) -> Result<Option<String>> {
    let owner = format!("type {}", u.name);
    let mut written = None;
    for a in &u.attrs {
        if a.name != "discriminator" {
            return err(a.pos, format!("{owner}: `@{}` is not supported yet", a.name));
        }
        if written.is_some() {
            return err(a.pos, format!("{owner}: `@discriminator` is written twice"));
        }
        written = match (a.args.positional.as_slice(), a.args.named.as_slice()) {
            ([(pos, Value::Path(path, None))], []) if path.len() == 1 => Some((a.pos, *pos, path[0].as_str())),
            _ => return err(a.pos, format!("{owner}: `@discriminator` takes one field name: `@discriminator(kind)`")),
        };
    }
    let TypeKind::Union { members, .. } = kind else {
        return match written {
            Some((pos, ..)) => err(pos, format!("{owner}: `@discriminator` is only for a union of object types")),
            None => Ok(None),
        };
    };
    let members: Vec<(&str, &[Field])> = members.iter().map(|id| {
        let member = schema.get(*id);
        let TypeKind::Object(fields) = &member.kind else { unreachable!("`Names::union` takes only object types") };
        (member.name.as_str(), fields.as_slice())
    }).collect();
    if let Some((_, pos, name)) = written {
        let found = problems(&members, name);
        return if found.is_empty() { Ok(Some(name.into())) } else { err(pos, format!("{owner}: `{name}` is not a discriminator: {}", found.join(", "))) };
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
    let (good, bad): (Vec<_>, Vec<_>) = candidates.iter().map(|name| (*name, problems(&members, name))).partition(|(_, found)| found.is_empty());
    match good.as_slice() {
        [(name, _)] => Ok(Some((*name).into())),
        [] => {
            let missing = if bad.is_empty() {
                members.iter().map(|(member, _)| format!("{member} has no field with a string literal")).collect::<Vec<_>>().join(", ")
            } else {
                bad.iter().map(|(name, found)| format!("`{name}`: {}", found.join(", "))).collect::<Vec<_>>().join("; ")
            };
            err(u.pos, format!("{owner}: a union needs a discriminator, a required field with a different string literal in each member; {missing}"))
        }
        [(first, _), ..] => {
            let names: Vec<_> = good.iter().map(|(name, _)| format!("`{name}`")).collect();
            err(u.pos, format!("{owner}: more than one field can be the discriminator: {}; select one at the end of the line, for example `@discriminator({first})`", names.join(", ")))
        }
    }
}

/// What prevents `name` from the selection of a member; empty when it qualifies.
fn problems(members: &[(&str, &[Field])], name: &str) -> Vec<String> {
    let mut seen: Vec<(&str, &str)> = vec![];
    let mut out = vec![];
    for (member, fields) in members {
        let Some(field) = fields.iter().find(|f| f.name == name) else {
            out.push(format!("{member} has no field `{name}`"));
            continue;
        };
        let FieldType::Literal(text) = &field.ty else {
            out.push(format!("{member}.{name} is not a string literal"));
            continue;
        };
        if field.optional {
            out.push(format!("{member}.{name} is optional"));
        }
        if let Some((other, _)) = seen.iter().find(|(_, t)| t == text) {
            out.push(format!("{member}.{name} has the same literal as {other}.{name}"));
        }
        seen.push((member, text));
    }
    out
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
