//! The `bytes` object of a dump.

use std::cell::RefCell;
use std::ffi::c_int;

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

/// The buffer has this many bytes before they go to the object.
const FULL: usize = 1 << 16;

// `pyo3` does not export it. Each CPython from 3.11 to 3.14 does.
unsafe extern "C" {
    fn _PyBytes_Resize(bytes: *mut *mut ffi::PyObject, length: ffi::Py_ssize_t) -> c_int;
}

/// A long text goes to the object in parts, because a second large block of memory costs more than all the copies.
#[derive(Default)]
pub(super) struct Parts<'py> {
    /// No other code has a reference, and the bytes after `length` have no value yet.
    made: Option<Bound<'py, PyBytes>>,
    length: usize,
    /// The size of the object.
    room: usize,
}

impl<'py> Parts<'py> {
    #[inline(always)]
    pub(super) fn flush_if_full(&mut self, py: Python<'py>, out: &mut Vec<u8>) -> Option<()> {
        if out.len() < FULL {
            return Some(());
        }
        self.add(py, out)
    }

    #[cold]
    fn add(&mut self, py: Python<'py>, out: &mut Vec<u8>) -> Option<()> {
        let end = self.length + out.len();
        if end > self.room {
            self.resize(py, end.max(self.room * 2))?;
        }
        let made = self.made.as_ref()?;
        // SAFETY: the object has room for `end` bytes, and nothing else reads or writes it.
        unsafe {
            let to = ffi::PyBytes_AsString(made.as_ptr()).cast::<u8>().add(self.length);
            to.copy_from_nonoverlapping(out.as_ptr(), out.len());
        }
        self.length = end;
        out.clear();
        Some(())
    }

    fn resize(&mut self, py: Python<'py>, length: usize) -> Option<()> {
        let size = ffi::Py_ssize_t::try_from(length).ok()?;
        // SAFETY: the object has one reference, which the call takes. After an error the pointer is null.
        let made = unsafe {
            let made = match self.made.take() {
                Some(made) => {
                    let mut made = made.into_ptr();
                    _PyBytes_Resize(&mut made, size);
                    made
                }
                None => ffi::PyBytes_FromStringAndSize(std::ptr::null(), size),
            };
            Bound::from_owned_ptr_or_opt(py, made)
        };
        let Some(made) = made else {
            // The full check starts now, and it gives its own error.
            drop(PyErr::take(py));
            return None;
        };
        self.made = Some(made.cast_into().ok()?);
        self.room = length;
        Some(())
    }

    fn end(mut self, py: Python<'py>, out: &mut Vec<u8>) -> Option<Bound<'py, PyBytes>> {
        if self.made.is_none() {
            return Some(PyBytes::new(py, out));
        }
        self.add(py, out)?;
        self.resize(py, self.length)?;
        self.made
    }
}

/// The bytes that `write` puts in a buffer. Each thread keeps its buffer for the next call.
pub(super) fn written<'py>(py: Python<'py>, write: impl FnOnce(&mut Vec<u8>, &RefCell<Parts<'py>>) -> Option<()>) -> Option<Bound<'py, PyBytes>> {
    thread_local!(static KEPT: RefCell<Vec<u8>> = const { RefCell::new(vec![]) });
    let mut out = KEPT.take();
    out.clear();
    let parts = RefCell::default();
    write(&mut out, &parts)?;
    let made = parts.into_inner().end(py, &mut out);
    // One long text can make a larger buffer, which no thread keeps.
    if out.capacity() <= FULL * 2 {
        KEPT.set(out);
    }
    made
}
