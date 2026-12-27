//! The names of the built-in types, `Map` and the type operators: which of them a file has with no label, and what each name of a file means.

use std::collections::HashMap;

use schema_syntax::{err, Pos, Result};

use crate::operator::Kind;
use crate::{Scalar, TypeId, TOOL};

/// A scalar of the schema language that names a database type.
const DATABASE_SCALAR: &str = "Unsupported";

/// The label of a built-in name: `std.Date`.
const LABEL: &str = "std";

/// `Map<V>`, the one built-in type that takes a type.
const MAP: &str = "Map";

/// Each built-in name that a file can have with no label. The other scalars are part of the language.
fn defaults() -> impl Iterator<Item = &'static str> {
    let scalars = Scalar::ALL.into_iter().filter(|scalar| !scalar.is_part_of_the_language()).map(Scalar::name);
    scalars.chain(Kind::ALL.into_iter().map(Kind::name)).chain([MAP])
}

fn built_in(name: &str) -> Option<Meaning> {
    Scalar::from_name(name).map(Meaning::Scalar).or_else(|| Kind::from_name(name).map(Meaning::Operator)).or_else(|| (name == MAP).then_some(Meaning::Map))
}

/// The built-in names that a file has with no label. The default is all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imports(Vec<&'static str>);

impl Default for Imports {
    fn default() -> Self {
        Imports(defaults().collect())
    }
}

impl Imports {
    pub fn none() -> Self {
        Imports(vec![])
    }

    /// All names but these. The error is a text that starts with the wrong name.
    pub fn without<'a>(excluded: impl IntoIterator<Item = &'a str>) -> std::result::Result<Self, String> {
        let mut names = Self::default().0;
        for name in excluded {
            if !defaults().any(|default| default == name) {
                let is_language = Scalar::from_name(name).is_some();
                let why = if is_language { "is part of the language and cannot be excluded" } else { "is not a built-in name" };
                return Err(format!("`{name}` {why}; the names are {}", list(defaults())));
            }
            names.retain(|other| *other != name);
        }
        Ok(Imports(names))
    }

    /// The list of a generated module. It can come from a later version, so a name that this version does not have is no error.
    pub fn read<S: AsRef<str>>(names: &[S]) -> Self {
        Imports(defaults().filter(|default| names.iter().any(|name| name.as_ref() == *default)).collect())
    }

    pub fn names(&self) -> &[&'static str] {
        &self.0
    }
}

/// What a name of a file means.
#[derive(Clone, Copy)]
pub(crate) enum Meaning {
    Scalar(Scalar),
    Operator(Kind),
    /// `Map`, which needs the type of its values.
    Map,
    Object(TypeId),
    Enum(TypeId),
    Union(TypeId),
    Named(TypeId),
}

impl Meaning {
    /// For an error text.
    pub fn describe(self) -> &'static str {
        match self {
            Meaning::Scalar(_) => "a scalar",
            Meaning::Operator(_) => "a type operator",
            Meaning::Map => "a map",
            Meaning::Object(_) => "an object type",
            Meaning::Enum(_) => "an enum",
            Meaning::Union(_) => "a union",
            Meaning::Named(_) => "a named type that is not an object type",
        }
    }
}

/// The names of one file.
pub(crate) struct Names<'a> {
    imports: &'a Imports,
    declared: HashMap<&'a str, (Pos, Meaning)>,
}

impl<'a> Names<'a> {
    pub fn new(imports: &'a Imports) -> Self {
        Names { imports, declared: HashMap::new() }
    }

    pub fn declare(&mut self, pos: Pos, name: &'a str, meaning: Meaning) -> Result<()> {
        if name == DATABASE_SCALAR {
            return err(pos, format!("`{name}` is the name of a scalar; use another name for the type"));
        }
        if Scalar::from_name(name).is_some_and(Scalar::is_part_of_the_language) {
            return err(pos, format!("`{name}` is part of the language; use another name for the type"));
        }
        if self.imported(name).is_some() {
            return err(pos, format!("{name} is declared twice; the other one is built in: use another name, or add `{name}` to `std.exclude` in the settings"));
        }
        if let Some((before, _)) = self.declared.insert(name, (pos, meaning)) {
            return err(pos, format!("{name} is declared twice; the first declaration is at {before}"));
        }
        Ok(())
    }

    /// Give a declared name another meaning.
    pub fn set(&mut self, name: &str, meaning: Meaning) {
        if let Some((_, declared)) = self.declared.get_mut(name) {
            *declared = meaning;
        }
    }

    /// The meaning of a name in the place of a type.
    pub fn get(&self, owner: &str, pos: Pos, name: &str) -> Result<Meaning> {
        if name == DATABASE_SCALAR {
            return err(pos, format!("{owner}: `{name}` is a database type and has no use in a {TOOL} file"));
        }
        if name.contains('.') {
            return labelled(owner, pos, name);
        }
        if let Some(meaning) = self.imported(name).or_else(|| self.declared.get(name).map(|(_, meaning)| *meaning)) {
            return Ok(meaning);
        }
        err(pos, format!("{owner}: unknown type `{name}`{}", excluded(name)))
    }

    /// The operator with this name. A declared type with the name does not count, because it takes no `<`.
    pub fn operator(&self, owner: &str, pos: Pos, name: &str) -> Result<Kind> {
        let found = if name.contains('.') { Some(labelled(owner, pos, name)?) } else { self.imported(name) };
        if let Some(Meaning::Operator(kind)) = found {
            return Ok(kind);
        }
        if let Some(Meaning::Map) = found {
            return err(pos, format!("{owner}: `{name}<...>` is a map; a type operator takes an object type"));
        }
        let more = match built_in(name) {
            Some(Meaning::Operator(_) | Meaning::Map) => excluded(name),
            _ => format!("; the operators are {}", list(Kind::ALL.into_iter().map(Kind::name))),
        };
        err(pos, format!("{owner}: unknown type operator `{name}`{more}"))
    }

    /// The name before a `<` is the built-in `Map`.
    pub fn is_map(&self, name: &str) -> bool {
        name.strip_prefix(LABEL).and_then(|rest| rest.strip_prefix('.')) == Some(MAP) || matches!(self.imported(name), Some(Meaning::Map))
    }

    fn imported(&self, name: &str) -> Option<Meaning> {
        built_in(name).filter(|meaning| match meaning {
            Meaning::Scalar(scalar) if scalar.is_part_of_the_language() => true,
            _ => self.imports.0.contains(&name),
        })
    }
}

/// The rest of the error for a name that is not there: a way out for a built-in name.
fn excluded(name: &str) -> String {
    built_in(name).map(|_| format!("; the settings exclude the built-in one: write `{LABEL}.{name}`")).unwrap_or_default()
}

fn labelled(owner: &str, pos: Pos, written: &str) -> Result<Meaning> {
    let (label, name) = written.split_once('.').expect("the name has a label");
    if label != LABEL {
        return err(pos, format!("{owner}: unknown label `{label}` of `{written}`; a {TOOL} file has no apps, only `{LABEL}.` for the built-in names"));
    }
    match built_in(name) {
        Some(meaning) => Ok(meaning),
        None => err(pos, format!("{owner}: unknown built-in name `{written}`; the names are {}", list(Scalar::ALL.into_iter().map(Scalar::name).chain(Kind::ALL.into_iter().map(Kind::name)).chain([MAP])))),
    }
}

fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    names.map(|name| format!("`{name}`")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests;
