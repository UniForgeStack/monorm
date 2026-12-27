//! The fast path: one pass between the data and the Python objects, with no `Tree` and no `Value` for an object or a list.
//!
//! It takes only correct data of the types that have a [`Shape`]. At the first other thing it drops its work and gives `None`.
//! The caller then runs the full check on the same input, so each issue comes from the full check.
//! The fast path runs no code of a value or of a class. This is also why a second run of the full check is not visible.
//! Only a signal handler can run in it, and its error goes to the caller.
//! The hooks run when the full value is made, and nothing after them starts the full check. So no hook runs two times.

mod bytes;
mod class;
mod objects;
mod read_json;
mod scalars;
mod values;

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use chrono::{DateTime, Utc};
use pyo3::ffi;
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::intern;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict, PyString, PyType};

use vali::shared::{cut, put_text, Layers};
use vali::{Extra, Field, FieldDefault, FieldType, Rules, Scalar, TypeId, TypeKind, Value};

use crate::{hooks, output, Fail, Schema};
pub(crate) use values::Argument;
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
    /// The place of the dict with the keys that `@@extra(allow)` keeps.
    extra: Option<usize>,
    /// The slots that the checks read.
    checks: Option<Vec<usize>>,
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
    /// The field has a `@hook`, which does not run for a default.
    has_hook: bool,
}

/// What a field with no key gets.
enum Absent {
    /// An issue.
    Issue,
    /// The mark of `@optional`.
    Unset,
    /// The default, when it is an object that Python never makes twice in a way that a user can see.
    Same(Py<PyAny>),
    /// `now()` or `today()`.
    Now(FieldDefault),
    /// The default of the field with this index, new for each instance. An empty list or map needs a level.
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
    Union(Union),
    List(Box<Shape>),
    Map(Box<Shape>),
}

/// Object types with a discriminator.
struct Union {
    /// The key of the discriminator.
    key: Py<PyString>,
    /// The key in JSON text, with its quotes.
    quoted: Box<[u8]>,
    /// The literal and the plan of each member.
    members: Vec<(Box<str>, usize)>,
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
        let failed = RefCell::new(None);
        let mut ids = vec![];
        for id in &all {
            if let Some(object) = host.objects.get(id) {
                let extra = schema.keeps_extra(*id).then(|| intern!(py, "extra").clone().unbind());
                let names: Vec<_> = object.names.iter().map(|name| name.clone_ref(py)).chain(extra).collect();
                if let Some(known) = Known::new(object.class.bind(py), names) {
                    ids.push((*id, known));
                }
            }
        }
        loop {
            let known: Vec<TypeId> = ids.iter().map(|(id, _)| *id).collect();
            let builder = Builder { py, host, known: &known, failed: &failed };
            ids.retain(|(id, _)| schema.fields(*id).iter().enumerate().all(|(index, field)| builder.slot(*id, index, field, 0).is_some()));
            if let Some(e) = failed.take() {
                return Err(e);
            }
            if ids.len() == known.len() {
                break;
            }
        }
        let known: Vec<TypeId> = ids.iter().map(|(id, _)| *id).collect();
        let builder = Builder { py, host, known: &known, failed: &failed };
        let plan = |(id, known): (TypeId, Known)| {
            let slots = schema.fields(id).iter().zip(known.offsets()).enumerate().map(|(index, (field, offset))| builder.slot(id, index, field, *offset)).collect::<Option<_>>()?;
            let extra = schema.keeps_extra(id).then(|| known.offsets().last().copied()).flatten();
            Some(Plan { id, known, slots, forbids: schema.extra_of(schema.get(id)) == Extra::Forbid, extra, checks: schema.check_uses(id) })
        };
        let objects = ids.into_iter().map(plan).collect::<Option<_>>().unwrap_or_default();
        let roots: HashMap<_, _> = all.into_iter().filter_map(|id| Some((id, builder.shape(&FieldType::Type(id), false, &Rules::default())?))).collect();
        if let Some(e) = failed.take() {
            return Err(e);
        }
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
            Kind::List(item) | Kind::Map(item) => item.traverse(visit),
            _ => Ok(()),
        }
    }
}

struct Builder<'a, 'py> {
    py: Python<'py>,
    host: &'a Schema,
    /// The object types with a plan, in the order of the plans.
    known: &'a [TypeId],
    /// The first error of Python. It can come from a signal handler, so [`Plans::new`] gives it to the caller.
    failed: &'a RefCell<Option<PyErr>>,
}

/// `None` is for a form that only the full check has.
impl Builder<'_, '_> {
    fn slot(&self, id: TypeId, index: usize, field: &Field, offset: usize) -> Option<Slot> {
        let shape = self.shape(&field.ty, field.nullable, &field.rules)?;
        let absent = match &field.default {
            _ if field.optional => Absent::Unset,
            None => Absent::Issue,
            Some(FieldDefault::Value(value)) => self.default(index, field, value, &shape)?,
            Some(default) => Absent::Now(default.clone()),
        };
        let has_hook = self.host.schema.hooks(id).iter().any(|hook| hook.field == Some(index));
        let mut key = vec![];
        put_text(&mut key, field.wire_name());
        key.push(b':');
        let intern = |text: &str| PyString::intern(self.py, text).unbind();
        Some(Slot { name: intern(&field.name), wire: intern(field.wire_name()), key: key.into(), offset, shape, absent, has_hook })
    }

    fn made<T>(&self, result: Result<T, impl Into<Fail>>) -> Option<T> {
        match result.map_err(Into::into) {
            Ok(found) => Some(found),
            Err(fail) => {
                if let Fail::Host(e) = fail {
                    self.failed.borrow_mut().get_or_insert(e);
                }
                None
            }
        }
    }

    fn default(&self, index: usize, field: &Field, value: &Value, shape: &Shape) -> Option<Absent> {
        Some(match (&shape.kind, value) {
            // A check finds the text through its object.
            (Kind::Texts(texts), Value::String(value)) => Absent::Same(texts.iter().find(|text| *text.text == **value)?.object.clone_ref(self.py)),
            (_, Value::Null | Value::Int(_) | Value::BigInt(_) | Value::Float(_) | Value::Boolean(_) | Value::String(_)) => Absent::Same(self.made(output::field(self.host, self.py, field, value))?.unbind()),
            (_, value) => Absent::New { index, levels: usize::from(matches!(value, Value::List(_) | Value::Object(_))) },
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
            FieldType::Map(items) => {
                let (ty, layers) = layers.items(schema, &items.ty);
                Kind::Map(Box::new(self.behind(ty, items.nullable, layers)?))
            }
            FieldType::Type(id) => match &schema.get(*id).kind {
                TypeKind::Object(_) => Kind::Object(self.plan(*id)?),
                TypeKind::Enum(values) => Kind::Texts(values.iter().map(|text| self.text(Some(&self.host.enums[id]), text)).collect::<Option<_>>()?),
                TypeKind::Literals(values) => Kind::Texts(values.iter().map(|text| self.text(None, text)).collect::<Option<_>>()?),
                TypeKind::Named { .. } => return None,
                TypeKind::Union { members, discriminator: None } => Kind::Object(self.plan(members[0])?),
                TypeKind::Union { members, discriminator: Some(by) } => {
                    let mut quoted = vec![];
                    put_text(&mut quoted, &by.key);
                    let members = by.literals.iter().zip(members).map(|(text, id)| Some((text.as_str().into(), self.plan(*id)?))).collect::<Option<_>>()?;
                    Kind::Union(Union { key: PyString::intern(self.py, &by.key).unbind(), quoted: quoted.into(), members })
                }
            },
        };
        // These forms have no place where the fast path runs a rule.
        let has_no_rules = matches!(kind, Kind::Boolean | Kind::Json | Kind::Texts(..) | Kind::Object(_) | Kind::Union(_));
        (!has_no_rules || layers.is_empty()).then(|| Shape { kind, nullable, layers: layers.into_owned() })
    }

    fn plan(&self, id: TypeId) -> Option<usize> {
        self.known.iter().position(|known| *known == id)
    }

    fn text(&self, class: Option<&Py<PyType>>, text: &str) -> Option<Text> {
        let plain = PyString::intern(self.py, text);
        let object = match class {
            Some(class) => self.made(class.bind(self.py).call1((&plain,)))?,
            None => plain.clone().into_any(),
        };
        let mut json = vec![];
        put_text(&mut json, text);
        Some(Text { text: text.into(), json: json.into(), plain: plain.unbind(), object: object.unbind() })
    }
}

/// The time of one call: `now()` has the same value in all fields and checks of it, on both paths.
#[derive(Default)]
pub(crate) struct Now {
    at: OnceCell<DateTime<Utc>>,
    /// The objects for `now()` and `today()`.
    objects: [OnceCell<Py<PyAny>>; 2],
}

impl Now {
    pub(crate) fn at(&self) -> DateTime<Utc> {
        *self.at.get_or_init(|| cut(Utc::now()))
    }

    fn object<'py>(&self, py: Python<'py>, host: &Schema, default: &FieldDefault) -> Option<Bound<'py, PyAny>> {
        let cell = &self.objects[usize::from(matches!(default, FieldDefault::Today))];
        if cell.get().is_none() {
            // A signal handler can fill the cell in the call.
            let _ = cell.set(kept(py, output::scalar(host, py, &default.value(self.at())))?.unbind());
        }
        cell.get().map(|made| made.bind(py).clone())
    }
}

/// What all objects of one call share.
struct Call<'a> {
    now: &'a Now,
    /// The address of an instance and the index of a slot, for each default of a field with a `@hook`.
    defaults: RefCell<HashSet<(usize, usize)>>,
}

/// `class` makes the outer instance, in place of the generated class. `context` is for the hooks.
pub(crate) fn parse<'py>(host: &Schema, id: TypeId, class: Option<&Bound<'py, PyType>>, value: &Bound<'py, PyAny>, now: &Now, context: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    read(host, id, now, context, |shape, call| objects::parse(host, shape, class, value, call))
}

/// `class` makes the outer instance, in place of the generated class. `context` is for the hooks.
pub(crate) fn parse_json<'py>(host: &Schema, id: TypeId, class: Option<&Bound<'py, PyType>>, input: &[u8], now: &Now, context: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    read(host, id, now, context, |shape, call| read_json::parse(context.py(), host, shape, class, input, call))
}

fn read<'a, 'py>(host: &'a Schema, id: TypeId, now: &Now, context: &Bound<'py, PyAny>, make: impl FnOnce(&'a Shape, &Call) -> Option<Bound<'py, PyAny>>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let py = context.py();
    let call = Call { now, defaults: RefCell::default() };
    let found = run(py, host, id, |shape| {
        let made = make(shape, &call)?;
        let hooked = if host.schema.has_hooks(id) { Some(values::calls(host, &call, shape, &made)?) } else { None };
        Some((made, hooked))
    })?;
    let Some((made, hooked)) = found else { return Ok(None) };
    if let Some((calls, arguments)) = hooked {
        hooks::run(host, host.schema.hooked(calls), &arguments, context).map_err(|fail| host.raised(py, fail))?;
    }
    Ok(Some(made))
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
    taken(py, None)
}

/// The end of a read whose `None` can have an error of Python from [`kept`].
fn taken<T>(py: Python, found: Option<T>) -> PyResult<Option<T>> {
    if found.is_some() {
        return Ok(found);
    }
    // An error of a signal handler comes one time only, so the full check would not give it again.
    PyErr::take(py).map_or(Ok(None), Err)
}

/// Keeps an error of Python for [`taken`]. Until then each caller gives `None`, with no other call of Python.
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
    /// Is it an absent key?
    fn is_unset(&self, host: &Schema, item: &Bound<PyAny>) -> bool {
        matches!(self.absent, Absent::Unset) && item.is(&host.unset)
    }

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

impl Union {
    /// The plan of the member that a text selects.
    fn named(&self, text: &str) -> Option<usize> {
        self.members.iter().find(|(literal, _)| **literal == *text).map(|(_, plan)| *plan)
    }

    /// The plan of the first member with the class of an instance.
    fn of(&self, host: &Schema, instance: &Bound<PyAny>) -> Option<usize> {
        let is_class_of = |plan: &usize| instance.is_exact_instance(host.plans.objects[*plan].known.class(instance.py()));
        let plans = || self.members.iter().map(|(_, plan)| *plan);
        // Two members can have a common subclass, so then the first member in the order of the schema wins.
        plans().find(is_class_of).or_else(|| plans().find(|plan| host.plans.objects[*plan].known.is_base_of(&instance.get_type())))
    }
}

impl Plan {
    /// The dict for the keys that the type does not have, when it keeps them.
    fn new_extra<'py>(&self, py: Python<'py>) -> Option<Bound<'py, PyDict>> {
        self.extra.map(|_| PyDict::new(py))
    }

    /// The dict with the keys that the type does not have, of a class that [`Known::covers`] accepts.
    fn extra_of<'py>(&self, instance: &Bound<'py, PyAny>) -> Option<Option<Bound<'py, PyDict>>> {
        let Some(offset) = self.extra else { return Some(None) };
        // SAFETY: as in `Slot::of`.
        unsafe { class::slot(instance, offset) }?.cast_into_exact().ok().map(Some)
    }

    /// Make an instance with `filled` full slots complete, and run the checks on it. `levels` is for the values of the fields.
    #[allow(clippy::too_many_arguments)]
    fn finish(&self, py: Python, host: &Schema, call: &Call, instance: &Instance, filled: usize, extra: Option<Bound<PyDict>>, levels: usize) -> Option<()> {
        if let (Some(offset), Some(extra)) = (self.extra, extra) {
            instance.fill(offset, extra.into_any());
        }
        if filled != self.slots.len() {
            self.complete(py, host, call, instance, levels)?;
        }
        match &self.checks {
            Some(uses) => values::passes(host, call, self, uses, instance.object())?.then_some(()),
            None => Some(()),
        }
    }

    /// Fill the slots of the keys that the input does not have.
    fn complete(&self, py: Python, host: &Schema, call: &Call, instance: &Instance, levels: usize) -> Option<()> {
        for (i, slot) in self.slots.iter().enumerate().filter(|(_, slot)| slot.of(instance.object()).is_none()) {
            let value = match &slot.absent {
                Absent::Issue => return None,
                Absent::Unset => host.unset.bind(py).clone(),
                Absent::Same(value) => value.bind(py).clone(),
                Absent::Now(default) => call.now.object(py, host, default)?,
                Absent::New { levels: own, .. } if *own > levels => return None,
                Absent::New { index, .. } => {
                    let field = &host.schema.fields(self.id)[*index];
                    let Some(FieldDefault::Value(value)) = &field.default else { return None };
                    kept(py, output::field(host, py, field, value))?
                }
            };
            if slot.has_hook {
                call.defaults.borrow_mut().insert((instance.object().as_ptr() as usize, i));
            }
            instance.fill(slot.offset, value);
        }
        Some(())
    }
}
