//! Calls the hooks of a value. The core gives each call and puts the issues in order.

use napi::sys;

use vali::{Field, Found, HookCall, Hooked, PathPart, Value};

use crate::input::Names;
use crate::js::{Js, V};
use crate::{output, Fail, Schema};

/// `context` is the second argument of each hook. An issue of a hook is an object of JavaScript that `call_hook` made.
pub(crate) fn run(host: &Schema, js: Js, mut hooked: Hooked<V>, context: V) -> Result<Value, Fail> {
    let call_hook = js.deref(host.call_hook)?;
    while let Some(call) = hooked.next_call() {
        let (hook, field) = host.schema.hook(&call);
        let found = js.call(call_hook, [js.str(&hook.name)?, argument(host, js, &call, field)?, context])?;
        for index in 0..js.len(found)? {
            let issue = js.item(found, index)?;
            let place = host.schema.place(&call, path(js, js.get(issue, js.str("path")?)?)?);
            js.set(issue, js.str("path")?, output::path(js, &place)?)?;
            hooked.add(place, issue);
        }
    }
    hooked.finish().map_err(|found| {
        let issues = found.into_iter().map(|found| match found {
            Found::Core(issue) => output::issue(host, js, &issue),
            Found::Hook(issue) => Ok(issue),
        });
        Fail::Host(host.throw(js, js.list(issues)))
    })
}

fn argument(host: &Schema, js: Js, call: &HookCall, field: Option<&Field>) -> Result<V, Fail> {
    match field {
        Some(field) => output::field(host, js, field, call.value.clone()),
        None => output::value(host, js, call.id, call.value.clone(), Names::Field),
    }
}

fn path(js: Js, path: V) -> napi::Result<Vec<PathPart>> {
    let part = |index| {
        let part = js.item(path, index)?;
        Ok(if js.type_of(part)? == sys::ValueType::napi_string {
            PathPart::Key(js.string(part)?.unwrap_or_else(|units| String::from_utf16_lossy(&units)))
        } else {
            PathPart::Index(js.number(part)? as usize)
        })
    };
    (0..js.len(path)?).map(part).collect()
}
