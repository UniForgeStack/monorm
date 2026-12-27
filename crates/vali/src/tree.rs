//! The input of a check: what a format reads, or what a host builds from its own objects.

use std::sync::Arc;

use serde_json::Value as Json;

use crate::{Value, MAX_DEPTH};

/// A value before its check. It is also the content of a `Json` field.
///
/// To drop, clone or compare a tree takes stack for each level. A host that builds a tree from its own objects stops
/// after [`MAX_DEPTH`] levels and gives [`Issue::depth`](crate::Issue::depth).
#[derive(Clone, Debug, PartialEq)]
pub enum Tree {
    Null,
    Boolean(bool),
    Number(Number),
    Text(String),
    List(Vec<Tree>),
    /// Each key one time, in the order of the source.
    Object(Vec<(String, Tree)>),
    /// A scalar that the host already has with its type, such as a date. The check takes it for a field of exactly this type.
    /// `List`, `Object` and `Json` in it, and a scalar in a `Json` field, are an issue with the code `type`.
    Scalar(Value),
}

impl Tree {
    pub(crate) fn is_null(&self) -> bool {
        matches!(self, Tree::Null | Tree::Scalar(Value::Null))
    }

    pub(crate) fn as_text(&self) -> Option<&str> {
        match self {
            Tree::Text(text) | Tree::Scalar(Value::String(text)) => Some(text),
            _ => None,
        }
    }

    /// True when no part is a `Scalar`.
    pub(crate) fn is_plain(&self) -> bool {
        match self {
            Tree::List(items) => items.iter().all(Tree::is_plain),
            Tree::Object(keys) => keys.iter().all(|(_, item)| item.is_plain()),
            Tree::Scalar(_) => false,
            _ => true,
        }
    }

    /// True when it has more than `levels` levels of objects and lists, also in a `Scalar`. It goes no deeper than that.
    pub(crate) fn is_deeper(&self, levels: usize) -> bool {
        fn is_deeper(value: &Value, levels: usize) -> bool {
            match value {
                Value::Json(tree) => tree.is_deeper(levels),
                Value::List(items) => levels == 0 || items.iter().any(|item| is_deeper(item, levels - 1)),
                Value::Object(keys) => levels == 0 || keys.iter().any(|(_, item)| is_deeper(item, levels - 1)),
                _ => false,
            }
        }
        match self {
            Tree::Scalar(value) => is_deeper(value, levels),
            Tree::List(items) => levels == 0 || items.iter().any(|item| item.is_deeper(levels - 1)),
            Tree::Object(keys) => levels == 0 || keys.iter().any(|(_, item)| item.is_deeper(levels - 1)),
            _ => false,
        }
    }

    /// The count of values in it.
    pub(crate) fn size(&self) -> usize {
        match self {
            Tree::List(items) => 1 + items.iter().map(Tree::size).sum::<usize>(),
            Tree::Object(keys) => 1 + keys.iter().map(|(_, item)| item.size()).sum::<usize>(),
            _ => 1,
        }
    }

    /// Drop a tree of any depth; the drop of the compiler is recursive and can use up the stack.
    pub(crate) fn dismantle(self) {
        let mut rest = vec![self];
        while let Some(tree) = rest.pop() {
            match tree {
                Tree::List(items) => rest.extend(items),
                Tree::Object(keys) => rest.extend(keys.into_iter().map(|(_, item)| item)),
                Tree::Scalar(Value::Json(tree)) => rest.extend(Arc::into_inner(tree)),
                Tree::Scalar(Value::List(items)) => rest.extend(Arc::into_inner(items).into_iter().flatten().map(Tree::Scalar)),
                Tree::Scalar(Value::Object(keys)) => rest.extend(Arc::into_inner(keys).into_iter().flatten().map(|(_, item)| Tree::Scalar(item))),
                _ => {}
            }
        }
    }

    /// The value of `serde_json`; `None` with a `Scalar`, with a number that is too large for an `f64`, or with more than [`MAX_DEPTH`] levels.
    /// Without the feature `arbitrary_precision` it keeps the digits only of a whole number in 64 bits, and `Map` sorts the keys without `preserve_order`.
    pub fn to_serde(&self) -> Option<Json> {
        if self.is_deeper(MAX_DEPTH) { None } else { self.convert() }
    }

    fn convert(&self) -> Option<Json> {
        Some(match self {
            Tree::Null => Json::Null,
            Tree::Boolean(b) => Json::Bool(*b),
            Tree::Number(n) => Json::Number(serde_json::from_str(n.as_str()).ok()?),
            Tree::Text(text) => Json::String(text.clone()),
            Tree::List(items) => Json::Array(items.iter().map(Tree::convert).collect::<Option<_>>()?),
            Tree::Object(keys) => Json::Object(keys.iter().map(|(key, item)| Some((key.clone(), item.convert()?))).collect::<Option<_>>()?),
            Tree::Scalar(_) => return None,
        })
    }
}

/// A list or an object that still has items to convert.
enum Open {
    List(std::vec::IntoIter<Json>, Vec<Tree>),
    /// With the key of the item in work.
    Object(serde_json::map::IntoIter, String, Vec<(String, Tree)>),
}

/// Takes a value of any depth, so that the check can refuse it.
impl From<Json> for Tree {
    fn from(mut value: Json) -> Self {
        let mut open = vec![];
        loop {
            let mut done = match value {
                Json::Null => Some(Tree::Null),
                Json::Bool(b) => Some(Tree::Boolean(b)),
                Json::Number(n) => Some(Tree::Number(Number(n.to_string()))),
                Json::String(text) => Some(Tree::Text(text)),
                Json::Array(items) => {
                    open.push(Open::List(items.into_iter(), vec![]));
                    None
                }
                Json::Object(keys) => {
                    open.push(Open::Object(keys.into_iter(), String::new(), vec![]));
                    None
                }
            };
            // Close each part that is complete, up to one with a next item.
            value = loop {
                match open.pop() {
                    None => return done.unwrap_or(Tree::Null),
                    Some(Open::List(mut rest, mut out)) => {
                        out.extend(done.take());
                        if let Some(next) = rest.next() {
                            open.push(Open::List(rest, out));
                            break next;
                        }
                        done = Some(Tree::List(out));
                    }
                    Some(Open::Object(mut rest, key, mut out)) => {
                        out.extend(done.take().map(|item| (key, item)));
                        if let Some((key, next)) = rest.next() {
                            open.push(Open::Object(rest, key, out));
                            break next;
                        }
                        done = Some(Tree::Object(out));
                    }
                }
            };
        }
    }
}

/// A number as its source text, in the form of a JSON number. Two numbers are equal when their texts are equal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Number(String);

impl Number {
    /// `None` when the text is not a JSON number, such as `NaN`, `+1`, `.5` and `01`.
    pub fn new(text: impl Into<String>) -> Option<Self> {
        let text = text.into();
        (scan(text.as_bytes()) == Ok(text.len())).then_some(Number(text))
    }

    /// The shortest text that gives `n` back; `None` for an infinity and `NaN`.
    pub fn from_f64(n: f64) -> Option<Self> {
        n.is_finite().then(|| {
            let mut out = vec![];
            crate::json::put_float(&mut out, n);
            Number(String::from_utf8(out).expect("a number is ASCII"))
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The number at the start of `text`, and its length. The error is the place that does not fit.
    pub(crate) fn at_start(text: &str) -> Result<(Self, usize), usize> {
        let length = scan(text.as_bytes())?;
        Ok((Number(text[..length].into()), length))
    }
}

impl From<i64> for Number {
    fn from(n: i64) -> Self {
        Number(n.to_string())
    }
}

impl From<u64> for Number {
    fn from(n: u64) -> Self {
        Number(n.to_string())
    }
}

/// The length of the number at the start of the text, or the place that does not fit.
pub fn scan(text: &[u8]) -> Result<usize, usize> {
    let digits = |from: usize| match text[from..].iter().take_while(|b| b.is_ascii_digit()).count() {
        0 => Err(from),
        count => Ok(from + count),
    };
    let start = usize::from(text.first() == Some(&b'-'));
    let mut at = if text.get(start) == Some(&b'0') { start + 1 } else { digits(start)? };
    if text.get(at) == Some(&b'.') {
        at = digits(at + 1)?;
    }
    if matches!(text.get(at), Some(b'e' | b'E')) {
        at = digits(at + 1 + usize::from(matches!(text.get(at + 1), Some(b'+' | b'-'))))?;
    }
    Ok(at)
}

#[cfg(test)]
mod tests;
