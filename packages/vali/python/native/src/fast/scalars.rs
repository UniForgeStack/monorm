//! The scalars with no rule whose general way is slow: from their bits, digits or parts.
//!
//! `None` is for the way of each other scalar: a value that these functions do not take can still be correct.
//! The error of a signal handler is also `None`, and then [`kept`] has it.

use pyo3::prelude::*;
use pyo3::types::PyString;

use vali::shared::{is_decimal_text, uuid_number, uuid_text};
use vali::Scalar;

use super::kept;
use crate::same::{digits, is_same};
use crate::Schema;

pub(super) fn from_text<'py>(host: &Schema, py: Python<'py>, scalar: Scalar, text: &str) -> Option<Bound<'py, PyAny>> {
    match scalar {
        Scalar::Uuid => host.plans.uuid.as_ref()?.make(py, uuid_number(text)?.into_pyobject(py).ok()?),
        Scalar::Decimal => decimal(host, &PyString::new(py, text)),
        _ => None,
    }
}

/// The object for a text, or `value` itself when it can be in the result.
pub(super) fn read<'py>(host: &Schema, scalar: Scalar, value: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
    if let Ok(text) = value.cast_exact::<PyString>() {
        return from_text(host, value.py(), scalar, text.to_str().ok()?);
    }
    kept(value.py(), is_same(host, scalar, value))?.then(|| value.clone())
}

/// The JSON text of an object of the class of the scalar.
pub(super) fn write(host: &Schema, scalar: Scalar, value: &Bound<PyAny>, out: &mut Vec<u8>) -> Option<()> {
    let mut put = |text: &[u8]| {
        out.push(b'"');
        out.extend_from_slice(text);
        out.push(b'"');
    };
    match scalar {
        Scalar::Uuid => put(&uuid_text(host.plans.uuid.as_ref()?.int(value)?.extract().ok()?)),
        Scalar::Decimal => put(Some(kept(value.py(), digits(host, value))??.to_str().ok()?).filter(|text| is_decimal_text(text))?.as_bytes()),
        _ => return None,
    }
    Some(())
}

fn decimal<'py>(host: &Schema, text: &Bound<'py, PyString>) -> Option<Bound<'py, PyAny>> {
    if is_decimal_text(text.to_str().ok()?) { kept(text.py(), host.decimal.bind(text.py()).call1((text,))) } else { None }
}
