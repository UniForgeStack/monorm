//! Python objects from result rows, built in one pass while holding the GIL: model
//! instances (with `select_related` objects and prefetched relations attached) and
//! `select()` rows.
//!
//! An instance is made the way `cls.__new__(cls)` makes it, then its fields go straight
//! into its `__dict__`, so no Python code runs per row. Relations go into `__dict__`
//! too, which bypasses the read-only relation descriptors.

use pyo3::exceptions::PyTypeError;
use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString, PyTuple, PyType};

use crate::convert::cell_to_py;
use crate::errors::db_err;
use monorm_core::ir::ValueType;
use monorm_core::schema::Schema;
use monorm_engine::db::{Cell, RowSet};
use monorm_engine::exec::Fetched;
use monorm_engine::plan::{AnnotationColumn, JoinShape, Output};

struct ModelClass {
    cls: Py<PyType>,
    /// Field names, interned, in schema order (the order of the row columns).
    names: Vec<Py<PyString>>,
    /// Nested values the class assembles from the cells of their leaves.
    decoders: Vec<Decoder>,
}

/// `cls._meta.decoders`: once every leaf of a nested value is in the instance, the leaves
/// go to `func` and its result is stored under `target`.
struct Decoder {
    target: Py<PyString>,
    leaves: Vec<Py<PyString>>,
    func: Py<PyAny>,
}

fn decoders(py: Python<'_>, cls: &Bound<'_, PyAny>) -> PyResult<Vec<Decoder>> {
    let Ok(items) = cls.getattr(pyo3::intern!(py, "_meta")).and_then(|m| m.getattr(pyo3::intern!(py, "decoders"))) else {
        return Ok(vec![]);
    };
    let mut out = Vec::new();
    for item in items.try_iter()? {
        let (target, leaves, func): (String, Vec<String>, Py<PyAny>) = item?.extract()?;
        out.push(Decoder {
            target: PyString::intern(py, &target).unbind(),
            leaves: leaves.iter().map(|n| PyString::intern(py, n).unbind()).collect(),
            func,
        });
    }
    Ok(out)
}

/// The Python class of each model, by schema model index, and the members of each
/// enum by stored value.
pub struct Classes {
    pub checks: Vec<Option<monorm_core::result_check::PreparedChecks>>,
    models: Vec<Option<ModelClass>>,
    enums: Vec<Option<Py<PyDict>>>,
}

impl Classes {
    pub fn empty() -> Self {
        Classes { models: vec![], enums: vec![],
            checks: vec![] }
    }

    /// `classes` maps model identities to their classes, and enum identities to their enum
    /// classes (iterating one gives its members, `member.value` is what is stored).
    pub fn new(py: Python<'_>, schema: &Schema, classes: &Bound<'_, PyDict>) -> PyResult<Self> {
        let mut enums = Vec::with_capacity(schema.enums.len());
        for e in &schema.enums {
            enums.push(match classes.get_item(e.identity())? {
                None => None,
                Some(cls) => {
                    let members = PyDict::new(py);
                    for m in cls.try_iter()? {
                        let m = m?;
                        members.set_item(m.getattr(pyo3::intern!(py, "value"))?, m)?;
                    }
                    Some(members.unbind())
                }
            });
        }
        let mut out = Vec::with_capacity(schema.models.len());
        for m in &schema.models {
            out.push(match classes.get_item(m.ir.identity())? {
                None => None,
                Some(cls) => Some(ModelClass {
                    decoders: decoders(py, &cls)?,
                    cls: cls.cast_into::<PyType>()?.unbind(),
                    names: m.fields().iter().map(|f| PyString::intern(py, &f.name).unbind()).collect(),
                }),
            });
        }
        Ok(Classes { models: out, enums,
            checks: schema.result_checks.clone() })
    }

    fn get(&self, model: usize) -> PyResult<&ModelClass> {
        self.models
            .get(model)
            .and_then(Option::as_ref)
            .ok_or_else(|| PyTypeError::new_err("the schema was compiled without model classes"))
    }
}

pub struct Builder<'a, 'py> {
    py: Python<'py>,
    classes: &'a Classes,
    /// The database instances write back to (`using(db)`); stored as `_db`.
    db: Option<&'a Bound<'py, PyAny>>,
    no_args: Bound<'py, PyTuple>,
}

struct Instance<'py> {
    obj: Bound<'py, PyAny>,
    dict: Bound<'py, PyDict>,
}

impl<'a, 'py> Builder<'a, 'py> {
    pub fn new(py: Python<'py>, classes: &'a Classes, db: Option<&'a Bound<'py, PyAny>>) -> Self {
        Builder { py, classes, db, no_args: PyTuple::empty(py) }
    }

    /// An empty instance of `mc` and its `__dict__`.
    fn blank(&self, mc: &ModelClass) -> PyResult<Instance<'py>> {
        let py = self.py;
        // SAFETY: `PyType_GenericNew` is what `object.__new__(cls)` does for a class
        // without its own `__new__` (models never define one); `PyObject_GenericGetDict`
        // returns (creating it if needed) the instance dict. Both return new references.
        unsafe {
            let tp = mc.cls.bind(py).as_type_ptr();
            let obj = Bound::from_owned_ptr_or_err(py, ffi::PyType_GenericNew(tp, self.no_args.as_ptr(), std::ptr::null_mut()))?;
            let dict = Bound::from_owned_ptr_or_err(py, ffi::PyObject_GenericGetDict(obj.as_ptr(), std::ptr::null_mut()))?
                .cast_into_unchecked::<PyDict>();
            if let Some(db) = self.db {
                dict.set_item(pyo3::intern!(py, "_db"), db)?;
            }
            Ok(Instance { obj, dict })
        }
    }

    /// One cell, enum values as their members (values the enum doesn't know stay as
    /// they are).
    fn cell(&self, rows: &dyn RowSet, r: usize, c: usize, ty: ValueType) -> PyResult<Py<PyAny>> {
        let v = raw_cell(self.py, rows, r, c, ty)?;
        let Some(members) = ty.enum_idx.and_then(|i| self.classes.enums.get(i as usize)).and_then(Option::as_ref) else {
            return Ok(v);
        };
        let members = members.bind(self.py);
        let member = |v: Bound<'py, PyAny>| -> PyResult<Bound<'py, PyAny>> {
            Ok(members.get_item(&v)?.unwrap_or(v))
        };
        let v = v.into_bound(self.py);
        if ty.array && !v.is_none() {
            let out = PyList::empty(self.py);
            for item in v.try_iter()? {
                out.append(member(item?)?)?;
            }
            return Ok(out.into_any().unbind());
        }
        Ok(member(v)?.unbind())
    }

    /// An instance of `model` from row `r`, its fields in columns `start..`.
    fn instance(&self, model: usize, shape: Option<&monorm_core::behavior::ResultShape>, rows: &dyn RowSet, r: usize, start: usize, types: &[ValueType]) -> PyResult<Instance<'py>> {
        let mc = self.classes.get(model)?;
        let inst = self.blank(mc)?;
        if let Some(shape) = shape {
            let internal = PyDict::new(self.py);
            for f in &shape.fields {
                let slot = start + f.physical.expect("selected field slot");
                let target = if f.public { &inst.dict } else { &internal };
                target.set_item(mc.names[f.field.position].bind(self.py), self.cell(rows, r, slot, types[slot])?)?;
            }
            inst.dict.set_item("_orm_internal", internal)?;
            self.assemble(mc, &inst)?;
            return Ok(inst);
        }
        for (i, name) in mc.names.iter().enumerate() {
            inst.dict.set_item(name.bind(self.py), self.cell(rows, r, start + i, types[start + i])?)?;
        }
        self.assemble(mc, &inst)?;
        Ok(inst)
    }

    /// Replace the leaf cells of each nested value by the value (a group with a leaf not
    /// selected stays as its cells).
    fn assemble(&self, mc: &ModelClass, inst: &Instance<'py>) -> PyResult<()> {
        for d in &mc.decoders {
            let mut values = Vec::with_capacity(d.leaves.len());
            for leaf in &d.leaves {
                match inst.dict.get_item(leaf.bind(self.py))? {
                    Some(v) => values.push(v),
                    None => break,
                }
            }
            if values.len() != d.leaves.len() {
                continue;
            }
            for leaf in &d.leaves {
                inst.dict.del_item(leaf.bind(self.py))?;
            }
            let value = d.func.bind(self.py).call1(PyTuple::new(self.py, values)?)?;
            inst.dict.set_item(d.target.bind(self.py), value)?;
        }
        Ok(())
    }

    fn clear_absent(&self, parent: &Instance<'py>, attr: &str) -> PyResult<()> {
        if let Some(markers) = parent.dict.get_item("_reference_absent")? {
            let markers = markers.cast_into::<PyDict>()?.copy()?;
            markers.call_method1("pop", (attr, self.py.None()))?;
            parent.dict.set_item("_reference_absent", markers)?;
        }
        Ok(())
    }

    /// Remember the source key of an unfiltered reference load with no target row.
    fn mark_absent(&self, parent: &Instance<'py>, attr: &str) -> PyResult<()> {
        let relation = parent.obj.getattr("_meta")?.getattr("relations")?.get_item(attr)?;
        let names = relation.getattr("via_fields")?;
        let internal = parent.dict.get_item("_orm_internal")?;
        let mut values = Vec::new();
        for name in names.try_iter()? {
            let name = name?;
            let value = match parent.dict.get_item(&name)? {
                Some(value) => value,
                None => internal.as_ref().ok_or_else(|| PyTypeError::new_err("missing reference key"))?.get_item(&name)?,
            };
            if value.is_none() { return Ok(()); }
            values.push(value);
        }
        // Staged instance loads share side records until they publish; copy before writing.
        let markers = match parent.dict.get_item("_reference_absent")? {
            Some(markers) => markers.cast_into::<PyDict>()?.copy()?,
            None => PyDict::new(self.py),
        };
        let key = if values.len() == 1 { values.pop().unwrap() } else { PyTuple::new(self.py, values)?.into_any() };
        markers.set_item(attr, key)?;
        parent.dict.set_item("_reference_absent", markers)
    }

    /// One instance per row, `select_related` objects attached.
    fn instances(&self, model: usize, shape: Option<&monorm_core::behavior::ResultShape>, joins: &[JoinShape], annotations: &[AnnotationColumn], rows: &dyn RowSet, types: &[ValueType]) -> PyResult<Vec<Instance<'py>>> {
        let mut out = Vec::with_capacity(rows.len());
        let mut related: Vec<Option<Instance<'py>>> = Vec::with_capacity(joins.len());
        for r in 0..rows.len() {
            let root = self.instance(model, shape, rows, r, 0, types)?;
            related.clear();
            for j in joins {
                // A LEFT JOIN without a match yields NULLs, including the primary key.
                let pk = rows.cell(r, j.start + j.pk_pos, types[j.start + j.pk_pos]).map_err(db_err)?;
                let child = if pk == Cell::Null { None } else { Some(self.instance(j.model, j.shape.as_ref(), rows, r, j.start, types)?) };
                let parent = match j.parent {
                    None => Some(&root),
                    Some(p) => related[p].as_ref(),
                };
                if let Some(parent) = parent {
                    self.clear_absent(parent, &j.attr)?;
                    // A reference with no row and no filter to explain it stays unset.
                    if child.is_some() || !j.unset_when_absent {
                        parent.dict.set_item(&j.attr, child.as_ref().map(|c| &c.obj))?;
                    } else {
                        self.mark_absent(parent, &j.attr)?;
                    }
                }
                related.push(child);
            }
            for a in annotations {
                root.dict.set_item(&a.name, self.cell(rows, r, a.pos, types[a.pos])?)?;
            }
            out.push(root);
        }
        Ok(out)
    }

    /// The objects of a top-level SELECT: instances (prefetched relations attached) or
    /// `row_cls` rows.
    pub fn select(
        &self,
        output: &Output,
        rows: &dyn RowSet,
        types: &[ValueType],
        prefetched: &[Fetched],
        row_cls: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyList>> {
        match output {
            Output::Instances { model, shape, joins, annotations } => {
                let objs = self.instances(*model, shape.as_ref(), joins, annotations, rows, types)?;
                for f in prefetched {
                    self.attach(&objs, rows, f)?;
                }
                PyList::new(self.py, objs.into_iter().map(|i| i.obj))
            }
            Output::Rows { model, items } => {
                let out = PyList::empty(self.py);
                for r in 0..rows.len() {
                    out.append(self.row(*model, items, rows, r, types, row_cls)?)?;
                }
                Ok(out)
            }
        }
    }

    /// The `Row` class of a `select(...)` with these column names.
    fn row_class(&self, names: &[String]) -> PyResult<Bound<'py, PyAny>> {
        self.py.import("monorm.select")?.getattr("row_class")?.call1((PyTuple::new(self.py, names)?,))
    }

    /// Row `r` of a `select(...)`: a tuple, or `row_cls(tuple)`.
    fn row(&self, model: usize, items: &[Option<usize>], rows: &dyn RowSet, r: usize, types: &[ValueType], row_cls: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
        let mut values = Vec::with_capacity(items.len());
        let mut pos = 0;
        for item in items {
            match item {
                Some(width) => {
                    values.push(self.instance(model, None, rows, r, pos, types)?.obj.unbind());
                    pos += width;
                }
                None => {
                    values.push(self.cell(rows, r, pos, types[pos])?);
                    pos += 1;
                }
            }
        }
        let t = PyTuple::new(self.py, values)?;
        match row_cls {
            Some(cls) => cls.call1((t,)),
            None => Ok(t.into_any()),
        }
    }

    /// Instances of `model` for rows returned by a write (`RETURNING`).
    pub fn model_rows(&self, model: usize, shape: Option<&monorm_core::behavior::ResultShape>, rows: &dyn RowSet, types: &[ValueType]) -> PyResult<Bound<'py, PyList>> {
        PyList::new(self.py, self.instances(model, shape, &[], &[], rows, types)?.into_iter().map(|i| i.obj))
    }

    /// Puts the related objects of `prefetched` on `parents`, existing instances whose key
    /// values `parent_rows` holds, in order.
    pub fn prefetched(&self, parents: &[Bound<'py, PyAny>], parent_rows: &dyn RowSet, prefetched: &[Fetched]) -> PyResult<()> {
        let parents = parents.iter().map(|obj| {
            // SAFETY: as in `blank`.
            let dict = unsafe {
                Bound::from_owned_ptr_or_err(self.py, ffi::PyObject_GenericGetDict(obj.as_ptr(), std::ptr::null_mut()))?
                    .cast_into_unchecked::<PyDict>()
            };
            Ok(Instance { obj: obj.clone(), dict })
        }).collect::<PyResult<Vec<_>>>()?;
        for f in prefetched {
            self.attach(&parents, parent_rows, f)?;
        }
        Ok(())
    }

    /// Puts the related objects of `f` on `parents` (built from `parent_rows`, in order).
    fn attach(&self, parents: &[Instance<'py>], parent_rows: &dyn RowSet, f: &Fetched) -> PyResult<()> {
        let py = self.py;
        let p = &f.plan;
        let objs: Vec<Bound<'py, PyAny>> = match &p.output {
            Output::Instances { model, shape, joins, annotations } => {
                let children = self.instances(*model, shape.as_ref(), joins, annotations, f.rows.as_ref(), &p.types)?;
                for c in &f.children {
                    self.attach(&children, f.rows.as_ref(), c)?;
                }
                children.into_iter().map(|c| c.obj).collect()
            }
            Output::Rows { model, items } => {
                let cls = self.row_class(&p.names)?;
                let objs = (0..f.rows.len()).map(|r| self.row(*model, items, f.rows.as_ref(), r, &p.types, Some(&cls))).collect::<PyResult<Vec<_>>>()?;
                objs
            }
        };
        let key_types: Vec<ValueType> = p.child_key_pos.iter().map(|&c| p.types[c]).collect();
        let groups = PyDict::new(py);
        for (i, c) in objs.iter().enumerate() {
            let key = key_cell(py, f.rows.as_ref(), i, &p.child_key_pos, &key_types)?;
            if p.many {
                match groups.get_item(&key)? {
                    Some(list) => list.cast_into::<PyList>()?.append(c)?,
                    None => groups.set_item(key, PyList::new(py, [c])?)?,
                }
            } else {
                groups.set_item(key, c)?;
            }
        }
        let attr = PyString::intern(py, &p.attr);
        for (i, parent) in parents.iter().enumerate() {
            let matches = f.matching_parents.as_ref().is_none_or(|rows| rows[i]);
            if p.union.is_some() && !matches { continue; }
            self.clear_absent(parent, &p.attr)?;
            let key = key_cell(py, parent_rows, i, &p.key_pos, &p.key_type)?;
            let found = if !matches || key.is_none(py) { None } else { groups.get_item(&key)? };
            if !p.many {
                if let (Some(back), Some(child)) = (&p.back, &found) {
                    // SAFETY: as in `blank`.
                    let d = unsafe {
                        Bound::from_owned_ptr_or_err(py, ffi::PyObject_GenericGetDict(child.as_ptr(), std::ptr::null_mut()))?
                            .cast_into_unchecked::<PyDict>()
                    };
                    d.set_item(back, &parent.obj)?;
                }
                // A key with no row and no filter to explain it stays unset; a NULL key is none.
                if !(p.unset_when_absent && found.is_none() && !key.is_none(py)) {
                    parent.dict.set_item(&attr, found)?;
                } else {
                    self.mark_absent(parent, &p.attr)?;
                }
                continue;
            }
            let list = match found {
                Some(list) => list.cast_into::<PyList>()?,
                None => PyList::empty(py),
            };
            if let Some(back) = &p.back {
                for c in list.iter() {
                    // SAFETY: as in `blank`.
                    let d = unsafe {
                        Bound::from_owned_ptr_or_err(py, ffi::PyObject_GenericGetDict(c.as_ptr(), std::ptr::null_mut()))?
                            .cast_into_unchecked::<PyDict>()
                    };
                    d.set_item(back, &parent.obj)?;
                }
            }
            parent.dict.set_item(&attr, list)?;
        }
        Ok(())
    }
}

/// One cell as a Python value, enum values as stored.
fn raw_cell(py: Python<'_>, rows: &dyn RowSet, r: usize, c: usize, ty: ValueType) -> PyResult<Py<PyAny>> {
    cell_to_py(py, rows.cell(r, c, ty).map_err(db_err)?)
}

/// A relation key: its one value, or a tuple of every column (`None` when one is NULL).
fn key_cell(py: Python<'_>, rows: &dyn RowSet, r: usize, cols: &[usize], types: &[ValueType]) -> PyResult<Py<PyAny>> {
    if let ([c], [ty]) = (cols, types) { return raw_cell(py, rows, r, *c, *ty); }
    let mut items = Vec::with_capacity(cols.len());
    for (&c, &ty) in cols.iter().zip(types) {
        let v = raw_cell(py, rows, r, c, ty)?;
        if v.is_none(py) { return Ok(py.None()); }
        items.push(v);
    }
    Ok(PyTuple::new(py, items)?.into_any().unbind())
}
