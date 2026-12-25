//! From an object of Python to a [`Tree`]. What the validator cannot hold becomes [`foreign`], so that it is an issue at its path.

use bigdecimal::BigDecimal;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDate, PyDateAccess, PyDateTime, PyDelta, PyDeltaAccess, PyDict, PyFloat, PyInt, PyList, PyString, PyTime, PyTimeAccess, PyTuple};

use vali::{FieldType, Issue, Number, Tree, TypeId, TypeKind, Value, MAX_DEPTH};

use crate::{Fail, Schema};

pub(crate) fn tree(host: &Schema, id: TypeId, value: &Bound<PyAny>) -> Result<Tree, Fail> {
    any(host, Some(id), value, MAX_DEPTH)
}

/// A value that has the type of no field, so each check gives an issue with the code `type` for it.
fn foreign() -> Tree {
    Tree::Scalar(Value::List(vec![]))
}

/// `expected` is the type at this place, for an instance of a class. `levels` is how many levels are left.
fn any(host: &Schema, expected: Option<TypeId>, value: &Bound<PyAny>, levels: usize) -> Result<Tree, Fail> {
    if let Some(tree) = scalar(host, value)? {
        return Ok(tree);
    }
    let next = || levels.checked_sub(1).ok_or_else(Issue::depth);
    if let Ok(items) = value.cast::<PyList>() {
        let levels = next()?;
        return items.iter().map(|item| any(host, expected, &item, levels)).collect::<Result<_, _>>().map(Tree::List);
    }
    if let Ok(items) = value.cast::<PyTuple>() {
        let levels = next()?;
        return items.iter().map(|item| any(host, expected, &item, levels)).collect::<Result<_, _>>().map(Tree::List);
    }
    if let Ok(keys) = value.cast::<PyDict>() {
        return dict(host, expected, keys, next()?);
    }
    match expected.and_then(|id| instance_type(host, id, value).map(|found| (id, found))) {
        Some((id, found)) => instance(host, id, found, value, next()?),
        None => Ok(foreign()),
    }
}

fn dict(host: &Schema, expected: Option<TypeId>, keys: &Bound<PyDict>, levels: usize) -> Result<Tree, Fail> {
    let object = expected.and_then(|id| match &host.schema.get(id).kind {
        TypeKind::Object(_) => Some(id),
        TypeKind::Union { members, discriminator: None } => members.first().copied(),
        TypeKind::Union { members, discriminator: Some(by) } => {
            let kind = keys.get_item(&by.key).ok()??;
            let kind = kind.cast::<PyString>().ok()?;
            let index = by.literals.iter().position(|text| kind.to_str().is_ok_and(|kind| kind == text))?;
            members.get(index).copied()
        }
        _ => None,
    });
    let fields = object.map_or(&[][..], |id| fields_of(host, id));
    let mut out = Vec::with_capacity(keys.len());
    // A copy, because the code of a value can change the dict.
    for pair in keys.items() {
        let (key, item) = pair.extract::<(Bound<PyAny>, Bound<PyAny>)>()?;
        let Some(key) = key.cast::<PyString>().ok().and_then(|key| key.to_str().ok()) else {
            return Ok(foreign());
        };
        let tree = match scalar(host, &item)? {
            Some(tree) => tree,
            None => {
                let field = fields.iter().find(|field| field.wire_name() == key);
                any(host, field.and_then(|field| declared(&field.ty)), &item, levels)?
            }
        };
        out.push((key.to_owned(), tree));
    }
    Ok(Tree::Object(out))
}

fn fields_of(host: &Schema, id: TypeId) -> &[vali::Field] {
    match &host.schema.get(id).kind {
        TypeKind::Object(fields) => fields,
        _ => &[],
    }
}

fn declared(ty: &FieldType) -> Option<TypeId> {
    match ty {
        FieldType::Type(id) => Some(*id),
        _ => None,
    }
}

/// The object type of an instance, when it is `id` or a member of it.
fn instance_type(host: &Schema, id: TypeId, value: &Bound<PyAny>) -> Option<TypeId> {
    let is_instance = |id: &TypeId| host.objects.get(id).is_some_and(|object| value.is_instance(object.class.bind(value.py())).unwrap_or(false));
    match &host.schema.get(id).kind {
        TypeKind::Object(_) => Some(id).filter(is_instance),
        TypeKind::Union { members, .. } => members.iter().copied().find(is_instance),
        _ => None,
    }
}

/// `expected` is `id`, or a union with the member `id`.
fn instance(host: &Schema, expected: TypeId, id: TypeId, value: &Bound<PyAny>, levels: usize) -> Result<Tree, Fail> {
    let py = value.py();
    let fields = fields_of(host, id);
    let selects = match &host.schema.get(expected).kind {
        TypeKind::Union { discriminator: Some(by), .. } => Some(by.field.as_str()),
        _ => None,
    };
    let mut out = Vec::with_capacity(fields.len());
    for (field, name) in fields.iter().zip(&host.objects[&id].names) {
        let Some(item) = value.getattr_opt(name)? else {
            continue;
        };
        if field.optional && item.is(host.unset.bind(py)) {
            continue;
        }
        let mut tree = any(host, declared(&field.ty), &item, levels)?;
        // The discriminator of another member must not select that member for this class.
        if selects == Some(field.name.as_str()) && !matches!((&tree, &field.ty), (Tree::Text(text), FieldType::Literal(literal)) if text == literal) {
            tree = foreign();
        }
        out.push((field.wire_name().to_owned(), tree));
    }
    Ok(Tree::Object(out))
}

/// `None` for a list, a dict and an object of another class.
fn scalar(host: &Schema, value: &Bound<PyAny>) -> PyResult<Option<Tree>> {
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
            Err(_) => int_text(n).and_then(Number::new),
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
        return typed(instant(at));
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

/// Python refuses to write a very long `int`.
fn int_text(n: &Bound<PyInt>) -> Option<String> {
    n.call_method0("__repr__").ok()?.extract().ok()
}

fn date(value: &impl PyDateAccess) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(value.get_year(), value.get_month().into(), value.get_day().into())
}

fn time(value: &impl PyTimeAccess) -> Option<NaiveTime> {
    NaiveTime::from_hms_micro_opt(value.get_hour().into(), value.get_minute().into(), value.get_second().into(), value.get_microsecond())
}

fn micros(value: &Bound<PyDelta>) -> Option<i64> {
    let seconds = i64::from(value.get_days()) * 86_400 + i64::from(value.get_seconds());
    seconds.checked_mul(1_000_000)?.checked_add(value.get_microseconds().into())
}

/// `None` with no offset, because the instant is not known.
fn instant(value: &Bound<PyDateTime>) -> Option<Value> {
    let offset = value.call_method0("utcoffset").ok()?;
    let offset = TimeDelta::microseconds(micros(offset.cast::<PyDelta>().ok()?)?);
    let at = NaiveDateTime::new(date(value)?, time(value)?).checked_sub_signed(offset)?;
    Some(Value::DateTime(DateTime::from_naive_utc_and_offset(at, chrono::Utc)))
}
