//! From a checked value to the objects of Python.

use chrono::{Datelike, NaiveDate, NaiveTime, Timelike};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyBytes, PyDate, PyDateTime, PyDelta, PyDict, PyFloat, PyInt, PyList, PyString, PyTime, PyTuple, PyType, PyTzInfo};
use pyo3::IntoPyObjectExt;

use vali::host::decimal_text;
use vali::{Code, Field, FieldType, Issue, PathPart, Tree, TypeId, TypeKind, Value};

use crate::input::is_digit_limit;
use crate::same::Same;
use crate::{Fail, Schema};

type Made<'py> = Result<Bound<'py, PyAny>, Fail>;

/// With an instance for each object type. `class` is the class of the outer one, in place of the generated class.
/// `same` has the objects that take the place of a new one.
pub(crate) fn object<'py>(host: &Schema, py: Python<'py>, id: TypeId, class: Option<&Bound<'py, PyType>>, value: &Value, same: Option<&Same<'py>>) -> Made<'py> {
    Writer { host, py, plain: false }.typed(&FieldType::Type(id), class, value, same)
}

/// The value of one field, as `object` has it.
pub(crate) fn field<'py>(host: &Schema, py: Python<'py>, field: &Field, value: &Value) -> Made<'py> {
    Writer { host, py, plain: false }.typed(&field.ty, None, value, None)
}

/// With a dict for each object type, and a `str` for an enum. `same` is as in `object`.
pub(crate) fn plain<'py>(host: &Schema, py: Python<'py>, id: TypeId, value: &Value, same: Option<&Same<'py>>) -> Made<'py> {
    Writer { host, py, plain: true }.typed(&FieldType::Type(id), None, value, same)
}

/// A value whose form does not depend on the types of the schema.
pub(crate) fn scalar<'py>(host: &Schema, py: Python<'py>, value: &Value) -> Made<'py> {
    Writer { host, py, plain: false }.scalar(value)
}

pub(crate) fn tree<'py>(host: &Schema, py: Python<'py>, value: &Tree) -> Made<'py> {
    Writer { host, py, plain: true }.tree(value)
}

/// `(path, code, parameters, message)`
pub(crate) fn issue<'py>(host: &Schema, py: Python<'py>, issue: &Issue) -> PyResult<Bound<'py, PyTuple>> {
    let parameters = PyDict::new(py);
    for (name, value) in &issue.parameters {
        let value = Writer { host, py, plain: true }.scalar(value).map_err(|fail| host.raised(py, fail))?;
        parameters.set_item(name, value)?;
    }
    (path(py, &issue.path)?, issue.code.as_str(), parameters, &issue.message).into_pyobject(py)
}

pub(crate) fn path<'py>(py: Python<'py>, path: &[PathPart]) -> PyResult<Bound<'py, PyTuple>> {
    let path = path.iter().map(|part| match part {
        PathPart::Key(key) => key.into_bound_py_any(py),
        PathPart::Index(index) => index.into_bound_py_any(py),
    });
    PyTuple::new(py, path.collect::<PyResult<Vec<_>>>()?)
}

struct Writer<'a, 'py> {
    host: &'a Schema,
    py: Python<'py>,
    plain: bool,
}

impl<'py> Writer<'_, 'py> {
    fn declared(&self, id: TypeId, class: Option<&Bound<'py, PyType>>, value: &Value, same: Option<&Same<'py>>) -> Made<'py> {
        let id = self.host.schema.member_of(id, value)?;
        match (&self.host.schema.get(id).kind, value) {
            (TypeKind::Object(_), Value::Object(keys)) => self.object(id, class, keys, same),
            (TypeKind::Enum(_), Value::String(text)) if !self.plain => Ok(self.host.enums[&id].bind(self.py).call1((text,))?),
            (_, value) => self.scalar(value),
        }
    }

    fn object(&self, id: TypeId, class: Option<&Bound<'py, PyType>>, keys: &[(String, Value)], same: Option<&Same<'py>>) -> Made<'py> {
        let fields = self.host.schema.fields(id);
        let object = &self.host.objects[&id];
        let out = PyDict::new(self.py);
        let mut keys = keys.iter().peekable();
        // The keys have the order of the fields.
        for (field, name) in fields.iter().zip(&object.names) {
            let Some((_, value)) = keys.next_if(|(key, _)| *key == field.name) else {
                continue;
            };
            let made = self.typed(&field.ty, None, value, same.and_then(|same| same.key(field.wire_name()))).map_err(|fail| fail.at(|| PathPart::Key(field.wire_name().to_owned())))?;
            if self.plain && field.alias.is_some() {
                out.set_item(field.wire_name(), made)?;
            } else {
                out.set_item(name, made)?;
            }
        }
        // The keys that `@@extra(allow)` keeps.
        let extra = if self.plain { out.clone() } else { PyDict::new(self.py) };
        for (key, value) in keys {
            extra.set_item(key, self.scalar(value)?)?;
        }
        if self.plain {
            return Ok(out.into_any());
        }
        if self.host.schema.keeps_extra(id) {
            out.set_item(intern!(self.py, "extra"), extra)?;
        }
        Ok(class.unwrap_or(object.class.bind(self.py)).call((), Some(&out))?)
    }

    /// `class` is for an object type at this place.
    fn typed(&self, ty: &FieldType, class: Option<&Bound<'py, PyType>>, value: &Value, same: Option<&Same<'py>>) -> Made<'py> {
        // The check gives such a scalar as it is, or an issue.
        if let Some(Same::One(object)) = same {
            return Ok(object.clone());
        }
        match (self.host.schema.target(ty), value) {
            (_, Value::Null) => Ok(self.py.None().into_bound(self.py)),
            (FieldType::List(items), Value::List(values)) => {
                let values = values.iter().enumerate().map(|(index, value)| self.typed(&items.ty, None, value, same.and_then(|same| same.item(index))).map_err(|fail| fail.at(|| PathPart::Index(index))));
                Ok(PyList::new(self.py, values.collect::<Result<Vec<_>, _>>()?)?.into_any())
            }
            (FieldType::Map(items), Value::Object(entries)) => {
                let out = PyDict::new(self.py);
                for (key, value) in entries.iter() {
                    out.set_item(key, self.typed(&items.ty, None, value, same.and_then(|same| same.key(key))).map_err(|fail| fail.at(|| PathPart::Key(key.clone())))?)?;
                }
                Ok(out.into_any())
            }
            (FieldType::Type(id), value) => self.declared(*id, class, value, same),
            (_, value) => self.scalar(value),
        }
    }

    /// A value whose form does not depend on the types of the schema.
    fn scalar(&self, value: &Value) -> Made<'py> {
        let py = self.py;
        Ok(match value {
            Value::Null => py.None().into_bound(py),
            Value::Int(n) => n.into_bound_py_any(py)?,
            Value::BigInt(n) => n.into_bound_py_any(py)?,
            Value::Float(n) => PyFloat::new(py, *n).into_any(),
            Value::Boolean(b) => PyBool::new(py, *b).to_owned().into_any(),
            Value::String(text) => PyString::new(py, text).into_any(),
            Value::Bytes(bytes) => PyBytes::new(py, bytes).into_any(),
            Value::Decimal(n) => self.host.decimal.bind(py).call1((decimal_text(n),))?,
            Value::Uuid(text) => self.host.uuid.bind(py).call1((text,))?,
            Value::DateTime(at) => {
                let ((year, month, day), (hour, minute, second, micros)) = (date(at.date_naive()), time(at.time()));
                PyDateTime::new(py, year, month, day, hour, minute, second, micros, Some(&*PyTzInfo::utc(py)?))?.into_any()
            }
            Value::Date(at) => {
                let (year, month, day) = date(*at);
                PyDate::new(py, year, month, day)?.into_any()
            }
            Value::Time(at) => {
                let (hour, minute, second, micros) = time(*at);
                PyTime::new(py, hour, minute, second, micros, None)?.into_any()
            }
            Value::Duration(micros) => {
                let (seconds, micros) = (micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000));
                let (days, seconds) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
                PyDelta::new(py, days as i32, seconds as i32, micros as i32, false)?.into_any()
            }
            Value::Json(tree) => self.tree(tree)?,
            Value::List(items) => {
                let items = items.iter().map(|item| self.scalar(item)).collect::<Result<Vec<_>, _>>()?;
                PyList::new(py, items)?.into_any()
            }
            Value::Object(keys) => {
                let out = PyDict::new(py);
                for (key, item) in keys.iter() {
                    out.set_item(key, self.scalar(item)?)?;
                }
                out.into_any()
            }
        })
    }

    fn tree(&self, tree: &Tree) -> Made<'py> {
        let py = self.py;
        Ok(match tree {
            Tree::Null => py.None().into_bound(py),
            Tree::Boolean(b) => PyBool::new(py, *b).to_owned().into_any(),
            Tree::Number(n) => number(py, n.as_str())?.ok_or_else(too_large)?,
            Tree::Text(text) => PyString::new(py, text).into_any(),
            Tree::List(items) => {
                let items = items.iter().enumerate().map(|(index, item)| self.tree(item).map_err(|fail| fail.at(|| PathPart::Index(index))));
                PyList::new(py, items.collect::<Result<Vec<_>, _>>()?)?.into_any()
            }
            Tree::Object(keys) => {
                let out = PyDict::new(py);
                for (key, item) in keys {
                    out.set_item(key, self.tree(item).map_err(|fail| fail.at(|| PathPart::Key(key.clone())))?)?;
                }
                out.into_any()
            }
            Tree::Scalar(value) => self.scalar(value)?,
        })
    }
}

/// `None` when Python has no such number: it limits the digits of an `int`, and a `float` would be infinite.
fn number<'py>(py: Python<'py>, text: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    if text.contains(['.', 'e', 'E']) {
        let n = text.parse::<f64>().ok().filter(|n| n.is_finite());
        return Ok(n.map(|n| PyFloat::new(py, n).into_any()));
    }
    let found = match text.parse::<i64>() {
        Ok(n) => n.into_bound_py_any(py),
        Err(_) => py.get_type::<PyInt>().call1((text,)),
    };
    match found {
        Err(e) if is_digit_limit(py, &e) => Ok(None),
        found => found.map(Some),
    }
}

fn too_large() -> Issue {
    let parameters = vec![("expected", Value::String("Json".into()))];
    Issue { path: vec![], code: Code::Type, parameters, message: "must be a number that Python can hold".into() }
}

fn date(at: NaiveDate) -> (i32, u8, u8) {
    (at.year(), at.month() as u8, at.day() as u8)
}

fn time(at: NaiveTime) -> (u8, u8, u8, u32) {
    (at.hour() as u8, at.minute() as u8, at.second() as u8, at.nanosecond() / 1_000)
}
