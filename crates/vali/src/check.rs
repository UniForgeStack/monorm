//! The check of one JSON value against one type.

use chrono::{DateTime, Utc};
use serde_json::Value as Json;

use crate::{expr, scalar, Code, Field, FieldType, Issue, PathPart, Schema, TypeId, TypeKind, Value};

/// The most levels of objects and lists in a checked value. The checked value itself is level 1.
/// The limit covers a key that the type does not have, and the content of a `Json` field.
pub const MAX_DEPTH: usize = 128;

/// How to check a value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Check only types, `null`, required keys and unions, and skip the rules of the fields and the checks.
    pub shape_only: bool,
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
        let mut walker = Walker { schema: self, options, now: scalar::cut(now), path: vec![], issues: vec![] };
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
            TypeKind::Object(fields) => self.object(fields, &target.checks, input),
            TypeKind::Enum(accepted) | TypeKind::Literals(accepted) => self.one_of(accepted, input),
            TypeKind::Union { members, discriminator } => {
                let Json::Object(keys) = &input else { return self.wrong(Issue::object()) };
                let Some(d) = discriminator else { return self.declared(members[0], input) };
                let found = keys.get(&d.field).and_then(Json::as_str).and_then(|text| d.literals.iter().position(|l| l == text));
                match found {
                    Some(i) => self.declared(members[i], input),
                    None => self.at(Step::Key(&d.field), |c| c.wrong(Issue::not_one_of(Code::Discriminator, &d.literals))),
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

    fn object(&mut self, fields: &'a [Field], checks: &'a [expr::Check], input: Json) -> Checked {
        let Json::Object(mut keys) = input else { return self.wrong(Issue::object()) };
        // `None` for a field with an issue, at the field or below it.
        let mut values = Vec::with_capacity(fields.len());
        for field in fields {
            let input = keys.remove(&field.name);
            let before = self.issues.len();
            let value = self.at(Step::Key(&field.name), |c| c.field(field, input));
            values.push(value.ok().filter(|_| self.issues.len() == before));
        }
        if !self.options.shape_only {
            for check in checks {
                if check.can_run(&values) && !check.passes(&values, self.now) {
                    match check.field {
                        Some(i) => self.at(Step::Key(&fields[i].name), |c| c.report(Issue::check(check))),
                        None => self.report(Issue::check(check)),
                    }
                }
            }
        }
        let out: Option<Vec<_>> = fields.iter().zip(values).map(|(field, value)| Some((field.name.clone(), value?))).collect();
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
            return if field.optional { Ok(Value::Null) } else { self.wrong(Issue::null_not_allowed()) };
        }
        if field.list {
            return self.list(field, input);
        }
        let value = self.item(&field.ty, input)?;
        if !self.options.shape_only {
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
            FieldType::Scalar(scalar) => match scalar::from_json(*scalar, input) {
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
