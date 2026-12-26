//! Calls the hooks of a value. The core gives each call and puts the issues in order.

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use vali::{Found, HookCall, Hooked, PathPart, Value};

use crate::{output, Fail, Schema};

/// The place of an issue, and its `(code, parameters, message)`.
pub(crate) type HookIssue = (Vec<PathPart>, Rest);
type Rest = (Py<PyAny>, Py<PyDict>, Py<PyAny>);

/// `context` is the second argument of each hook.
pub(crate) fn run(host: &Schema, mut hooked: Hooked<HookIssue>, context: &Bound<PyAny>) -> Result<Value, Fail> {
    while let Some(call) = hooked.next_call() {
        for (path, rest) in issues(host, &call, context)? {
            let place = host.schema.place(&call, path);
            hooked.add(place.clone(), (place, rest));
        }
    }
    let py = context.py();
    hooked.finish().map_err(|found| {
        let issues = found.into_iter().map(|found| match found {
            Found::Core(issue) => output::issue(host, py, &issue),
            Found::Hook((place, (code, parameters, message))) => (output::path(py, &place)?, code, parameters, message).into_pyobject(py),
        });
        Fail::Host(host.error(py, issues))
    })
}

fn issues(host: &Schema, call: &HookCall, context: &Bound<PyAny>) -> Result<Vec<HookIssue>, Fail> {
    let py = context.py();
    let (hook, field) = host.schema.hook(call);
    let argument = match field {
        Some(field) => output::field(host, py, field, call.value.clone()),
        None => output::object(host, py, call.id, None, call.value.clone()),
    };
    let argument = argument.map_err(|fail| call.path().iter().rev().fold(fail, |fail, part| fail.at(|| part.clone())))?;
    let found = host.call_hook.bind(py).call1((&hook.name, argument, context))?;
    let mut out = vec![];
    for issue in found.try_iter()? {
        let (path, code, parameters, message) = issue?.extract::<(Bound<PyTuple>, Py<PyAny>, Py<PyDict>, Py<PyAny>)>()?;
        let path = path.iter().map(|part| match part.extract::<usize>() {
            Ok(index) => Ok(PathPart::Index(index)),
            Err(_) => part.extract().map(PathPart::Key),
        });
        out.push((path.collect::<PyResult<_>>()?, (code, parameters, message)));
    }
    Ok(out)
}
