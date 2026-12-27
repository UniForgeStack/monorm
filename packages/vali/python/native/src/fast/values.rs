//! From the objects that the fast path made to the [`Value`]s that the checks and the hooks read.

use pyo3::prelude::*;
use pyo3::types::PyDict;

use vali::host::Budget;
use vali::{HookCall, PathPart, Value};

use super::objects::{each_made, float, pair, scalar, text, whole};
use super::{kept, Call, Kind, Plan, Shape};
use crate::{input, Schema};

type Arguments = Vec<Option<Py<PyAny>>>;

/// Does an instance with all its slots pass the checks of its type?
pub(super) fn passes(host: &Schema, call: &Call, plan: &Plan, uses: &[usize], instance: &Bound<PyAny>) -> Option<bool> {
    let mut values = vec![None; plan.slots.len()];
    for i in uses {
        let slot = &plan.slots[*i];
        let item = slot.of(instance)?;
        values[*i] = Some(if slot.is_unset(host, &item) { Value::Null } else { plain(host, &slot.shape, &item)? });
    }
    Some(host.schema.passes_checks(plan.id, &values, call.now.at()))
}

/// The calls of the hooks in a value, in the order of the full check, and the argument of each call with a scalar.
pub(super) fn calls(host: &Schema, call: &Call, shape: &Shape, made: &Bound<PyAny>) -> Option<(Vec<HookCall>, Arguments)> {
    let mut calls = Calls { host, call, path: vec![], out: vec![], arguments: vec![], budget: Budget::default() };
    calls.within(shape, made)?;
    Some((calls.out, calls.arguments))
}

struct Calls<'a> {
    host: &'a Schema,
    call: &'a Call<'a>,
    path: Vec<PathPart>,
    out: Vec<HookCall>,
    arguments: Arguments,
    /// The copies of nested values can be many more than the values.
    budget: Budget,
}

impl Calls<'_> {
    fn within(&mut self, shape: &Shape, item: &Bound<PyAny>) -> Option<()> {
        if item.is_none() || !self.reaches(shape) {
            return Some(());
        }
        match &shape.kind {
            Kind::Object(plan) => self.object(&self.host.plans.objects[*plan], item),
            Kind::Union(union) => self.object(&self.host.plans.objects[union.of(self.host, item)?], item),
            Kind::List(of) => each_made(item, |i, item| self.at(PathPart::Index(i), |c| c.within(of, item))),
            Kind::Map(of) => {
                let (keys, mut place) = (item.cast_exact::<PyDict>().ok()?, 0);
                while let Some((key, item)) = pair(keys, &mut place) {
                    self.at(PathPart::Key(text(&key)?.to_owned()), |c| c.within(of, &item))?;
                }
                Some(())
            }
            _ => Some(()),
        }
    }

    fn reaches(&self, shape: &Shape) -> bool {
        let has_hooks = |plan: usize| self.host.schema.has_hooks(self.host.plans.objects[plan].id);
        match &shape.kind {
            Kind::Object(plan) => has_hooks(*plan),
            Kind::Union(union) => union.members.iter().any(|(_, plan)| has_hooks(*plan)),
            Kind::List(of) | Kind::Map(of) => self.reaches(of),
            _ => false,
        }
    }

    fn object(&mut self, plan: &Plan, instance: &Bound<PyAny>) -> Option<()> {
        let host = self.host;
        for (i, slot) in plan.slots.iter().enumerate() {
            let item = slot.of(instance)?;
            if !slot.is_unset(host, &item) && self.reaches(&slot.shape) {
                self.at(PathPart::Key(host.schema.fields(plan.id)[i].wire_name().to_owned()), |c| c.within(&slot.shape, &item))?;
            }
        }
        let hooks = host.schema.hooks(plan.id);
        let place = self.path.len();
        for (hook, i) in hooks.iter().enumerate().filter_map(|(hook, h)| Some((hook, h.field?))) {
            let slot = &plan.slots[i];
            let item = slot.of(instance)?;
            // A default is the text of the author, so its hook has nothing to check.
            let is_default = self.call.defaults.borrow().contains(&(instance.as_ptr() as usize, i));
            if item.is_none() || is_default || slot.is_unset(host, &item) {
                continue;
            }
            // A scalar cannot change, so the hook gets the object of the result.
            let is_scalar = slot.shape.kind.is_scalar();
            let value = if is_scalar { Value::Null } else { full(host, &slot.shape, &item)? };
            let mut path = Vec::with_capacity(place + 1);
            path.extend_from_slice(&self.path);
            path.push(PathPart::Key(host.schema.fields(plan.id)[i].wire_name().to_owned()));
            self.push(HookCall::new(path, place, plan.id, hook, value), is_scalar.then(|| item.unbind()))?;
        }
        for (hook, _) in hooks.iter().enumerate().filter(|(_, h)| h.field.is_none()) {
            self.push(HookCall::new(self.path.clone(), place, plan.id, hook, object(host, plan, instance)?), None)?;
        }
        Some(())
    }

    fn push(&mut self, call: HookCall, argument: Option<Py<PyAny>>) -> Option<()> {
        self.budget.take(call.size()).ok()?;
        self.out.push(call);
        self.arguments.push(argument);
        Some(())
    }

    fn at(&mut self, part: PathPart, inner: impl FnOnce(&mut Self) -> Option<()>) -> Option<()> {
        self.path.push(part);
        inner(self)?;
        self.path.pop();
        Some(())
    }
}

/// The value for a check. A check compares only scalars, and asks of any other value only whether it is null.
fn plain(host: &Schema, shape: &Shape, item: &Bound<PyAny>) -> Option<Value> {
    if item.is_none() {
        return Some(Value::Null);
    }
    match &shape.kind {
        Kind::Int => Some(Value::Int(whole(item)?.try_into().ok()?)),
        Kind::Float => float(item).map(Value::Float),
        Kind::Boolean => item.is_truthy().ok().map(Value::Boolean),
        Kind::String => text(item).map(|text| Value::String(text.to_owned())),
        Kind::Scalar(kind) => scalar(host, *kind, item),
        Kind::Texts(texts) => texts.iter().find(|text| item.is(&text.object)).map(|text| Value::String((*text.text).to_owned())),
        Kind::Json | Kind::Object(_) | Kind::Union(_) | Kind::List(_) | Kind::Map(_) => Some(Value::List(vec![].into())),
    }
}

/// The value for a hook.
fn full(host: &Schema, shape: &Shape, item: &Bound<PyAny>) -> Option<Value> {
    if item.is_none() {
        return Some(Value::Null);
    }
    match &shape.kind {
        Kind::Json => json(host, item),
        Kind::Object(plan) => object(host, &host.plans.objects[*plan], item),
        Kind::Union(union) => object(host, &host.plans.objects[union.of(host, item)?], item),
        Kind::List(of) => {
            let mut out = vec![];
            each_made(item, |_, item| {
                out.push(full(host, of, item)?);
                Some(())
            })?;
            Some(Value::List(out.into()))
        }
        Kind::Map(of) => entries(item, |item| full(host, of, item)).map(|keys| Value::Object(keys.into())),
        _ => plain(host, shape, item),
    }
}

fn object(host: &Schema, plan: &Plan, instance: &Bound<PyAny>) -> Option<Value> {
    let mut out = Vec::with_capacity(plan.slots.len());
    for (slot, field) in plan.slots.iter().zip(host.schema.fields(plan.id)) {
        let item = slot.of(instance)?;
        if !slot.is_unset(host, &item) {
            out.push((field.name.clone(), full(host, &slot.shape, &item)?));
        }
    }
    if let Some(extra) = plan.extra_of(instance)? {
        out.extend(entries(&extra, |item| if item.is_none() { Some(Value::Null) } else { json(host, item) })?);
    }
    Some(Value::Object(out.into()))
}

fn entries(keys: &Bound<PyAny>, value: impl Fn(&Bound<PyAny>) -> Option<Value>) -> Option<Vec<(String, Value)>> {
    let (keys, mut place) = (keys.cast_exact::<PyDict>().ok()?, 0);
    let mut out = Vec::with_capacity(keys.len());
    while let Some((key, item)) = pair(keys, &mut place) {
        out.push((text(&key)?.to_owned(), value(&item)?));
    }
    Some(out)
}

fn json(host: &Schema, item: &Bound<PyAny>) -> Option<Value> {
    kept(item.py(), input::json(host, item)).map(|tree| Value::Json(tree.into()))
}
