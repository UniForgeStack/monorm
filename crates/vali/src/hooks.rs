//! The hooks: which functions of the user check a value, and what they find.
//!
//! The core calls no function. [`Schema::check_with_hooks`] gives a [`Hooked`] that names each call in turn,
//! and the host makes the call and gives the issues back.

use std::collections::HashSet;
use std::iter::Peekable;
use std::vec::IntoIter;

use chrono::{DateTime, Utc};
use schema_syntax::{err, Attr, Item, Pos, Result, Value as Written};

use crate::check::{size, Calls};
use crate::spread::{self, Shape};
use crate::{Field, FieldType, Issue, Options, PathPart, Schema, Tree, TypeDecl, TypeId, TypeKind, Value, MAX_ISSUES, MAX_VALUES};

/// `@hook("name")` of a field or `@@hook("name")` of an object type.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    pub pos: Pos,
    /// One identifier.
    pub name: String,
    /// The index of the field with a `@hook`; `None` for a `@@hook`.
    pub field: Option<usize>,
}

/// One call of a hook.
#[derive(Debug, PartialEq)]
pub struct HookCall {
    pub(crate) path: Vec<PathPart>,
    /// The length of the path of the object with the hook.
    pub(crate) object: usize,
    /// The object type with the hook.
    pub id: TypeId,
    /// The index in [`Schema::hooks`] of the type.
    pub hook: usize,
    /// The argument: the value of the field, or the object.
    pub value: Value,
    /// The place in the list that the host gave to [`Schema::hooked`].
    pub number: usize,
}

impl HookCall {
    /// `object` is the length of the path of the object with the hook.
    pub fn new(path: Vec<PathPart>, object: usize, id: TypeId, hook: usize, value: Value) -> Self {
        HookCall { path, object, id, hook, value, number: 0 }
    }

    /// The count of values in the argument. All calls of one check can have [`MAX_VALUES`].
    pub fn size(&self) -> usize {
        size(&self.value)
    }

    /// The place of the value in the checked value.
    pub fn path(&self) -> &[PathPart] {
        &self.path
    }
}

/// An issue of the core, or one that a hook gave in the form `T` of the host.
#[derive(Debug, PartialEq)]
pub enum Found<T> {
    Core(Issue),
    Hook(T),
}

/// A checked value whose hooks did not all run yet.
///
/// The host takes a call with [`Hooked::next_call`], calls the function, and puts each issue back with [`Hooked::add`].
/// When there is no more call, [`Hooked::finish`] has the result.
pub struct Hooked<T> {
    value: Option<Value>,
    issues: IntoIter<Issue>,
    /// Each call with the count of core issues that come before its own.
    calls: Peekable<IntoIter<(usize, HookCall)>>,
    /// The count of core issues in `found`.
    taken: usize,
    found: Vec<Found<T>>,
    /// The places of the issues from hooks.
    places: Vec<Vec<PathPart>>,
}

impl Schema {
    /// The hooks of a type in the order of their calls.
    pub fn hooks(&self, id: TypeId) -> &[Hook] {
        &self.get(id).hooks
    }

    /// The hook of a call, and its field for a `@hook`.
    pub fn hook(&self, call: &HookCall) -> (&Hook, Option<&Field>) {
        let hook = &self.hooks(call.id)[call.hook];
        (hook, hook.field.map(|i| &self.fields(call.id)[i]))
    }

    /// Is there a hook in the type or in a type below it? If not, [`Schema::check`] has the same result.
    pub fn has_hooks(&self, id: TypeId) -> bool {
        self.get(id).reaches_hooks
    }

    /// [`Schema::check`] for a host that has the functions of the hooks.
    /// When the arguments of all calls have more than [`MAX_VALUES`] values, no hook runs and the only issue is `size`.
    pub fn check_with_hooks<T>(&self, id: TypeId, input: Tree, options: Options) -> Hooked<T> {
        self.check_with_hooks_at(id, input, options, Utc::now())
    }

    /// [`Schema::check_with_hooks`] with the time that `now()` gives.
    pub fn check_with_hooks_at<T>(&self, id: TypeId, input: Tree, options: Options, now: DateTime<Utc>) -> Hooked<T> {
        let mut calls = Calls::default();
        let checked = self.walk(id, input, options, now, Some(&mut calls));
        let (value, issues) = match checked {
            _ if calls.values > MAX_VALUES => {
                calls.list.clear();
                (None, vec![Issue::size()])
            }
            Ok(value) => (Some(value), vec![]),
            Err(issues) => (None, issues),
        };
        Hooked::new(value, issues, calls.list)
    }

    /// The calls of a correct value that the host made with no [`Value`]: [`Hooked::finish`] gives `null` in its place.
    /// The host counts [`HookCall::size`]. When it has the argument of a scalar itself, the value can be `null`.
    pub fn hooked<T>(&self, calls: Vec<HookCall>) -> Hooked<T> {
        Hooked::new(Some(Value::Null), vec![], calls.into_iter().enumerate().map(|(number, call)| (0, HookCall { number, ..call })).collect())
    }

    /// The place of an issue in the checked value. `path` is what the hook gave: it starts at the value of the call,
    /// and it can have the names of the fields.
    pub fn place(&self, call: &HookCall, path: Vec<PathPart>) -> Vec<PathPart> {
        let mut at = self.hook(call).1.map_or(At::Type(call.id), |field| self.at(&field.ty));
        let mut value = Some(&call.value);
        let mut out = call.path.clone();
        for part in path {
            let mut part = part;
            (at, value) = match (&at, &mut part) {
                (At::Type(id), PathPart::Key(key)) => {
                    // A part that is not in the value has a name too, but it selects no member of a union.
                    let id = self.member_of(*id, value.unwrap_or(&Value::Null)).ok();
                    let field = id.and_then(|id| self.fields(id).iter().find(|field| field.name == *key || field.wire_name() == key));
                    let value = value.zip(field).and_then(|(value, field)| match value {
                        Value::Object(entries) => entries.iter().find(|(name, _)| *name == field.name).map(|(_, value)| value),
                        _ => None,
                    });
                    if let Some(field) = field {
                        *key = field.wire_name().into();
                    }
                    (field.map_or(At::Unknown, |field| self.at(&field.ty)), value)
                }
                (At::List(ty), PathPart::Index(i)) => {
                    let item = match value {
                        Some(Value::List(items)) => items.get(*i),
                        _ => None,
                    };
                    (self.at(ty), item)
                }
                (At::Map(ty), PathPart::Key(key)) => {
                    let item = match value {
                        Some(Value::Object(entries)) => entries.iter().find(|(name, _)| name == key).map(|(_, value)| value),
                        _ => None,
                    };
                    (self.at(ty), item)
                }
                _ => (At::Unknown, None),
            };
            out.push(part);
        }
        out
    }

    fn at<'a>(&'a self, ty: &'a FieldType) -> At<'a> {
        match self.target(ty) {
            FieldType::Type(id) => At::Type(*id),
            FieldType::List(items) => At::List(&items.ty),
            FieldType::Map(items) => At::Map(&items.ty),
            FieldType::Scalar(_) | FieldType::Literal(_) => At::Unknown,
        }
    }
}

/// What the schema knows about a part of a value.
enum At<'a> {
    Type(TypeId),
    /// The type of its items.
    List(&'a FieldType),
    /// The type of its values.
    Map(&'a FieldType),
    Unknown,
}

impl<T> Hooked<T> {
    fn new(value: Option<Value>, issues: Vec<Issue>, calls: Vec<(usize, HookCall)>) -> Self {
        Hooked { value, issues: issues.into_iter(), calls: calls.into_iter().peekable(), taken: 0, found: vec![], places: vec![] }
    }

    /// The next call. A hook has no call when its value has an issue.
    pub fn next_call(&mut self) -> Option<HookCall> {
        while let Some((before, call)) = self.calls.next() {
            let more = before - self.taken;
            self.take(more);
            if self.is_full() {
                return None;
            }
            if !self.has_issue(&call) {
                return Some(call);
            }
        }
        None
    }

    fn take(&mut self, count: usize) {
        self.found.extend(self.issues.by_ref().take(count).map(Found::Core));
        self.taken += count;
    }

    fn is_full(&self) -> bool {
        self.found.len() >= MAX_ISSUES
    }

    /// Did a hook give an issue at this place or below it? The walk gives no call when the core has one there.
    fn has_issue(&self, call: &HookCall) -> bool {
        // The issues below the object are the last ones, because the calls in it come before its own calls.
        let object = &call.path[..call.object];
        self.places.iter().rev().take_while(|place| place.starts_with(object)).any(|place| place.starts_with(&call.path))
    }

    /// Add an issue of the last call, unless the result has [`MAX_ISSUES`] already. `place` comes from [`Schema::place`].
    pub fn add(&mut self, place: Vec<PathPart>, issue: T) {
        if !self.is_full() {
            self.places.push(place);
            self.found.push(Found::Hook(issue));
        }
    }

    /// The value, or everything that is wrong with it.
    pub fn finish(mut self) -> std::result::Result<Value, Vec<Found<T>>> {
        let room = MAX_ISSUES - self.found.len();
        self.take(room);
        match self.value {
            Some(value) if self.found.is_empty() => Ok(value),
            _ => Err(self.found),
        }
    }
}

/// The hooks of an object type in the order of their calls.
pub(crate) fn read(items: &[Item], shape: &Shape) -> Result<Vec<Hook>> {
    let owner = spread::name(items, shape.item);
    let mut out = vec![];
    for (i, part) in shape.fields.iter().enumerate() {
        let m = spread::member(items, part);
        for a in m.attrs.iter().filter(|a| a.name == "hook") {
            out.push(Hook { pos: a.pos, name: name(&format!("{owner}.{}", m.name), "@", a)?, field: Some(i) });
        }
    }
    for part in &shape.hooks {
        let a = spread::attribute(items, part);
        out.push(Hook { pos: a.pos, name: name(&format!("type {owner}"), "@@", a)?, field: None });
    }
    Ok(out)
}

fn name(owner: &str, sign: &str, a: &Attr) -> Result<String> {
    match (a.args.positional.as_slice(), a.args.named.as_slice()) {
        ([(_, Written::Str(name))], []) if is_identifier(name) => Ok(name.clone()),
        _ => err(a.pos, format!("{owner}: `{sign}hook` takes the name of one function: `{sign}hook(\"allowedDomain\")`")),
    }
}

pub(crate) fn is_identifier(text: &str) -> bool {
    !text.starts_with(|c: char| c.is_ascii_digit()) && !text.is_empty() && text.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Find the types that have a hook in them or below them.
pub(crate) fn mark(types: &mut [TypeDecl]) {
    let mut found: HashSet<usize> = (0..types.len()).filter(|i| !types[*i].hooks.is_empty()).collect();
    loop {
        let reaches = |id: &TypeId| found.contains(&id.0);
        let leads = |ty: &FieldType| matches!(ty.in_lists(), FieldType::Type(id) if reaches(id));
        let more: Vec<_> = types.iter().enumerate().filter(|(i, t)| !found.contains(i) && match &t.kind {
            TypeKind::Object(fields) => fields.iter().any(|field| leads(&field.ty)),
            TypeKind::Named { ty, .. } => leads(ty),
            TypeKind::Union { members, .. } => members.iter().any(reaches),
            _ => false,
        }).map(|(i, _)| i).collect();
        if more.is_empty() {
            break;
        }
        found.extend(more);
    }
    for i in found {
        types[i].reaches_hooks = true;
    }
}

#[cfg(test)]
mod tests;
