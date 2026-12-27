//! The scalars: what each one accepts, and its text form.

use base64::engine::{general_purpose::{GeneralPurpose, STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD}};
use base64::Engine;
use bigdecimal::{BigDecimal, ToPrimitive, Zero};
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, SubsecRound, Timelike, Utc};

use crate::{Mode, Number, Scalar, Tree, Value};

const SECOND: u128 = 1_000_000;
const DAY: u128 = 86_400 * SECOND;

/// The most digits of a `Decimal`, written without an exponent.
const MAX_DIGITS: usize = 1_000;

/// The two alphabets, each with all of its padding or with none.
const LAX_BASE64: [GeneralPurpose; 4] = [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD];

/// The value that a part of the input stands for; `None` when it is not a value of the scalar.
pub(crate) fn read(scalar: Scalar, input: Tree, mode: Mode) -> Option<Value> {
    let is_lax = mode == Mode::Lax;
    match (scalar, input) {
        (_, Tree::Scalar(value)) => typed(scalar, value),
        (Scalar::Json, input) => input.is_plain().then(|| Value::Json(input.into())),
        (Scalar::String, Tree::Text(text)) => Some(Value::String(text)),
        (Scalar::Boolean, Tree::Boolean(b)) => Some(Value::Boolean(b)),
        (_, Tree::Text(text)) => from_text(scalar, &text).or_else(|| if is_lax { lax_text(scalar, text.trim()) } else { None }),
        (_, Tree::Number(n)) => from_number(scalar, n.as_str()).or_else(|| if is_lax { lax_number(scalar, n.as_str()) } else { None }),
        _ => None,
    }
}

/// A value of a host, in the limits that the text form of the scalar has; `None` when it has another type or no such text.
pub fn typed(scalar: Scalar, value: Value) -> Option<Value> {
    Some(match (scalar, value) {
        (Scalar::DateTime, Value::DateTime(at)) => Value::DateTime(cut(in_years(at)?)),
        (Scalar::Date, Value::Date(date)) if (1..=9999).contains(&date.year()) => Value::Date(date),
        // `chrono` holds second 60 as more than 999,999,999 nanoseconds.
        (Scalar::Time, Value::Time(time)) if time.nanosecond() < 1_000_000_000 => Value::Time(time.trunc_subsecs(6)),
        (Scalar::Uuid, Value::Uuid(text)) => Value::Uuid(uuid(&text)?),
        (Scalar::Decimal, Value::Decimal(n)) if has_short_text(&n) => Value::Decimal(n),
        (Scalar::Float, Value::Float(n)) if n.is_finite() => Value::Float(n),
        (Scalar::Int, value @ Value::Int(_))
        | (Scalar::BigInt, value @ Value::BigInt(_))
        | (Scalar::Boolean, value @ Value::Boolean(_))
        | (Scalar::String, value @ Value::String(_))
        | (Scalar::Duration, value @ Value::Duration(_))
        | (Scalar::Bytes, value @ Value::Bytes(_)) => value,
        _ => return None,
    })
}

/// The text that `from_text` reads to the same value; `None` for a value of another type, and for a scalar with no text form.
pub(crate) fn to_text(scalar: Scalar, value: &Value) -> Option<String> {
    let mut out = String::with_capacity(32);
    match typed(scalar, value.clone())? {
        Value::Decimal(n) if n.is_zero() && n.fractional_digit_count() <= 0 => out.push('0'),
        Value::Decimal(n) => return Some(n.to_plain_string()),
        Value::DateTime(at) => {
            put_date(&mut out, at.date_naive());
            out.push('T');
            put_time(&mut out, at.time());
            out.push('Z');
        }
        Value::Date(date) => put_date(&mut out, date),
        Value::Time(time) => put_time(&mut out, time),
        Value::Uuid(text) => return Some(text),
        Value::Duration(micros) => return Some(duration_text(micros)),
        Value::Bytes(bytes) => return Some(STANDARD.encode(bytes)),
        _ => return None,
    }
    Some(out)
}

/// The year is 1 to 9999.
fn put_date(out: &mut String, date: NaiveDate) {
    put_digits::<4>(out, date.year().unsigned_abs());
    out.push('-');
    put_digits::<2>(out, date.month());
    out.push('-');
    put_digits::<2>(out, date.day());
}

fn put_time(out: &mut String, time: NaiveTime) {
    put_digits::<2>(out, time.hour());
    out.push(':');
    put_digits::<2>(out, time.minute());
    out.push(':');
    put_digits::<2>(out, time.second());
    put_fraction(out, time.nanosecond() / 1_000);
}

/// The digits of a part of a second, with the point.
fn put_fraction(out: &mut String, micros: u32) {
    if micros > 0 {
        out.push('.');
        put_digits::<6>(out, micros);
    }
}

/// The last `N` digits, with zeros before a short number.
fn put_digits<const N: usize>(out: &mut String, n: u32) {
    let mut digits = ['0'; N];
    let mut rest = n;
    for digit in digits.iter_mut().rev() {
        *digit = char::from(b'0' + (rest % 10) as u8);
        rest /= 10;
    }
    out.extend(digits);
}

/// ISO 8601 with hours, minutes and seconds. The grammar has no hours with seconds and no minutes, so such a value gets `0M`.
fn duration_text(micros: i64) -> String {
    let size = u128::from(micros.unsigned_abs());
    let (hours, minutes, seconds) = (size / (3600 * SECOND), size / (60 * SECOND) % 60, size % (60 * SECOND));
    let mut out = String::from(if micros < 0 { "-PT" } else { "PT" });
    if hours > 0 {
        out += &format!("{hours}H");
    }
    if minutes > 0 || hours > 0 && seconds > 0 {
        out += &format!("{minutes}M");
    }
    if seconds > 0 || size == 0 {
        out += &(seconds / SECOND).to_string();
        put_fraction(&mut out, (seconds % SECOND) as u32);
        out.push('S');
    }
    out
}

/// The value of the text of a JSON number, in the strict mode.
pub fn from_number(scalar: Scalar, n: &str) -> Option<Value> {
    Some(match scalar {
        Scalar::Int => Value::Int(int(n)?),
        Scalar::BigInt => Value::BigInt(n.parse().ok()?),
        Scalar::Float => Value::Float(float(n)?),
        Scalar::Decimal => Value::Decimal(limited_decimal(n)?),
        _ => return None,
    })
}

/// The value of an integer of a host that has no type for each size, in the strict mode.
pub fn from_whole(scalar: Scalar, n: i64) -> Option<Value> {
    Some(match scalar {
        Scalar::Int => Value::Int(i32::try_from(n).ok()?),
        Scalar::BigInt => Value::BigInt(n),
        Scalar::Float => Value::Float(n as f64),
        Scalar::Decimal => Value::Decimal(n.into()),
        _ => return None,
    })
}

/// The `Int` of the text of a JSON number.
pub fn int(n: &str) -> Option<i32> {
    n.parse().ok()
}

/// The `Float` of the text of a JSON number.
pub fn float(n: &str) -> Option<f64> {
    n.parse().ok().filter(|n: &f64| n.is_finite())
}

fn lax_text(scalar: Scalar, text: &str) -> Option<Value> {
    if let Some(value) = from_text(scalar, text) {
        return Some(value);
    }
    Some(match scalar {
        // `parse` takes one sign and refuses each other character.
        Scalar::Int => Value::Int(text.parse().ok()?),
        Scalar::BigInt => Value::BigInt(text.parse().ok()?),
        Scalar::Float => return from_number(scalar, Number::new(text)?.as_str()),
        Scalar::Decimal => Value::Decimal(limited_decimal(text)?),
        Scalar::Boolean => {
            let is = |texts: [&str; 4]| texts.iter().any(|t| text.eq_ignore_ascii_case(t));
            match (is(["true", "1", "yes", "on"]), is(["false", "0", "no", "off"])) {
                (true, _) => Value::Boolean(true),
                (_, true) => Value::Boolean(false),
                _ => return None,
            }
        }
        Scalar::DateTime => Value::DateTime(cut(lax_instant(text)?)),
        Scalar::Date => {
            let at = lax_instant(text)?;
            Value::Date((at.time() == NaiveTime::MIN).then(|| at.date_naive())?)
        }
        Scalar::Time if text.len() == 5 => Value::Time(time(&format!("{text}:00"))?),
        Scalar::Uuid if text.len() == 32 && text.is_ascii() => Value::Uuid(uuid(&[&text[..8], &text[8..12], &text[12..16], &text[16..20], &text[20..]].join("-"))?),
        Scalar::Bytes => Value::Bytes(LAX_BASE64.iter().find_map(|engine| engine.decode(text).ok())?),
        _ => return None,
    })
}

fn lax_number(scalar: Scalar, n: &str) -> Option<Value> {
    let whole = |n: BigDecimal| if n.is_integer() { n.to_i64() } else { None };
    Some(match scalar {
        Scalar::Int => Value::Int(whole(limited_decimal(n)?)?.try_into().ok()?),
        Scalar::BigInt => Value::BigInt(whole(limited_decimal(n)?)?),
        Scalar::Boolean => Value::Boolean(match n {
            "0" => false,
            "1" => true,
            _ => return None,
        }),
        Scalar::Duration => Value::Duration(whole(limited_decimal(n)? * BigDecimal::from(SECOND as u64))?),
        _ => return None,
    })
}

/// A space in place of the `T`, and UTC when the text has no offset.
fn lax_instant(text: &str) -> Option<DateTime<Utc>> {
    if !text.is_ascii() {
        return None;
    }
    let text = match text.split_at_checked(10) {
        Some((date, rest)) if rest.starts_with(' ') => format!("{date}T{}", &rest[1..]),
        _ => text.into(),
    };
    instant(&text).or_else(|| instant(&(text + "Z")))
}

/// A scalar with a special text form; `None` for each other scalar.
pub fn from_text(scalar: Scalar, text: &str) -> Option<Value> {
    Some(match scalar {
        Scalar::Decimal => Value::Decimal(if is_too_long(text) { None } else { decimal(text) }?),
        Scalar::DateTime => Value::DateTime(cut(instant(text)?)),
        Scalar::Date => Value::Date(date(text)?),
        Scalar::Time => Value::Time(time(text)?),
        Scalar::Uuid => Value::Uuid(uuid(text)?),
        Scalar::Duration => Value::Duration(duration(text)?),
        Scalar::Bytes => Value::Bytes(STANDARD.decode(text).ok()?),
        _ => return None,
    })
}

fn all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The time to read a number grows with the square of its length. The digits of an exponent do not count.
fn is_too_long(number: &str) -> bool {
    number.bytes().take_while(|b| !matches!(b, b'e' | b'E')).filter(u8::is_ascii_digit).count() > MAX_DIGITS
}

/// Plain digits: a short text with an exponent can stand for a number that fills the memory.
pub(crate) fn decimal(text: &str) -> Option<BigDecimal> {
    if has_plain_digits(text) { text.parse().ok() } else { None }
}

fn has_plain_digits(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    all_digits(whole) && all_digits(fraction)
}

/// True when the strict mode reads the text as a `Decimal` with exactly these digits, so a host can give the text to its decimal class.
/// A zero with a sign is not one: a `Decimal` has no such value.
pub fn is_decimal_text(text: &str) -> bool {
    has_plain_digits(text) && !is_too_long(text) && !(text.starts_with('-') && text.bytes().all(|b| matches!(b, b'-' | b'.' | b'0')))
}

/// Limits the digits of an input, because a short text with a large exponent is a very long number.
fn limited_decimal(text: &str) -> Option<BigDecimal> {
    if is_too_long(text) { None } else { with_exponent(text).filter(has_short_text) }
}

/// True when the text without an exponent has at most `MAX_DIGITS` digits.
fn has_short_text(n: &BigDecimal) -> bool {
    let (digits, scale) = (n.digits(), n.fractional_digit_count());
    let count = if scale > 0 { digits.max(scale.unsigned_abs() + 1) } else { digits.saturating_add(scale.unsigned_abs()) };
    count <= MAX_DIGITS as u64
}

/// `decimal` with an exponent of at most 3 digits, such as `1.5e-7`.
pub(crate) fn with_exponent(text: &str) -> Option<BigDecimal> {
    let (digits, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let size = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
    if !all_digits(size) || size.len() > 3 {
        return None;
    }
    decimal(digits)?;
    text.parse().ok()
}

/// `chrono` also reads a space for the `T` and a Unicode minus sign.
fn instant(text: &str) -> Option<DateTime<Utc>> {
    if !text.is_ascii() || !matches!(text.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    in_years(DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc))
}

/// `chrono` also has second 60, and UTC can move the year out of 1 to 9999.
fn in_years(at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    (at.nanosecond() < 1_000_000_000 && (1..=9999).contains(&at.year())).then_some(at)
}

/// The microseconds of the time; the rest is cut.
pub(crate) fn cut(at: DateTime<Utc>) -> DateTime<Utc> {
    at.trunc_subsecs(6)
}

/// The shape is checked here, because `chrono` also reads `2024-1-5`.
fn date(text: &str) -> Option<NaiveDate> {
    let b = text.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = number(&b[..4])?;
    if year == 0 {
        return None;
    }
    NaiveDate::from_ymd_opt(year as i32, number(&b[5..7])?, number(&b[8..])?)
}

fn time(text: &str) -> Option<NaiveTime> {
    let (clock, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let b = clock.as_bytes();
    if b.len() != 8 || b[2] != b':' || b[5] != b':' || !all_digits(fraction) {
        return None;
    }
    let fraction = &fraction[..fraction.len().min(6)];
    NaiveTime::from_hms_micro_opt(number(&b[..2])?, number(&b[3..5])?, number(&b[6..])?, micros(fraction)?)
}

/// A short run of ASCII digits.
fn number(digits: &[u8]) -> Option<u32> {
    digits.iter().try_fold(0, |n, b| b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0')))
}

/// The digits after the point of a second, 1 to 6 of them.
fn micros(digits: &str) -> Option<u32> {
    if digits.is_empty() || digits.len() > 6 {
        return None;
    }
    Some(number(digits.as_bytes())? * 10u32.pow(6 - digits.len() as u32))
}

fn uuid(text: &str) -> Option<String> {
    uuid_number(text).map(|_| text.to_ascii_lowercase())
}

/// The 128 bits of a `Uuid` in the strict mode.
pub fn uuid_number(text: &str) -> Option<u128> {
    if text.len() != 36 {
        return None;
    }
    let mut found = 0;
    for (i, b) in text.bytes().enumerate() {
        if is_dash(i) {
            if b != b'-' {
                return None;
            }
        } else {
            found = found << 4 | u128::from(char::from(b).to_digit(16)?);
        }
    }
    Some(found)
}

pub fn uuid_text(n: u128) -> [u8; 36] {
    let mut rest = n;
    let mut out = [b'-'; 36];
    for i in (0..36).rev().filter(|i| !is_dash(*i)) {
        out[i] = b"0123456789abcdef"[(rest & 15) as usize];
        rest >>= 4;
    }
    out
}

fn is_dash(place: usize) -> bool {
    matches!(place, 8 | 13 | 18 | 23)
}

/// Microseconds from `[-][D ]HH:MM:SS[.ffffff]` or from the ISO 8601 form with hours, minutes and seconds (`PT1H30M`).
pub(crate) fn duration(text: &str) -> Option<i64> {
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let total = match body.strip_prefix("PT").or_else(|| body.strip_prefix("pt")) {
        Some(iso) => iso_duration(iso)?,
        None => clock_duration(body)?,
    };
    let total = i128::try_from(total).ok()?;
    i64::try_from(if negative { -total } else { total }).ok()
}

fn whole(digits: &str) -> Option<u128> {
    if all_digits(digits) { digits.parse().ok() } else { None }
}

/// `SS[.ffffff]`
fn seconds(text: &str) -> Option<u128> {
    let (secs, fraction) = text.split_once('.').unwrap_or((text, "0"));
    whole(secs)?.checked_mul(SECOND)?.checked_add(micros(fraction)?.into())
}

fn clock_duration(body: &str) -> Option<u128> {
    let (days, clock) = match body.split_once(' ') {
        Some((days, clock)) => (whole(days)?, clock),
        None => (0, body),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    let [h, m, s] = parts[..] else { return None };
    if m.len() != 2 || s.split('.').next()?.len() != 2 {
        return None;
    }
    let (minutes, secs) = (whole(m)?, seconds(s)?);
    if minutes > 59 || secs >= 60 * SECOND {
        return None;
    }
    days.checked_mul(DAY)?.checked_add(whole(h)?.checked_mul(3600 * SECOND)?)?.checked_add(minutes * 60 * SECOND + secs)
}

/// The parts after `PT`: one or more of `nH`, `nM` and `n[.f]S`, in this order.
fn iso_duration(mut rest: &str) -> Option<u128> {
    if rest.is_empty() {
        return None;
    }
    let mut total = 0u128;
    for (unit, size) in [('H', 3600 * SECOND), ('M', 60 * SECOND), ('S', SECOND)] {
        let Some((n, after)) = rest.split_once([unit, unit.to_ascii_lowercase()]) else { continue };
        let part = if unit == 'S' { seconds(n)? } else { whole(n)?.checked_mul(size)? };
        total = total.checked_add(part)?;
        rest = after;
    }
    rest.is_empty().then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_and_the_number_of_a_uuid_agree() {
        let text = "0198f1f0-0000-7abc-8def-0123456789ab";
        assert_eq!(uuid_number(text), Some(0x0198_f1f0_0000_7abc_8def_0123_4567_89ab));
        assert_eq!(uuid_number(&text.to_uppercase()), uuid_number(text));
        assert_eq!(uuid_text(uuid_number(text).unwrap()), text.as_bytes());
        for bad in [&text[1..], &text.replace('-', "0"), &text.replacen('0', "g", 1), &text.replacen('0', "-", 1), &text.replacen("01", "é", 1)] {
            assert_eq!(uuid_number(bad), None, "{bad}");
        }
    }

    /// The digits of such a text are the digits of the value.
    #[test]
    fn a_decimal_text_stands_for_itself() {
        let (long, longer) = ("9".repeat(MAX_DIGITS), "9".repeat(MAX_DIGITS + 1));
        for text in ["0", "0.00", "1.50", "-1.50", "-0.01", "100", long.as_str()] {
            assert!(is_decimal_text(text), "{text}");
            assert_eq!(to_text(Scalar::Decimal, &from_text(Scalar::Decimal, text).unwrap()).unwrap(), text);
        }
        for text in ["", "-", "-0", "-0.00", "1.", ".5", "+1", "1e3", "1E+2", "NaN", "Infinity", " 1", "1_0", "\u{661}", longer.as_str()] {
            assert!(!is_decimal_text(text), "{text}");
        }
    }

    #[test]
    fn a_duration_has_two_text_forms() {
        let good = [
            ("00:00:00", 0),
            ("00:00:00.000001", 1),
            ("-00:00:00.000001", -1),
            ("01:30:00", 5_400_000_000),
            ("1 01:02:03", 90_123_000_000),
            ("-1 00:00:00", -86_400_000_000),
            ("1 01:02:03.500000", 90_123_500_000),
            ("-106751991 04:00:54.775808", i64::MIN),
            ("106751991 04:00:54.775807", i64::MAX),
            ("PT1H30M", 5_400_000_000),
            ("pt1h30m", 5_400_000_000),
            ("+01:30:00", 5_400_000_000),
            ("-PT0.5S", -500_000),
            ("36:00:00", 129_600_000_000),
            ("00:00:01.5", 1_500_000),
        ];
        for (text, micros) in good {
            assert_eq!(duration(text), Some(micros), "{text}");
        }
        let bad = [
            "", "1:2", "1:2:3", "PT", "PT1M1H", "00:60:00", "00:00:00.1234567", "1 day", "106751992 00:00:00", "106751991 04:00:54.775808", "PT9999999999999999999H", "٠١:30:00",
        ];
        for text in bad {
            assert_eq!(duration(text), None, "{text}");
        }
    }
}
