//! JSON text to instances.

use std::borrow::Cow;
use std::collections::HashSet;

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyType};

use vali::shared::{float, from_number, from_text, int, number_length, plain, text_at, tree_at};
use vali::{Value, MAX_DEPTH};

use super::class::instance;
use super::{kept, scalars, Call, Kind, Plan, Shape, Slot, Union};
use crate::{output, Schema};

pub(super) fn parse<'py>(py: Python<'py>, host: &Schema, shape: &Shape, class: Option<&Bound<'py, PyType>>, input: &[u8], call: &Call) -> Option<Bound<'py, PyAny>> {
    let text = std::str::from_utf8(input).ok()?;
    let mut reader = Reader { py, host, call, text, at: 0, items: vec![], ends: vec![] };
    reader.space();
    let found = match (&shape.kind, class) {
        (Kind::Object(plan), Some(class)) => reader.object(&host.plans.objects[*plan], class, MAX_DEPTH)?,
        (_, Some(_)) => return None,
        _ => reader.value(shape, MAX_DEPTH)?,
    };
    reader.space();
    (reader.at == text.len()).then_some(found)
}

struct Reader<'a, 'py> {
    py: Python<'py>,
    host: &'a Schema,
    call: &'a Call<'a>,
    text: &'a str,
    /// Always between two characters.
    at: usize,
    /// The items of the open lists.
    items: Vec<Bound<'py, PyAny>>,
    /// The start and the end of each list and object that [`Reader::pass`] read, in order. So nested unions do not read a part of the text again and again.
    ends: Vec<(usize, usize)>,
}

/// `levels` is the count of nested levels that a value can have.
impl<'a, 'py> Reader<'a, 'py> {
    fn rest(&self) -> &'a [u8] {
        &self.text.as_bytes()[self.at..]
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip(&mut self, text: &[u8]) -> bool {
        let found = self.rest().starts_with(text);
        self.at += if found { text.len() } else { 0 };
        found
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// Go to the next part of a list or an object. `Some(false)` is its end.
    fn next(&mut self, end: &[u8]) -> Option<bool> {
        self.space();
        if self.skip(end) {
            return Some(false);
        }
        if !self.skip(b",") {
            return None;
        }
        self.space();
        Some(true)
    }

    fn object(&mut self, plan: &'a Plan, class: &Bound<'py, PyType>, levels: usize) -> Option<Bound<'py, PyAny>> {
        let levels = levels.checked_sub(1)?;
        if !self.skip(b"{") || !plan.known.covers(class) {
            return None;
        }
        let instance = instance(class)?;
        let (mut next, mut filled) = (0, 0);
        let mut others = Others::default();
        let extra = plan.new_extra(self.py);
        self.space();
        let mut is_open = !self.skip(b"}");
        while is_open {
            let key = self.key(&plan.slots, next)?;
            self.space();
            match key {
                Key::Field(found) => {
                    let slot = &plan.slots[found];
                    next = found + 1;
                    if !instance.fill(slot.offset, self.value(&slot.shape, levels)?) {
                        return None;
                    }
                    filled += 1;
                }
                Key::Other(key) => {
                    if plan.forbids {
                        return None;
                    }
                    if let Some(extra) = &extra {
                        let made = self.json(levels)?;
                        self.put(extra, &key, false, made)?;
                    } else {
                        others.add(key).then_some(())?;
                        self.other(levels)?;
                    }
                }
            }
            is_open = self.next(b"}")?;
        }
        plan.finish(self.py, self.host, self.call, &instance, filled, extra, levels)?;
        Some(instance.into_object())
    }

    /// `None` when the dict already has the key.
    fn put(&self, dict: &Bound<'py, PyDict>, key: &str, is_ascii: bool, value: Bound<'py, PyAny>) -> Option<()> {
        let count = dict.len();
        dict.set_item(new_string(self.py, key, is_ascii)?, value).ok()?;
        (dict.len() > count).then_some(())
    }

    /// The plan that the discriminator selects. It stays at the same place, and the read of the object checks the text again.
    fn member(&mut self, union: &Union) -> Option<usize> {
        let start = self.at;
        let mut is_open = self.skip(b"{");
        self.space();
        while is_open {
            let is_key = self.skip(&union.quoted) || self.string()?.0 == union.key.bind(self.py).to_str().ok()?;
            if !self.colon() {
                return None;
            }
            self.space();
            if is_key {
                let found = union.named(&self.string()?.0);
                self.at = start;
                return found;
            }
            self.pass()?;
            is_open = self.next(b"}")?;
        }
        None
    }

    /// Go to the end of a value. It finds only the end of a correct one.
    fn pass(&mut self) -> Option<()> {
        // The indexes in `ends` of the open lists and objects.
        let mut open = vec![];
        loop {
            match self.peek()? {
                b'"' => drop(self.string()?),
                b'[' | b'{' => {
                    if let Ok(i) = self.ends.binary_search_by_key(&self.at, |(start, _)| *start) {
                        self.at = self.ends[i].1;
                    } else {
                        open.push(self.ends.len());
                        self.ends.push((self.at, 0));
                        self.at += 1;
                    }
                }
                b']' | b'}' => {
                    self.at += 1;
                    self.ends[open.pop()?].1 = self.at;
                }
                // A character outside a text has one byte.
                byte if byte.is_ascii() => self.at += 1,
                _ => return None,
            }
            if open.is_empty() && matches!(self.peek(), None | Some(b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}')) {
                return Some(());
            }
        }
    }

    /// The key at this place and the colon. `next` is the slot after the one of the last key.
    fn key(&mut self, slots: &[Slot], next: usize) -> Option<Key<'a>> {
        if slots.get(next).is_some_and(|slot| self.skip(&slot.key)) {
            return Some(Key::Field(next));
        }
        if let Some(found) = slots.iter().position(|slot| self.skip(slot.quoted())) {
            return self.colon().then_some(Key::Field(found));
        }
        let name = self.string()?.0;
        if !self.colon() {
            return None;
        }
        let has = |own: &Py<PyString>| own.bind(self.py).to_str().is_ok_and(|own| own == name);
        // A key with an escape can be the key of a field.
        if let Some(found) = slots.iter().position(|slot| has(&slot.wire)) {
            return Some(Key::Field(found));
        }
        // The name of a field that has another key is an issue.
        let is_name = slots.iter().any(|slot| has(&slot.name));
        (!is_name).then_some(Key::Other(name))
    }

    fn colon(&mut self) -> bool {
        self.space();
        self.skip(b":")
    }

    /// The value of a key that the type does not have.
    fn other(&mut self, levels: usize) -> Option<()> {
        if self.peek() == Some(b'"') {
            self.string()?;
        } else {
            self.at = tree_at(self.text, self.at, levels)?.1;
        }
        Some(())
    }

    fn json(&mut self, levels: usize) -> Option<Bound<'py, PyAny>> {
        if self.peek() == Some(b'"') {
            let (text, is_ascii) = self.string()?;
            return new_string(self.py, &text, is_ascii);
        }
        let (tree, end) = tree_at(self.text, self.at, levels)?;
        self.at = end;
        kept(self.py, output::tree(self.host, self.py, &tree))
    }

    fn value(&mut self, shape: &'a Shape, levels: usize) -> Option<Bound<'py, PyAny>> {
        let py = self.py;
        if self.peek()? == b'n' {
            return (shape.nullable && self.skip(b"null")).then(|| py.None().into_bound(py));
        }
        let layers = &shape.layers;
        match &shape.kind {
            Kind::Int => {
                let n = int(self.number()?)?;
                layers.holds_number(&Value::Int(n)).then(|| PyInt::new(py, n).into_any())
            }
            Kind::Float => {
                let n = float(self.number()?)?;
                layers.holds_number(&Value::Float(n)).then(|| PyFloat::new(py, n).into_any())
            }
            Kind::Boolean => {
                let is_true = self.skip(b"true");
                (is_true || self.skip(b"false")).then(|| PyBool::new(py, is_true).to_owned().into_any())
            }
            Kind::String => {
                let (text, is_ascii) = self.string()?;
                if layers.cleans() {
                    let Value::String(text) = layers.clean(Value::String(text.into_owned())) else { return None };
                    return layers.holds_text(&text, || text.chars().count()).then(|| PyString::new(py, &text).into_any());
                }
                let made = new_string(py, &text, is_ascii)?;
                // SAFETY: `made` is an exact `str`.
                let count = || unsafe { ffi::PyUnicode_GET_LENGTH(made.as_ptr()) } as usize;
                layers.holds_text(&text, count).then_some(made)
            }
            Kind::Json => self.json(levels),
            Kind::Scalar(scalar) => {
                let found = if self.peek() == Some(b'"') {
                    let text = self.string()?.0;
                    if layers.is_empty() {
                        if let Some(made) = scalars::from_text(self.host, py, *scalar, &text) {
                            return Some(made);
                        }
                        if PyErr::occurred(py) {
                            return None;
                        }
                    }
                    from_text(*scalar, &text)?
                } else {
                    from_number(*scalar, self.number()?)?
                };
                layers.of_value(&found).is_empty().then(|| kept(py, output::scalar(self.host, py, &found)))?
            }
            Kind::Texts(texts) => {
                let (found, _) = self.string()?;
                texts.iter().find(|text| *text.text == *found).map(|text| text.object.bind(py).clone())
            }
            Kind::Object(plan) => {
                let plan = &self.host.plans.objects[*plan];
                self.object(plan, plan.known.class(py), levels)
            }
            Kind::Union(union) => {
                let plan = &self.host.plans.objects[self.member(union)?];
                self.object(plan, plan.known.class(py), levels)
            }
            Kind::List(item) => {
                let levels = levels.checked_sub(1)?;
                if !self.skip(b"[") {
                    return None;
                }
                let first = self.items.len();
                self.space();
                let mut is_open = !self.skip(b"]");
                while is_open {
                    let made = self.value(item, levels)?;
                    self.items.push(made);
                    is_open = self.next(b"]")?;
                }
                if !layers.holds_count(self.items.len() - first) {
                    return None;
                }
                PyList::new(py, self.items.drain(first..)).ok().map(Bound::into_any)
            }
            Kind::Map(item) => {
                let levels = levels.checked_sub(1)?;
                if !self.skip(b"{") {
                    return None;
                }
                let made = PyDict::new(py);
                self.space();
                let mut is_open = !self.skip(b"}");
                while is_open {
                    let (key, is_ascii) = self.string()?;
                    if !self.colon() {
                        return None;
                    }
                    self.space();
                    let value = self.value(item, levels)?;
                    self.put(&made, &key, is_ascii, value)?;
                    is_open = self.next(b"}")?;
                }
                layers.holds_count(made.len()).then(|| made.into_any())
            }
        }
    }

    fn number(&mut self) -> Option<&'a str> {
        let start = self.at;
        self.at += number_length(self.rest()).ok()?;
        Some(&self.text[start..self.at])
    }

    /// The text, and whether it is known to be ASCII.
    fn string(&mut self) -> Option<(Cow<'a, str>, bool)> {
        if self.peek() != Some(b'"') {
            return None;
        }
        let start = self.at + 1;
        let (length, is_ascii) = plain(&self.text.as_bytes()[start..]);
        let end = start + length;
        if self.text.as_bytes().get(end) == Some(&b'"') {
            self.at = end + 1;
            return Some((Cow::Borrowed(&self.text[start..end]), is_ascii));
        }
        let read;
        (read, self.at) = text_at(self.text, self.at)?;
        Some((Cow::Owned(read), false))
    }
}

enum Key<'a> {
    /// The index of the slot.
    Field(usize),
    Other(Cow<'a, str>),
}

/// The keys of an object that its type does not have.
#[derive(Default)]
struct Others<'a> {
    /// A search in a few keys is faster than a hash.
    few: Vec<Cow<'a, str>>,
    many: HashSet<Cow<'a, str>>,
}

impl<'a> Others<'a> {
    /// `false` when the object already has the key.
    fn add(&mut self, key: Cow<'a, str>) -> bool {
        if self.few.contains(&key) {
            return false;
        }
        if self.few.len() == 32 {
            return self.many.insert(key);
        }
        self.few.push(key);
        true
    }
}

/// `is_ascii` can be `false` for a text that is ASCII.
fn new_string<'py>(py: Python<'py>, text: &str, is_ascii: bool) -> Option<Bound<'py, PyAny>> {
    let length = text.len() as ffi::Py_ssize_t;
    // SAFETY: `text` is valid UTF-8 of `length` bytes. Python shares the texts of 0 and 1 characters, so only a longer text is written after `PyUnicode_New`:
    // it gives a new `str` with one byte for each character, and nothing else holds it.
    unsafe {
        if !is_ascii || length < 2 {
            return Bound::from_owned_ptr_or_opt(py, ffi::PyUnicode_DecodeUTF8(text.as_ptr().cast(), length, std::ptr::null()));
        }
        let made = Bound::from_owned_ptr_or_opt(py, ffi::PyUnicode_New(length, 0x7f))?;
        std::ptr::copy_nonoverlapping(text.as_ptr(), ffi::PyUnicode_1BYTE_DATA(made.as_ptr()), text.len());
        Some(made)
    }
}
