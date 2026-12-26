//! From a value of JavaScript to a [`Tree`]. What the validator cannot hold becomes [`foreign`], so that it is an issue at its path.

use bigdecimal::BigDecimal;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc};
use napi::sys;

use vali::{Discriminator, Field, FieldType, Issue, Number, Scalar, Tree, TypeId, TypeKind, Value, MAX_DEPTH};

use crate::js::{Js, V};
use crate::{Fail, Schema};

/// The keys of an object of JavaScript.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Names {
    /// The keys of the JSON, with `@alias`.
    Wire,
    /// The names of the fields. A key that is not a field is not there.
    Field,
}

pub(crate) fn tree(host: &Schema, js: Js, id: TypeId, value: V, names: Names) -> Result<Tree, Fail> {
    Reader { host, js, names }.any(Some(&FieldType::Type(id)), value, MAX_DEPTH)
}

/// The bytes of a text that is not UTF-16. The reader of JSON refuses them at their place.
pub(crate) fn encoded(units: &[u16]) -> Vec<u8> {
    let mut out = vec![];
    for part in char::decode_utf16(units.iter().copied()) {
        match part {
            Ok(c) => out.extend(c.encode_utf8(&mut [0; 4]).bytes()),
            Err(e) => {
                let unit = e.unpaired_surrogate();
                out.extend([0xe0 | (unit >> 12) as u8, 0x80 | (unit >> 6 & 0x3f) as u8, 0x80 | (unit & 0x3f) as u8]);
            }
        }
    }
    out
}

/// A value that has the type of no field, so each check gives an issue with the code `type` for it.
fn foreign() -> Tree {
    Tree::Scalar(Value::List(vec![]))
}

struct Reader<'a> {
    host: &'a Schema,
    js: Js,
    names: Names,
}

impl<'a> Reader<'a> {
    /// `expected` is the type at this place: a `Date` of JavaScript is one of three scalars. `levels` is how many levels are left.
    fn any(&self, expected: Option<&'a FieldType>, value: V, levels: usize) -> Result<Tree, Fail> {
        let js = self.js;
        let scalar = match expected {
            Some(FieldType::Scalar(scalar)) => Some(*scalar),
            _ => None,
        };
        Ok(match js.type_of(value)? {
            sys::ValueType::napi_null => Tree::Null,
            sys::ValueType::napi_boolean => Tree::Boolean(js.boolean(value)?),
            sys::ValueType::napi_string => js.string(value)?.map_or_else(|_| foreign(), Tree::Text),
            sys::ValueType::napi_number => number(js.number(value)?, scalar).map_or_else(foreign, Tree::Number),
            sys::ValueType::napi_bigint => match (scalar, js.bigint(value)?) {
                (Some(Scalar::Int | Scalar::BigInt), Some(n)) => Tree::Number(n.into()),
                _ => foreign(),
            },
            sys::ValueType::napi_object => {
                let next = || levels.checked_sub(1).ok_or_else(Issue::depth);
                if js.is_array(value)? {
                    self.list(expected, value, next()?)?
                } else if js.is_plain(value)? {
                    self.object(expected, value, next()?)?
                } else {
                    self.instance(scalar, value)?.map_or_else(foreign, Tree::Scalar)
                }
            }
            _ => foreign(),
        })
    }

    fn list(&self, expected: Option<&'a FieldType>, value: V, levels: usize) -> Result<Tree, Fail> {
        (0..self.js.len(value)?).map(|index| self.any(expected, self.js.item(value, index)?, levels)).collect::<Result<_, _>>().map(Tree::List)
    }

    fn object(&self, expected: Option<&'a FieldType>, value: V, levels: usize) -> Result<Tree, Fail> {
        let js = self.js;
        let keys = js.keys(value)?;
        let mut found = vec![];
        for index in 0..js.len(keys)? {
            let key = js.item(keys, index)?;
            let item = js.get(value, key)?;
            if js.type_of(item)? == sys::ValueType::napi_undefined {
                continue;
            }
            match js.string(key)? {
                Ok(key) => found.push((key, item)),
                Err(_) => return Ok(foreign()),
            }
        }
        let (fields, by) = match expected {
            Some(FieldType::Type(id)) => self.shape(*id, &found)?,
            _ => (None, None),
        };
        let mut out = Vec::with_capacity(found.len());
        for (key, item) in found {
            let field = fields.and_then(|fields| fields.iter().find(|field| self.name(field) == key));
            let ty = field.map(|field| &field.ty);
            match field {
                _ if self.names == Names::Wire => out.push((key, self.any(ty, item, levels)?)),
                Some(field) => out.push((field.wire_name().to_owned(), self.any(ty, item, levels)?)),
                // No member of the union has this value, and the issue is at the key of the JSON.
                None => match by {
                    Some(by) if fields.is_none() && by.field == key => out.push((by.key.clone(), self.any(None, item, levels)?)),
                    Some(_) => {}
                    None if fields.is_some() => {}
                    None => out.push((key, self.any(None, item, levels)?)),
                },
            }
        }
        Ok(Tree::Object(out))
    }

    fn name<'f>(&self, field: &'f Field) -> &'f str {
        match self.names {
            Names::Wire => field.wire_name(),
            Names::Field => &field.name,
        }
    }

    /// The fields of the object type that the keys select, and what selects it.
    #[allow(clippy::type_complexity)]
    fn shape(&self, id: TypeId, keys: &[(String, V)]) -> Result<(Option<&'a [Field]>, Option<&'a Discriminator>), Fail> {
        let host = self.host;
        let fields = |id: TypeId| match &host.schema.get(id).kind {
            TypeKind::Object(fields) => Some(&fields[..]),
            _ => None,
        };
        let TypeKind::Union { members, discriminator } = &host.schema.get(id).kind else {
            return Ok((fields(id), None));
        };
        let Some(by) = discriminator else {
            return Ok((members.first().and_then(|id| fields(*id)), None));
        };
        let name = if self.names == Names::Wire { &by.key } else { &by.field };
        let member = match keys.iter().find(|(key, _)| key == name) {
            Some((_, kind)) if self.js.type_of(*kind)? == sys::ValueType::napi_string => {
                let kind = self.js.string(*kind)?.ok();
                by.literals.iter().position(|text| kind.as_ref() == Some(text)).and_then(|index| members.get(index))
            }
            _ => None,
        };
        Ok((member.and_then(|id| fields(*id)), Some(by)))
    }

    /// The scalar in an instance of a class; `None` for another class, or when `scalar` cannot hold it.
    fn instance(&self, scalar: Option<Scalar>, value: V) -> Result<Option<Value>, Fail> {
        let js = self.js;
        if let Some(millis) = js.millis(value)? {
            return Ok(date(millis, scalar));
        }
        if let Some(bytes) = js.uint8array(value)? {
            return Ok(Some(Value::Bytes(bytes)));
        }
        if js.is_instance(value, self.host.duration)? {
            let micros = js.get(value, js.str("micros")?)?;
            return Ok(js.bigint(micros)?.map(Value::Duration));
        }
        if self.is_decimal(value)? {
            let text = js.string(js.to_text(value)?)?.ok();
            return Ok(text.and_then(|text| text.parse::<BigDecimal>().ok()).map(Value::Decimal));
        }
        Ok(None)
    }

    /// The same test as `Decimal.isDecimal`, so a second copy of `decimal.js` works too.
    fn is_decimal(&self, value: V) -> Result<bool, Fail> {
        let js = self.js;
        if js.is_instance(value, self.host.decimal)? {
            return Ok(true);
        }
        let tag = js.get(value, js.str("toStringTag")?)?;
        Ok(js.type_of(tag)? == sys::ValueType::napi_string && js.string(tag)?.is_ok_and(|tag| tag == "[object Decimal]"))
    }
}

/// `None` when it is not finite, or when an `Int` or a `BigInt` is perhaps not the number that the caller wrote.
fn number(n: f64, scalar: Option<Scalar>) -> Option<Number> {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    if matches!(scalar, Some(Scalar::Int | Scalar::BigInt)) && n.abs() > MAX_SAFE {
        return None;
    }
    // The text that `JSON.stringify` gives, but with the sign of `-0`.
    if n.fract() == 0.0 && n.abs() < 1e21 {
        return Number::new(n.to_string());
    }
    Number::from_f64(n)
}

fn date(millis: f64, scalar: Option<Scalar>) -> Option<Value> {
    if !millis.is_finite() {
        return None;
    }
    let at = DateTime::<Utc>::from_timestamp_millis(millis as i64).filter(|at| (1..=9999).contains(&at.year()))?;
    match scalar? {
        Scalar::DateTime => Some(Value::DateTime(at)),
        Scalar::Date => (at.time() == NaiveTime::MIN).then(|| Value::Date(at.date_naive())),
        Scalar::Time => (Some(at.date_naive()) == NaiveDate::from_ymd_opt(1970, 1, 1)).then(|| Value::Time(at.time())),
        _ => None,
    }
}
