//! From a checked value to the values of JavaScript.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bigdecimal::BigDecimal;
use chrono::NaiveTime;

use vali::{json, Code, FieldType, Issue, PathPart, Tree, TypeId, TypeKind, Value};

use crate::input::Names;
use crate::js::{Js, V};
use crate::{Fail, Schema};

pub(crate) fn value(host: &Schema, js: Js, id: TypeId, value: Value, names: Names) -> Result<V, Fail> {
    let writer = Writer { host, js, names, keys: RefCell::default() };
    Ok(writer.declared(id, value)?)
}

pub(crate) fn json_schema(host: &Schema, js: Js, found: &json::JsonSchema) -> napi::Result<V> {
    let gaps = found.gaps.iter().map(|gap| {
        let field = gap.field.as_deref().map_or_else(|| js.null(), |field| js.str(field))?;
        object(js, [("typeName", js.str(&gap.type_name)?), ("field", field), ("rule", js.str(gap.rule)?), ("reason", js.str(&gap.reason)?)])
    });
    object(js, [("schema", tree(host, js, &found.schema)?), ("gaps", js.list(gaps)?)])
}

/// A list of `{ path, code, parameters, message }`.
pub(crate) fn issues(host: &Schema, js: Js, issues: &[Issue]) -> napi::Result<V> {
    js.list(issues.iter().map(|issue| {
        let path = js.list(issue.path.iter().map(|part| match part {
            PathPart::Key(key) => js.str(key),
            PathPart::Index(index) => js.new_number(*index as f64),
        }))?;
        let parameters = js.object()?;
        for (name, parameter) in &issue.parameters {
            let parameter = match parameter {
                // A count or a place in a text. The end of a range has the type of its field.
                Value::BigInt(n) if issue.code != Code::Range => js.new_number(*n as f64)?,
                other => scalar(host, js, other)?,
            };
            js.set(parameters, js.str(name)?, parameter)?;
        }
        object(js, [("path", path), ("code", js.str(issue.code.as_str())?), ("parameters", parameters), ("message", js.str(&issue.message)?)])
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
    host: &'a Schema,
    js: Js,
    names: Names,
    /// The keys of each object type, made one time.
    keys: RefCell<HashMap<TypeId, Rc<[V]>>>,
}

impl Writer<'_> {
    fn declared(&self, id: TypeId, value: Value) -> napi::Result<V> {
        match (&self.host.schema.get(id).kind, value) {
            (TypeKind::Object(_), Value::Object(keys)) => self.object(id, keys),
            (TypeKind::Union { members, discriminator }, Value::Object(keys)) => {
                let member = discriminator.as_ref().and_then(|by| {
                    let (_, kind) = keys.iter().find(|(name, _)| *name == by.field)?;
                    let index = by.literals.iter().position(|text| matches!(kind, Value::String(kind) if kind == text))?;
                    members.get(index)
                });
                self.object(member.copied().unwrap_or(members[0]), keys)
            }
            (_, value) => scalar(self.host, self.js, &value),
        }
    }

    fn object(&self, id: TypeId, keys: Vec<(String, Value)>) -> napi::Result<V> {
        let TypeKind::Object(fields) = &self.host.schema.get(id).kind else {
            unreachable!("only an object type has an object as its value");
        };
        let names = self.names_of(id)?;
        let out = self.js.object()?;
        let mut keys = keys.into_iter().peekable();
        // The keys have the order of the fields.
        for (field, name) in fields.iter().zip(names.iter()) {
            let Some((_, value)) = keys.next_if(|(key, _)| *key == field.name) else {
                continue;
            };
            let made = match value {
                Value::List(items) if field.list => self.js.list(items.into_iter().map(|item| self.item(&field.ty, item)))?,
                value => self.item(&field.ty, value)?,
            };
            if field.wire_name() == "__proto__" {
                self.js.define(out, *name, made)?;
            } else {
                self.js.set(out, *name, made)?;
            }
        }
        Ok(out)
    }

    fn names_of(&self, id: TypeId) -> napi::Result<Rc<[V]>> {
        if let Some(names) = self.keys.borrow().get(&id) {
            return Ok(names.clone());
        }
        let TypeKind::Object(fields) = &self.host.schema.get(id).kind else {
            return Ok(Rc::new([]));
        };
        let names = fields.iter().map(|field| self.js.str(if self.names == Names::Wire { field.wire_name() } else { &field.name }));
        let names: Rc<[V]> = names.collect::<Result<Vec<_>, _>>()?.into();
        self.keys.borrow_mut().insert(id, names.clone());
        Ok(names)
    }

    fn item(&self, ty: &FieldType, value: Value) -> napi::Result<V> {
        match (ty, value) {
            (_, Value::Null) => self.js.null(),
            (FieldType::Type(id), value) => self.declared(*id, value),
            (_, value) => scalar(self.host, self.js, &value),
        }
    }
}

/// A value whose form does not depend on the types of the schema.
fn scalar(host: &Schema, js: Js, value: &Value) -> napi::Result<V> {
    match value {
        Value::Null => js.null(),
        Value::Int(n) => js.new_number((*n).into()),
        Value::BigInt(n) => js.new_bigint(*n),
        Value::Float(n) => js.new_number(*n),
        Value::Boolean(b) => js.new_boolean(*b),
        Value::String(text) | Value::Uuid(text) => js.str(text),
        Value::Bytes(bytes) => js.new_bytes(bytes),
        Value::Decimal(n) => js.construct(host.decimal, js.str(&decimal_text(n))?),
        Value::DateTime(at) => js.new_date(at.timestamp_millis()),
        Value::Date(day) => js.new_date(day.and_time(NaiveTime::MIN).and_utc().timestamp_millis()),
        Value::Time(at) => js.new_date(at.signed_duration_since(NaiveTime::MIN).num_milliseconds()),
        Value::Duration(micros) => js.construct(host.duration, js.new_bigint(*micros)?),
        Value::Json(json) => tree(host, js, json),
        Value::List(items) => js.list(items.iter().map(|item| scalar(host, js, item))),
        Value::Object(keys) => {
            let out = js.object()?;
            for (key, item) in keys {
                js.define(out, js.str(key)?, scalar(host, js, item)?)?;
            }
            Ok(out)
        }
    }
}

fn tree(host: &Schema, js: Js, value: &Tree) -> napi::Result<V> {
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

/// The exact digits, in a short form also with a large exponent.
fn decimal_text(n: &BigDecimal) -> String {
    let (digits, scale) = n.as_bigint_and_exponent();
    format!("{digits}E{}", -scale)
}
