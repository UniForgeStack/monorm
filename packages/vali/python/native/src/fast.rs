//! The fast path: one pass between the data and the Python objects, with no `Tree` and no `Value` for an object or a list.
//!
//! It takes only correct data of the types that have a [`Shape`]. At the first other thing it drops its work and gives `None`.
//! The caller then runs the full check on the same input, so each issue comes from the full check.
//! The fast path runs no code of a value or of a class. This is also why a second run of the full check is not visible.
//! Only a signal handler can run in it, and its error goes to the caller.

mod class;
mod objects;
mod read_json;
mod scalars;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyString, PyType};

use vali::shared::{put_text, Layers};
use vali::{Extra, Field, FieldDefault, FieldType, Rules, Scalar, TypeId, TypeKind, Value};

use crate::{output, Fail, Schema};
use class::{Instance, Known, UuidClass};

static ON: AtomicBool = AtomicBool::new(true);
static HITS: AtomicU64 = AtomicU64::new(0);
static FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// The slots have no lock, so a build of Python with no GIL cannot use them. Its objects have a larger head.
const HAS_GIL: bool = size_of::<ffi::PyObject>() == 2 * size_of::<usize>();

/// Set the fast path on or off. The result is the count of its results, and the count of its stops, since the start.
#[pyfunction]
#[pyo3(signature = (on = None))]
pub(crate) fn fast(on: Option<bool>) -> (u64, u64) {
    if let Some(on) = on {
        ON.store(on, Relaxed);
    }
    (HITS.load(Relaxed), FALLBACKS.load(Relaxed))
}

/// The types with a fast path.
#[derive(Default)]
pub(crate) struct Plans {
    objects: Vec<Plan>,
    roots: HashMap<TypeId, Shape>,
    pub(crate) uuid: Option<UuidClass>,
}

/// How to read and write one object type.
struct Plan {
    id: TypeId,
    known: Known,
    slots: Vec<Slot>,
    /// A key that is not a field is an issue.
    forbids: bool,
}

/// A field, and its place in an instance.
struct Slot {
    name: Py<PyString>,
    wire: Py<PyString>,
    /// The key in JSON text, with its quotes and the colon.
    key: Box<[u8]>,
    /// Bytes from the start of an instance.
    offset: usize,
    shape: Shape,
    absent: Absent,
}

/// What a field with no key gets.
enum Absent {
    /// An issue.
    Issue,
    /// The mark of `@optional`.
    Unset,
    /// The default, when it is an object that Python never makes twice in a way that a user can see.
    Same(Py<PyAny>),
    /// The default of the field with this index, new for each instance. An empty list needs a level.
    New { index: usize, levels: usize },
}

/// How to read and write a value at one place.
struct Shape {
    kind: Kind,
    nullable: bool,
    layers: Layers<'static>,
}

enum Kind {
    Int,
    Float,
    Boolean,
    String,
    Json,
    /// Each other scalar.
    Scalar(Scalar),
    /// An enum or literals.
    Texts(Vec<Text>),
    /// The index of a plan.
    Object(usize),
    List(Box<Shape>),
}

/// A text that an enum or a literal type accepts.
struct Text {
    text: Box<str>,
    json: Box<[u8]>,
    plain: Py<PyString>,
    /// The member of the enum, or `plain`.
    object: Py<PyAny>,
}

impl Plans {
    pub(crate) fn new(py: Python, host: &Schema) -> PyResult<Self> {
        if !HAS_GIL || !py.import("sys")?.getattr("implementation")?.getattr("name")?.eq("cpython")? {
            return Ok(Plans::default());
        }
        let schema = &host.schema;
        let all: Vec<TypeId> = schema.types().iter().filter_map(|target| schema.id(&target.name)).collect();
        let mut ids = vec![];
        for id in &all {
            if let Some(object) = host.objects.get(id) {
                let is_plain = !schema.has_checks(*id) && !schema.keeps_extra(*id);
                if let Some(known) = is_plain.then_some(object).and_then(|object| Known::new(object.class.bind(py), &object.names)) {
                    ids.push((*id, known));
                }
            }
        }
        loop {
            let known: Vec<TypeId> = ids.iter().map(|(id, _)| *id).collect();
            let builder = Builder { py, host, known: &known };
            ids.retain(|(id, _)| schema.fields(*id).iter().enumerate().all(|(index, field)| builder.slot(index, field, 0).is_some()));
            if ids.len() == known.len() {
                break;
            }
        }
        let known: Vec<TypeId> = ids.iter().map(|(id, _)| *id).collect();
        let builder = Builder { py, host, known: &known };
        let plan = |(id, known): (TypeId, Known)| {
            let slots = schema.fields(id).iter().zip(known.offsets()).enumerate().map(|(index, (field, offset))| builder.slot(index, field, *offset)).collect::<Option<_>>()?;
            Some(Plan { id, known, slots, forbids: schema.extra_of(schema.get(id)) == Extra::Forbid })
        };
        let objects = ids.into_iter().map(plan).collect::<Option<_>>().unwrap_or_default();
        let roots = all.into_iter().filter_map(|id| Some((id, builder.shape(&FieldType::Type(id), false, &Rules::default())?))).collect();
        // A failed call of a class of the module is for the full check to report.
        drop(PyErr::take(py));
        Ok(Plans { objects, roots, uuid: UuidClass::new(py)? })
    }

    pub(crate) fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Some(uuid) = &self.uuid {
            uuid.traverse(visit)?;
        }
        self.roots.values().try_for_each(|shape| shape.traverse(visit))?;
        self.objects.iter().try_for_each(|plan| {
            plan.known.traverse(visit)?;
            plan.slots.iter().try_for_each(|slot| slot.shape.traverse(visit))
        })
    }
}

impl Shape {
    fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        match &self.kind {
            Kind::Texts(texts) => texts.iter().try_for_each(|text| visit.call(&text.object)),
            Kind::List(item) => item.traverse(visit),
            _ => Ok(()),
        }
    }
}

struct Builder<'a, 'py> {
    py: Python<'py>,
    host: &'a Schema,
    /// The object types with a plan, in the order of the plans.
    known: &'a [TypeId],
}

/// `None` is for a form that only the full check has.
impl Builder<'_, '_> {
    fn slot(&self, index: usize, field: &Field, offset: usize) -> Option<Slot> {
        let shape = self.shape(&field.ty, field.nullable, &field.rules)?;
        let absent = match &field.default {
            _ if field.optional => Absent::Unset,
            None => Absent::Issue,
            Some(FieldDefault::Value(value)) => self.default(index, field, value)?,
            Some(_) => return None,
        };
        let mut key = vec![];
        put_text(&mut key, field.wire_name());
        key.push(b':');
        let intern = |text: &str| PyString::intern(self.py, text).unbind();
        Some(Slot { name: intern(&field.name), wire: intern(field.wire_name()), key: key.into(), offset, shape, absent })
    }

    fn default(&self, index: usize, field: &Field, value: &Value) -> Option<Absent> {
        Some(match value {
            Value::Null | Value::Int(_) | Value::BigInt(_) | Value::Float(_) | Value::Boolean(_) | Value::String(_) => Absent::Same(output::field(self.host, self.py, field, value).ok()?.unbind()),
            value => Absent::New { index, levels: usize::from(matches!(value, Value::List(_))) },
        })
    }

    fn shape(&self, ty: &FieldType, nullable: bool, rules: &Rules) -> Option<Shape> {
        let (ty, layers) = Layers::new(&self.host.schema, rules, ty);
        self.behind(ty, nullable, layers)
    }

    /// `ty` is not a name.
    fn behind(&self, ty: &FieldType, nullable: bool, layers: Layers) -> Option<Shape> {
        let schema = &self.host.schema;
        let kind = match ty {
            FieldType::Scalar(Scalar::Int) => Kind::Int,
            FieldType::Scalar(Scalar::Float) => Kind::Float,
            FieldType::Scalar(Scalar::String) => Kind::String,
            FieldType::Scalar(Scalar::Boolean) => Kind::Boolean,
            FieldType::Scalar(Scalar::Json) => Kind::Json,
            FieldType::Scalar(scalar) => Kind::Scalar(*scalar),
            FieldType::Literal(text) => Kind::Texts(vec![self.text(None, text)?]),
            FieldType::List(items) => {
                let (ty, layers) = layers.items(schema, &items.ty);
                Kind::List(Box::new(self.behind(ty, items.nullable, layers)?))
            }
            FieldType::Map(_) => return None,
            FieldType::Type(id) => match &schema.get(*id).kind {
                TypeKind::Object(_) => Kind::Object(self.known.iter().position(|known| known == id)?),
                TypeKind::Enum(values) => Kind::Texts(values.iter().map(|text| self.text(Some(&self.host.enums[id]), text)).collect::<Option<_>>()?),
                TypeKind::Literals(values) => Kind::Texts(values.iter().map(|text| self.text(None, text)).collect::<Option<_>>()?),
                _ => return None,
            },
        };
        // These forms have no place where the fast path runs a rule.
        let has_no_rules = matches!(kind, Kind::Boolean | Kind::Json | Kind::Texts(..) | Kind::Object(_));
        (!has_no_rules || layers.is_empty()).then(|| Shape { kind, nullable, layers: layers.into_owned() })
    }

    fn text(&self, class: Option<&Py<PyType>>, text: &str) -> Option<Text> {
        let plain = PyString::intern(self.py, text);
        let object = match class {
            Some(class) => class.bind(self.py).call1((&plain,)).ok()?,
            None => plain.clone().into_any(),
        };
        let mut json = vec![];
        put_text(&mut json, text);
        Some(Text { text: text.into(), json: json.into(), plain: plain.unbind(), object: object.unbind() })
    }
}

/// `class` makes the outer instance, in place of the generated class.
pub(crate) fn parse<'py>(host: &Schema, id: TypeId, class: Option<&Bound<'py, PyType>>, value: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    run(value.py(), host, id, |shape| objects::parse(host, shape, class, value))
}

/// `class` makes the outer instance, in place of the generated class.
pub(crate) fn parse_json<'py>(py: Python<'py>, host: &Schema, id: TypeId, class: Option<&Bound<'py, PyType>>, input: &[u8]) -> PyResult<Option<Bound<'py, PyAny>>> {
    run(py, host, id, |shape| read_json::parse(py, host, shape, class, input))
}

pub(crate) fn dump<'py>(host: &Schema, id: TypeId, value: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    run(value.py(), host, id, |shape| objects::dump(host, shape, value))
}

pub(crate) fn dump_json<'py>(host: &Schema, id: TypeId, value: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyBytes>>> {
    run(value.py(), host, id, |shape| objects::dump_json(host, shape, value))
}

/// Run the fast path, when it is on. `None` is the full check.
fn run<'a, T>(py: Python, host: &'a Schema, id: TypeId, fast: impl FnOnce(&'a Shape) -> Option<T>) -> PyResult<Option<T>> {
    let Some(shape) = host.plans.roots.get(&id).filter(|_| ON.load(Relaxed)) else { return Ok(None) };
    let found = fast(shape);
    if found.is_some() {
        HITS.fetch_add(1, Relaxed);
        return Ok(found);
    }
    FALLBACKS.fetch_add(1, Relaxed);
    // An error of a signal handler comes one time only, so the full check would not give it again.
    PyErr::take(py).map_or(Ok(None), Err)
}

/// Keeps an error of Python for [`run`], which gives it to the caller. No call of Python can follow.
fn kept<T>(py: Python, result: Result<T, impl Into<Fail>>) -> Option<T> {
    match result.map_err(Into::into) {
        Ok(found) => Some(found),
        Err(Fail::Host(e)) => {
            e.restore(py);
            None
        }
        Err(Fail::Issues(_)) => None,
    }
}

impl Slot {
    /// The key in JSON text, with its quotes.
    fn quoted(&self) -> &[u8] {
        &self.key[..self.key.len() - 1]
    }

    /// The value in an instance of a class that [`Known::covers`] accepts. `None` when the slot is empty.
    fn of<'py>(&self, instance: &Bound<'py, PyAny>) -> Option<Bound<'py, PyAny>> {
        // SAFETY: `offset` is the place of an object slot of the class, and a subclass keeps the places of its base.
        unsafe { class::slot(instance, self.offset) }
    }
}

impl Plan {
    /// Fill the slots of the keys that the input does not have. `levels` is for the values of the fields.
    fn complete(&self, py: Python, host: &Schema, instance: &Instance, levels: usize) -> Option<()> {
        for slot in self.slots.iter().filter(|slot| slot.of(instance.object()).is_none()) {
            let value = match &slot.absent {
                Absent::Issue => return None,
                Absent::Unset => host.unset.bind(py).clone(),
                Absent::Same(value) => value.bind(py).clone(),
                Absent::New { levels: own, .. } if *own > levels => return None,
                Absent::New { index, .. } => {
                    let field = &host.schema.fields(self.id)[*index];
                    let Some(FieldDefault::Value(value)) = &field.default else { return None };
                    kept(py, output::field(host, py, field, value))?
                }
            };
            instance.fill(slot.offset, value);
        }
        Some(())
    }
}
