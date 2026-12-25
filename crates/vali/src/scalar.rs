//! The JSON and text forms of the scalars.

use base64::engine::{general_purpose::STANDARD, DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{alphabet, Engine};
use bigdecimal::{BigDecimal, ToPrimitive};
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, SubsecRound, Timelike, Utc};
use serde_json::{Number, Value as Json};

use crate::{Mode, Scalar, Value};

const SECOND: u128 = 1_000_000;
const DAY: u128 = 86_400 * SECOND;

/// The most digits of a `Decimal` in input.
const MAX_DIGITS: usize = 1_000;

const ANY_PADDING: GeneralPurposeConfig = GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
/// The two alphabets, with or without padding.
const LAX_BASE64: [GeneralPurpose; 2] = [GeneralPurpose::new(&alphabet::STANDARD, ANY_PADDING), GeneralPurpose::new(&alphabet::URL_SAFE, ANY_PADDING)];

/// 2^52. `serde_json` can read the last bits of a number wrong, and from this limit on that can give another whole number.
const MAX_WHOLE_FLOAT: f64 = 4_503_599_627_370_496.0;

/// The value that a JSON value stands for; `None` when it is not a value of the scalar.
pub(crate) fn read(scalar: Scalar, input: Json, mode: Mode) -> Option<Value> {
    match input {
        _ if mode == Mode::Strict || matches!(scalar, Scalar::String | Scalar::Json) => from_json(scalar, input),
        Json::String(text) => from_text(scalar, &text).or_else(|| lax_text(scalar, text.trim())),
        Json::Number(n) => from_json(scalar, Json::Number(n.clone())).or_else(|| lax_number(scalar, &n)),
        input => from_json(scalar, input),
    }
}

fn lax_text(scalar: Scalar, text: &str) -> Option<Value> {
    if let Some(value) = from_text(scalar, text) {
        return Some(value);
    }
    Some(match scalar {
        // `parse` takes one sign and refuses each other character.
        Scalar::Int => Value::Int(text.parse().ok()?),
        Scalar::BigInt => Value::BigInt(text.parse().ok()?),
        Scalar::Float => Value::Float(serde_json::from_str::<Number>(text).ok()?.as_f64()?),
        Scalar::Decimal => Value::Decimal(if is_too_long(text) { None } else { with_exponent(text) }?),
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

fn lax_number(scalar: Scalar, n: &Number) -> Option<Value> {
    let whole = || n.as_f64().filter(|n| n.fract() == 0.0 && n.abs() < MAX_WHOLE_FLOAT).map(|n| n as i64);
    Some(match scalar {
        Scalar::Int => Value::Int(whole()?.try_into().ok()?),
        Scalar::BigInt => Value::BigInt(whole()?),
        // A larger whole number already lost digits.
        Scalar::Decimal if n.as_f64()?.fract() != 0.0 || whole().is_some() => Value::Decimal(with_exponent(&n.to_string())?),
        Scalar::Boolean => Value::Boolean(match n.as_u64()? {
            0 => false,
            1 => true,
            _ => return None,
        }),
        Scalar::Duration => {
            let micros = with_exponent(&n.to_string())? * BigDecimal::from(SECOND as u64);
            Value::Duration(if micros.is_integer() { micros.to_i64() } else { None }?)
        }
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

/// The strict reading of a JSON value; `None` when it is not a value of the scalar.
fn from_json(scalar: Scalar, input: Json) -> Option<Value> {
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

/// `chrono` also reads a space for the `T`, a Unicode minus sign and second 60, and UTC can move the year out of 1 to 9999.
fn instant(text: &str) -> Option<DateTime<Utc>> {
    if !text.is_ascii() || !matches!(text.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    let at = DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc);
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
