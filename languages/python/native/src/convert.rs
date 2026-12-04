//! Python <-> database value conversion, directed by the schema's column types.

use chrono::{DateTime, FixedOffset};
use std::str::FromStr;

use bigdecimal::BigDecimal;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyByteArray, PyBytes, PyBool, PyDate, PyDateTime, PyDelta, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use pyo3::IntoPyObjectExt;
use sea_query::Value;

use crate::errors::binding;
use monorm_core::ir::{ColType, ValueType};
use monorm_engine::db::Cell;
use monorm_engine::params::{null_of, Params};
use monorm_engine::Error;

static DECIMAL: PyOnceLock<Py<PyAny>> = PyOnceLock::new();

/// Python's `decimal.Decimal`.
pub fn decimal_class(py: Python<'_>) -> PyResult<&Bound<'_, PyAny>> {
    Ok(DECIMAL.get_or_try_init(py, || py.import("decimal")?.getattr("Decimal").map(Bound::unbind))?.bind(py))
}

/// A `decimal.Decimal` from decimal text.
pub fn decimal_to_py(py: Python<'_>, text: &str) -> PyResult<Py<PyAny>> {
    Ok(decimal_class(py)?.call1((text,))?.unbind())
}

fn py_to_json(obj: &Bound<'_, PyAny>) -> PyResult<serde_json::Value> {
    use serde_json::Value as J;
    Ok(if obj.is_none() {
        J::Null
    } else if obj.is_instance_of::<PyBool>() {
        J::Bool(obj.extract()?)
    } else if obj.is_instance_of::<PyInt>() {
        match obj.extract::<i64>() {
            Ok(i) => J::from(i),
            Err(_) => J::from(obj.extract::<u64>()?),
        }
    } else if obj.is_instance_of::<PyFloat>() {
        serde_json::Number::from_f64(obj.extract()?)
            .map(J::Number)
            .ok_or_else(|| PyTypeError::new_err("NaN and infinity are not valid JSON"))?
    } else if obj.is_instance_of::<PyString>() {
        J::String(obj.extract()?)
    } else if let Ok(d) = obj.cast::<PyDict>() {
        let mut map = serde_json::Map::with_capacity(d.len());
        for (k, v) in d.iter() {
            let key = k
                .extract::<String>()
                .map_err(|_| PyTypeError::new_err("JSON object keys must be strings"))?;
            map.insert(key, py_to_json(&v)?);
        }
        J::Object(map)
    } else if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        J::Array(obj.try_iter()?.map(|v| py_to_json(&v?)).collect::<PyResult<_>>()?)
    } else {
        return Err(PyTypeError::new_err(format!(
            "{} is not JSON serializable",
            obj.get_type().name()?
        )));
    })
}

pub fn json_to_py(py: Python<'_>, v: &serde_json::Value) -> PyResult<Py<PyAny>> {
    use serde_json::Value as J;
    Ok(match v {
        J::Null => py.None(),
        J::Bool(b) => b.into_py_any(py)?,
        J::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.into_py_any(py)?,
            (None, Some(u)) => u.into_py_any(py)?,
            _ => n.as_f64().unwrap_or(f64::NAN).into_py_any(py)?,
        },
        J::String(s) => s.into_py_any(py)?,
        J::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(json_to_py(py, item)?)?;
            }
            list.into_py_any(py)?
        }
        J::Object(map) => {
            let d = PyDict::new(py);
            for (k, item) in map {
                d.set_item(k, json_to_py(py, item)?)?;
            }
            d.into_py_any(py)?
        }
    })
}

fn extract_uuid(obj: &Bound<'_, PyAny>) -> PyResult<uuid::Uuid> {
    if obj.is_instance_of::<PyString>() {
        let s: String = obj.extract()?;
        return uuid::Uuid::parse_str(&s).map_err(|e| PyTypeError::new_err(format!("invalid UUID {s:?}: {e}")));
    }
    obj.extract()
}

fn extract_datetime(obj: &Bound<'_, PyAny>) -> PyResult<DateTime<FixedOffset>> {
    obj.extract::<DateTime<FixedOffset>>().map_err(|_| {
        PyTypeError::new_err(format!(
            "expected a timezone-aware datetime, got {}",
            obj.repr().map(|r| r.to_string()).unwrap_or_default()
        ))
    })
}

/// A decimal parameter from a `Decimal`, an int, a float or decimal text.
fn extract_decimal(obj: &Bound<'_, PyAny>) -> PyResult<BigDecimal> {
    if obj.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err("expected a decimal, got a bool"));
    }
    let text = if obj.is_instance_of::<PyString>() { obj.extract::<String>()? } else { obj.str()?.extract::<String>()? };
    BigDecimal::from_str(text.trim())
        .map_err(|_| PyTypeError::new_err(format!("expected a finite decimal, got {}", obj.repr().map(|r| r.to_string()).unwrap_or_default())))
}

fn extract_time(obj: &Bound<'_, PyAny>) -> PyResult<chrono::NaiveTime> {
    let time = obj.extract()?;
    if !obj.getattr("tzinfo")?.is_none() {
        return Err(PyTypeError::new_err("expected a naive datetime.time (without tzinfo)"));
    }
    Ok(time)
}

const MICROS_PER_SECOND: i64 = 1_000_000;
const MICROS_PER_DAY: i64 = 86_400 * MICROS_PER_SECOND;

/// The whole microseconds of a `datetime.timedelta`; a value outside the 64-bit range is an error.
fn extract_duration(obj: &Bound<'_, PyAny>) -> PyResult<i64> {
    if !obj.is_instance_of::<PyDelta>() {
        return Err(PyTypeError::new_err(format!(
            "expected a datetime.timedelta, got {}",
            obj.repr().map(|r| r.to_string()).unwrap_or_default()
        )));
    }
    let part = |name: &str| obj.getattr(name)?.extract::<i64>();
    let (days, seconds, micros) = (part("days")?, part("seconds")?, part("microseconds")?);
    days.checked_mul(MICROS_PER_DAY)
        .and_then(|d| d.checked_add(seconds * MICROS_PER_SECOND + micros))
        .ok_or_else(|| pyo3::exceptions::PyOverflowError::new_err("the duration is out of range for a 64-bit count of microseconds"))
}

/// A `datetime.timedelta` from whole microseconds.
fn duration_to_py(py: Python<'_>, micros: i64) -> PyResult<Py<PyAny>> {
    let days = micros.div_euclid(MICROS_PER_DAY);
    let rest = micros.rem_euclid(MICROS_PER_DAY);
    let delta = PyDelta::new(py, days as i32, (rest / MICROS_PER_SECOND) as i32, (rest % MICROS_PER_SECOND) as i32, false)?;
    delta.into_py_any(py)
}

/// The bytes of a `bytes`, `bytearray` or `memoryview`; any other object is a type error.
fn extract_bytes(obj: &Bound<'_, PyAny>) -> PyResult<Vec<u8>> {
    if let Ok(b) = obj.cast::<PyBytes>() {
        return Ok(b.as_bytes().to_vec());
    }
    if let Ok(b) = obj.cast::<PyByteArray>() {
        return Ok(b.to_vec());
    }
    if obj.is_instance_of::<pyo3::types::PyMemoryView>() {
        return obj.call_method0("tobytes")?.extract();
    }
    Err(PyTypeError::new_err(format!("expected bytes, got {}", obj.get_type().name()?)))
}

/// Converts a Python value into a bind parameter. `ty` is the type of the column the
/// value is compared with or assigned to, when the planner knows it.
pub fn py_to_value(obj: &Bound<'_, PyAny>, ty: Option<ValueType>) -> PyResult<Value> {
    if obj.is_none() {
        return Ok(null_of(ty));
    }
    if let Some(t) = ty.filter(|t| t.array) {
        if obj.is_instance_of::<PyString>() || !(obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>()) {
            return Err(PyTypeError::new_err(format!(
                "expected a list, got {}",
                obj.get_type().name()?
            )));
        }
        let items = obj.try_iter()?.map(|v| py_to_value(&v?, Some(t.element()))).collect::<PyResult<Vec<_>>>()?;
        return monorm_engine::params::array_of(t.ty, items).map_err(PyValueError::new_err);
    }
    Ok(match ty.map(|t| t.ty) {
        Some(ColType::BigInt) => Value::BigInt(Some(obj.extract()?)),
        Some(ColType::Int) => Value::Int(Some(
            // Our own text: PyO3's i32 overflow message differs between Python builds.
            i32::try_from(obj.extract::<i64>()?).map_err(|_| pyo3::exceptions::PyOverflowError::new_err("integer out of range for a 32-bit column"))?,
        )),
        Some(ColType::Float) => Value::Double(Some(obj.extract()?)),
        Some(ColType::Bool) => Value::Bool(Some(obj.extract()?)),
        Some(ColType::String | ColType::Text) => Value::String(Some(obj.extract()?)),
        Some(ColType::DateTime) => Value::ChronoDateTimeWithTimeZone(Some(extract_datetime(obj)?)),
        Some(ColType::Time) => Value::ChronoTime(Some(extract_time(obj)?)),
        Some(ColType::Date) => Value::ChronoDate(Some(obj.extract()?)),
        Some(ColType::Duration) => monorm_engine::params::duration(Some(extract_duration(obj)?)),
        Some(ColType::Uuid) => Value::Uuid(Some(extract_uuid(obj)?)),
        Some(ColType::Json) => Value::Json(Some(Box::new(py_to_json(obj)?))),
        Some(ColType::Decimal) => Value::BigDecimal(Some(Box::new(extract_decimal(obj)?))),
        Some(ColType::Bytes) => Value::Bytes(Some(extract_bytes(obj)?)),
        None => {
            if obj.is_instance_of::<PyBool>() {
                Value::Bool(Some(obj.extract()?))
            } else if obj.is_instance_of::<PyInt>() {
                Value::BigInt(Some(obj.extract()?))
            } else if obj.is_instance_of::<PyFloat>() {
                Value::Double(Some(obj.extract()?))
            } else if obj.is_instance_of::<PyString>() {
                Value::String(Some(obj.extract()?))
            } else if obj.is_instance_of::<PyBytes>() {
                Value::Bytes(Some(extract_bytes(obj)?))
            } else if obj.is_instance_of::<PyDateTime>() {
                Value::ChronoDateTimeWithTimeZone(Some(extract_datetime(obj)?))
            } else if obj.is_instance_of::<pyo3::types::PyTime>() {
                Value::ChronoTime(Some(extract_time(obj)?))
            } else if obj.is_instance_of::<PyDate>() {
                Value::ChronoDate(Some(obj.extract()?))
            } else if obj.is_instance_of::<PyDelta>() {
                monorm_engine::params::duration(Some(extract_duration(obj)?))
            } else if obj.is_instance(decimal_class(obj.py())?)? {
                Value::BigDecimal(Some(Box::new(extract_decimal(obj)?)))
            } else if let Ok(u) = obj.extract::<uuid::Uuid>() {
                Value::Uuid(Some(u))
            } else if obj.is_instance_of::<PyDict>() || obj.is_instance_of::<PyList>() {
                Value::Json(Some(Box::new(py_to_json(obj)?)))
            } else {
                return Err(PyTypeError::new_err(format!(
                    "unsupported parameter type {}",
                    obj.get_type().name()?
                )));
            }
        }
    })
}

/// A query's parameters: Python objects converted when the planner asks for them.
pub struct PyParams<'a, 'py>(pub &'a [Bound<'py, PyAny>]);

impl Params for PyParams<'_, '_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn value(&self, i: usize, ty: Option<ValueType>) -> monorm_engine::Result<Value> {
        py_to_value(&self.0[i], ty).map_err(binding)
    }

    fn text(&self, i: usize) -> monorm_engine::Result<String> {
        self.0[i].extract::<String>().map_err(binding)
    }

    fn count(&self, i: usize) -> monorm_engine::Result<u64> {
        let p = &self.0[i];
        p.extract::<u64>().map_err(|_| Error::query(format!("LIMIT and OFFSET take a non-negative integer, got {p}")))
    }
}

/// A decoded cell as a Python value (enum values as stored).
pub fn cell_to_py(py: Python<'_>, cell: Cell<'_>) -> PyResult<Py<PyAny>> {
    Ok(match cell {
        Cell::Null => py.None(),
        Cell::Bool(v) => v.into_py_any(py)?,
        Cell::Int(v) => v.into_py_any(py)?,
        Cell::BigInt(v) => v.into_py_any(py)?,
        Cell::Float(v) => v.into_py_any(py)?,
        Cell::Text(v) => v.into_py_any(py)?,
        // `DateTime<Utc>` reuses the `datetime.timezone.utc` singleton instead of
        // building a tzinfo per row.
        Cell::DateTime(v) => v.into_py_any(py)?,
        Cell::Time(v) => v.into_py_any(py)?,
        Cell::Date(v) => v.into_py_any(py)?,
        Cell::Duration(v) => duration_to_py(py, v)?,
        Cell::Uuid(v) => v.into_py_any(py)?,
        Cell::Json(v) => json_to_py(py, &v)?,
        Cell::Decimal(v) => decimal_to_py(py, &v)?,
        Cell::Bytes(v) => PyBytes::new(py, &v).into_py_any(py)?,
        Cell::Array(items) => {
            let out = PyList::empty(py);
            for item in items {
                out.append(cell_to_py(py, item)?)?;
            }
            out.into_py_any(py)?
        }
    })
}
