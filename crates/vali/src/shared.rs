//! The parts of the check that a host can call on its own objects, with no [`Tree`](crate::Tree) and no [`Value`](crate::Value).
//! The check of this crate calls the same functions, so that a host cannot have a second set of rules.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};

use crate::{Schema, TypeId, Value};

pub use crate::json::{put_float, put_int, put_scalar, put_text, text_at, tree_at};
pub use crate::rules::Layers;
pub use crate::scalar::{cut, float, from_number, from_text, from_whole, int, is_decimal_text, typed, uuid_number, uuid_text};
/// The length of the JSON number at the start of a text. The error is the place that does not fit.
pub use crate::tree::scan as number_length;

const ONES: u64 = u64::from_ne_bytes([1; 8]);
const TOPS: u64 = ONES << 7;

/// The place of the first quote, backslash or control character in 8 bytes of text.
#[inline(always)]
pub(crate) fn special(word: [u8; 8]) -> Option<usize> {
    let word = u64::from_le_bytes(word);
    let below = |x: u64, n: u64| x.wrapping_sub(ONES * n) & !x;
    // A false mark is only above a true one, so the lowest mark is exact.
    let marks = (below(word, 0x20) | below(word ^ (ONES * u64::from(b'"')), 1) | below(word ^ (ONES * u64::from(b'\\')), 1)) & TOPS;
    (marks != 0).then(|| marks.trailing_zeros() as usize / 8)
}

/// The count of bytes before the first quote, backslash or control character, and whether these bytes are all ASCII.
pub fn plain(text: &[u8]) -> (usize, bool) {
    let mut seen = 0;
    let (words, rest) = text.as_chunks::<8>();
    for (i, word) in words.iter().enumerate() {
        if let Some(place) = special(*word) {
            return (i * 8 + place, seen & TOPS == 0 && word[..place].is_ascii());
        }
        seen |= u64::from_le_bytes(*word);
    }
    let length = rest.iter().position(|b| is_special(*b)).unwrap_or(rest.len());
    (words.len() * 8 + length, seen & TOPS == 0 && rest[..length].is_ascii())
}

pub(crate) fn is_special(byte: u8) -> bool {
    matches!(byte, b'"' | b'\\' | 0..=0x1f)
}

impl Schema {
    /// The indexes of the fields that the checks of a type read, in order. `None` for a type with no check.
    pub fn check_uses(&self, id: TypeId) -> Option<Vec<usize>> {
        let checks = &self.get(id).checks;
        let uses: BTreeSet<usize> = checks.iter().flat_map(|check| check.uses()).copied().collect();
        (!checks.is_empty()).then(|| uses.into_iter().collect())
    }

    /// Does each check of a type pass? `values` are its fields by index, and `now` has no more than microseconds.
    /// Only the fields of [`Schema::check_uses`] need a value, and an absent one is null.
    pub fn passes_checks(&self, id: TypeId, values: &[Option<Value>], now: DateTime<Utc>) -> bool {
        self.get(id).checks.iter().all(|check| check.can_run(values) && check.passes(values, now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_stops_at_the_first_special_byte() {
        for special in ['"', '\\', '\u{0}', '\u{1f}'] {
            for start in 0..20 {
                for end in 0..12 {
                    let text = format!("{}{special}{}{special}", "a !#[]".repeat(4).split_at(start).0, "é\u{7f}".repeat(end));
                    assert_eq!(plain(text.as_bytes()), (start, true), "{text:?}");
                    let text = format!("é{text}");
                    assert_eq!(plain(text.as_bytes()), (start + 2, false), "{text:?}");
                }
            }
        }
        assert_eq!(plain("é ab".repeat(5).as_bytes()), (25, false));
        assert_eq!(plain(b""), (0, true));
    }
}
