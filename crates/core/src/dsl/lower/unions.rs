//! Named unions of models (`type Taggable = Post | Photo`): their members, and the attribute argument that takes one.

use std::collections::{HashMap, HashSet};

use super::super::syntax::{self, err, quoted, Item, Pos, Result, UnionMember, Value};
use super::{builtin_type, Attr, Member, Scopes};
use crate::model_ref::{identity, Identity};

/// A resolved union.
#[derive(Clone, Debug)]
pub(in crate::dsl) struct Union {
    /// The declared name, for messages.
    pub name: String,
    /// The sorted identities of the member models: the order in the source has no meaning.
    pub members: Vec<String>,
}

impl Union {
    pub(super) fn argument(&self) -> serde_json::Value { serde_json::json!(self.members) }
}

enum Kind { Model, Named, Union }

/// The grammar has string literals, attributes of a union and type operators; a schema has none of them.
pub(in crate::dsl) fn refuse_foreign_forms(items: &[Item]) -> Result<()> {
    for item in items {
        match item {
            Item::Model(m) | Item::Type(m) => for member in &m.members {
                let Some(text) = &member.ty.literal else { continue };
                let (field, text) = (&member.name, quoted(text));
                let name = syntax::union_name(&m.name, field);
                return err(member.ty.pos, format!("{}.{field}: the string literal {text} is not a field type; declare an enum with this value, for example `enum {name}`, and write `{field} {name}`", m.name));
            },
            Item::Union(u) => {
                if let Some((pos, text)) = u.members.iter().find_map(|(pos, m)| if let UnionMember::Literal(text) = m { Some((*pos, quoted(text))) } else { None }) {
                    return err(pos, format!("type {0}: the string literal {text} is not a member of a union of models; declare the values in an enum: `enum {0}`", u.name));
                }
                if let Some(a) = u.attrs.first() {
                    return err(a.pos, format!("type {}: @{}: a union of models takes no attributes", u.name, a.name));
                }
            }
            Item::Operator(o) => return err(o.operator.pos, format!("type {}: a schema has no type operators such as `{}`; write the fields in `type {0} {{ ... }}`", o.name, o.operator.name)),
            _ => {}
        }
    }
    Ok(())
}

/// Check each union and resolve its members, keyed by the identity of the union.
pub(super) fn resolve(items: &[Item], scopes: &Scopes) -> Result<HashMap<String, Union>> {
    let types: HashSet<String> = items.iter().filter_map(|i| if let Item::Type(t) = i { Some(t.identity()) } else { None }).collect();
    let mut out = HashMap::new();
    for item in items {
        let Item::Union(u) = item else { continue };
        let what = format!("type {}", u.name);
        // `Date`, `Time` and `Uuid` stay free for a declaration, as for a model, an enum and a `type`.
        if is_builtin(&u.name) && !matches!(u.name.as_str(), "Date" | "Time" | "Uuid") {
            return err(u.pos, format!("{what}: {} is a scalar type; use another name for the union", u.name));
        }
        let mut members: Vec<String> = vec![];
        // The first member that is no model: its position, its name and whether it is a `type`.
        let mut other: Option<(Pos, &str, bool)> = None;
        for (pos, member) in &u.members {
            let UnionMember::Name(written) = member else { continue };
            let is_type = match find(scopes, &u.app, written) {
                Ok(Some((Kind::Model, model))) => {
                    if members.contains(&model) {
                        return err(*pos, format!("{what}: {written} is repeated; write each member once"));
                    }
                    members.push(model);
                    continue;
                }
                Ok(Some((Kind::Union, _))) => return err(*pos, format!("{what}: {written} is a union; write its members instead")),
                Ok(Some((Kind::Named, named))) => types.contains(&named),
                Ok(None) if is_builtin(written) => false,
                Ok(None) => return err(*pos, format!("{what}: {}", scopes.models.unknown(written))),
                Err(msg) => return err(*pos, format!("{what}: {msg}")),
            };
            other.get_or_insert((*pos, written, is_type));
        }
        if let Some((pos, written, is_type)) = other {
            return err(pos, if is_type && !members.is_empty() {
                format!("{what}: a union cannot mix a model and a type; {written} is a type")
            } else {
                format!("{what}: {written} is not a model; a union of types, enums or scalars is not supported yet")
            });
        }
        members.sort();
        out.insert(identity(&u.app, &u.name), Union { name: u.name.clone(), members });
    }
    Ok(out)
}

fn is_builtin(name: &str) -> bool { name == "Unsupported" || builtin_type(name).is_some() }

/// The declaration that `written` names in the app `app`. A name of the own app wins over a name of another app, whatever its kind.
fn find(scopes: &Scopes, app: &str, written: &str) -> std::result::Result<Option<(Kind, String)>, String> {
    let own = identity(app, written);
    let (mut found, mut error) = (None, None);
    for (kind, scope) in [(Kind::Model, &scopes.models), (Kind::Named, &scopes.named), (Kind::Union, &scopes.unions)] {
        match scope.find(app, written) {
            Ok(Some(id)) if id == own => return Ok(Some((kind, id))),
            Ok(Some(id)) => { found.get_or_insert((kind, id)); }
            Ok(None) => {}
            Err(msg) => { error.get_or_insert(msg); }
        }
    }
    match (found, error) {
        (None, Some(msg)) => Err(msg),
        (found, _) => Ok(found),
    }
}

/// The union argument `key` of a model attribute. `relation` is the first positional argument, which the suggested union name uses.
/// The error for a list or a string of model names shows the union to write.
pub(super) fn argument(scopes: &Scopes, app: &str, model: &str, relation: Option<&str>, key: &str, pos: Pos, value: &Value) -> Result<serde_json::Value> {
    let written = written_names(value);
    match (value, written.as_slice()) {
        (Value::Path(..), [name]) => match find(scopes, app, name) {
            Ok(Some((Kind::Union, id))) => return Ok(scopes.union_decls[&id].argument()),
            Ok(Some((Kind::Model, _))) => {}
            Ok(Some((Kind::Named, _))) => return err(pos, format!("{key}: {name} is not a union of models")),
            Ok(None) | Err(_) => return err(pos, format!("{key}: {}", scopes.unions.find(app, name).err().unwrap_or_else(|| scopes.unions.unknown(name)))),
        },
        (_, [name]) if matches!(find(scopes, app, name), Ok(Some((Kind::Union, _)))) => return err(pos, format!("{key}: write only the name of the union: `{key}: {name}`")),
        _ => {}
    }
    let name = free_name(scopes, app, syntax::union_name(model, relation.unwrap_or("target")));
    err(pos, format!("{key} takes the name of a union of models; add the line `type {name} = {}` outside the model and write `{key}: {name}`", members_text(&written)))
}

/// The error for a field whose type is no union but whose attribute `attr` takes one as the argument `key`.
pub(super) fn field_needs_union(scopes: &Scopes, app: &str, model: &str, member: &Member, attr: &Attr, key: &str) -> syntax::Error {
    let written = attr.args.named.iter().find(|(name, _, _)| name == key);
    let name = free_name(scopes, app, syntax::union_name(model, &member.name));
    let mark = if member.ty.optional { "?" } else { "" };
    let remove = if written.is_some() { format!(" without `{key}:`") } else { String::new() };
    let ty = &member.ty.name;
    let undeclared = written.is_none() && !is_builtin(ty) && matches!(find(scopes, app, ty), Ok(None));
    let unknown = if undeclared { format!("{}; ", scopes.unions.unknown(ty)) } else { String::new() };
    let members = members_text(&written.map(|(_, _, v)| written_names(v)).unwrap_or_default());
    syntax::Error { pos: member.ty.pos, msg: format!(
        "{model}.{}: {unknown}the type of a @{} field is a union of models; add the line `type {name} = {members}` outside the model and write `{} {name}{mark} @{}`{remove}",
        member.name, attr.name, member.name, attr.name) }
}

/// `name`, or `name` with the first number that no declaration of the app `app` has.
fn free_name(scopes: &Scopes, app: &str, name: String) -> String {
    let own = |n: &str| Some(identity(app, n));
    let taken = |n: &str| [&scopes.models, &scopes.named, &scopes.unions].iter().any(|scope| scope.find(app, n).ok().flatten() == own(n));
    if !taken(&name) {
        return name;
    }
    (2..).map(|i| format!("{name}{i}")).find(|n| !taken(n)).unwrap()
}

/// The model names that a list, a string or a bare name writes.
fn written_names(value: &Value) -> Vec<String> {
    match value {
        Value::Str(s) => vec![s.clone()],
        Value::Path(path, None) => vec![path.join(".")],
        Value::List(items) => items.iter().flat_map(|(_, v)| written_names(v)).collect(),
        _ => vec![],
    }
}

fn members_text(names: &[String]) -> String {
    if names.is_empty() { "Post | Photo".into() } else { names.join(" | ") }
}
