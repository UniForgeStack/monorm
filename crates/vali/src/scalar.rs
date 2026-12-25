//! The JSON and text forms of the scalars.

use base64::{engine::general_purpose::STANDARD, Engine};
use bigdecimal::BigDecimal;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, SubsecRound, Timelike, Utc};
use serde_json::Value as Json;

use crate::{Scalar, Value};

const SECOND: u128 = 1_000_000;
const DAY: u128 = 86_400 * SECOND;

/// The most digits of a `Decimal` in input.
const MAX_DIGITS: usize = 1_000;

/// The strict reading of a JSON value; `None` when it is not a value of the scalar.
pub(crate) fn from_json(scalar: Scalar, input: Json) -> Option<Value> {
    Some(match (scalar, input) {
        (Scalar::Json, input) => Value::Json(input),
        (Scalar::Int, Json::Number(n)) => Value::Int(n.as_i64()?.try_into().ok()?),
        (Scalar::BigInt, Json::Number(n)) => Value::BigInt(n.as_i64()?),
        (Scalar::Float, Json::Number(n)) => Value::Float(n.as_f64()?),
        // Another number was read as a float, so it does not have the digits of the source.
        (Scalar::Decimal, Json::Number(n)) => Value::Decimal(n.as_i64().map(BigDecimal::from).or_else(|| n.as_u64().map(BigDecimal::from))?),
        (Scalar::Boolean, Json::Bool(b)) => Value::Boolean(b),
        (Scalar::String, Json::String(s)) => Value::String(s),
        (_, Json::String(s)) => from_text(scalar, &s)?,
        _ => return None,
    })
}

/// A scalar that JSON holds as text in a special form; `None` for each other scalar.
pub(crate) fn from_text(scalar: Scalar, text: &str) -> Option<Value> {
    Some(match scalar {
        Scalar::Decimal => Value::Decimal(if is_too_long(text) { None } else { decimal(text) }?),
        Scalar::DateTime => Value::DateTime(date_time(text)?),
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

/// The time to read a number grows with the square of its length.
fn is_too_long(number: &str) -> bool {
    number.bytes().filter(u8::is_ascii_digit).count() > MAX_DIGITS
}

/// Plain digits: a short text with an exponent can stand for a number that fills the memory.
pub(crate) fn decimal(text: &str) -> Option<BigDecimal> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
    if !all_digits(whole) || !all_digits(fraction) {
        return None;
    }
    text.parse().ok()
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

/// `chrono` also reads a Unicode minus sign and second 60, and UTC can move the year out of 1 to 9999.
fn date_time(text: &str) -> Option<DateTime<Utc>> {
    let at = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc);
    (text.is_ascii() && at.nanosecond() < 1_000_000_000 && (1..=9999).contains(&at.year())).then(|| cut(at))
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
    let good = text.len() == 36 && text.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() });
    good.then(|| text.to_ascii_lowercase())
}

/// Microseconds from `[-][D ]HH:MM:SS[.ffffff]` or from the ISO 8601 form with hours, minutes and seconds (`PT1H30M`).
fn duration(text: &str) -> Option<i64> {
    let text = text.trim();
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
        Some((days, clock)) => (whole(days)?, clock.trim_start()),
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
    use super::duration;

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
