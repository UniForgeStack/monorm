//! Turns the objects of Python into the values of the validator, and back. The validator has all the rules.

mod input;
mod output;

use std::collections::HashMap;

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyList, PyString, PyType};

use vali::json::{self, Direction};
use vali::{cli, codegen, Issue, Mode, Options, PathPart, TypeId, TypeKind, Value, TOOL};

/// The error of a conversion.
enum Fail {
    Issues(Vec<Issue>),
    Python(PyErr),
}

impl From<PyErr> for Fail {
    fn from(e: PyErr) -> Self {
        Fail::Python(e)
    }
}

impl From<Issue> for Fail {
    fn from(issue: Issue) -> Self {
        Fail::Issues(vec![issue])
    }
}

impl From<Vec<Issue>> for Fail {
    fn from(issues: Vec<Issue>) -> Self {
        Fail::Issues(issues)
    }
}

impl Fail {
    /// The same error of a part that is at `part` of the whole.
    fn at(mut self, part: impl FnOnce() -> PathPart) -> Self {
        if let Fail::Issues(issues) = &mut self {
            let part = part();
            issues.iter_mut().for_each(|issue| issue.path.insert(0, part.clone()));
        }
        self
    }
}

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
    unset: Py<PyAny>,
    decimal: Py<PyType>,
    uuid: Py<PyType>,
    /// Makes the exception from a list of `(path, code, parameters, message)`.
    error: Py<PyAny>,
}

impl Schema {
    fn raised(&self, py: Python, fail: Fail) -> PyErr {
        let issues = match fail {
            Fail::Python(e) => return e,
            Fail::Issues(issues) => issues,
        };
        let error = || {
            let issues = issues.iter().map(|issue| output::issue(self, py, issue)).collect::<PyResult<Vec<_>>>()?;
            self.error.bind(py).call1((PyList::new(py, issues)?,))
        };
        error().map_or_else(|e| e, PyErr::from_value)
    }
}

#[pymethods]
impl Schema {
    #[new]
    fn new(text: &str, mode: &str, classes: Vec<Bound<PyType>>, unset: Py<PyAny>, error: Bound<PyAny>) -> PyResult<Self> {
        let py = error.py();
        let schema = vali::parse(text).map_err(|e| PyValueError::new_err(format!("{}:{}: {}", e.pos.line, e.pos.col, e.msg)))?;
        let schema = schema.with_mode(read_mode(mode)?);
        let (mut objects, mut enums) = (HashMap::new(), HashMap::new());
        for class in classes {
            let name = class.name()?.to_string();
            let id = schema.id(&name).ok_or_else(|| PyValueError::new_err(format!("no type `{name}` in the schema")))?;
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
        Ok(Schema { schema, objects, enums, unset, decimal: class("decimal", "Decimal")?, uuid: class("uuid", "UUID")?, error: error.unbind() })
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
        visit.call(&self.unset)?;
        visit.call(&self.error)
    }
}

/// One type of a schema.
#[pyclass(frozen)]
struct Type {
    schema: Py<Schema>,
    id: TypeId,
}

impl Type {
    /// The checked value of an object of Python that has the types of its fields.
    fn typed(&self, value: &Bound<PyAny>) -> Result<Value, Fail> {
        let host = self.schema.get();
        let tree = input::tree(host, self.id, value)?;
        Ok(host.schema.check(self.id, tree, Options { shape_only: true, mode: Some(Mode::Strict) })?)
    }
}

#[pymethods]
impl Type {
    /// `class` is the class of the result, in place of the generated one.
    fn parse<'py>(&self, value: &Bound<'py, PyAny>, class: Option<&Bound<'py, PyType>>, mode: Option<&str>, shape_only: bool) -> PyResult<Bound<'py, PyAny>> {
        let (py, host) = (value.py(), self.schema.get());
        let options = Options { shape_only, mode: mode.map(read_mode).transpose()? };
        let run = || {
            let tree = input::tree(host, self.id, value)?;
            output::object(host, py, self.id, class, host.schema.check(self.id, tree, options)?)
        };
        run().map_err(|fail| host.raised(py, fail))
    }

    /// `data` is `str` or `bytes`.
    fn parse_json<'py>(&self, data: &Bound<'py, PyAny>, class: Option<&Bound<'py, PyType>>, mode: Option<&str>, shape_only: bool) -> PyResult<Bound<'py, PyAny>> {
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
        let value = py.detach(|| host.schema.check(self.id, json::read(bytes).map_err(|issue| vec![issue])?, options));
        value.map_err(Fail::from).and_then(|value| output::object(host, py, self.id, class, value)).map_err(|fail| host.raised(py, fail))
    }

    fn dump<'py>(&self, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let (py, host) = (value.py(), self.schema.get());
        self.typed(value).and_then(|value| output::plain(host, py, self.id, value)).map_err(|fail| host.raised(py, fail))
    }

    fn dump_json<'py>(&self, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyBytes>> {
        let (py, host) = (value.py(), self.schema.get());
        let text = self.typed(value).and_then(|value| Ok(py.detach(|| json::write(&host.schema, self.id, &value))?));
        text.map(|text| PyBytes::new(py, &text)).map_err(|fail| host.raised(py, fail))
    }

    /// The schema, and a list of `(type_name, field, rule, reason)`.
    #[allow(clippy::type_complexity)]
    fn json_schema<'py>(&self, py: Python<'py>, output: bool) -> PyResult<(Bound<'py, PyAny>, Vec<(String, Option<String>, &'static str, String)>)> {
        let host = self.schema.get();
        let direction = if output { Direction::Output } else { Direction::Input };
        let found = json::schema(&host.schema, self.id, direction);
        let schema = output::tree(host, py, &found.schema).map_err(|fail| host.raised(py, fail))?;
        Ok((schema, found.gaps.into_iter().map(|gap| (gap.type_name, gap.field, gap.rule, gap.reason)).collect()))
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.schema)
    }
}

fn read_mode(name: &str) -> PyResult<Mode> {
    Mode::from_name(name).ok_or_else(|| PyValueError::new_err("the mode must be \"strict\" or \"lax\""))
}

/// Run a command. The result is the exit code, the output and the error output.
#[pyfunction]
fn run(py: Python, program: &str, arguments: Vec<String>) -> (u8, String, String) {
    let out = py.detach(|| cli::python(program, &arguments));
    (out.code, out.stdout, out.stderr)
}

#[pymodule(gil_used = false)]
fn _native(module: &Bound<PyModule>) -> PyResult<()> {
    module.add("FORMAT", codegen::FORMAT)?;
    module.add("TOOL", TOOL)?;
    module.add_class::<Schema>()?;
    module.add_class::<Type>()?;
    module.add_function(wrap_pyfunction!(run, module)?)
}
