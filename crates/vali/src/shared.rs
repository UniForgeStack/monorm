//! The parts of the check that a host can call on its own objects, with no [`Tree`](crate::Tree) and no [`Value`](crate::Value).
//! The check of this crate calls the same functions, so that a host cannot have a second set of rules.

use crate::{Schema, TypeId};

pub use crate::json::{put_float, put_int, put_scalar, put_text, text_at, tree_at};
pub use crate::rules::Layers;
pub use crate::scalar::{float, from_number, from_text, from_whole, int, is_decimal_text, typed, uuid_number, uuid_text};
/// The length of the JSON number at the start of a text. The error is the place that does not fit.
pub use crate::tree::scan as number_length;

const ONES: u64 = u64::from_ne_bytes([1; 8]);
const TOPS: u64 = ONES << 7;

/// The count of bytes before the first quote, backslash or control character, and whether these bytes are all ASCII.
pub fn plain(text: &[u8]) -> (usize, bool) {
    let mut seen = 0;
    let (words, rest) = text.as_chunks::<8>();
    for (i, word) in words.iter().enumerate() {
        let word = u64::from_le_bytes(*word);
        let below = |x: u64, n: u64| x.wrapping_sub(ONES * n) & !x;
        // A false mark is only above a true one, so the lowest mark is exact.
        let marks = (below(word, 0x20) | below(word ^ (ONES * u64::from(b'"')), 1) | below(word ^ (ONES * u64::from(b'\\')), 1)) & TOPS;
        if marks != 0 {
            let place = marks.trailing_zeros() / 8;
            let before = word & !(u64::MAX << (place * 8));
            return (i * 8 + place as usize, (seen | before) & TOPS == 0);
        }
        seen |= word;
    }
    let length = rest.iter().position(|b| matches!(b, b'"' | b'\\' | 0..=0x1f)).unwrap_or(rest.len());
    (words.len() * 8 + length, seen & TOPS == 0 && rest[..length].is_ascii())
}

impl Schema {
    /// The type has a check or a hook, so its value is not only the value of its fields.
    pub fn has_checks(&self, id: TypeId) -> bool {
        let target = self.get(id);
        !target.checks.is_empty() || !target.hooks.is_empty()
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
