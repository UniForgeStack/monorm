//! Python objects to instances, to dicts and to JSON text.
//!
//! Only objects of the exact types of Python have a part here, because their C functions run no code of a user.
//! An allocation can start the garbage collector before Python 3.12, and that can run code. So each function holds a reference to the object that it reads.

use std::cell::RefCell;

use pyo3::ffi;
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDate, PyDateTime, PyDelta, PyDict, PyFloat, PyInt, PyList, PySet, PyString, PyTime, PyTuple, PyType, PyTzInfo, PyTzInfoAccess};

use vali::host::Budget;
use vali::shared::{from_text, from_whole, put_float, put_int, put_scalar, put_text, typed};
use vali::{Scalar, Tree, Value, MAX_DEPTH};

use super::bytes::{written, Parts};
use super::class::instance;
use super::{kept, scalars, Call, Kind, Plan, Shape, Slot, Text, Union};
use crate::same::is_same;
use crate::{input, output, Schema};

pub(super) fn parse<'py>(host: &Schema, shape: &Shape, class: Option<&Bound<'py, PyType>>, value: &Bound<'py, PyAny>, call: &Call) -> Option<Bound<'py, PyAny>> {
    let walk = Walk::<false>::new(host, Some(call));
    match (&shape.kind, class) {
        (Kind::Object(plan), Some(class)) => walk.instance(&host.plans.objects[*plan], class, value, MAX_DEPTH),
        (_, Some(_)) => None,
        _ => walk.read(shape, value, MAX_DEPTH),
    }
}

pub(super) fn dump<'py>(host: &Schema, shape: &Shape, value: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
    Walk::<true>::new(host, None).read(shape, value, MAX_DEPTH)
}

pub(super) fn dump_json<'py>(host: &Schema, shape: &Shape, value: &Bound<'py, PyAny>) -> Option<Bound<'py, PyBytes>> {
    written(value.py(), |out, parts| Walk::<true>::new(host, None).write(shape, value, MAX_DEPTH, out, parts))
}

/// With `DUMP`, the input has instances and the check is only of the types.
struct Walk<'a, 'py, const DUMP: bool> {
    host: &'a Schema,
    /// `None` with `DUMP`.
    call: Option<&'a Call<'a>>,
    budget: Budget,
    /// The items of the open lists.
    items: RefCell<Vec<Bound<'py, PyAny>>>,
}

/// `levels` is the count of nested levels that the value can have.
impl<'a, 'py, const DUMP: bool> Walk<'a, 'py, DUMP> {
    fn new(host: &'a Schema, call: Option<&'a Call<'a>>) -> Self {
        Walk { host, call, budget: Budget::default(), items: RefCell::default() }
    }

    fn read(&self, shape: &Shape, value: &Bound<'py, PyAny>, levels: usize) -> Option<Bound<'py, PyAny>> {
        let py = value.py();
        if value.is_none() {
            return shape.nullable.then(|| value.clone());
        }
        let layers = &shape.layers;
        match &shape.kind {
            Kind::Int => {
                let found = from_whole(Scalar::Int, whole(value)?)?;
                (DUMP || layers.holds_number(&found)).then(|| value.clone())
            }
            Kind::Float => {
                let n = float(value)?;
                let holds = DUMP || layers.holds_number(&Value::Float(n));
                holds.then(|| if value.is_exact_instance_of::<PyFloat>() { value.clone() } else { PyFloat::new(py, n).into_any() })
            }
            Kind::Boolean => value.is_exact_instance_of::<PyBool>().then(|| value.clone()),
            Kind::String => {
                let found = text(value)?;
                if DUMP {
                    return Some(value.clone());
                }
                if layers.cleans() {
                    let Value::String(cleaned) = layers.clean(Value::String(found.to_owned())) else { return None };
                    let holds = layers.holds_text(&cleaned, || cleaned.chars().count());
                    return holds.then(|| if cleaned == found { value.clone() } else { PyString::new(py, &cleaned).into_any() });
                }
                // SAFETY: `text` found that `value` is an exact `str`.
                let count = || unsafe { ffi::PyUnicode_GET_LENGTH(value.as_ptr()) } as usize;
                layers.holds_text(found, count).then(|| value.clone())
            }
            Kind::Json => self.json(value, levels),
            Kind::Scalar(scalar) => {
                if DUMP || layers.is_empty() {
                    if let Some(made) = scalars::read(self.host, *scalar, value) {
                        return Some(made);
                    }
                }
                let found = self::scalar(self.host, *scalar, value)?;
                if !DUMP && !layers.is_empty() {
                    if !layers.of_value(&found).is_empty() {
                        return None;
                    }
                    if !value.is_exact_instance_of::<PyString>() && kept(py, is_same(self.host, *scalar, value))? {
                        return Some(value.clone());
                    }
                }
                kept(py, output::scalar(self.host, py, &found))
            }
            Kind::Texts(texts) => {
                let found = member(texts, value)?;
                Some(if DUMP { found.plain.bind(py).clone().into_any() } else { found.object.bind(py).clone() })
            }
            Kind::Object(plan) => self.object(*plan, value, levels),
            Kind::Union(union) => self.object(self.member(union, value)?, value, levels),
            Kind::List(item) => {
                let made = self.list(value, levels, |value, levels| self.read(item, value, levels))?;
                (DUMP || layers.holds_count(made.len())).then(|| made.into_any())
            }
            Kind::Map(item) => {
                let made = self.map(value, levels, |value, levels| self.read(item, value, levels))?;
                (DUMP || layers.holds_count(made.len())).then(|| made.into_any())
            }
        }
    }

    fn object(&self, plan: usize, value: &Bound<'py, PyAny>, levels: usize) -> Option<Bound<'py, PyAny>> {
        let plan = &self.host.plans.objects[plan];
        if DUMP { self.dict(plan, value, levels) } else { self.instance(plan, plan.known.class(value.py()), value, levels) }
    }

    /// The plan for a value of a union. The slot of the discriminator checks the text again.
    fn member(&self, union: &Union, value: &Bound<'py, PyAny>) -> Option<usize> {
        let keys = match value.cast_exact::<PyDict>() {
            Ok(keys) if !DUMP => keys,
            _ => return union.of(self.host, value),
        };
        let (own, mut place) = (union.key.bind(value.py()), 0);
        while let Some((key, item)) = pair(keys, &mut place) {
            if key.is(own) || text(&key)? == own.to_str().ok()? {
                return union.named(text(&item)?);
            }
        }
        None
    }

    fn instance(&self, plan: &Plan, class: &Bound<'py, PyType>, value: &Bound<'py, PyAny>, levels: usize) -> Option<Bound<'py, PyAny>> {
        let levels = levels.checked_sub(1)?;
        if !plan.known.covers(class) {
            return None;
        }
        let Ok(value) = value.cast_exact::<PyDict>() else { return self.copy(plan, class, value, levels) };
        let count = value.len();
        self.budget.take(count).ok()?;
        let instance = instance(class)?;
        let extra = plan.new_extra(value.py());
        let (mut place, mut next, mut filled, mut seen) = (0, 0, 0, 0);
        while let Some((key, item)) = pair(value, &mut place) {
            seen += 1;
            let Some(found) = find(&plan.slots, next, &key)? else {
                if plan.forbids {
                    return None;
                }
                match &extra {
                    Some(extra) => extra.set_item(key, self.json(&item, levels)?).ok()?,
                    None => self.skip(&item, levels)?,
                }
                continue;
            };
            let slot = &plan.slots[found];
            next = found + 1;
            if !instance.fill(slot.offset, self.read(&slot.shape, &item, levels)?) {
                return None;
            }
            filled += 1;
        }
        if seen != count || value.len() != count {
            return None;
        }
        plan.finish(value.py(), self.host, self.call?, &instance, filled, extra, levels)?;
        Some(instance.into_object())
    }

    /// A new instance from an instance. `levels` is for the values of its fields.
    fn copy(&self, plan: &Plan, class: &Bound<'py, PyType>, value: &Bound<'py, PyAny>, levels: usize) -> Option<Bound<'py, PyAny>> {
        if !plan.known.covers(&value.get_type()) {
            return None;
        }
        self.budget.take(plan.slots.len()).ok()?;
        let instance = instance(class)?;
        let mut filled = 0;
        for slot in &plan.slots {
            let item = slot.of(value)?;
            if !slot.is_unset(self.host, &item) {
                instance.fill(slot.offset, self.read(&slot.shape, &item, levels)?);
                filled += 1;
            }
        }
        let extra = plan.new_extra(value.py());
        if let (Some(from), Some(extra)) = (plan.extra_of(value)?, &extra) {
            self.each_extra(plan, &from, levels, |key, item| extra.set_item(key, self.json(item, levels)?).ok())?;
        }
        plan.finish(value.py(), self.host, self.call?, &instance, filled, extra, levels)?;
        Some(instance.into_object())
    }

    /// The keys that an instance has in `extra`. They are at the level of its fields.
    fn each_extra(&self, plan: &Plan, extra: &Bound<'py, PyDict>, levels: usize, mut visit: impl FnMut(&Bound<'py, PyAny>, &Bound<'py, PyAny>) -> Option<()>) -> Option<()> {
        self.each_key(extra, levels + 1, |_, key, item, _| {
            // The key of a field is an issue here.
            if find(&plan.slots, 0, key)?.is_some() {
                return None;
            }
            visit(key, item)
        })
    }

    fn dict(&self, plan: &Plan, value: &Bound<'py, PyAny>, levels: usize) -> Option<Bound<'py, PyAny>> {
        let (py, levels) = (value.py(), levels.checked_sub(1)?);
        if !plan.known.covers(&value.get_type()) {
            return None;
        }
        self.budget.take(plan.slots.len()).ok()?;
        let out = PyDict::new(py);
        for slot in &plan.slots {
            let item = slot.of(value)?;
            if !slot.is_unset(self.host, &item) {
                out.set_item(slot.wire.bind(py), self.read(&slot.shape, &item, levels)?).ok()?;
            }
        }
        if let Some(extra) = plan.extra_of(value)? {
            self.each_extra(plan, &extra, levels, |key, item| out.set_item(key, self.json(item, levels)?).ok())?;
        }
        Some(out.into_any())
    }

    /// The list is made when all items exist, so no other code can see it half full.
    fn list(&self, value: &Bound<'py, PyAny>, levels: usize, item: impl Fn(&Bound<'py, PyAny>, usize) -> Option<Bound<'py, PyAny>>) -> Option<Bound<'py, PyList>> {
        let first = self.items.borrow().len();
        self.each_item(value, levels, |_, value, levels| {
            let made = item(value, levels)?;
            self.items.borrow_mut().push(made);
            Some(())
        })?;
        PyList::new(value.py(), self.items.borrow_mut().drain(first..)).ok()
    }

    fn map(&self, value: &Bound<'py, PyAny>, levels: usize, item: impl Fn(&Bound<'py, PyAny>, usize) -> Option<Bound<'py, PyAny>>) -> Option<Bound<'py, PyDict>> {
        let out = PyDict::new(value.py());
        self.each_key(value.cast_exact().ok()?, levels, |_, key, value, levels| out.set_item(key, item(value, levels)?).ok())?;
        Some(out)
    }

    /// A copy of a `Json` value.
    fn json(&self, value: &Bound<'py, PyAny>, levels: usize) -> Option<Bound<'py, PyAny>> {
        if is_leaf(value) || long(value).is_some() {
            return Some(value.clone());
        }
        if value.is_exact_instance_of::<PyDict>() {
            return self.map(value, levels, |value, levels| self.json(value, levels)).map(Bound::into_any);
        }
        self.list(value, levels, |value, levels| self.json(value, levels)).map(Bound::into_any)
    }

    /// The value of a key that the type does not have. The full check also reads it.
    fn skip(&self, value: &Bound<'py, PyAny>, levels: usize) -> Option<()> {
        if is_leaf(value) || self.is_foreign(value) {
            return Some(());
        }
        if let Ok(keys) = value.cast_exact::<PyDict>() {
            return self.each_key(keys, levels, |_, _, item, levels| self.skip(item, levels));
        }
        self.each_item(value, levels, |_, item, levels| self.skip(item, levels))
    }

    /// A value that is not JSON, of a class whose reading runs no code of a user.
    fn is_foreign(&self, value: &Bound<'py, PyAny>) -> bool {
        let (py, class) = (value.py(), value.get_type());
        if let Ok(at) = value.cast_exact::<PyDateTime>() {
            // Another class of zone can be code of a user.
            return at.get_tzinfo().is_none_or(|zone| PyTzInfo::utc(py).is_ok_and(|utc| zone.get_type().is(utc.get_type())));
        }
        if class.is(&self.host.uuid) {
            // The text of a `UUID` is code of Python, which raises an error for another number.
            return self.host.plans.uuid.as_ref().is_some_and(|uuid| uuid.int(value).is_some());
        }
        class.is(&self.host.decimal)
            || value.is_exact_instance_of::<PyString>()
            || value.is_exact_instance_of::<PyInt>()
            || value.is_exact_instance_of::<PyFloat>()
            || value.is_exact_instance_of::<PyDate>()
            || value.is_exact_instance_of::<PyTime>()
            || value.is_exact_instance_of::<PyDelta>()
            || value.is_exact_instance_of::<PyBytes>()
            || value.is_exact_instance_of::<PySet>()
    }

    fn each_key(&self, keys: &Bound<'py, PyDict>, levels: usize, mut visit: impl FnMut(usize, &Bound<'py, PyAny>, &Bound<'py, PyAny>, usize) -> Option<()>) -> Option<()> {
        let levels = levels.checked_sub(1)?;
        let count = keys.len();
        self.budget.take(count).ok()?;
        let (mut place, mut seen) = (0, 0);
        while let Some((key, item)) = pair(keys, &mut place) {
            text(&key)?;
            visit(seen, &key, &item, levels)?;
            seen += 1;
        }
        (seen == count && keys.len() == count).then_some(())
    }

    fn each_item(&self, value: &Bound<'py, PyAny>, levels: usize, mut visit: impl FnMut(usize, &Bound<'py, PyAny>, usize) -> Option<()>) -> Option<()> {
        let levels = levels.checked_sub(1)?;
        if let Ok(items) = value.cast_exact::<PyTuple>() {
            self.budget.take(items.len()).ok()?;
            return items.iter().enumerate().try_for_each(|(i, item)| visit(i, &item, levels));
        }
        let items = value.cast_exact::<PyList>().ok()?;
        let count = items.len();
        self.budget.take(count).ok()?;
        for i in 0..count {
            visit(i, &nth(items, i)?, levels)?;
        }
        (items.len() == count).then_some(())
    }

    fn write(&self, shape: &Shape, value: &Bound<'py, PyAny>, levels: usize, out: &mut Vec<u8>, parts: &RefCell<Parts<'py>>) -> Option<()> {
        if value.is_none() {
            out.extend_from_slice(b"null");
            return shape.nullable.then_some(());
        }
        match &shape.kind {
            Kind::Int => {
                let Value::Int(n) = from_whole(Scalar::Int, whole(value)?)? else { return None };
                put_int(out, n);
            }
            Kind::Float => put_float(out, float(value)?),
            Kind::Boolean => put_boolean(out, value.cast_exact::<PyBool>().ok()?.is_true()),
            Kind::String => put_text(out, text(value)?),
            Kind::Json => return self.write_json(value, levels, out, parts),
            Kind::Scalar(scalar) => {
                return scalars::write(self.host, *scalar, value, out).or_else(|| put_scalar(out, *scalar, &self::scalar(self.host, *scalar, value)?, levels).ok());
            }
            Kind::Texts(texts) => out.extend_from_slice(&member(texts, value)?.json),
            Kind::Object(plan) => return self.write_object(&self.host.plans.objects[*plan], value, levels, out, parts),
            Kind::Union(union) => return self.write_object(&self.host.plans.objects[self.member(union, value)?], value, levels, out, parts),
            Kind::List(item) => {
                out.push(b'[');
                self.each_item(value, levels, |i, value, levels| {
                    parts.borrow_mut().flush_if_full(value.py(), out)?;
                    put_comma(out, i);
                    self.write(item, value, levels, out, parts)
                })?;
                out.push(b']');
            }
            Kind::Map(item) => {
                out.push(b'{');
                self.each_key(value.cast_exact().ok()?, levels, |i, key, value, levels| {
                    parts.borrow_mut().flush_if_full(value.py(), out)?;
                    put_key(out, i, text(key)?);
                    self.write(item, value, levels, out, parts)
                })?;
                out.push(b'}');
            }
        }
        Some(())
    }

    fn write_object(&self, plan: &Plan, value: &Bound<'py, PyAny>, levels: usize, out: &mut Vec<u8>, parts: &RefCell<Parts<'py>>) -> Option<()> {
        let levels = levels.checked_sub(1)?;
        if !plan.known.covers(&value.get_type()) {
            return None;
        }
        self.budget.take(plan.slots.len()).ok()?;
        out.push(b'{');
        let mut count = 0;
        for slot in &plan.slots {
            let item = slot.of(value)?;
            if slot.is_unset(self.host, &item) {
                continue;
            }
            put_comma(out, count);
            count += 1;
            out.extend_from_slice(&slot.key);
            self.write(&slot.shape, &item, levels, out, parts)?;
        }
        if let Some(extra) = plan.extra_of(value)? {
            self.each_extra(plan, &extra, levels, |key, item| {
                put_key(out, count, text(key)?);
                count += 1;
                self.write_json(item, levels, out, parts)
            })?;
        }
        out.push(b'}');
        Some(())
    }

    fn write_json(&self, value: &Bound<'py, PyAny>, levels: usize, out: &mut Vec<u8>, parts: &RefCell<Parts<'py>>) -> Option<()> {
        if value.is_none() {
            out.extend_from_slice(b"null");
        } else if let Ok(b) = value.cast_exact::<PyBool>() {
            put_boolean(out, b.is_true());
        } else if value.is_exact_instance_of::<PyString>() {
            put_text(out, text(value)?);
        } else if let Some(n) = whole(value) {
            put_scalar(out, Scalar::BigInt, &Value::BigInt(n), levels).ok()?;
        } else if value.is_exact_instance_of::<PyFloat>() {
            put_float(out, float(value)?);
        } else if let Some(text) = long(value) {
            out.extend_from_slice(text.as_bytes());
        } else if let Ok(keys) = value.cast_exact::<PyDict>() {
            out.push(b'{');
            self.each_key(keys, levels, |i, key, item, levels| {
                parts.borrow_mut().flush_if_full(item.py(), out)?;
                put_key(out, i, text(key)?);
                self.write_json(item, levels, out, parts)
            })?;
            out.push(b'}');
        } else {
            out.push(b'[');
            self.each_item(value, levels, |i, item, levels| {
                parts.borrow_mut().flush_if_full(item.py(), out)?;
                put_comma(out, i);
                self.write_json(item, levels, out, parts)
            })?;
            out.push(b']');
        }
        Some(())
    }
}

/// The value of a scalar that has no own [`Kind`].
pub(super) fn scalar<'py>(host: &Schema, scalar: Scalar, item: &Bound<'py, PyAny>) -> Option<Value> {
    let (py, class) = (item.py(), item.get_type());
    // The way before this one can stop at the error of a signal handler.
    if PyErr::occurred(py) {
        return None;
    }
    if class.is(py.get_type::<PyString>()) {
        return from_text(scalar, text(item)?);
    }
    if class.is(py.get_type::<PyInt>()) {
        return from_whole(scalar, whole(item)?);
    }
    let is_exact = match scalar {
        Scalar::DateTime => {
            let at = item.cast_exact::<PyDateTime>().ok()?;
            let (zone, utc) = (at.get_tzinfo()?, PyTzInfo::utc(py).ok()?);
            if zone.is(utc.as_any()) {
                return typed(scalar, input::utc(at)?);
            }
            // Another class of zone can be code of a user.
            zone.get_type().is(utc.get_type())
        }
        Scalar::Date => class.is(py.get_type::<PyDate>()),
        Scalar::Time => class.is(py.get_type::<PyTime>()) && item.getattr(intern!(py, "tzinfo")).ok()?.is_none(),
        Scalar::Duration => class.is(py.get_type::<PyDelta>()),
        Scalar::Bytes => class.is(py.get_type::<PyBytes>()),
        Scalar::Decimal => class.is(&host.decimal),
        Scalar::Uuid => class.is(&host.uuid),
        _ => false,
    };
    match kept(py, input::scalar(host, is_exact.then_some(item)?))? {
        Some(Tree::Scalar(value)) => typed(scalar, value),
        _ => None,
    }
}

fn put_comma(out: &mut Vec<u8>, index: usize) {
    if index > 0 {
        out.push(b',');
    }
}

fn put_key(out: &mut Vec<u8>, index: usize, key: &str) {
    put_comma(out, index);
    put_text(out, key);
    out.push(b':');
}

fn put_boolean(out: &mut Vec<u8>, b: bool) {
    out.extend_from_slice(if b { b"true" } else { b"false" });
}

/// A JSON value that is not a list or an object.
fn is_leaf(value: &Bound<PyAny>) -> bool {
    value.is_none() || value.is_exact_instance_of::<PyBool>() || text(value).is_some() || whole(value).is_some() || value.is_exact_instance_of::<PyFloat>() && float(value).is_some()
}

/// `None` also for a lone surrogate, which has no text.
pub(super) fn text<'a>(item: &'a Bound<PyAny>) -> Option<&'a str> {
    item.cast_exact::<PyString>().ok()?.to_str().ok()
}

/// A member of an enum is one of the objects of `texts`.
fn member<'a>(texts: &'a [Text], item: &Bound<PyAny>) -> Option<&'a Text> {
    if let Some(found) = texts.iter().find(|text| item.is(&text.object) || item.is(&text.plain)) {
        return Some(found);
    }
    let found = text(item)?;
    texts.iter().find(|text| *text.text == *found)
}

pub(super) fn float(item: &Bound<PyAny>) -> Option<f64> {
    let found = match item.cast_exact::<PyFloat>() {
        Ok(n) => typed(Scalar::Float, Value::Float(n.value())),
        Err(_) => from_whole(Scalar::Float, whole(item)?),
    };
    match found? {
        Value::Float(n) => Some(n),
        _ => None,
    }
}

pub(super) fn whole(item: &Bound<PyAny>) -> Option<i64> {
    let n = item.cast_exact::<PyInt>().ok()?;
    let mut overflow = 0;
    // SAFETY: `n` is an exact `int`, so the call runs no code of a user, and only `overflow` tells of an error.
    let found = unsafe { ffi::PyLong_AsLongLongAndOverflow(n.as_ptr(), &raw mut overflow) };
    (overflow == 0).then_some(found)
}

/// The digits of an `int` that has more than 64 bits. `None` is also for more digits than Python writes.
fn long(item: &Bound<PyAny>) -> Option<String> {
    let n = item.cast_exact::<PyInt>().ok()?;
    kept(item.py(), input::int_text(n)).flatten()
}

/// The index of the slot of a key, from the place after the last key. `Some(None)` is a key that the type does not have.
/// `None` is for the full check: the key is not a text, or it is the name of a field that has another key.
fn find(slots: &[Slot], next: usize, key: &Bound<PyAny>) -> Option<Option<usize>> {
    if slots.get(next).is_some_and(|slot| slot.wire.is(key)) {
        return Some(Some(next));
    }
    let (py, key) = (key.py(), text(key)?);
    let has = |name: &Py<PyString>| name.bind(py).to_str().is_ok_and(|name| name == key);
    if slots.get(next).is_some_and(|slot| has(&slot.wire)) {
        return Some(Some(next));
    }
    let found = slots.iter().position(|slot| has(&slot.wire));
    (found.is_some() || !slots.iter().any(|slot| has(&slot.name))).then_some(found)
}

pub(super) fn pair<'py>(dict: &Bound<'py, PyDict>, place: &mut ffi::Py_ssize_t) -> Option<(Bound<'py, PyAny>, Bound<'py, PyAny>)> {
    let (mut key, mut value) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: `PyDict_Next` accepts each `place` that it gave, also after a change of the dict. It lends the two objects,
    // and nothing runs before they have their own references.
    unsafe { (ffi::PyDict_Next(dict.as_ptr(), place, &raw mut key, &raw mut value) != 0).then(|| (Bound::from_borrowed_ptr(dict.py(), key), Bound::from_borrowed_ptr(dict.py(), value))) }
}

/// The items of a list that the fast path made.
pub(super) fn each_made<'py>(list: &Bound<'py, PyAny>, mut visit: impl FnMut(usize, &Bound<'py, PyAny>) -> Option<()>) -> Option<()> {
    let items = list.cast_exact::<PyList>().ok()?;
    (0..items.len()).try_for_each(|i| visit(i, &nth(items, i)?))
}

fn nth<'py>(list: &Bound<'py, PyList>, i: usize) -> Option<Bound<'py, PyAny>> {
    // SAFETY: the index is below the length of now, and nothing runs before the item has its own reference. The check for null is for a list that C code fills.
    (i < list.len()).then(|| unsafe { Bound::from_borrowed_ptr_or_opt(list.py(), ffi::PyList_GET_ITEM(list.as_ptr(), i as ffi::Py_ssize_t)) })?
}
