//! From an object of Python to a [`Tree`]. What the validator cannot hold becomes [`foreign`], so that it is an issue at its path.

use std::collections::HashMap;

use bigdecimal::BigDecimal;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use pyo3::exceptions::{PyAttributeError, PyValueError};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDate, PyDateAccess, PyDateTime, PyDelta, PyDeltaAccess, PyDict, PyFloat, PyInt, PyList, PyString, PyTime, PyTimeAccess, PyTuple};

use vali::host::{foreign, Budget};
use vali::{FieldType, Issue, Number, PathPart, Tree, TypeId, TypeKind, Value, MAX_DEPTH};

use crate::same::Same;
use crate::{Fail, Schema};

/// With the objects of the input that the result can hold.
type Read<'py> = Result<(Tree, Option<Same<'py>>), Fail>;

pub(crate) fn tree<'py>(host: &Schema, id: TypeId, value: &Bound<'py, PyAny>) -> Read<'py> {
    Reader { host, budget: Budget::default() }.any(Some(&FieldType::Type(id)), value, MAX_DEPTH)
}

/// A value of a `Json` field that the fast path made.
pub(crate) fn json(host: &Schema, value: &Bound<PyAny>) -> Result<Tree, Fail> {
    Reader { host, budget: Budget::default() }.any(None, value, MAX_DEPTH).map(|(tree, _)| tree)
}

struct Reader<'a> {
    host: &'a Schema,
    budget: Budget,
}

impl Reader<'_> {
    /// `expected` is the type at this place, for an instance of a class. `levels` is how many levels are left.
    fn any<'py>(&self, expected: Option<&FieldType>, value: &Bound<'py, PyAny>, levels: usize) -> Read<'py> {
        if let Some(tree) = scalar(self.host, value)? {
            let same = Same::of(self.host, &tree, value)?;
            return Ok((tree, same));
        }
        let expected = expected.map(|ty| self.host.schema.target(ty));
        let next = || levels.checked_sub(1).ok_or_else(Issue::depth);
        if let Ok(items) = value.cast::<PyList>() {
            return self.list(expected, items.len(), items.iter(), next()?);
        }
        if let Ok(items) = value.cast::<PyTuple>() {
            return self.list(expected, items.len(), items.iter(), next()?);
        }
        if let Ok(keys) = value.cast::<PyDict>() {
            return self.dict(expected, keys, next()?);
        }
        if let Some(FieldType::Type(union)) = expected {
            if let Some(id) = self.instance_type(*union, value)? {
                return self.instance(*union, id, value, next()?);
            }
        }
        Ok((foreign(), None))
    }

    fn list<'py>(&self, expected: Option<&FieldType>, len: usize, items: impl Iterator<Item = Bound<'py, PyAny>>, levels: usize) -> Read<'py> {
        self.budget.take(len)?;
        let expected = match expected {
            Some(FieldType::List(items)) => Some(&items.ty),
            _ => None,
        };
        let (mut out, mut kept) = (Vec::with_capacity(len), HashMap::new());
        for (i, item) in items.enumerate() {
            let (tree, same) = self.any(expected, &item, levels).map_err(|e| e.at_extra(|| PathPart::Index(i)))?;
            out.push(tree);
            kept.extend(same.map(|same| (i, same)));
        }
        Ok((Tree::List(out), Same::items(kept)))
    }

    fn dict<'py>(&self, expected: Option<&FieldType>, keys: &Bound<'py, PyDict>, levels: usize) -> Read<'py> {
        self.budget.take(keys.len())?;
        let (expected, values) = match expected {
            Some(FieldType::Type(id)) => (Some(*id), None),
            Some(FieldType::Map(values)) => (None, Some(&values.ty)),
            _ => (None, None),
        };
        let schema = &self.host.schema;
        let kind = match expected.and_then(|id| schema.discriminator(id)) {
            Some(by) => keys.get_item(&by.key)?,
            None => None,
        };
        let object = expected.and_then(|id| schema.member(id, |_| kind.as_ref()?.cast::<PyString>().ok()?.to_str().ok()).ok());
        let fields = object.map_or(&[][..], |id| schema.fields(id));
        let (mut out, mut kept) = (Vec::with_capacity(keys.len()), HashMap::new());
        // A copy, because the code of a value can change the dict.
        for pair in keys.items() {
            let (key, item) = pair.extract::<(Bound<'py, PyAny>, Bound<'py, PyAny>)>()?;
            let Some(key) = key.cast::<PyString>().ok().and_then(|key| key.to_str().ok()) else {
                return Ok((foreign(), None));
            };
            let (tree, same) = match scalar(self.host, &item)? {
                Some(tree) => {
                    let same = Same::of(self.host, &tree, &item)?;
                    (tree, same)
                }
                None => {
                    let field = fields.iter().find(|field| field.wire_name() == key);
                    self.any(field.map(|field| &field.ty).or(values), &item, levels).map_err(|e| e.at_extra(|| PathPart::Key(key.to_owned())))?
                }
            };
            kept.extend(same.map(|same| (key.to_owned(), same)));
            out.push((key.to_owned(), tree));
        }
        Ok((Tree::Object(out), Same::keys(kept)))
    }

    /// The object type of an instance, when it is `id` or a member of it.
    fn instance_type(&self, id: TypeId, value: &Bound<PyAny>) -> PyResult<Option<TypeId>> {
        let members = match &self.host.schema.get(id).kind {
            TypeKind::Union { members, .. } => members,
            _ => std::slice::from_ref(&id),
        };
        for id in members {
            if let Some(object) = self.host.objects.get(id) {
                if value.is_instance(object.class.bind(value.py()))? {
                    return Ok(Some(*id));
                }
            }
        }
        Ok(None)
    }

    /// `expected` is `id`, or a union with the member `id`.
    fn instance<'py>(&self, expected: TypeId, id: TypeId, value: &Bound<'py, PyAny>, levels: usize) -> Read<'py> {
        let (py, host) = (value.py(), self.host);
        let fields = host.schema.fields(id);
        self.budget.take(fields.len())?;
        let selects = host.schema.discriminator(expected).map(|by| by.field.as_str());
        let object = &host.objects[&id];
        let read = |name: &Bound<'py, PyString>| match value.getattr(name) {
            Ok(item) => Ok(Some(item)),
            // The attribute of the generated class has no value. Any other attribute raised the error itself.
            Err(e) if e.is_instance_of::<PyAttributeError>(py) && value.get_type().getattr(name)?.is(&object.class.bind(py).getattr(name)?) => Ok(None),
            Err(e) => Err(e),
        };
        let (mut out, mut kept) = (Vec::with_capacity(fields.len()), HashMap::new());
        for (field, name) in fields.iter().zip(&object.names) {
            let Some(item) = read(name.bind(py))? else { continue };
            if field.optional && item.is(host.unset.bind(py)) {
                continue;
            }
            let (mut tree, same) = self.any(Some(&field.ty), &item, levels).map_err(|e| e.at_extra(|| PathPart::Key(field.wire_name().to_owned())))?;
            // The discriminator of another member must not select that member for this class.
            if selects == Some(field.name.as_str()) && !matches!((&tree, &field.ty), (Tree::Text(text), FieldType::Literal(literal)) if text == literal) {
                tree = foreign();
            }
            kept.extend(same.map(|same| (field.wire_name().to_owned(), same)));
            out.push((field.wire_name().to_owned(), tree));
        }
        let extra = if host.schema.keeps_extra(id) { read(intern!(py, "extra"))? } else { None };
        if let Some(extra) = extra {
            let Ok(keys) = extra.cast::<PyDict>() else { return Ok((foreign(), None)) };
            // Its keys are at the level of the fields.
            let (Tree::Object(entries), _) = self.dict(None, keys, levels)? else { return Ok((foreign(), None)) };
            for (key, tree) in entries {
                // The tree has the keys of the JSON, so this one would be taken as the field.
                if fields.iter().any(|field| field.wire_name() == key) {
                    return Err(Fail::from(Issue::extra()).at(|| PathPart::Key(key)));
                }
                out.push((key, tree));
            }
        }
        Ok((Tree::Object(out), Same::keys(kept)))
    }
}

/// `None` for a list, a dict and an object of another class.
pub(crate) fn scalar(host: &Schema, value: &Bound<PyAny>) -> PyResult<Option<Tree>> {
    let py = value.py();
    let typed = |value: Option<Value>| Ok(Some(value.map_or_else(foreign, Tree::Scalar)));
    if let Ok(text) = value.cast::<PyString>() {
        return Ok(Some(text.to_str().map_or_else(|_| foreign(), |text| Tree::Text(text.to_owned()))));
    }
    if value.is_none() {
        return Ok(Some(Tree::Null));
    }
    // In Python a `bool` is also an `int`, and a `datetime` is also a `date`.
    if let Ok(b) = value.cast::<PyBool>() {
        return Ok(Some(Tree::Boolean(b.is_true())));
    }
    if let Ok(n) = value.cast::<PyInt>() {
        let number = match n.extract::<i64>() {
            Ok(n) => Some(Number::from(n)),
            Err(_) => int_text(n)?.and_then(Number::new),
        };
        return Ok(Some(number.map_or_else(foreign, Tree::Number)));
    }
    if let Ok(n) = value.cast::<PyFloat>() {
        return Ok(Some(Number::from_f64(n.value()).map_or_else(foreign, Tree::Number)));
    }
    if value.is_instance_of::<PyList>() || value.is_instance_of::<PyDict>() || value.is_instance_of::<PyTuple>() {
        return Ok(None);
    }
    if let Ok(at) = value.cast::<PyDateTime>() {
        return typed(instant(at)?);
    }
    if let Ok(day) = value.cast::<PyDate>() {
        return typed(date(day).map(Value::Date));
    }
    if let Ok(clock) = value.cast::<PyTime>() {
        return typed(if value.getattr("tzinfo")?.is_none() { time(clock).map(Value::Time) } else { None });
    }
    if let Ok(length) = value.cast::<PyDelta>() {
        return typed(micros(length).map(Value::Duration));
    }
    if let Ok(bytes) = value.cast::<PyBytes>() {
        return typed(Some(Value::Bytes(bytes.as_bytes().to_vec())));
    }
    if value.is_instance(host.decimal.bind(py))? {
        return typed(value.str()?.to_str()?.parse::<BigDecimal>().ok().map(Value::Decimal));
    }
    if value.is_instance(host.uuid.bind(py))? {
        return typed(Some(Value::Uuid(value.str()?.to_str()?.to_owned())));
    }
    Ok(None)
}

/// `None` for an `int` that is too long for Python to write.
pub(crate) fn int_text(n: &Bound<PyInt>) -> PyResult<Option<String>> {
    match n.py().get_type::<PyInt>().call_method1(intern!(n.py(), "__repr__"), (n,)) {
        Ok(text) => text.extract().map(Some),
        Err(e) if is_digit_limit(n.py(), &e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Python limits the digits of an `int` in text. Another error can come from a signal handler, also a `ValueError`.
pub(crate) fn is_digit_limit(py: Python, error: &PyErr) -> bool {
    // `str(error)` can run a signal handler, and its error has no way out from here.
    let is_limit = |text: Bound<PyAny>| text.cast::<PyString>().is_ok_and(|text| text.to_str().is_ok_and(|text| text.starts_with("Exceeds the limit (")));
    error.get_type(py).is(py.get_type::<PyValueError>()) && error.value(py).getattr(intern!(py, "args")).and_then(|args| args.get_item(0)).is_ok_and(is_limit)
}

fn date(value: &impl PyDateAccess) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(value.get_year(), value.get_month().into(), value.get_day().into())
}

fn time(value: &impl PyTimeAccess) -> Option<NaiveTime> {
    NaiveTime::from_hms_micro_opt(value.get_hour().into(), value.get_minute().into(), value.get_second().into(), value.get_microsecond())
}

pub(crate) fn micros(value: &Bound<PyDelta>) -> Option<i64> {
    let seconds = i64::from(value.get_days()) * 86_400 + i64::from(value.get_seconds());
    seconds.checked_mul(1_000_000)?.checked_add(value.get_microseconds().into())
}

/// The instant of a `datetime` in UTC.
pub(crate) fn utc(value: &Bound<PyDateTime>) -> Option<Value> {
    Some(Value::DateTime(NaiveDateTime::new(date(value)?, time(value)?).and_utc()))
}

/// `None` with no offset, because the instant is not known.
fn instant(value: &Bound<PyDateTime>) -> PyResult<Option<Value>> {
    let offset = value.call_method0("utcoffset")?;
    let at = || {
        let offset = TimeDelta::microseconds(micros(offset.cast::<PyDelta>().ok()?)?);
        NaiveDateTime::new(date(value)?, time(value)?).checked_sub_signed(offset)
    };
    Ok(at().map(|at| Value::DateTime(DateTime::from_naive_utc_and_offset(at, chrono::Utc))))
}
