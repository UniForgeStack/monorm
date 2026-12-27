//! The JSON text of RFC 8259 as a tree.

use std::collections::HashSet;

use crate::shared::plain;
use crate::tree::Number;
use crate::{Issue, Tree, MAX_DEPTH};

/// The tree of a JSON text in UTF-8, or the one issue of the text.
/// A key that an object has twice is an error at the second one, because two readers can take two different values.
/// The text has at most [`MAX_DEPTH`] levels of objects and lists; the reader stops at the first level above it.
pub fn read(input: &[u8]) -> Result<Tree, Issue> {
    let text = match std::str::from_utf8(input) {
        Ok(text) => text,
        Err(e) => {
            let good = std::str::from_utf8(&input[..e.valid_up_to()]).unwrap_or_default();
            return Err(syntax(good, "the text is not UTF-8"));
        }
    };
    let mut reader = Reader { text, at: 0 };
    reader.all().map_err(|stop| match stop {
        Stop::Syntax(reason) => syntax(&text[..reader.at], reason),
        Stop::Depth => Issue::depth(),
    })
}

/// The string whose first quote is at `at`, with its escapes read, and the place after it.
pub fn text_at(text: &str, at: usize) -> Option<(String, usize)> {
    let mut reader = Reader { text, at };
    let found = reader.string().ok()?;
    Some((found, reader.at))
}

/// The value at `at`, and the place after it. `levels` is the count of nested levels that it can have.
pub fn tree_at(text: &str, at: usize, levels: usize) -> Option<(Tree, usize)> {
    let mut reader = Reader { text, at };
    let found = reader.value(levels).ok()?;
    Some((found, reader.at))
}

fn syntax(before: &str, reason: &str) -> Issue {
    let line = before.bytes().filter(|b| *b == b'\n').count() + 1;
    let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
    Issue::json(line, column, reason)
}

enum Stop {
    /// At the place of the reader.
    Syntax(&'static str),
    Depth,
}

type Read<T> = Result<T, Stop>;

struct Reader<'t> {
    text: &'t str,
    /// Always between two characters.
    at: usize,
}

impl Reader<'_> {
    fn all(&mut self) -> Read<Tree> {
        let tree = self.value(MAX_DEPTH)?;
        self.space();
        if self.at == self.text.len() { Ok(tree) } else { Err(Stop::Syntax("text after the value")) }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// `levels` is the count of nested levels that the value can have.
    fn value(&mut self, levels: usize) -> Read<Tree> {
        self.space();
        match self.peek() {
            Some(b'{' | b'[') if levels == 0 => Err(Stop::Depth),
            Some(b'{') => self.object(levels - 1),
            Some(b'[') => self.list(levels - 1),
            Some(b'"') => Ok(Tree::Text(self.string()?)),
            Some(b'-' | b'0'..=b'9') => match Number::at_start(&self.text[self.at..]) {
                Ok((number, length)) => {
                    self.at += length;
                    Ok(Tree::Number(number))
                }
                Err(place) => {
                    self.at += place;
                    Err(Stop::Syntax("expected a digit"))
                }
            },
            _ => {
                let words = [("null", Tree::Null), ("true", Tree::Boolean(true)), ("false", Tree::Boolean(false))];
                let found = words.into_iter().find(|(word, _)| self.text[self.at..].starts_with(word));
                let (word, tree) = found.ok_or(Stop::Syntax("expected a value"))?;
                self.at += word.len();
                Ok(tree)
            }
        }
    }

    fn list(&mut self, levels: usize) -> Read<Tree> {
        self.at += 1;
        let mut items = vec![];
        self.space();
        if self.skip(b']') {
            return Ok(Tree::List(items));
        }
        loop {
            items.push(self.value(levels)?);
            self.space();
            if self.skip(b']') {
                return Ok(Tree::List(items));
            }
            if !self.skip(b',') {
                return Err(Stop::Syntax("expected `,` or `]`"));
            }
        }
    }

    fn object(&mut self, levels: usize) -> Read<Tree> {
        self.at += 1;
        let (mut keys, mut places) = (vec![], vec![]);
        self.space();
        if self.skip(b'}') {
            return Ok(Tree::Object(keys));
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(Stop::Syntax("expected a key in double quotes"));
            }
            places.push(self.at);
            let key = self.string()?;
            self.space();
            if !self.skip(b':') {
                return Err(Stop::Syntax("expected `:`"));
            }
            keys.push((key, self.value(levels)?));
            self.space();
            if self.skip(b'}') {
                if let Some(i) = repeated(&keys) {
                    self.at = places[i];
                    return Err(Stop::Syntax("the object has this key twice"));
                }
                return Ok(Tree::Object(keys));
            }
            if !self.skip(b',') {
                return Err(Stop::Syntax("expected `,` or `}`"));
            }
        }
    }

    fn string(&mut self) -> Read<String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = &self.text[self.at..];
            let length = plain(rest.as_bytes()).0;
            out.push_str(&rest[..length]);
            self.at += length;
            match self.peek() {
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => out.push(self.escape()?),
                Some(_) => return Err(Stop::Syntax("a control character in a string")),
                None => return Err(Stop::Syntax("a string has no end")),
            }
        }
    }

    /// An error is at the backslash.
    fn escape(&mut self) -> Read<char> {
        let rest = &self.text.as_bytes()[self.at + 1..];
        let (c, length) = match rest.first() {
            Some(b'"') => ('"', 2),
            Some(b'\\') => ('\\', 2),
            Some(b'/') => ('/', 2),
            Some(b'b') => ('\u{8}', 2),
            Some(b'f') => ('\u{c}', 2),
            Some(b'n') => ('\n', 2),
            Some(b'r') => ('\r', 2),
            Some(b't') => ('\t', 2),
            Some(b'u') => {
                let first = hex(&rest[1..]).ok_or(Stop::Syntax("expected 4 hexadecimal digits after `\\u`"))?;
                let second = if (0xd800..0xdc00).contains(&first) { rest[5..].strip_prefix(b"\\u").and_then(hex) } else { None };
                let (code, length) = match second {
                    Some(low @ 0xdc00..=0xdfff) => (0x10000 + ((first - 0xd800) << 10) + (low - 0xdc00), 12),
                    _ => (first, 6),
                };
                (char::from_u32(code).ok_or(Stop::Syntax("one half of a surrogate pair"))?, length)
            }
            _ => return Err(Stop::Syntax("an unknown escape in a string")),
        };
        self.at += length;
        Ok(c)
    }
}

fn hex(text: &[u8]) -> Option<u32> {
    text.get(..4)?.iter().try_fold(0, |n, b| Some(n * 16 + char::from(*b).to_digit(16)?))
}

/// The first key that is equal to a key before it.
fn repeated(keys: &[(String, Tree)]) -> Option<usize> {
    if keys.len() <= 16 {
        return keys.iter().enumerate().position(|(i, (key, _))| keys[..i].iter().any(|(other, _)| other == key));
    }
    let mut seen = HashSet::with_capacity(keys.len());
    keys.iter().position(|(key, _)| !seen.insert(key))
}

#[cfg(test)]
mod tests;
