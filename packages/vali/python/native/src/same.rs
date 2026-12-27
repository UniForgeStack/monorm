//! Which objects of the input can be in the result, because Python cannot change them.

use std::collections::HashMap;

use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDate, PyDateTime, PyDelta, PyInt, PyString, PyTime, PyTimeAccess, PyTzInfo, PyTzInfoAccess};

use vali::shared::is_decimal_text;
use vali::{Scalar, Tree, Value};

use crate::{input, Schema};

/// A new object for `value` would be the same in each part that a user can see. `value` is not a text.
pub(crate) fn is_same(host: &Schema, scalar: Scalar, value: &Bound<PyAny>) -> PyResult<bool> {
    let py = value.py();
    Ok(match scalar {
        Scalar::DateTime => match value.cast_exact::<PyDateTime>() {
            Ok(at) => !at.get_fold() && at.get_tzinfo().is_some_and(|zone| PyTzInfo::utc(py).is_ok_and(|utc| zone.is(utc.as_any()))),
            Err(_) => false,
        },
        Scalar::Date => value.is_exact_instance_of::<PyDate>(),
        Scalar::Time => value.cast_exact::<PyTime>().is_ok_and(|at| !at.get_fold() && at.get_tzinfo().is_none()),
        Scalar::Duration => value.cast_exact::<PyDelta>().is_ok_and(|length| input::micros(length).is_some()),
        Scalar::Bytes => value.is_exact_instance_of::<PyBytes>(),
        Scalar::Decimal => match digits(host, value)? {
            Some(text) => is_decimal_text(text.to_str()?),
            None => false,
        },
        Scalar::Uuid => value.get_type().is(&host.uuid) && is_plain_uuid(host, value)?,
        _ => false,
    })
}

/// The text of an exact `Decimal`. `str` runs a signal handler that waits, so the error can be one of a user.
pub(crate) fn digits<'py>(host: &Schema, value: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyString>>> {
    value.get_type().is(&host.decimal).then(|| value.str()).transpose()
}

/// `value` is an exact `UUID`. A new one has an unknown origin.
fn is_plain_uuid(host: &Schema, value: &Bound<PyAny>) -> PyResult<bool> {
    if let Some(class) = &host.plans.uuid {
        return Ok(class.is_plain(value));
    }
    let py = value.py();
    let is_number = value.getattr(intern!(py, "int"))?.cast_exact::<PyInt>().is_ok_and(|n| n.extract::<u128>().is_ok());
    Ok(is_number && value.getattr(intern!(py, "is_safe"))?.getattr(intern!(py, "name"))?.eq("unknown")?)
}

/// The objects of an input that the result of the full check can hold, at their places. A place with none has no entry.
pub(crate) enum Same<'py> {
    One(Bound<'py, PyAny>),
    Items(HashMap<usize, Same<'py>>),
    /// By the keys of the data.
    Keys(HashMap<String, Same<'py>>),
}

impl<'py> Same<'py> {
    /// `tree` is what the full check reads from `value`.
    pub fn of(host: &Schema, tree: &Tree, value: &Bound<'py, PyAny>) -> PyResult<Option<Self>> {
        let Tree::Scalar(read) = tree else { return Ok(None) };
        let scalar = match read {
            Value::DateTime(_) => Scalar::DateTime,
            Value::Date(_) => Scalar::Date,
            Value::Time(_) => Scalar::Time,
            Value::Duration(_) => Scalar::Duration,
            Value::Bytes(_) => Scalar::Bytes,
            Value::Decimal(_) => Scalar::Decimal,
            Value::Uuid(_) => Scalar::Uuid,
            _ => return Ok(None),
        };
        Ok(is_same(host, scalar, value)?.then(|| Same::One(value.clone())))
    }

    pub fn items(found: HashMap<usize, Self>) -> Option<Self> {
        (!found.is_empty()).then_some(Same::Items(found))
    }

    pub fn keys(found: HashMap<String, Self>) -> Option<Self> {
        (!found.is_empty()).then_some(Same::Keys(found))
    }

    pub fn item(&self, index: usize) -> Option<&Self> {
        if let Same::Items(found) = self { found.get(&index) } else { None }
    }

    pub fn key(&self, key: &str) -> Option<&Self> {
        if let Same::Keys(found) = self { found.get(key) } else { None }
    }
}
