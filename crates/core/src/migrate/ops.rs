//! The operation list of a migration file: the JSON form of a migration.
//!
//! ```json
//! { "version": 2, "operations": [ { "add_field": { "model": "Post", "field": { … } } },
//!                                  { "commit": {} },
//!                                  { "run_sql": { "sql": { "postgres": "…", "sqlite": "…" }, "reverse_sql": "noop" } } ] }
//! ```
//!
//! A schema operation is a [`LOp`] (a logical operation: `create_model`, `add_field`, …). The other kinds are
//! `run_sql`, `run_code`, `separate` and `commit`. `atomic` and `source` sit beside the kind key.
//!
//! The text of `run_sql` (`sql`, `file`, `reverse_sql`, `reverse_file`) is an object keyed by dialect (`postgres`, `sqlite`),
//! or one string with `"portable": true`. The value `"noop"` runs nothing for that dialect.
//! `{{Model}}` and `{{Model.field}}` in the text give the final table and column names ([`crate::placeholder`]).

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use super::logical::LOp;

/// The format number of a migration file.
pub const FORMAT_VERSION: u32 = 2;

/// What to do with a migration folder of version 1.
pub(super) const OLD_FORMAT_RECOVERY: &str = "delete the migrations folder, run `makemigrations` for a new first migration, and run `baseline` on each existing database";

/// The reverse that means "nothing to undo".
pub const NOOP: &str = "noop";

/// One migration file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrationFile {
    pub version: u32,
    /// The history name that the first file of a folder fixes: the record name of every file of the folder starts with it. Later files do not have it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<String>,
    /// The names of the migrations that this file replaces (a squash).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
    /// The migrations of other histories that must run first, as `<history name>/<file name>`. A file without the key has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    pub operations: Vec<Operation>,
}

impl MigrationFile {
    pub fn new(operations: Vec<Operation>) -> MigrationFile {
        MigrationFile { version: FORMAT_VERSION, history: None, replaces: vec![], dependencies: vec![], operations }
    }

    /// Reads the text of a migration file and checks its format number.
    pub fn parse(text: &str) -> Result<MigrationFile, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
        match value.get("version").and_then(Value::as_u64) {
            Some(v) if v == u64::from(FORMAT_VERSION) => {}
            Some(1) => return Err(format!("migration format version 1 is not supported: {OLD_FORMAT_RECOVERY} (this MonOrm reads version {FORMAT_VERSION})")),
            Some(v) => return Err(format!("migration format version {v} is not supported (this MonOrm reads version {FORMAT_VERSION})")),
            None => return Err("missing \"version\"".to_owned()),
        }
        serde_json::from_value(value).map_err(|e| e.to_string())
    }

    /// The canonical text of the file: the same operations always give the same text.
    pub fn render(&self) -> String {
        let mut text = serde_json::to_string_pretty(self).expect("a migration file is always valid JSON");
        text.push('\n');
        text
    }
}

/// One entry of the operation list.
#[derive(Clone, Debug, PartialEq)]
pub struct Operation {
    pub kind: OpKind,
    /// `false` runs the operation alone, outside a transaction.
    pub atomic: bool,
    /// The extension that added the object. It has no effect on apply.
    pub source: Option<String>,
}

impl Operation {
    pub fn new(kind: OpKind) -> Operation {
        Operation { kind, atomic: true, source: None }
    }

    pub fn logical(op: LOp) -> Operation {
        Operation::new(OpKind::Logical(op))
    }

    /// One line that says what the operation does.
    pub fn summary(&self) -> String {
        match &self.kind {
            OpKind::Logical(op) => op.summary(),
            OpKind::RunSql(_) => "run SQL".into(),
            OpKind::RunCode(_) => "run code".into(),
            OpKind::Separate { .. } => "separate database and state".into(),
            OpKind::Commit => "commit".into(),
        }
    }

    pub fn warning(&self) -> Option<String> {
        match &self.kind {
            OpKind::Logical(op) => op.warning(),
            _ => None,
        }
    }

    /// Whether the operation can lose rows.
    pub fn destructive(&self) -> bool {
        matches!(&self.kind, OpKind::Logical(op) if op.destructive())
    }
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum OpKind {
    Logical(LOp),
    RunSql(RunSql),
    RunCode(RunCode),
    /// `database` runs on the database, `state` only changes the replayed state.
    Separate { database: Vec<Operation>, state: Vec<Operation> },
    /// Ends the transaction group.
    Commit,
}

/// What a reverse is for a step with SQL or code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reverse {
    Missing,
    Noop,
    Sql(String),
    File(String),
}

/// What one dialect runs for the forward side of `run_sql`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Forward {
    Noop,
    Sql(String),
    File(String),
}

/// The text of a `run_sql` field: one string (with `"portable": true`) or one string for each dialect.
/// The value `"noop"` runs nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Form {
    Text(String),
    PerDialect(BTreeMap<String, String>),
}

impl From<&str> for Form {
    fn from(text: &str) -> Form { Form::Text(text.to_owned()) }
}

impl Form {
    /// The text for `dialect`; `None` when a map has no entry for it.
    fn pick(&self, dialect: &str) -> Option<&str> {
        match self {
            Form::Text(t) => Some(t),
            Form::PerDialect(m) => m.get(dialect).map(String::as_str),
        }
    }

    fn check(&self, field: &str, portable: bool) -> Result<(), String> {
        match self {
            Form::Text(t) if !portable && t != NOOP => Err(format!("run_sql \"{field}\" is one string; write an object keyed by dialect ({}) or add \"portable\": true", dialect_names())),
            Form::Text(_) => Ok(()),
            Form::PerDialect(_) if portable => Err(format!("run_sql \"{field}\" is an object keyed by dialect, so \"portable\": true does not apply; remove one of the two")),
            Form::PerDialect(m) => match m.keys().find(|k| !super::dialects::DIALECTS.iter().any(|d| d.name() == k.as_str())) {
                Some(k) => Err(format!("run_sql \"{field}\" names the dialect {k:?}; the dialects are {}", dialect_names())),
                None if m.is_empty() => Err(format!("run_sql \"{field}\" is an empty object; name a dialect ({})", dialect_names())),
                None => Ok(()),
            },
        }
    }
}

fn dialect_names() -> String {
    super::dialects::DIALECTS.iter().map(|d| d.name()).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunSql {
    /// Inline SQL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<Form>,
    /// A `.sql` file, relative to the migrations directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Form>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_sql: Option<Form>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_file: Option<Form>,
    /// One text (or file) that is valid for every dialect.
    #[serde(default, skip_serializing_if = "is_false")]
    pub portable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub elidable: bool,
}

impl RunSql {
    /// What `dialect` runs going forward. An entry that the object lacks for `dialect` is an error.
    pub fn forward(&self, dialect: &str) -> Result<Forward, String> {
        let (form, file) = match (&self.sql, &self.file) {
            (Some(f), _) => (f, false),
            (None, Some(f)) => (f, true),
            (None, None) => unreachable!("run_sql is checked when the file is read"),
        };
        let text = form.pick(dialect).ok_or_else(|| format!("run_sql has no \"{}\" entry for {dialect}; add one, or \"noop\" if {dialect} needs nothing", if file { "file" } else { "sql" }))?;
        Ok(if text == NOOP { Forward::Noop } else if file { Forward::File(text.to_owned()) } else { Forward::Sql(text.to_owned()) })
    }

    pub fn reverse(&self, dialect: &str) -> Result<Reverse, String> {
        let (form, file) = match (&self.reverse_sql, &self.reverse_file) {
            (Some(f), _) => (f, false),
            (None, Some(f)) => (f, true),
            (None, None) => return Ok(Reverse::Missing),
        };
        let text = form.pick(dialect).ok_or_else(|| format!("run_sql has no \"{}\" entry for {dialect}; add one, or \"noop\" if there is nothing to undo on {dialect}", if file { "reverse_file" } else { "reverse_sql" }))?;
        Ok(if text == NOOP { Reverse::Noop } else if file { Reverse::File(text.to_owned()) } else { Reverse::Sql(text.to_owned()) })
    }

    /// Every file the step names, for every dialect.
    pub fn files(&self) -> Vec<String> {
        [&self.file, &self.reverse_file].into_iter().flatten().flat_map(|f| match f {
            Form::Text(t) => vec![t.clone()],
            Form::PerDialect(m) => m.values().cloned().collect(),
        }).filter(|f| f != NOOP).collect()
    }

    fn check(&self) -> Result<(), String> {
        if self.sql.is_some() == self.file.is_some() {
            return Err("run_sql needs exactly one of \"sql\" and \"file\"".to_owned());
        }
        if self.reverse_sql.is_some() && self.reverse_file.is_some() {
            return Err("run_sql takes only one of \"reverse_sql\" and \"reverse_file\"".to_owned());
        }
        for (field, form) in [("sql", &self.sql), ("file", &self.file), ("reverse_sql", &self.reverse_sql), ("reverse_file", &self.reverse_file)] {
            if let Some(f) = form { f.check(field, self.portable)?; }
        }
        Ok(())
    }
}

/// The reverse of a `run_code` step: `"noop"`, or one function for each language.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CodeReverse {
    Noop(String),
    Code(CodeRef),
}

/// One function for each language, as `file:function`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typescript: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunCode {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typescript: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse: Option<CodeReverse>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub elidable: bool,
}

impl RunCode {
    pub fn is_noop_reverse(&self) -> bool {
        matches!(&self.reverse, Some(CodeReverse::Noop(s)) if s == NOOP)
    }

    fn check(&self) -> Result<(), String> {
        if self.python.is_none() && self.typescript.is_none() {
            return Err("run_code needs \"python\", \"typescript\" or both".to_owned());
        }
        for f in [&self.python, &self.typescript].into_iter().flatten() {
            if !f.contains(':') { return Err(format!("run_code entry {f:?} is not \"file:function\"")); }
        }
        if let Some(CodeReverse::Noop(s)) = &self.reverse {
            if s != NOOP { return Err(format!("run_code \"reverse\" is \"noop\" or an object, not {s:?}")); }
        }
        Ok(())
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeparateBody {
    #[serde(default)]
    database: Vec<Operation>,
    #[serde(default)]
    state: Vec<Operation>,
}

#[derive(Serialize)]
struct SeparateOut<'a> {
    database: &'a [Operation],
    state: &'a [Operation],
}

impl Serialize for Operation {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let (key, body): (String, Value) = match &self.kind {
            OpKind::Logical(op) => {
                let Value::Object(m) = serde_json::to_value(op).map_err(serde::ser::Error::custom)? else {
                    return Err(serde::ser::Error::custom("a logical operation serializes to one key"));
                };
                m.into_iter().next().ok_or_else(|| serde::ser::Error::custom("empty operation"))?
            }
            OpKind::RunSql(r) => ("run_sql".into(), serde_json::to_value(r).map_err(serde::ser::Error::custom)?),
            OpKind::RunCode(r) => ("run_code".into(), serde_json::to_value(r).map_err(serde::ser::Error::custom)?),
            OpKind::Separate { database, state } => {
                ("separate".into(), serde_json::to_value(SeparateOut { database, state }).map_err(serde::ser::Error::custom)?)
            }
            OpKind::Commit => ("commit".into(), Value::Object(Map::new())),
        };
        let mut m = s.serialize_map(None)?;
        m.serialize_entry(&key, &body)?;
        if !self.atomic { m.serialize_entry("atomic", &false)?; }
        if let Some(src) = &self.source { m.serialize_entry("source", src)?; }
        m.end()
    }
}

impl<'de> Deserialize<'de> for Operation {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Operation, D::Error> {
        let Value::Object(mut m) = Value::deserialize(d)? else {
            return Err(D::Error::custom("an operation is an object with one operation key"));
        };
        let atomic = match m.remove("atomic") {
            None => true,
            Some(Value::Bool(b)) => b,
            Some(_) => return Err(D::Error::custom("\"atomic\" is true or false")),
        };
        let source = match m.remove("source") {
            None => None,
            Some(Value::String(s)) => Some(s),
            Some(_) => return Err(D::Error::custom("\"source\" is a string")),
        };
        if m.len() != 1 {
            let keys: Vec<&str> = m.keys().map(String::as_str).collect();
            return Err(D::Error::custom(format!("an operation has exactly one operation key, found {keys:?}")));
        }
        let (key, body) = m.into_iter().next().expect("one key");
        let kind = match key.as_str() {
            "run_sql" => {
                let r: RunSql = serde_json::from_value(body).map_err(|e| D::Error::custom(format!("run_sql: {e}")))?;
                r.check().map_err(D::Error::custom)?;
                OpKind::RunSql(r)
            }
            "run_code" => {
                let r: RunCode = serde_json::from_value(body).map_err(|e| D::Error::custom(format!("run_code: {e}")))?;
                r.check().map_err(D::Error::custom)?;
                OpKind::RunCode(r)
            }
            "separate" => {
                let b: SeparateBody = serde_json::from_value(body).map_err(|e| D::Error::custom(format!("separate: {e}")))?;
                OpKind::Separate { database: b.database, state: b.state }
            }
            "commit" => {
                if body.as_object().is_none_or(|o| !o.is_empty()) { return Err(D::Error::custom("\"commit\" takes an empty object")); }
                OpKind::Commit
            }
            k if k.contains('.') => {
                return Err(D::Error::custom(format!("operation key {k:?} is reserved for extension operations")));
            }
            k => {
                let known = k.to_owned();
                let one = Value::Object(Map::from_iter([(key, body)]));
                let op: LOp = serde_json::from_value(one).map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("unknown variant") { D::Error::custom(format!("unknown operation {known:?}")) } else { D::Error::custom(format!("{known}: {msg}")) }
                })?;
                OpKind::Logical(op)
            }
        };
        Ok(Operation { kind, atomic, source })
    }
}

#[cfg(test)]
mod tests {
    use super::MigrationFile;

    #[test]
    fn the_format_number_is_checked() {
        assert!(MigrationFile::parse(r#"{"version": 2, "operations": []}"#).is_ok());
        assert!(MigrationFile::parse(r#"{"version": 1, "operations": []}"#).unwrap_err().contains("delete the migrations folder"));
        assert!(MigrationFile::parse(r#"{"version": 3, "operations": []}"#).unwrap_err().contains("version 3 is not supported"));
        assert!(MigrationFile::parse(r#"{"operations": []}"#).unwrap_err().contains("missing \"version\""));
        assert!(MigrationFile::parse("[").unwrap_err().contains("not valid JSON"));
    }
}
