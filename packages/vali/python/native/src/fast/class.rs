//! Which classes the fast path can make and read with no call of their code.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyInt, PyString, PyType};

/// A generated class, as it was when the module made it.
pub(super) struct Known {
    class: Py<PyType>,
    init: Option<Py<PyAny>>,
    names: Vec<Py<PyString>>,
    offsets: Vec<usize>,
    /// The versions of the generated class and of the last subclass that passed the check.
    /// Python never uses a version again, and gives a class a new one after each change of it or of its bases. 0 is no version.
    versions: [AtomicU32; 2],
}

impl Known {
    /// `None` when an instance is more than an allocation and its slots.
    pub fn new(class: &Bound<PyType>, names: Vec<Py<PyString>>) -> Option<Self> {
        let py = class.py();
        let offsets = names.iter().map(|name| offset(class, name.bind(py))).collect::<Option<_>>()?;
        let init = own(class, intern!(py, "__init__")).ok()?.map(Bound::unbind);
        let known = Known { class: class.clone().unbind(), init, names, offsets, versions: Default::default() };
        known.covers(class).then_some(known)
    }

    pub fn class<'py>(&self, py: Python<'py>) -> &Bound<'py, PyType> {
        self.class.bind(py)
    }

    pub fn is_base_of(&self, class: &Bound<PyType>) -> bool {
        // SAFETY: both classes live. The call reads only the bases, and runs no code of a user.
        unsafe { ffi::PyType_IsSubtype(class.as_type_ptr(), self.class(class.py()).as_type_ptr()) != 0 }
    }

    pub fn offsets(&self) -> &[usize] {
        &self.offsets
    }

    /// The fast path can make or read an instance of `class`: the generated class, or a subclass that adds nothing that has a part in this.
    pub fn covers(&self, class: &Bound<PyType>) -> bool {
        let last = &self.versions[usize::from(!class.is(&self.class))];
        let now = version(class);
        if now != 0 && now == last.load(Relaxed) {
            return true;
        }
        let is_plain = self.is_plain(class).unwrap_or(false);
        if is_plain {
            last.store(version(class), Relaxed);
        }
        is_plain
    }

    /// The names are looked up in the dict of each class, because `getattr` can run the `__get__` of a user.
    fn is_plain(&self, class: &Bound<PyType>) -> PyResult<bool> {
        let py = class.py();
        if !class.get_type().is(py.get_type::<PyType>()) || !class.is_subclass(self.class.bind(py))? {
            return Ok(false);
        }
        // The fast path can drop a half-filled instance, and `__del__` would see it. `__class__` can name another member of a union.
        let special = [intern!(py, "__new__"), intern!(py, "__setattr__"), intern!(py, "__getattribute__"), intern!(py, "__getattr__"), intern!(py, "__del__"), intern!(py, "__class__")];
        let init = intern!(py, "__init__");
        for base in class.mro().iter() {
            if base.is(py.get_type::<PyAny>()) {
                continue;
            }
            let base = base.cast_into::<PyType>()?;
            for name in special {
                if own(&base, name)?.is_some() {
                    return Ok(false);
                }
            }
            let found = own(&base, init)?;
            let is_same = if base.is(&self.class) {
                found.as_ref().map(Bound::as_ptr) == self.init.as_ref().map(Py::as_ptr) && self.names.iter().zip(&self.offsets).all(|(name, place)| offset(&base, name.bind(py)) == Some(*place))
            } else {
                let mut is_free = found.is_none();
                for name in &self.names {
                    is_free &= own(&base, name.bind(py))?.is_none();
                }
                is_free
            };
            if !is_same {
                return Ok(false);
            }
        }
        let object = &raw const ffi::PyBaseObject_Type;
        // `__new__` leaves its mark in the class also after its removal.
        // SAFETY: both classes live, and only code with the GIL writes the field.
        let is_made_by_object = unsafe { (*class.as_type_ptr()).tp_new.map(|made| made as usize) == (*object).tp_new.map(|made| made as usize) };
        if !is_made_by_object {
            return Ok(false);
        }
        // Python gives a version to a class at a lookup. No code of a user runs, because the metaclass is `type` and `__init__` is a function.
        class.getattr(init)?;
        Ok(true)
    }

    pub fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.class)?;
        visit.call(&self.init)
    }
}

/// `uuid.UUID`, whose own `__setattr__` and `__init__` this passes by: its instance is the number and the mark of an unknown origin.
pub(crate) struct UuidClass {
    class: Py<PyType>,
    int: usize,
    is_safe: usize,
    unknown: Py<PyAny>,
}

impl UuidClass {
    /// `None` when the class of this Python has no such slots.
    pub fn new(py: Python<'_>) -> PyResult<Option<Self>> {
        let module = py.import("uuid")?;
        let class = module.getattr("UUID")?.cast_into::<PyType>()?;
        let unknown = module.getattr("SafeUUID")?.getattr("unknown")?.unbind();
        let places = (offset(&class, intern!(py, "int")), offset(&class, intern!(py, "is_safe")));
        Ok(if let (Some(int), Some(is_safe)) = places { Some(UuidClass { class: class.unbind(), int, is_safe, unknown }) } else { None })
    }

    /// `value` is an exact `UUID` with a correct number and the parts that [`Self::make`] gives.
    pub fn is_plain(&self, value: &Bound<PyAny>) -> bool {
        // SAFETY: `is_safe` is the place of an object slot, and `int` finds that `value` has the exact class.
        self.int(value).is_some_and(|n| n.extract::<u128>().is_ok()) && unsafe { slot(value, self.is_safe) }.is_some_and(|origin| origin.is(&self.unknown))
    }

    /// `n` has at most 128 bits.
    pub fn make<'py>(&self, py: Python<'py>, n: Bound<'py, PyInt>) -> Option<Bound<'py, PyAny>> {
        let made = instance(self.class.bind(py))?;
        let is_whole = made.fill(self.int, n.into_any()) && made.fill(self.is_safe, self.unknown.bind(py).clone());
        is_whole.then(|| made.into_object())
    }

    /// The number of an exact `UUID`.
    pub fn int<'py>(&self, value: &Bound<'py, PyAny>) -> Option<Bound<'py, PyInt>> {
        if !value.get_type().is(&self.class) {
            return None;
        }
        // SAFETY: `int` is the place of an object slot of the exact class of `value`.
        unsafe { slot(value, self.int) }?.cast_into_exact().ok()
    }

    pub fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.class)?;
        visit.call(&self.unknown)
    }
}

/// An instance with empty slots, of a class that [`Known::covers`] accepts or another class of Python code that has `__slots__`. Nothing else holds it.
pub(super) fn instance<'py>(class: &Bound<'py, PyType>) -> Option<Instance<'py>> {
    // SAFETY: the class is a heap type with the allocator of `object`, which gives a new reference to zeroed memory, or null.
    let made = unsafe { Bound::from_owned_ptr_or_opt(class.py(), ffi::PyType_GenericAlloc(class.as_type_ptr(), 0)) };
    made.map(Instance)
}

/// The value of an object slot. An empty slot is null.
///
/// # Safety
/// `offset` is the place of an object slot of the class of `instance`.
pub(super) unsafe fn slot<'py>(instance: &Bound<'py, PyAny>, offset: usize) -> Option<Bound<'py, PyAny>> {
    // SAFETY: the caller gives the place of a slot, and the reference of the slot lives while the new one is made.
    unsafe { Bound::from_borrowed_ptr_or_opt(instance.py(), *instance.as_ptr().byte_add(offset).cast::<*mut ffi::PyObject>()) }
}

fn version(class: &Bound<PyType>) -> u32 {
    // SAFETY: the class lives, and only code with the GIL writes the field.
    unsafe { (*class.as_type_ptr()).tp_version_tag }
}

/// The attribute in the dict of the class itself.
fn own<'py>(class: &Bound<'py, PyType>, name: &Bound<'py, PyString>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let names = class.getattr(intern!(class.py(), "__dict__"))?;
    names.contains(name)?.then(|| names.get_item(name)).transpose()
}

/// The place of a slot that the class itself makes and that holds an object.
fn offset(class: &Bound<PyType>, name: &Bound<PyString>) -> Option<usize> {
    let slot = own(class, name).ok()??;
    // SAFETY: an object whose exact type is `PyMemberDescr_Type` has the layout of `PyMemberDescrObject`, and its `d_member` is valid while it lives.
    unsafe {
        if ffi::Py_TYPE(slot.as_ptr()) != &raw mut ffi::PyMemberDescr_Type {
            return None;
        }
        let slot = slot.as_ptr().cast::<ffi::PyMemberDescrObject>();
        let member = &*(*slot).d_member;
        ((*slot).d_common.d_type == class.as_type_ptr() && member.type_code == ffi::Py_T_OBJECT_EX && member.flags == 0).then(|| usize::try_from(member.offset).ok())?
    }
}

/// An instance that the fast path fills.
pub(super) struct Instance<'py>(Bound<'py, PyAny>);

impl<'py> Instance<'py> {
    /// `false` when the slot has a value. `offset` comes from [`offset`].
    pub fn fill(&self, offset: usize, value: Bound<'py, PyAny>) -> bool {
        // SAFETY: `offset` is the place of an object slot of the class, and a subclass keeps the places of its base.
        // An empty slot is null. The instance takes the reference of `value`.
        unsafe {
            let place = self.0.as_ptr().byte_add(offset).cast::<*mut ffi::PyObject>();
            let is_empty = (*place).is_null();
            if is_empty {
                *place = value.into_ptr();
            }
            is_empty
        }
    }

    pub fn object(&self) -> &Bound<'py, PyAny> {
        &self.0
    }

    pub fn into_object(self) -> Bound<'py, PyAny> {
        self.0
    }
}
