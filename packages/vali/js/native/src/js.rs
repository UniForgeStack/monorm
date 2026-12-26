//! Thin wrappers over the calls of Node-API, for many small values.

use std::ffi::c_char;
use std::ptr;

use napi::sys;

pub type V = sys::napi_value;

/// The hidden property of a `Date` with the microseconds below its milliseconds. Other packages use the same key.
const MICROS: &str = "date:micros";
/// The milliseconds of the `Date` when `MICROS` was set.
const MICROS_AT: &str = "date:micros-ms";

fn check(status: sys::napi_status, what: &str) -> napi::Result<()> {
    if status == sys::Status::napi_ok {
        Ok(())
    } else {
        Err(napi::Error::from_reason(format!("the call `{what}` of Node-API failed with the status {status}")))
    }
}

macro_rules! call {
    ($f:ident($($arg:expr),*)) => {
        // SAFETY: each call has the environment of the current callback and values of it, and pointers to initialized locals.
        check(unsafe { sys::$f($($arg),*) }, stringify!($f))
    };
}

/// A call that has its result in its last argument.
macro_rules! get {
    ($start:expr, $f:ident($($arg:expr),*)) => {{
        let mut out = $start;
        call!($f($($arg,)* &mut out)).map(|()| out)
    }};
}

#[derive(Clone, Copy)]
pub struct Js(pub sys::napi_env);

impl Js {
    pub fn type_of(self, value: V) -> napi::Result<sys::napi_valuetype> {
        get!(0, napi_typeof(self.0, value))
    }

    pub fn is_array(self, value: V) -> napi::Result<bool> {
        get!(false, napi_is_array(self.0, value))
    }

    pub fn is_instance(self, value: V, class: V) -> napi::Result<bool> {
        get!(false, napi_instanceof(self.0, value, class))
    }

    /// True for an object literal, also of another realm, and for an object with no prototype.
    pub fn is_plain(self, value: V) -> napi::Result<bool> {
        let is_end = |value: V| Ok::<_, napi::Error>(self.type_of(value)? == sys::ValueType::napi_null);
        let first = self.prototype(value)?;
        Ok(is_end(first)? || is_end(self.prototype(first)?)?)
    }

    fn prototype(self, value: V) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_get_prototype(self.0, value))
    }

    /// A copy of the bytes of a `Uint8Array`, which a `Buffer` also is.
    pub fn uint8array(self, value: V) -> napi::Result<Option<Vec<u8>>> {
        if !get!(false, napi_is_typedarray(self.0, value))? {
            return Ok(None);
        }
        let (mut ty, mut len, mut data, mut buffer, mut offset) = (0, 0, ptr::null_mut(), ptr::null_mut(), 0);
        call!(napi_get_typedarray_info(self.0, value, &mut ty, &mut len, &mut data, &mut buffer, &mut offset))?;
        if ty != sys::TypedarrayType::uint8_array {
            return Ok(None);
        }
        if len == 0 || data.is_null() {
            return Ok(Some(vec![]));
        }
        // SAFETY: `data` has `len` bytes while `value` lives, and no code of JavaScript runs before the copy ends.
        Ok(Some(unsafe { std::slice::from_raw_parts(data as *const u8, len) }.to_vec()))
    }

    pub fn len(self, list: V) -> napi::Result<u32> {
        get!(0, napi_get_array_length(self.0, list))
    }

    pub fn item(self, list: V, index: u32) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_get_element(self.0, list, index))
    }

    /// The own enumerable keys that are strings.
    pub fn keys(self, object: V) -> napi::Result<V> {
        let filter = sys::KeyFilter::enumerable | sys::KeyFilter::skip_symbols;
        get!(ptr::null_mut(), napi_get_all_property_names(self.0, object, sys::KeyCollectionMode::own_only, filter, sys::KeyConversion::numbers_to_strings))
    }

    pub fn get(self, object: V, key: V) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_get_property(self.0, object, key))
    }

    pub fn boolean(self, value: V) -> napi::Result<bool> {
        get!(false, napi_get_value_bool(self.0, value))
    }

    pub fn number(self, value: V) -> napi::Result<f64> {
        get!(0.0, napi_get_value_double(self.0, value))
    }

    /// `None` when it does not fit.
    pub fn bigint(self, value: V) -> napi::Result<Option<i64>> {
        let (mut n, mut fits) = (0, false);
        call!(napi_get_value_bigint_int64(self.0, value, &mut n, &mut fits))?;
        Ok(fits.then_some(n))
    }

    /// The milliseconds of a `Date`, which are NaN when it is invalid.
    pub fn millis(self, value: V) -> napi::Result<Option<f64>> {
        if get!(false, napi_is_date(self.0, value))? {
            get!(0.0, napi_get_date_value(self.0, value)).map(Some)
        } else {
            Ok(None)
        }
    }

    /// The microseconds below the milliseconds of a `Date`, which are lost when its time changed; `None` when they are not 0 to 999.
    pub fn micros(self, date: V, millis: f64) -> napi::Result<Option<i64>> {
        let [micros, at] = [MICROS, MICROS_AT].map(|key| self.get(date, self.str(key)?));
        let (micros, at) = (micros?, at?);
        let is_number = |value| Ok::<_, napi::Error>(self.type_of(value)? == sys::ValueType::napi_number);
        if !is_number(micros)? || !is_number(at)? || self.number(at)? != millis {
            return Ok(Some(0));
        }
        let micros = self.number(micros)?;
        Ok((micros.fract() == 0.0 && (0.0..1000.0).contains(&micros)).then_some(micros as i64))
    }

    /// The UTF-16 units when it has a surrogate with no partner.
    pub fn string(self, value: V) -> napi::Result<Result<String, Vec<u16>>> {
        // Most strings fit in here. A longer one, or one that is perhaps cut, needs a second call.
        let mut short = [0u8; 256];
        let mut len = 0;
        call!(napi_get_value_string_utf8(self.0, value, short.as_mut_ptr() as *mut c_char, short.len(), &mut len))?;
        let bytes = if len < short.len() - 4 {
            short[..len].to_vec()
        } else {
            call!(napi_get_value_string_utf8(self.0, value, ptr::null_mut(), 0, &mut len))?;
            let mut long = vec![0u8; len + 1];
            call!(napi_get_value_string_utf8(self.0, value, long.as_mut_ptr() as *mut c_char, len + 1, &mut len))?;
            long.truncate(len);
            long
        };
        // Node-API writes U+FFFD in place of a surrogate with no partner.
        match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\u{fffd}') => Ok(Ok(text)),
            _ => self.units(value).map(|units| String::from_utf16(&units).map_err(|_| units)),
        }
    }

    fn units(self, value: V) -> napi::Result<Vec<u16>> {
        let mut len = 0;
        call!(napi_get_value_string_utf16(self.0, value, ptr::null_mut(), 0, &mut len))?;
        let mut units = vec![0u16; len + 1];
        call!(napi_get_value_string_utf16(self.0, value, units.as_mut_ptr(), len + 1, &mut len))?;
        units.truncate(len);
        Ok(units)
    }

    /// `String(value)`
    pub fn to_text(self, value: V) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_coerce_to_string(self.0, value))
    }

    pub fn null(self) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_get_null(self.0))
    }

    pub fn new_boolean(self, b: bool) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_get_boolean(self.0, b))
    }

    pub fn new_number(self, n: f64) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_create_double(self.0, n))
    }

    pub fn new_bigint(self, n: i64) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_create_bigint_int64(self.0, n))
    }

    pub fn str(self, text: &str) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_create_string_utf8(self.0, text.as_ptr() as *const c_char, text.len() as isize))
    }

    pub fn new_bytes(self, bytes: &[u8]) -> napi::Result<V> {
        let mut data = ptr::null_mut();
        let buffer = get!(ptr::null_mut(), napi_create_arraybuffer(self.0, bytes.len(), &mut data))?;
        if !bytes.is_empty() {
            // SAFETY: the new buffer has `bytes.len()` bytes at `data`.
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), data as *mut u8, bytes.len()) };
        }
        get!(ptr::null_mut(), napi_create_typedarray(self.0, sys::TypedarrayType::uint8_array, bytes.len(), buffer, 0))
    }

    pub fn new_date(self, millis: i64) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_create_date(self.0, millis as f64))
    }

    /// The milliseconds go down, also before 1970, so that the hidden part is 0 to 999.
    pub fn new_date_micros(self, micros: i64) -> napi::Result<V> {
        let (millis, micros) = (micros.div_euclid(1000), micros.rem_euclid(1000));
        let date = self.new_date(millis)?;
        if micros != 0 {
            self.hide(date, self.str(MICROS)?, self.new_number(micros as f64)?)?;
            self.hide(date, self.str(MICROS_AT)?, self.new_number(millis as f64)?)?;
        }
        Ok(date)
    }

    pub fn list(self, items: impl ExactSizeIterator<Item = napi::Result<V>>) -> napi::Result<V> {
        let list = get!(ptr::null_mut(), napi_create_array_with_length(self.0, items.len()))?;
        for (index, item) in items.enumerate() {
            call!(napi_set_element(self.0, list, index as u32, item?))?;
        }
        Ok(list)
    }

    pub fn object(self) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_create_object(self.0))
    }

    pub fn set(self, object: V, key: V, value: V) -> napi::Result<()> {
        call!(napi_set_property(self.0, object, key, value))
    }

    /// Also for the key `__proto__`, which `set` takes as the prototype.
    pub fn define(self, object: V, key: V, value: V) -> napi::Result<()> {
        self.property(object, key, value, sys::PropertyAttributes::writable | sys::PropertyAttributes::enumerable | sys::PropertyAttributes::configurable)
    }

    /// A property that no list of keys and no comparison of two objects shows.
    pub fn hide(self, object: V, key: V, value: V) -> napi::Result<()> {
        self.property(object, key, value, 0)
    }

    fn property(self, object: V, key: V, value: V, attributes: sys::napi_property_attributes) -> napi::Result<()> {
        let property = sys::napi_property_descriptor {
            utf8name: ptr::null(),
            name: key,
            method: None,
            getter: None,
            setter: None,
            value,
            attributes,
            data: ptr::null_mut(),
        };
        call!(napi_define_properties(self.0, object, 1, &property))
    }

    /// `new class(argument)`
    pub fn construct(self, class: V, argument: V) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_new_instance(self.0, class, 1, &argument))
    }

    pub fn call<const N: usize>(self, function: V, arguments: [V; N]) -> napi::Result<V> {
        get!(ptr::null_mut(), napi_call_function(self.0, self.null()?, function, N, arguments.as_ptr()))
    }

    pub fn throw(self, error: V) -> napi::Result<()> {
        call!(napi_throw(self.0, error))
    }

    pub fn is_throwing(self) -> napi::Result<bool> {
        get!(false, napi_is_exception_pending(self.0))
    }

    /// Run `make`, and keep only its result alive: the collector can free the other values that it made.
    pub fn scope<E: From<napi::Error>>(self, make: impl FnOnce() -> Result<V, E>) -> Result<V, E> {
        let scope = get!(ptr::null_mut(), napi_open_escapable_handle_scope(self.0))?;
        let made = make().and_then(|value| Ok(get!(ptr::null_mut(), napi_escape_handle(self.0, scope, value))?));
        call!(napi_close_escapable_handle_scope(self.0, scope))?;
        made
    }
}
