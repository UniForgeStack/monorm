//! Calls the hooks of a value. The core gives each call and puts the issues in order.

use std::collections::HashMap;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use vali::{Found, HookCall, Hooked, PathPart, TypeId, Value};

use crate::{output, Fail, Schema};

/// The place of an issue, and its `(code, parameters, message)`.
pub(crate) type HookIssue = (Vec<PathPart>, Rest);
type Rest = (Py<PyAny>, Py<PyDict>, Py<PyAny>);

/// `context` is the second argument of each hook. `made` has the first one of a call, by its number, when it exists already.
pub(crate) fn run(host: &Schema, mut hooked: Hooked<HookIssue>, made: &[Option<Py<PyAny>>], context: &Bound<PyAny>) -> Result<Value, Fail> {
    let mut last = None;
    while let Some(call) = hooked.next_call() {
        for (path, rest) in issues(host, &call, made.get(call.number).and_then(Option::as_ref), &mut last, context)? {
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

fn functions<'a>(host: &'a Schema, py: Python) -> PyResult<&'a HashMap<TypeId, Vec<Py<PyAny>>>> {
    if let Some(functions) = host.hooks.get() {
        return Ok(functions);
    }
    // The import can run hooks itself, so it is not in a `get_or_init`, which would wait for its own end.
    let named = host.load_hooks.bind(py).call0()?;
    let types = host.objects.keys().map(|id| {
        let functions = host.schema.hooks(*id).iter().map(|hook| Ok(named.get_item(&hook.name)?.unbind()));
        Ok((*id, functions.collect::<PyResult<_>>()?))
    });
    let functions = types.collect::<PyResult<_>>()?;
    Ok(host.hooks.get_or_init(|| functions))
}

/// The type of a call and its functions: the next call has mostly the same type.
type Last<'a> = Option<(TypeId, &'a [Py<PyAny>])>;

fn issues<'a>(host: &'a Schema, call: &HookCall, made: Option<&Py<PyAny>>, last: &mut Last<'a>, context: &Bound<PyAny>) -> Result<Vec<HookIssue>, Fail> {
    let py = context.py();
    let (hook, field) = host.schema.hook(call);
    let argument = match (made, field) {
        (Some(made), _) => Ok(made.bind(py).clone()),
        (None, Some(field)) => output::field(host, py, field, &call.value),
        (None, None) => output::object(host, py, call.id, None, &call.value, None),
    };
    let argument = argument.map_err(|fail| call.path().iter().rev().fold(fail, |fail, part| fail.at(|| part.clone())))?;
    let functions = match *last {
        Some((id, functions)) if id == call.id => functions,
        _ => last.insert((call.id, &functions(host, py)?[&call.id])).1,
    };
    let found = functions[call.hook].bind(py).call1((argument, context))?;
    if found.is_none() {
        return Ok(vec![]);
    }
    let found = host.read_hook.bind(py).call1((&hook.name, found))?;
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
