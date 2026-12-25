//! The check of one JSON value against one type.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::Value as Json;

use crate::{scalar, Code, Extra, Field, FieldType, Issue, Mode, PathPart, Schema, TypeDecl, TypeId, TypeKind, Value};

/// The most levels of objects and lists in a checked value. The checked value itself is level 1.
/// The limit covers a key that the type does not have, and the content of a `Json` field.
pub const MAX_DEPTH: usize = 128;

/// How to check a value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Check only types, `null`, required and extra keys, and unions. Skip the rules of the fields, `@trim`, `@lower` and the checks.
    pub shape_only: bool,
    /// The mode of each type, in place of `@@mode` and of the default of the schema.
    pub mode: Option<Mode>,
}

impl Schema {
    /// The value of the type `id` that `input` holds, or everything that is wrong with it in the order of the type.
    pub fn check(&self, id: TypeId, input: Json, options: Options) -> Result<Value, Vec<Issue>> {
        self.check_at(id, input, options, Utc::now())
    }

    pub(crate) fn check_at(&self, id: TypeId, input: Json, options: Options, now: DateTime<Utc>) -> Result<Value, Vec<Issue>> {
        if is_deeper(&input, MAX_DEPTH) {
            dismantle(input);
            return Err(vec![Issue::depth(MAX_DEPTH)]);
        }
        let mut walker = Walker { schema: self, options, now: scalar::cut(now), mode: options.mode.unwrap_or(self.mode), path: vec![], issues: vec![] };
        let value = if input.is_null() { walker.wrong(Issue::null_not_allowed()) } else { walker.declared(id, input) };
        match value {
            Ok(value) if walker.issues.is_empty() => Ok(value),
            _ => Err(walker.issues),
        }
    }
}

/// True when `value` has more than `levels` levels of objects and lists. It goes no deeper than that.
fn is_deeper(value: &Json, levels: usize) -> bool {
    match value {
        Json::Array(items) => levels == 0 || items.iter().any(|item| is_deeper(item, levels - 1)),
        Json::Object(keys) => levels == 0 || keys.values().any(|item| is_deeper(item, levels - 1)),
        _ => false,
    }
}

/// Drop a value of any depth; the drop of `serde_json` is recursive and can use up the stack.
fn dismantle(value: Json) {
    let mut rest = vec![value];
    while let Some(value) = rest.pop() {
        match value {
            Json::Array(items) => rest.extend(items),
            Json::Object(keys) => rest.extend(keys.into_iter().map(|(_, item)| item)),
            _ => {}
        }
    }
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

#[derive(Clone, Copy)]
enum Step<'a> {
    Key(&'a str),
    Index(usize),
}

/// The walk through one value.
struct Walker<'a> {
    schema: &'a Schema,
    options: Options,
    now: DateTime<Utc>,
    /// The mode of the object around the current part.
    mode: Mode,
    path: Vec<Step<'a>>,
    issues: Vec<Issue>,
}

impl<'a> Walker<'a> {
    fn report(&mut self, mut issue: Issue) {
        issue.path = self.path.iter().map(|step| match step {
            Step::Key(key) => PathPart::Key((*key).into()),
            Step::Index(i) => PathPart::Index(*i),
        }).collect();
        self.issues.push(issue);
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

    fn declared(&mut self, id: TypeId, input: Json) -> Checked {
        let target = self.schema.get(id);
        match &target.kind {
            TypeKind::Object(fields) => self.object(target, fields, input),
            TypeKind::Enum(accepted) | TypeKind::Literals(accepted) => self.one_of(accepted, input),
            TypeKind::Union { members, discriminator } => {
                let Json::Object(keys) = &input else { return self.wrong(Issue::object()) };
                let Some(d) = discriminator else { return self.declared(members[0], input) };
                let found = keys.get(&d.key).and_then(Json::as_str).and_then(|text| d.literals.iter().position(|l| l == text));
                match found {
                    Some(i) => self.declared(members[i], input),
                    None => self.at(Step::Key(&d.key), |c| c.wrong(Issue::not_one_of(Code::Discriminator, &d.literals))),
                }
            }
        }
    }

    fn one_of(&mut self, accepted: &[String], input: Json) -> Checked {
        match input {
            Json::String(text) if accepted.contains(&text) => Ok(Value::String(text)),
            _ => self.wrong(Issue::not_one_of(Code::NotAccepted, accepted)),
        }
    }

    fn object(&mut self, target: &'a TypeDecl, fields: &'a [Field], input: Json) -> Checked {
        let around = self.mode;
        self.mode = self.options.mode.or(target.mode).unwrap_or(around);
        let value = self.fields(target, fields, input);
        self.mode = around;
        value
    }

    fn fields(&mut self, target: &'a TypeDecl, fields: &'a [Field], input: Json) -> Checked {
        let Json::Object(mut keys) = input else { return self.wrong(Issue::object()) };
        // `None` for a field with an issue, at the field or below it.
        let mut values = Vec::with_capacity(fields.len());
        let mut absent = vec![false; fields.len()];
        let mut found = 0;
        for (i, field) in fields.iter().enumerate() {
            let input = keys.get_mut(field.wire_name()).map(Json::take);
            found += usize::from(input.is_some());
            if input.is_none() && field.optional {
                absent[i] = true;
                // A check reads it as null.
                values.push(Some(Value::Null));
                continue;
            }
            let before = self.issues.len();
            let value = self.at(Step::Key(field.wire_name()), |c| c.field(field, input));
            values.push(value.ok().filter(|_| self.issues.len() == before));
        }
        if target.extra == Extra::Forbid && keys.len() > found {
            let known: HashSet<_> = fields.iter().map(Field::wire_name).collect();
            for (key, _) in keys.into_iter().filter(|(key, _)| !known.contains(key.as_str())) {
                self.report(Issue::extra());
                self.issues.last_mut().expect("`report` adds an issue").path.push(PathPart::Key(key));
            }
        }
        if !self.options.shape_only {
            for check in &target.checks {
                if check.can_run(&values) && !check.passes(&values, self.now) {
                    match check.field {
                        Some(i) => self.at(Step::Key(fields[i].wire_name()), |c| c.report(Issue::check(check))),
                        None => self.report(Issue::check(check)),
                    }
                }
            }
        }
        let present = fields.iter().zip(values).zip(absent).filter(|(_, absent)| !absent);
        let out: Option<Vec<_>> = present.map(|((field, value), _)| Some((field.name.clone(), value?))).collect();
        out.map(Value::Object).ok_or(Fault::Below)
    }

    fn field(&mut self, field: &'a Field, input: Option<Json>) -> Checked {
        let input = match (input, &field.default) {
            (Some(input), _) => input,
            // The build of the schema ran the rules on a default.
            (None, Some(default)) => return Ok(default.value(self.now)),
            (None, None) => return self.wrong(Issue::required()),
        };
        if input.is_null() {
            return if field.nullable { Ok(Value::Null) } else { self.wrong(Issue::null_not_allowed()) };
        }
        if field.list {
            return self.list(field, input);
        }
        let mut value = self.item(&field.ty, input)?;
        if !self.options.shape_only {
            value = field.rules.clean(value);
            field.rules.of_value(&value).into_iter().for_each(|issue| self.report(issue));
        }
        Ok(value)
    }

    fn list(&mut self, field: &'a Field, input: Json) -> Checked {
        let Json::Array(items) = input else { return self.wrong(Issue::list()) };
        let count = items.len();
        let mut out = Vec::with_capacity(count);
        let mut fault = None;
        for (i, item) in items.into_iter().enumerate() {
            let item = self.at(Step::Index(i), |c| if item.is_null() { c.wrong(Issue::null_not_allowed()) } else { c.item(&field.ty, item) });
            match item {
                Ok(value) => out.push(value),
                Err(found) => fault = fault.max(Some(found)),
            }
        }
        if !self.options.shape_only && fault != Some(Fault::Here) {
            out = out.into_iter().map(|item| field.rules.clean(item)).collect();
            field.rules.of_count(count).into_iter().for_each(|issue| self.report(issue));
            for (i, value) in out.iter().enumerate() {
                let issues = field.rules.of_item(value);
                self.at(Step::Index(i), |c| issues.into_iter().for_each(|issue| c.report(issue)));
            }
        }
        fault.map_or(Ok(Value::List(out)), Err)
    }

    fn item(&mut self, ty: &'a FieldType, input: Json) -> Checked {
        match ty {
            FieldType::Scalar(scalar) => match scalar::read(*scalar, input, self.mode) {
                Some(value) => Ok(value),
                None => self.wrong(Issue::scalar(*scalar)),
            },
            FieldType::Literal(text) => self.one_of(std::slice::from_ref(text), input),
            FieldType::Type(id) => self.declared(*id, input),
        }
    }
}

#[cfg(test)]
mod tests;
