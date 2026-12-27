//! The check of one value against one type.

use std::borrow::Cow;

use chrono::{DateTime, Utc};

use crate::rules::{Layers, ENTRY, ITEM};
use crate::{scalar, Code, Extra, Field, FieldType, HookCall, Issue, Items, Mode, PathPart, Scalar, Schema, Tree, TypeDecl, TypeId, TypeKind, Value};

/// The most levels of objects and lists in a checked value. The checked value itself is level 1.
/// The limit covers a key that the type does not have, and the content of a `Json` field.
pub const MAX_DEPTH: usize = 128;

/// The most values in an object of a host. The host stops there, while it builds a [`Tree`].
/// The arguments of all hooks of one check have the same limit: a host builds each of them, and one value can be in many.
pub const MAX_VALUES: usize = 10_000_000;

/// The most issues in one result. The check stops there.
pub const MAX_ISSUES: usize = 1_000;

/// How to check a value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Check only types, `null`, required and extra keys, and unions. Skip the rules of the fields, `@trim`, `@lower`, the checks and the hooks.
    pub shape_only: bool,
    /// The mode of each type, in place of `@@mode` and of the default of the schema.
    pub mode: Option<Mode>,
}

impl Schema {
    /// The value of the type `id` that `input` holds, or everything that is wrong with it in the order of the type.
    /// It leaves the hooks out.
    pub fn check(&self, id: TypeId, input: Tree, options: Options) -> Result<Value, Vec<Issue>> {
        self.check_at(id, input, options, Utc::now())
    }

    /// [`Schema::check`] with the time that `now()` gives.
    pub fn check_at(&self, id: TypeId, input: Tree, options: Options, now: DateTime<Utc>) -> Result<Value, Vec<Issue>> {
        self.walk(id, input, options, now, None)
    }

    pub(crate) fn walk(&self, id: TypeId, input: Tree, options: Options, now: DateTime<Utc>, calls: Option<&mut Calls>) -> Result<Value, Vec<Issue>> {
        if input.is_deeper(MAX_DEPTH) {
            input.dismantle();
            return Err(vec![Issue::depth()]);
        }
        let mut walker = Walker { schema: self, options, now: scalar::cut(now), mode: options.mode.unwrap_or(self.mode), path: vec![], issues: vec![], built: 0, calls };
        let value = if input.is_null() { walker.wrong(Issue::null_not_allowed()) } else { walker.declared(id, input) };
        if let Some(i) = walker.issues.iter().position(|issue| issue.code == Code::Depth) {
            if let Some(calls) = walker.calls {
                *calls = Calls::default();
            }
            return Err(vec![walker.issues.swap_remove(i)]);
        }
        match value {
            Ok(value) if walker.issues.is_empty() => Ok(value),
            _ => Err(walker.issues),
        }
    }
}

/// The calls of the hooks.
#[derive(Default)]
pub(crate) struct Calls {
    /// Each call with the count of issues before it.
    pub list: Vec<(usize, HookCall)>,
    /// The count of values in all arguments.
    pub values: usize,
}

/// Why a part has no value. Its issues are already in the list.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fault {
    /// Only a part below it is wrong, so its own rules can run.
    Below,
    /// It does not have its type.
    Here,
}

type Checked = Result<Value, Fault>;

enum Step<'a> {
    Key(Cow<'a, str>),
    Index(usize),
}

impl Step<'_> {
    fn part(&self) -> PathPart {
        match self {
            Step::Key(key) => PathPart::Key(key.to_string()),
            Step::Index(i) => PathPart::Index(*i),
        }
    }
}

/// The walk through one value.
struct Walker<'a, 'c> {
    schema: &'a Schema,
    options: Options,
    now: DateTime<Utc>,
    /// The mode of the object around the current part.
    mode: Mode,
    path: Vec<Step<'a>>,
    issues: Vec<Issue>,
    /// The count of values up to here.
    built: usize,
    calls: Option<&'c mut Calls>,
}

impl<'a> Walker<'a, '_> {
    fn report(&mut self, mut issue: Issue) {
        if self.is_full() {
            return;
        }
        issue.path.splice(..0, self.path.iter().map(Step::part));
        self.issues.push(issue);
    }

    /// Record the call of a hook at the current place. `size` is the count of values in `value`.
    fn call(&mut self, id: TypeId, hook: usize, object: usize, value: Value, size: usize) {
        let path = self.path.iter().map(Step::part).collect();
        if let Some(calls) = &mut self.calls {
            calls.values = calls.values.saturating_add(size);
            calls.list.push((self.issues.len(), HookCall::new(path, object, id, hook, value)));
        }
    }

    fn is_full(&self) -> bool {
        self.issues.len() >= MAX_ISSUES
    }

    fn wrong(&mut self, issue: Issue) -> Checked {
        self.report(issue);
        Err(Fault::Here)
    }

    fn at<T>(&mut self, step: Step<'a>, part: impl FnOnce(&mut Self) -> T) -> T {
        self.path.push(step);
        let out = part(self);
        self.path.pop();
        out
    }

    fn declared(&mut self, id: TypeId, input: Tree) -> Checked {
        let target = self.schema.get(id);
        match &target.kind {
            TypeKind::Object(fields) => self.object(id, target, fields, input),
            TypeKind::Enum(accepted) | TypeKind::Literals(accepted) => self.one_of(accepted, input),
            TypeKind::Union { .. } => {
                let Tree::Object(keys) = &input else { return self.wrong(Issue::object()) };
                match self.schema.member(id, |d| keys.iter().rev().find(|(key, _)| *key == d.key).and_then(|(_, item)| item.as_text())) {
                    Ok(member) => self.declared(member, input),
                    Err(issue) => self.wrong(issue),
                }
            }
            TypeKind::Named { ty, rules } => {
                let (ty, layers) = Layers::new(self.schema, rules, ty);
                self.typed(ty, &layers, input)
            }
        }
    }

    fn one_of(&mut self, accepted: &[String], input: Tree) -> Checked {
        self.built += 1;
        match input {
            Tree::Text(text) | Tree::Scalar(Value::String(text)) if accepted.contains(&text) => Ok(Value::String(text)),
            _ => self.wrong(Issue::not_one_of(Code::NotAccepted, accepted)),
        }
    }

    fn object(&mut self, id: TypeId, target: &'a TypeDecl, fields: &'a [Field], input: Tree) -> Checked {
        let around = self.mode;
        self.mode = self.options.mode.or(target.mode).unwrap_or(around);
        let value = self.fields(id, target, fields, input);
        self.mode = around;
        value
    }

    fn fields(&mut self, id: TypeId, target: &'a TypeDecl, fields: &'a [Field], input: Tree) -> Checked {
        let Tree::Object(keys) = input else { return self.wrong(Issue::object()) };
        let (issues_before, built_before) = (self.issues.len(), self.built);
        self.built += 1;
        let mut inputs: Vec<Option<Tree>> = fields.iter().map(|_| None).collect();
        let on_extra = self.schema.extra_of(target);
        // `None` for a key that is an issue.
        let mut extra = vec![];
        for (key, item) in keys {
            match fields.iter().position(|field| field.wire_name() == key) {
                Some(i) => inputs[i] = Some(item),
                // A key with the name of an aliased field has no place in the value, so its item would be lost.
                None if fields.iter().any(|field| field.name == key) => extra.push((key, None)),
                None if on_extra == Extra::Allow => extra.push((key, Some(item))),
                None if on_extra == Extra::Forbid && !self.options.shape_only => extra.push((key, None)),
                None => {}
            }
        }
        // `None` for a field with an issue, at the field or below it.
        let mut values = Vec::with_capacity(fields.len());
        let mut absent = vec![false; fields.len()];
        // The count of values in each field that the input has.
        let mut sizes = vec![None; fields.len()];
        for (i, (field, input)) in fields.iter().zip(inputs).enumerate() {
            if self.is_full() {
                return Err(Fault::Here);
            }
            if input.is_none() && field.optional {
                absent[i] = true;
                // A check reads it as null.
                values.push(Some(Value::Null));
                continue;
            }
            let (before, built, given) = (self.issues.len(), self.built, input.is_some());
            let value = self.at(Step::Key(field.wire_name().into()), |c| c.field(field, input));
            sizes[i] = given.then_some(self.built - built);
            values.push(value.ok().filter(|_| self.issues.len() == before));
        }
        let mut kept = vec![];
        for (key, item) in extra {
            if self.is_full() {
                return Err(Fault::Here);
            }
            let value = self.at(Step::Key(key.clone().into()), |c| match item {
                Some(Tree::Null) => {
                    c.built += 1;
                    Ok(Value::Null)
                }
                Some(item) => c.single(&FieldType::Scalar(Scalar::Json), item),
                None => c.wrong(Issue::extra()),
            });
            kept.push(value.ok().map(|value| (key, value)));
        }
        // The fields whose `@check` failed.
        let mut failed = vec![];
        if !self.options.shape_only {
            for check in &target.checks {
                if check.can_run(&values) && !check.passes(&values, self.now) {
                    match check.field {
                        Some(i) => {
                            failed.push(i);
                            self.at(Step::Key(fields[i].wire_name().into()), |c| c.report(Issue::check(check)));
                        }
                        None => self.report(Issue::check(check)),
                    }
                }
            }
        }
        let hooks = if self.options.shape_only || self.calls.is_none() { &[] } else { target.hooks.as_slice() };
        let place = self.path.len();
        for (hook, i) in hooks.iter().enumerate().filter_map(|(hook, h)| Some((hook, h.field?))) {
            // A default is the text of the author, so its hook has nothing to check.
            let Some(size) = sizes[i] else { continue };
            if let Some(value) = values[i].as_ref().filter(|value| **value != Value::Null && !failed.contains(&i)) {
                self.at(Step::Key(fields[i].wire_name().into()), |c| c.call(id, hook, place, value.clone(), size));
            }
        }
        let present = fields.iter().zip(values).zip(absent).filter(|(_, absent)| !absent);
        let out: Option<Vec<_>> = present.map(|((field, value), _)| Some((field.name.clone(), value?))).chain(kept).collect();
        let value = out.map(|keys| Value::Object(keys.into())).ok_or(Fault::Below)?;
        if self.issues.len() == issues_before {
            for (hook, _) in hooks.iter().enumerate().filter(|(_, h)| h.field.is_none()) {
                self.call(id, hook, place, value.clone(), self.built - built_before);
            }
        }
        Ok(value)
    }

    fn field(&mut self, field: &'a Field, input: Option<Tree>) -> Checked {
        let input = match (input, &field.default) {
            (Some(input), _) => input,
            // Each part of the path is one level, and a default list or map is one more.
            (None, Some(_)) if self.path.len() >= MAX_DEPTH && self.schema.target(&field.ty).items().is_some() => {
                self.issues.push(Issue::depth());
                return Err(Fault::Here);
            }
            // The build of the schema ran the rules on a default.
            (None, Some(default)) => {
                let value = default.value(self.now);
                self.built += size(&value);
                return Ok(value);
            }
            (None, None) => return self.wrong(Issue::required()),
        };
        if input.is_null() {
            self.built += 1;
            return if field.nullable { Ok(Value::Null) } else { self.wrong(Issue::null_not_allowed()) };
        }
        let (ty, layers) = Layers::new(self.schema, &field.rules, &field.ty);
        self.typed(ty, &layers, input)
    }

    /// A value that is not `null`. `ty` is behind its names, and `layers` has their rules.
    fn typed(&mut self, ty: &'a FieldType, layers: &Layers<'a>, input: Tree) -> Checked {
        if let Some(items) = ty.items() {
            return self.many(ty, items, layers, input);
        }
        let mut value = self.single(ty, input)?;
        if !self.options.shape_only {
            value = layers.clean(value);
            layers.of_value(&value).into_iter().for_each(|issue| self.report(issue));
        }
        Ok(value)
    }

    /// A list or a map. `ty` is one of them, and `items` is what it holds.
    fn many(&mut self, ty: &'a FieldType, items: &'a Items, layers: &Layers<'a>, input: Tree) -> Checked {
        let (keys, inputs): (Option<Vec<String>>, Vec<Tree>) = match (ty, input) {
            (FieldType::List(_), Tree::List(inputs)) => (None, inputs),
            (FieldType::Map(_), Tree::Object(entries)) => {
                let (keys, inputs) = entries.into_iter().unzip();
                (Some(keys), inputs)
            }
            (FieldType::Map(_), _) => return self.wrong(Issue::object()),
            _ => return self.wrong(Issue::list()),
        };
        let count = inputs.len();
        self.built += 1;
        if !self.options.shape_only {
            layers.of_count(count, if keys.is_some() { ENTRY } else { ITEM }).into_iter().for_each(|issue| self.report(issue));
            // The input gives the count, so it must not give the work too.
            if layers.is_above(count) {
                return Err(Fault::Here);
            }
        }
        let step = |i: usize| keys.as_ref().map_or(Step::Index(i), |keys| Step::Key(keys[i].clone().into()));
        let (ty, layers) = layers.items(self.schema, &items.ty);
        let mut out = Vec::with_capacity(count);
        let mut fault = None;
        for (i, input) in inputs.into_iter().enumerate() {
            if self.is_full() {
                return Err(Fault::Here);
            }
            let item = self.at(step(i), |c| match ty.items() {
                _ if input.is_null() && items.nullable => {
                    c.built += 1;
                    Ok(Value::Null)
                }
                _ if input.is_null() => c.wrong(Issue::null_not_allowed()),
                Some(items) => c.many(ty, items, &layers, input),
                None => c.single(ty, input),
            });
            match item {
                Ok(value) => out.push(value),
                Err(found) => fault = fault.max(Some(found)),
            }
        }
        // The items of an inner list or map have their rules already.
        let is_innermost = ty.items().is_none();
        if is_innermost && !self.options.shape_only && fault != Some(Fault::Here) {
            out = out.into_iter().map(|item| layers.clean(item)).collect();
            for (i, value) in out.iter().enumerate() {
                if self.is_full() {
                    return Err(Fault::Here);
                }
                let issues = layers.of_value(value);
                if !issues.is_empty() {
                    self.at(step(i), |c| issues.into_iter().for_each(|issue| c.report(issue)));
                }
            }
        }
        if let Some(fault) = fault {
            return Err(fault);
        }
        Ok(match keys {
            Some(keys) => Value::Object(keys.into_iter().zip(out).collect::<Vec<_>>().into()),
            None => Value::List(out.into()),
        })
    }

    /// A value that is not a list or a map, before its rules.
    fn single(&mut self, ty: &'a FieldType, input: Tree) -> Checked {
        match ty {
            FieldType::Scalar(scalar) => match scalar::read(*scalar, input, self.mode) {
                Some(value) => {
                    self.built += size(&value);
                    Ok(value)
                }
                None => self.wrong(Issue::scalar(*scalar)),
            },
            FieldType::Literal(text) => self.one_of(std::slice::from_ref(text), input),
            FieldType::Type(id) => self.declared(*id, input),
            FieldType::List(_) | FieldType::Map(_) => unreachable!("`typed` and `many` read them"),
        }
    }
}

/// The count of values in a scalar or in a default.
pub(crate) fn size(value: &Value) -> usize {
    match value {
        Value::Json(tree) => tree.size(),
        Value::List(items) => 1 + items.iter().map(size).sum::<usize>(),
        Value::Object(keys) => 1 + keys.iter().map(|(_, item)| size(item)).sum::<usize>(),
        _ => 1,
    }
}

#[cfg(test)]
mod tests;
