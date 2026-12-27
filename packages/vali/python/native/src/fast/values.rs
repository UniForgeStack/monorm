//! From the objects that the fast path made to what the checks and the hooks read: [`Value`]s and copies.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

use vali::host::Budget;
use vali::{HookCall, PathPart, Value};

use super::class::instance;
use super::objects::{each_made, float, pair, scalar, text, whole};
use super::{kept, taken, Call, Kind, Plan, Shape};
use crate::{input, Schema};

/// What a hook of the fast path gets.
pub(crate) struct Argument {
    /// The hook can change it: it is a copy, or a scalar.
    pub object: Py<PyAny>,
    /// The part of the result with the same value.
    source: Py<PyAny>,
}

impl Argument {
    /// The value comes from the result, because the hook can change its own copy.
    /// Only a hook that finds the result with `gc` can change it: then the place can be different, or there is no value.
    pub fn value(&self, host: &Schema, py: Python, call: &HookCall) -> PyResult<Option<Value>> {
        let Some(plan) = host.plans.objects.iter().find(|plan| plan.id == call.id) else { return Ok(None) };
        let source = self.source.bind(py);
        let value = match host.schema.hooks(call.id)[call.hook].field {
            Some(i) => full(host, &plan.slots[i].shape, source),
            None => object(host, plan, source),
        };
        taken(py, value)
    }
}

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

/// The calls of the hooks in a value, in the order of the full check, and the argument of each call.
pub(super) fn calls(host: &Schema, call: &Call, shape: &Shape, made: &Bound<PyAny>) -> Option<(Vec<HookCall>, Vec<Argument>)> {
    let mut calls = Calls { host, call, path: vec![], out: vec![], arguments: vec![], budget: Budget::default() };
    calls.within(shape, made)?;
    Some((calls.out, calls.arguments))
}

struct Calls<'a> {
    host: &'a Schema,
    call: &'a Call<'a>,
    path: Vec<PathPart>,
    out: Vec<HookCall>,
    arguments: Vec<Argument>,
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
            let object = self.copy(&slot.shape, &item)?;
            let mut path = Vec::with_capacity(place + 1);
            path.extend_from_slice(&self.path);
            path.push(PathPart::Key(host.schema.fields(plan.id)[i].wire_name().to_owned()));
            self.push(HookCall::new(path, place, plan.id, hook, Value::Null), object, item);
        }
        for (hook, _) in hooks.iter().enumerate().filter(|(_, h)| h.field.is_none()) {
            let object = self.copy_object(plan, instance)?;
            self.push(HookCall::new(self.path.clone(), place, plan.id, hook, Value::Null), object, instance.clone());
        }
        Some(())
    }

    fn push(&mut self, call: HookCall, object: Bound<PyAny>, source: Bound<PyAny>) {
        self.out.push(call);
        self.arguments.push(Argument { object: object.unbind(), source: source.unbind() });
    }

    /// A copy that shares only what cannot change. The rules are not for it: the value is correct.
    /// The budget counts one for each scalar, object, list and map, also inside a `Json`.
    fn copy<'py>(&self, shape: &Shape, item: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
        if !item.is_none() {
            match &shape.kind {
                Kind::Json => return self.copy_json(item),
                Kind::Object(plan) => return self.copy_object(&self.host.plans.objects[*plan], item),
                Kind::Union(union) => return self.copy_object(&self.host.plans.objects[union.of(self.host, item)?], item),
                Kind::List(of) => return self.copy_list(item, |item| self.copy(of, item)),
                Kind::Map(of) => return self.copy_map(item, |item| self.copy(of, item)),
                _ => {}
            }
        }
        self.budget.take(1).ok()?;
        Some(item.clone())
    }

    fn copy_object<'py>(&self, plan: &Plan, from: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
        self.budget.take(1).ok()?;
        let made = instance(plan.known.class(from.py()))?;
        for slot in &plan.slots {
            let item = slot.of(from)?;
            made.fill(slot.offset, if slot.is_unset(self.host, &item) { item } else { self.copy(&slot.shape, &item)? });
        }
        if let (Some(offset), Some(extra)) = (plan.extra, plan.extra_of(from)?) {
            made.fill(offset, self.copy_items(&extra, |item| self.copy_json(item))?);
        }
        Some(made.into_object())
    }

    fn copy_list<'py>(&self, from: &Bound<'py, PyAny>, copy: impl Fn(&Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>>) -> Option<Bound<'py, PyAny>> {
        self.budget.take(1).ok()?;
        let mut out = Vec::with_capacity(from.cast_exact::<PyList>().ok()?.len());
        each_made(from, |_, item| {
            out.push(copy(item)?);
            Some(())
        })?;
        Some(PyList::new(from.py(), out).ok()?.into_any())
    }

    fn copy_map<'py>(&self, from: &Bound<'py, PyAny>, copy: impl Fn(&Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>>) -> Option<Bound<'py, PyAny>> {
        self.budget.take(1).ok()?;
        self.copy_items(from.cast_exact().ok()?, copy)
    }

    fn copy_items<'py>(&self, from: &Bound<'py, PyDict>, copy: impl Fn(&Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>>) -> Option<Bound<'py, PyAny>> {
        let (out, mut place) = (PyDict::new(from.py()), 0);
        while let Some((key, item)) = pair(from, &mut place) {
            out.set_item(key, copy(&item)?).ok()?;
        }
        Some(out.into_any())
    }

    fn copy_json<'py>(&self, from: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
        if from.is_exact_instance_of::<PyDict>() {
            return self.copy_map(from, |item| self.copy_json(item));
        }
        if from.is_exact_instance_of::<PyList>() {
            return self.copy_list(from, |item| self.copy_json(item));
        }
        self.budget.take(1).ok()?;
        Some(from.clone())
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

/// The value that a hook got.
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
