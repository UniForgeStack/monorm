//! From a checked value to the values of JavaScript.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bigdecimal::num_bigint::BigInt;
use bigdecimal::BigDecimal;
use chrono::{NaiveTime, Timelike};

use vali::host::decimal_text;
use vali::{json, Code, Field, FieldType, Issue, PathPart, Tree, TypeId, Value};

use crate::input::Names;
use crate::js::{Js, V};
use crate::{Fail, Host};

pub(crate) fn value(host: &Host, js: Js, id: TypeId, value: &Value, names: Names) -> Result<V, Fail> {
    let writer = Writer { host, js, names, keys: RefCell::default() };
    writer.typed(&FieldType::Type(id), value)
}

/// The value of one field, as `value` with [`Names::Field`] has it.
pub(crate) fn field(host: &Host, js: Js, field: &Field, value: &Value) -> Result<V, Fail> {
    Writer { host, js, names: Names::Field, keys: RefCell::default() }.typed(&field.ty, value)
}

pub(crate) fn json_schema(host: &Host, js: Js, found: &json::JsonSchema) -> napi::Result<V> {
    let gaps = found.gaps.iter().map(|gap| {
        let field = gap.field.as_deref().map_or_else(|| js.null(), |field| js.str(field))?;
        object(js, [("typeName", js.str(&gap.type_name)?), ("field", field), ("rule", js.str(gap.rule)?), ("reason", js.str(&gap.reason)?)])
    });
    object(js, [("schema", tree(host, js, &found.schema)?), ("gaps", js.list(gaps)?)])
}

/// `{ path, code, parameters, message }`
pub(crate) fn issue(host: &Host, js: Js, issue: &Issue) -> napi::Result<V> {
    let parameters = js.object()?;
    for (name, parameter) in &issue.parameters {
        let parameter = match parameter {
            // A count or a place in a text. The end of a range has the type of its field.
            Value::BigInt(n) if issue.code != Code::Range => js.new_number(*n as f64)?,
            other => scalar(host, js, other)?,
        };
        js.set(parameters, js.str(name)?, parameter)?;
    }
    object(js, [("path", path(js, &issue.path)?), ("code", js.str(issue.code.as_str())?), ("parameters", parameters), ("message", js.str(&issue.message)?)])
}

pub(crate) fn path(js: Js, path: &[PathPart]) -> napi::Result<V> {
    js.list(path.iter().map(|part| match part {
        PathPart::Key(key) => js.str(key),
        PathPart::Index(index) => js.new_number(*index as f64),
    }))
}

fn object<const N: usize>(js: Js, keys: [(&str, V); N]) -> napi::Result<V> {
    let out = js.object()?;
    for (key, value) in keys {
        js.set(out, js.str(key)?, value)?;
    }
    Ok(out)
}

struct Writer<'a> {
    host: &'a Host<'a>,
    js: Js,
    names: Names,
    /// The keys of each object type, made one time.
    keys: RefCell<HashMap<TypeId, Rc<[V]>>>,
}

impl Writer<'_> {
    fn declared(&self, id: TypeId, value: &Value) -> Result<V, Fail> {
        let id = self.host.schema.member_of(id, value)?;
        match value {
            Value::Object(keys) => self.object(id, keys),
            value => Ok(scalar(self.host, self.js, value)?),
        }
    }

    fn object(&self, id: TypeId, keys: &[(String, Value)]) -> Result<V, Fail> {
        let fields = self.host.schema.fields(id);
        let names = self.names_of(id)?;
        let out = self.js.object()?;
        let mut keys = keys.iter().peekable();
        // The keys have the order of the fields.
        for (field, name) in fields.iter().zip(names.iter()) {
            let Some((_, value)) = keys.next_if(|(key, _)| *key == field.name) else {
                continue;
            };
            self.put(out, field.wire_name(), *name, self.typed(&field.ty, value)?)?;
        }
        // The keys that `@@extra(allow)` keeps.
        for (key, value) in keys {
            self.put(out, key, self.js.str(key)?, scalar(self.host, self.js, value)?)?;
        }
        Ok(out)
    }

    fn put(&self, out: V, key: &str, name: V, value: V) -> napi::Result<()> {
        // An assignment to this key changes the prototype.
        if key == "__proto__" {
            self.js.define(out, name, value)
        } else {
            self.js.set(out, name, value)
        }
    }

    fn names_of(&self, id: TypeId) -> napi::Result<Rc<[V]>> {
        if let Some(names) = self.keys.borrow().get(&id) {
            return Ok(names.clone());
        }
        let names = self.host.schema.fields(id).iter().map(|field| self.js.str(if self.names == Names::Wire { field.wire_name() } else { &field.name }));
        let names: Rc<[V]> = names.collect::<Result<Vec<_>, _>>()?.into();
        self.keys.borrow_mut().insert(id, names.clone());
        Ok(names)
    }

    fn typed(&self, ty: &FieldType, value: &Value) -> Result<V, Fail> {
        match (self.host.schema.target(ty), value) {
            (_, Value::Null) => Ok(self.js.null()?),
            (FieldType::List(items), Value::List(values)) => {
                let values = values.iter().map(|value| self.typed(&items.ty, value)).collect::<Result<Vec<_>, _>>()?;
                Ok(self.js.list(values.into_iter().map(Ok))?)
            }
            (FieldType::Map(items), Value::Object(entries)) => {
                let out = self.js.object()?;
                for (key, value) in entries.iter() {
                    self.put(out, key, self.js.str(key)?, self.typed(&items.ty, value)?)?;
                }
                Ok(out)
            }
            (FieldType::Type(id), value) => self.declared(*id, value),
            (_, value) => Ok(scalar(self.host, self.js, value)?),
        }
    }
}

/// A value whose form does not depend on the types of the schema.
fn scalar(host: &Host, js: Js, value: &Value) -> napi::Result<V> {
    match value {
        Value::Null => js.null(),
        Value::Int(n) => js.new_number((*n).into()),
        Value::BigInt(n) => js.new_bigint(*n),
        Value::Float(n) => js.new_number(*n),
        Value::Boolean(b) => js.new_boolean(*b),
        Value::String(text) | Value::Uuid(text) => js.str(text),
        Value::Bytes(bytes) => js.new_bytes(bytes),
        Value::Decimal(n) => decimal(host, js, n),
        Value::DateTime(at) => js.new_date_micros(at.timestamp_micros()),
        Value::Date(day) => js.new_date(day.and_time(NaiveTime::MIN).and_utc().timestamp_millis()),
        Value::Time(at) => js.new_date_micros(i64::from(at.num_seconds_from_midnight()) * 1_000_000 + i64::from(at.nanosecond() / 1000)),
        Value::Duration(micros) => js.construct(host.duration, js.new_bigint(*micros)?),
        Value::Json(json) => tree(host, js, json),
        Value::List(items) => js.list(items.iter().map(|item| scalar(host, js, item))),
        Value::Object(keys) => {
            let out = js.object()?;
            for (key, item) in keys.iter() {
                js.define(out, js.str(key)?, scalar(host, js, item)?)?;
            }
            Ok(out)
        }
    }
}

fn decimal(host: &Host, js: Js, n: &BigDecimal) -> napi::Result<V> {
    let text = js.str(&decimal_text(n))?;
    let made = js.construct(host.decimal, text)?;
    let (digits, scale) = n.as_bigint_and_exponent();
    if scale > 0 && digits % 10 == BigInt::ZERO {
        js.hide(made, host.decimal_text, text)?;
    }
    Ok(made)
}

fn tree(host: &Host, js: Js, value: &Tree) -> napi::Result<V> {
    match value {
        Tree::Null => js.null(),
        Tree::Boolean(b) => js.new_boolean(*b),
        // The nearest number, and an infinite one when it is too large, as `JSON.parse` does.
        Tree::Number(n) => js.new_number(n.as_str().parse().unwrap_or(f64::NAN)),
        Tree::Text(text) => js.str(text),
        Tree::List(items) => js.list(items.iter().map(|item| tree(host, js, item))),
        Tree::Object(keys) => {
            let out = js.object()?;
            for (key, item) in keys {
                let (name, item) = (js.str(key)?, tree(host, js, item)?);
                if key == "__proto__" {
                    js.define(out, name, item)?;
                } else {
                    js.set(out, name, item)?;
                }
            }
            Ok(out)
        }
        Tree::Scalar(value) => scalar(host, js, value),
    }
}
