//! Turns the objects of Python into the values of the validator, and back. The validator has all the rules.

mod fast;
mod hooks;
mod input;
mod output;
mod same;

use std::collections::HashMap;
use std::sync::OnceLock;

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyList, PyString, PyTuple, PyType};

use vali::json::{self, Direction, SchemaOptions, Target};
use vali::{cli, codegen, Extra, Imports, Mode, Options, TypeId, TypeKind, Value, TOOL};

use same::Same;

type Fail = vali::host::Fail<PyErr>;

/// The class of an object type.
struct Class {
    class: Py<PyType>,
    /// The names of the fields, in the order of the type.
    names: Vec<Py<PyString>>,
}

/// The types of one generated module, with its classes.
#[pyclass(frozen)]
struct Schema {
    schema: vali::Schema,
    objects: HashMap<TypeId, Class>,
    enums: HashMap<TypeId, Py<PyType>>,
    plans: fast::Plans,
    unset: Py<PyAny>,
    decimal: Py<PyType>,
    uuid: Py<PyType>,
    /// Makes the exception from a list of `(path, code, parameters, message)`.
    make_error: Py<PyAny>,
    /// Gives a `dict` of the functions of the hooks by their names.
    load_hooks: Py<PyAny>,
    /// Makes a list of `(path, code, parameters, message)` from `(name, result)` of a hook.
    read_hook: Py<PyAny>,
    /// The functions of [`vali::Schema::hooks`] of each type. The first call of a hook makes it.
    hooks: OnceLock<HashMap<TypeId, Vec<Py<PyAny>>>>,
}

impl Schema {
    fn raised(&self, py: Python, fail: Fail) -> PyErr {
        let issues = match fail {
            Fail::Host(e) => return e,
            Fail::Issues(issues) => issues,
        };
        self.error(py, issues.iter().map(|issue| output::issue(self, py, issue)))
    }

    /// The exception for a list of `(path, code, parameters, message)`.
    fn error<'py>(&self, py: Python<'py>, issues: impl Iterator<Item = PyResult<Bound<'py, PyTuple>>>) -> PyErr {
        let error = || self.make_error.bind(py).call1((PyList::new(py, issues.collect::<PyResult<Vec<_>>>()?)?,));
        error().map_or_else(|e| e, PyErr::from_value)
    }
}

#[pymethods]
impl Schema {
    #[new]
    #[allow(clippy::too_many_arguments)]
    fn new(text: &str, mode: &str, extra: &str, imports: Option<Vec<String>>, classes: Vec<Bound<PyType>>, unset: Py<PyAny>, error: Bound<PyAny>, load_hooks: Py<PyAny>, read_hook: Py<PyAny>) -> PyResult<Self> {
        let py = error.py();
        let schema = vali::parse_with(text, imports.map_or_else(Imports::default, |names| Imports::read(&names))).map_err(|e| PyValueError::new_err(format!("{}:{}: {}", e.pos.line, e.pos.col, e.msg)))?;
        let schema = schema.with_mode(read_mode(mode)?).with_extra(Extra::read(extra).map_err(PyValueError::new_err)?);
        let (mut objects, mut enums) = (HashMap::new(), HashMap::new());
        for class in classes {
            let name = class.name()?;
            // `to_string` runs signal handlers and loses their errors.
            let name = name.to_str()?;
            let id = schema.id(name).ok_or_else(|| PyValueError::new_err(format!("no type `{name}` in the schema")))?;
            match &schema.get(id).kind {
                TypeKind::Object(fields) => {
                    let names = fields.iter().map(|field| PyString::intern(py, &field.name).unbind()).collect();
                    objects.insert(id, Class { class: class.unbind(), names });
                }
                _ => {
                    enums.insert(id, class.unbind());
                }
            }
        }
        for target in schema.types() {
            let id = schema.id(&target.name).expect("it is a type of the schema");
            let is_missing = match target.kind {
                TypeKind::Object(_) => !objects.contains_key(&id),
                TypeKind::Enum(_) => !enums.contains_key(&id),
                _ => false,
            };
            if is_missing {
                return Err(PyValueError::new_err(format!("no class for the type `{}`", target.name)));
            }
        }
        let class = |module: &str, name: &str| PyResult::Ok(py.import(module)?.getattr(name)?.cast_into::<PyType>()?.unbind());
        let mut host = Schema { schema, objects, enums, plans: fast::Plans::default(), unset, decimal: class("decimal", "Decimal")?, uuid: class("uuid", "UUID")?, make_error: error.unbind(), load_hooks, read_hook, hooks: OnceLock::new() };
        host.plans = fast::Plans::new(py, &host)?;
        Ok(host)
    }

    #[pyo3(name = "type")]
    fn target(slf: Py<Self>, name: &str) -> PyResult<Type> {
        let id = slf.get().schema.id(name).ok_or_else(|| PyValueError::new_err(format!("no type `{name}` in the schema")))?;
        Ok(Type { schema: slf, id })
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        for object in self.objects.values() {
            visit.call(&object.class)?;
        }
        for class in self.enums.values().chain([&self.decimal, &self.uuid]) {
            visit.call(class)?;
        }
        self.plans.traverse(&visit)?;
        visit.call(&self.unset)?;
        visit.call(&self.make_error)?;
        for function in self.hooks.get().into_iter().flat_map(HashMap::values).flatten() {
            visit.call(function)?;
        }
        visit.call(&self.load_hooks)?;
        visit.call(&self.read_hook)
    }
}

/// One type of a schema.
#[pyclass(frozen)]
struct Type {
    schema: Py<Schema>,
    id: TypeId,
}

impl Type {
    fn runs_hooks(&self, shape_only: bool) -> bool {
        !shape_only && self.schema.get().schema.has_hooks(self.id)
    }

    /// The checked value of an object of Python that has the types of its fields, and the objects of it that a result can hold.
    fn typed<'py>(&self, value: &Bound<'py, PyAny>) -> Result<(Value, Option<Same<'py>>), Fail> {
        let host = self.schema.get();
        let (tree, same) = input::tree(host, self.id, value)?;
        let value = host.schema.check(self.id, tree, Options { shape_only: true, mode: Some(Mode::Strict) }).map_err(Fail::Issues)?;
        Ok((value, same))
    }
}

#[pymethods]
impl Type {
    /// `class` is the class of the result, in place of the generated one.
    fn parse<'py>(&self, value: &Bound<'py, PyAny>, class: Option<&Bound<'py, PyType>>, mode: Option<&str>, shape_only: bool, context: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let (py, host) = (value.py(), self.schema.get());
        let options = Options { shape_only, mode: mode.map(read_mode).transpose()? };
        let now = fast::Now::default();
        if !shape_only {
            if let Some(found) = fast::parse(host, self.id, class, value, &now, context)? {
                return Ok(found);
            }
        }
        let run = || {
            let (tree, same) = input::tree(host, self.id, value)?;
            let value = if self.runs_hooks(shape_only) {
                hooks::run(host, host.schema.check_with_hooks_at(self.id, tree, options, now.at()), &[], context)?
            } else {
                host.schema.check_at(self.id, tree, options, now.at()).map_err(Fail::Issues)?
            };
            output::object(host, py, self.id, class, &value, same.as_ref())
        };
        run().map_err(|fail| host.raised(py, fail))
    }

    /// `data` is `str` or `bytes`.
    fn parse_json<'py>(&self, data: &Bound<'py, PyAny>, class: Option<&Bound<'py, PyType>>, mode: Option<&str>, shape_only: bool, context: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let (py, host) = (data.py(), self.schema.get());
        let options = Options { shape_only, mode: mode.map(read_mode).transpose()? };
        let encoded;
        let bytes = if let Ok(bytes) = data.cast::<PyBytes>() {
            bytes.as_bytes()
        } else if let Ok(text) = data.cast::<PyString>() {
            match text.to_str() {
                Ok(text) => text.as_bytes(),
                // The reader refuses the bytes of a lone surrogate at their place.
                Err(_) => {
                    encoded = text.call_method1("encode", ("utf-8", "surrogatepass"))?.cast_into::<PyBytes>()?;
                    encoded.as_bytes()
                }
            }
        } else {
            return Err(PyTypeError::new_err("the JSON text must be `str` or `bytes`"));
        };
        let now = fast::Now::default();
        if !shape_only {
            if let Some(found) = fast::parse_json(host, self.id, class, bytes, &now, context)? {
                return Ok(found);
            }
        }
        let now = now.at();
        let run = || {
            let value = if self.runs_hooks(shape_only) {
                let hooked = py.detach(|| json::read(bytes).map(|tree| host.schema.check_with_hooks_at(self.id, tree, options, now)))?;
                hooks::run(host, hooked, &[], context)?
            } else {
                py.detach(|| host.schema.check_at(self.id, json::read(bytes).map_err(|issue| vec![issue])?, options, now)).map_err(Fail::Issues)?
            };
            output::object(host, py, self.id, class, &value, None)
        };
        run().map_err(|fail| host.raised(py, fail))
    }

    fn dump<'py>(&self, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let (py, host) = (value.py(), self.schema.get());
        if let Some(found) = fast::dump(host, self.id, value)? {
            return Ok(found);
        }
        self.typed(value).and_then(|(value, same)| output::plain(host, py, self.id, &value, same.as_ref())).map_err(|fail| host.raised(py, fail))
    }

    fn dump_json<'py>(&self, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
        let (py, host) = (value.py(), self.schema.get());
        if let Some(found) = fast::dump_json(host, self.id, value)? {
            return Ok(found);
        }
        let text = self.typed(value).and_then(|(value, _)| Ok(py.detach(|| json::write(&host.schema, self.id, &value))?));
        text.map(|text| PyBytes::new(py, &text)).map_err(|fail| host.raised(py, fail))
    }

    /// The schema, and a list of `(type_name, field, rule, reason)`.
    #[allow(clippy::type_complexity)]
    fn json_schema<'py>(&self, py: Python<'py>, output: bool, openapi: bool, target: &str) -> PyResult<(Bound<'py, PyAny>, Vec<(String, Option<String>, &'static str, String)>)> {
        let host = self.schema.get();
        let direction = if output { Direction::Output } else { Direction::Input };
        let target: Target = target.parse().map_err(pyo3::exceptions::PyValueError::new_err)?;
        let found = json::schema(&host.schema, self.id, SchemaOptions { direction, openapi, target });
        let schema = output::tree(host, py, &found.schema).map_err(|fail| host.raised(py, fail))?;
        Ok((schema, found.gaps.into_iter().map(|gap| (gap.type_name, gap.field, gap.rule, gap.reason)).collect()))
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.schema)
    }
}

fn read_mode(name: &str) -> PyResult<Mode> {
    Mode::read(name).map_err(PyValueError::new_err)
}

/// Run a command. The result is the exit code, the output and the error output.
#[pyfunction]
fn run(py: Python, program: &str, arguments: Vec<String>) -> (u8, String, String) {
    let out = py.detach(|| cli::run(program, &arguments));
    (out.code, out.stdout, out.stderr)
}

#[pymodule(gil_used = false)]
fn _native(module: &Bound<PyModule>) -> PyResult<()> {
    module.add("FORMAT", codegen::FORMAT)?;
    module.add("MAX_ISSUES", vali::MAX_ISSUES)?;
    module.add("TOOL", TOOL)?;
    module.add_class::<Schema>()?;
    module.add_class::<Type>()?;
    module.add_function(wrap_pyfunction!(fast::fast, module)?)?;
    module.add_function(wrap_pyfunction!(run, module)?)
}
