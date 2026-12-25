//! Histories: the migration folders of a project, the graph of their files, and the owner of each operation.
//!
//! A history is one folder of migration files. Apps that name one folder share one history. The project history
//! holds what no app owns (database extensions, identities, stand-alone functions). A project without `[apps]`
//! has one history with an empty name: its record names are the bare file names.
//!
//! ```text
//! Layout ──graph──▶ Graph (files in apply order, each with its dependencies)
//! Layout + Project ──next_in──▶ one file for each history that changed
//! ```

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use super::files::{self, MakeOptions, MigrationEntry};
use super::logical::{self, LOp, Project, State};
use super::ops::{MigrationFile, OpKind, Operation};
use super::render;
use crate::dsl::AppUnit;
use crate::schema::Result;

/// The label that names the project history. No app takes it.
pub const PROJECT: &str = "project";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    /// The `history` key of the first file of the folder; before that file exists, the label of the first app that uses the folder. Never the folder path: moving a folder keeps every record name.
    /// [`PROJECT`] for the project history. Empty for the one history of a project without `[apps]`.
    pub name: String,
    pub dir: PathBuf,
    /// The apps that use this history.
    pub labels: Vec<String>,
    /// The folder is in an installed package.
    pub shipped: bool,
    pub project: bool,
}

impl History {
    /// The record name of the file `stem`: `<history name>/<file name>`, or the bare file name for the one history of a plain project.
    pub fn record(&self, stem: &str) -> String {
        if self.name.is_empty() { stem.to_owned() } else { format!("{}/{stem}", self.name) }
    }

    /// The app whose models a plain `{{Model}}` in a file of this history finds first: the one app that uses the history.
    /// Empty for the project history, a history that several apps share, and the one history of a plain project.
    pub fn writer_app(&self) -> &str {
        match self.labels.as_slice() {
            [one] => one,
            _ => "",
        }
    }

    /// The text that starts every record name of this history.
    pub fn prefix(&self) -> String {
        if self.name.is_empty() { String::new() } else { format!("{}/", self.name) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The project history first, then the others by name.
    pub histories: Vec<History>,
    /// A command that works on one history: a bare migration name or number means a file of it.
    pub only: Option<usize>,
}

/// `path` as an absolute path with `.` and `..` resolved by text, so that no file has to exist.
fn lexical(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => { out.pop(); }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl Layout {
    /// One history in `dir` with bare record names: a project without `[apps]`, and a caller that passes one folder.
    pub fn single(dir: &Path) -> Layout {
        Layout { histories: vec![History { name: String::new(), dir: dir.to_path_buf(), labels: vec![], shipped: false, project: false }], only: None }
    }

    pub fn is_single(&self) -> bool {
        self.histories.len() == 1 && self.histories[0].name.is_empty()
    }

    /// The histories of the apps of a project. `managed` holds the labels of the apps that have a managed model; the other apps have no history.
    /// `dir_name` is the `migrations.dir` setting. Folders: the `migrations` key of the app; else the `<dir_name>` folder beside the entry file for a project app;
    /// else the `migrations` folder that an installed app ships; else `<dir_name>/<label>` beside the settings file. The project history is `<dir_name>/project`.
    /// The name of a history is the `history` key of the first file of its folder, which `make` writes there as the label of the first app that uses the folder; the project history is named [`PROJECT`].
    pub fn of(apps: &[AppUnit], managed: &BTreeSet<String>, settings_dir: &Path, dir_name: &str) -> Result<Layout> {
        let base = lexical(settings_dir);
        let in_project = |dir: &Path| lexical(dir).starts_with(&base);
        let mut by_folder: BTreeMap<PathBuf, History> = BTreeMap::new();
        for app in apps {
            if app.label == PROJECT {
                return Err(format!("`{PROJECT}` is the label of the project history; give the app another label"));
            }
            if !managed.contains(&app.label) { continue; }
            let beside = app.entry.parent().unwrap_or(Path::new(".")).to_path_buf();
            let shipped_dir = beside.join("migrations");
            let (dir, shipped) = match (&app.migrations, &app.package) {
                (Some(dir), package) => (dir.clone(), package.is_some() && !in_project(dir)),
                (None, None) => (beside.join(dir_name), false),
                (None, Some(_)) if shipped_dir.is_dir() => (shipped_dir, true),
                (None, Some(_)) => (settings_dir.join(dir_name).join(&app.label), false),
            };
            let entry = by_folder.entry(lexical(&dir)).or_insert_with(|| History { name: app.label.clone(), dir: dir.clone(), labels: vec![], shipped, project: false });
            entry.labels.push(app.label.clone());
        }
        let mut histories: Vec<History> = by_folder.into_values().collect();
        for h in &mut histories {
            if let Some(name) = files::history_name(&h.dir) {
                if name.is_empty() || name.contains('/') || name == PROJECT { return Err(format!("{}: the history name `{name}` is not valid", h.dir.display())); }
                h.name = name;
            }
        }
        let mut seen = BTreeSet::new();
        if let Some(h) = histories.iter().find(|h| !seen.insert(h.name.as_str())) {
            return Err(format!("two migration folders have the history name `{}`; change the `history` key of the first file of one", h.name));
        }
        histories.sort_by(|a, b| a.name.cmp(&b.name));
        histories.insert(0, History { name: PROJECT.to_owned(), dir: settings_dir.join(dir_name).join(PROJECT), labels: vec![], shipped: false, project: true });
        Ok(Layout { histories, only: None })
    }

    /// [`Layout::of`] for the apps that own a model or an enum of `state`.
    pub fn of_state(apps: &[AppUnit], state: &State, settings_dir: &Path, dir_name: &str) -> Result<Layout> {
        let mut managed: BTreeSet<String> = state.models.iter().map(|m| table_app(m).to_owned()).collect();
        managed.extend(state.enums.iter().filter_map(|e| e.get("app").and_then(Value::as_str).map(str::to_owned)));
        Layout::of(apps, &managed, settings_dir, dir_name)
    }

    /// The histories that a binding uses for `Migrations(dir, schema file)`: the histories of the project when the settings file in `settings_dir`
    /// has `[apps]` and `dir` is its `migrations.dir`, else the one folder `dir` with bare names. The command line reads the same settings.
    pub fn for_binding(schema: &Path, dir: &Path, installed: &crate::dsl::Installed, settings_dir: &Path) -> Result<Layout> {
        // `schema` may name the settings file or its folder, as `load` of the bindings does: the settings are then those of that folder.
        let named = matches!(schema.file_name().and_then(|n| n.to_str()), Some("monorm.toml" | "pyproject.toml" | "package.json"));
        let (settings_dir, schema) = if schema.is_dir() {
            (schema, None)
        } else if named {
            (schema.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")), None)
        } else {
            (settings_dir, Some(schema))
        };
        let settings = crate::settings::Settings::load(settings_dir)?;
        let apps = settings.apps()?;
        let configured = settings.migrations().ok().and_then(|m| m.dir).unwrap_or_else(|| "migrations".into());
        if apps.is_empty() || lexical(&settings_dir.join(&configured)) != lexical(&settings_dir.join(dir)) {
            return Ok(Layout::single(dir));
        }
        let schema = match schema {
            Some(schema) => schema.to_path_buf(),
            None => crate::settings::anchor(&apps).map(Path::to_path_buf).ok_or("the settings have no [apps] with a schema file")?,
        };
        let mut installed = installed.clone().with_apps(apps);
        installed.settings_dir = Some(settings_dir.to_path_buf());
        let compiled = super::dialects::compile(&schema, &installed)?;
        Layout::of_state(&compiled.compiled.apps, &compiled.project.state, settings_dir, &configured)
    }

    /// The one folder of a layout with no `[apps]`. `what` names the call that needs it, for the error.
    pub fn only_dir(&self, what: &str) -> Result<&Path> {
        if self.is_single() { return Ok(&self.histories[0].dir); }
        Err(format!("{what} works on one folder, and this project has `[apps]`: run `monorm {what}` from the command line"))
    }

    /// The history that a command argument names: a history name or the label of an app.
    pub fn find(&self, text: &str) -> Option<usize> {
        self.histories.iter().position(|h| h.name == text && !text.is_empty())
            .or_else(|| self.histories.iter().position(|h| h.labels.iter().any(|l| l == text)))
    }

    /// The layout for a command that names `text`: a history name or an app label (the whole history if it is shared).
    pub fn scoped(&self, text: &str) -> Result<Layout> {
        let at = self.find(text).ok_or_else(|| {
            let known: Vec<&str> = self.histories.iter().flat_map(|h| h.labels.iter().map(String::as_str).chain(std::iter::once(h.name.as_str()))).filter(|n| !n.is_empty()).collect();
            format!("no app or history named {text}; the histories are: {}", known.join(", "))
        })?;
        Ok(Layout { only: Some(at), ..self.clone() })
    }

    /// The history and the file of a migration argument: `<history name>/<file name or number>`, or a bare name or number
    /// in the one history of the layout (a plain project, or a command scoped by [`Layout::scoped`]).
    pub fn resolve(&self, name: &str) -> Result<(usize, MigrationEntry)> {
        let one = if self.is_single() { Some(0) } else { self.only };
        if let Some((prefix, file)) = name.rsplit_once('/') {
            if let Some(h) = self.histories.iter().position(|h| h.name == prefix) {
                if one.is_none_or(|o| o == h) { return files::find(&self.histories[h].dir, file).map(|e| (h, e)); }
            }
        }
        match one {
            Some(h) => files::find(&self.histories[h].dir, name).map(|e| (h, e)),
            None => Err(format!("{name} is not an app or a migration; name a migration as <history>/<file>, such as {}/0001_initial; the histories are: {}", self.histories.iter().find(|h| !h.project).map_or("app", |h| h.name.as_str()), self.histories.iter().map(|h| h.name.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// The node of a migration argument in `graph`.
    pub fn node_of(&self, graph: &Graph, name: &str) -> Result<usize> {
        let (h, entry) = self.resolve(name)?;
        let record = self.histories[h].record(&entry.name);
        graph.index_of(&record).ok_or_else(|| format!("no migration named {record}"))
    }

    /// The node that a `migrate` target stops at: the named migration, else the newest of the scoped history, else none (all).
    pub fn stop_of(&self, graph: &Graph, target: Option<&str>) -> Result<Option<usize>> {
        match (target, self.only) {
            (Some(t), _) => self.node_of(graph, t).map(Some),
            (None, Some(h)) => graph.latest_of(h).map(Some).ok_or_else(|| format!("{} has no migrations", self.describe(h))),
            (None, None) => Ok(None),
        }
    }

    pub fn describe(&self, history: usize) -> String {
        let h = &self.histories[history];
        match h.labels.as_slice() {
            [one] => format!("the app {one}"),
            _ if h.name.is_empty() => "the migrations folder".into(),
            _ => format!("the history {}", h.name),
        }
    }

    fn project_index(&self) -> usize {
        self.histories.iter().position(|h| h.project).unwrap_or(0)
    }

    fn of_label(&self, label: &str) -> usize {
        self.histories.iter().position(|h| h.labels.iter().any(|l| l == label)).unwrap_or_else(|| self.project_index())
    }

    /// The files of every history in apply order, with their dependencies checked.
    pub fn graph(&self) -> Result<Graph> {
        struct Raw {
            history: usize,
            pos: usize,
            entry: MigrationEntry,
            file: MigrationFile,
        }
        let mut raw: Vec<Raw> = vec![];
        let mut by_record: HashMap<String, usize> = HashMap::new();
        for (hi, h) in self.histories.iter().enumerate() {
            let all: Vec<(MigrationEntry, MigrationFile)> = files::list(&h.dir)?.into_iter().map(|m| files::read(&m).map(|f| (m, f))).collect::<Result<_>>()?;
            let replaced: BTreeSet<&String> = all.iter().flat_map(|(_, f)| f.replaces.iter()).collect();
            let first = raw.len();
            for (entry, file) in all.iter().filter(|(m, _)| !replaced.contains(&m.name)) {
                let at = raw.len();
                by_record.insert(h.record(&entry.name), at);
                raw.push(Raw { history: hi, pos: at - first, entry: entry.clone(), file: file.clone() });
            }
            for (entry, _) in all.iter().filter(|(m, _)| replaced.contains(&m.name)) {
                let squash = (first..raw.len()).find(|i| raw[*i].file.replaces.contains(&entry.name));
                if let Some(i) = squash { by_record.insert(h.record(&entry.name), i); }
            }
        }
        let mut preds: Vec<Vec<usize>> = vec![vec![]; raw.len()];
        for (i, r) in raw.iter().enumerate() {
            if r.pos > 0 { preds[i].push(i - 1); }
            for dep in &r.file.dependencies {
                let record = self.histories[r.history].record(&r.entry.name);
                let at = *by_record.get(dep).ok_or_else(|| format!("{record} depends on {dep}, which is not a migration of any history"))?;
                if at != i && !preds[i].contains(&at) { preds[i].push(at); }
            }
        }
        // Kahn's order; the ready file with the lowest history and position goes first.
        let mut left: Vec<usize> = preds.iter().map(Vec::len).collect();
        let mut succ: Vec<Vec<usize>> = vec![vec![]; raw.len()];
        for (i, p) in preds.iter().enumerate() { for &d in p { succ[d].push(i); } }
        let mut ready: BTreeSet<(usize, usize, usize)> = (0..raw.len()).filter(|i| left[*i] == 0).map(|i| (raw[i].history, raw[i].pos, i)).collect();
        let mut order = vec![];
        while let Some(&next) = ready.iter().next() {
            ready.remove(&next);
            let i = next.2;
            order.push(i);
            for &s in &succ[i] {
                left[s] -= 1;
                if left[s] == 0 { ready.insert((raw[s].history, raw[s].pos, s)); }
            }
        }
        if order.len() < raw.len() {
            let stuck: BTreeSet<usize> = (0..raw.len()).filter(|i| left[*i] > 0).collect();
            let record = |i: usize| self.histories[raw[i].history].record(&raw[i].entry.name);
            let mut path = vec![*stuck.iter().next().unwrap_or(&0)];
            loop {
                let last = *path.last().unwrap_or(&0);
                let Some(&back) = preds[last].iter().find(|p| stuck.contains(p)) else { break };
                if let Some(at) = path.iter().position(|p| *p == back) {
                    let cycle: Vec<String> = path[at..].iter().rev().map(|i| record(*i)).collect();
                    return Err(format!("the migration dependencies form a cycle: {} -> {}", cycle.join(" -> "), cycle[0]));
                }
                path.push(back);
            }
            return Err("the migration dependencies form a cycle".into());
        }
        let mut new_index = vec![0; raw.len()];
        for (n, i) in order.iter().enumerate() { new_index[*i] = n; }
        let mut nodes = vec![];
        for &i in &order {
            let r = &raw[i];
            let mut p: Vec<usize> = preds[i].iter().map(|d| new_index[*d]).collect();
            p.sort_unstable();
            nodes.push(Node { history: r.history, record: self.histories[r.history].record(&r.entry.name), entry: r.entry.clone(), file: r.file.clone(), preds: p });
        }
        Ok(Graph { nodes })
    }
}

/// One migration file in the graph.
#[derive(Clone, Debug)]
pub struct Node {
    pub history: usize,
    pub record: String,
    pub entry: MigrationEntry,
    pub file: MigrationFile,
    /// The file before it in its history and its dependencies, as indexes into the nodes.
    pub preds: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    /// In apply order.
    pub nodes: Vec<Node>,
}

impl Graph {
    pub fn index_of(&self, record: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.record == record)
    }

    /// The newest file of a history.
    pub fn latest_of(&self, history: usize) -> Option<usize> {
        self.nodes.iter().rposition(|n| n.history == history)
    }

    /// The files that `i` needs, in apply order, without `i` itself.
    pub fn ancestors(&self, i: usize) -> Vec<usize> {
        let mut seen = BTreeSet::new();
        let mut stack = self.nodes[i].preds.clone();
        while let Some(n) = stack.pop() {
            if seen.insert(n) { stack.extend(self.nodes[n].preds.iter().copied()); }
        }
        seen.into_iter().collect()
    }

    /// `i` and the files that it needs.
    pub fn closure(&self, i: usize) -> BTreeSet<usize> {
        let mut set: BTreeSet<usize> = self.ancestors(i).into_iter().collect();
        set.insert(i);
        set
    }

    /// The state before the file `i`: the replay of the files that it needs.
    pub fn state_before(&self, i: usize) -> State {
        let mut state = State::default();
        for n in self.ancestors(i) {
            for op in &self.nodes[n].file.operations { logical::apply_operation(&mut state, op); }
        }
        state
    }

    /// The state of an empty database after the files before `i` in apply order, also the files that `i` does not need.
    pub fn state_of_earlier(&self, i: usize) -> State {
        Self::replay(&self.nodes[..i])
    }

    /// The state after every file, in apply order.
    pub fn latest_state(&self) -> State {
        Self::replay(&self.nodes)
    }

    fn replay(nodes: &[Node]) -> State {
        let mut state = State::default();
        for n in nodes {
            for op in &n.file.operations { logical::apply_operation(&mut state, op); }
        }
        state
    }
}

impl From<&Path> for Layout {
    fn from(dir: &Path) -> Layout { Layout::single(dir) }
}

impl From<&PathBuf> for Layout {
    fn from(dir: &PathBuf) -> Layout { Layout::single(dir) }
}

impl From<&Layout> for Layout {
    fn from(layout: &Layout) -> Layout { layout.clone() }
}

/// The identity or name of an object that an operation names, in another history perhaps.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reference {
    Model(String),
    Enum(String),
    Function(String),
}

fn logical_ops(op: &Operation) -> Vec<&LOp> {
    match &op.kind {
        OpKind::Logical(l) => vec![l],
        OpKind::Separate { database, state } => database.iter().chain(state).flat_map(logical_ops).collect(),
        _ => vec![],
    }
}

fn app_of_identity(identity: &str) -> &str {
    identity.split_once('.').map_or("", |(app, _)| app)
}

/// The label of the app whose history owns the table of a state model: the base app of an override (D8), else the app of the identity.
fn table_app(model: &Value) -> &str {
    model.get("table_app").and_then(Value::as_str).filter(|a| !a.is_empty()).unwrap_or_else(|| app_of_identity(logical::name_of(model)))
}

fn relation_targets(relations: Option<&Value>) -> impl Iterator<Item = Reference> + '_ {
    relations.and_then(Value::as_array).into_iter().flatten()
        .filter(|r| r.get("foreign_key").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|r| r.get("target").and_then(Value::as_str).map(|t| Reference::Model(t.to_owned())))
}

fn field_enums(fields: Option<&Value>) -> impl Iterator<Item = Reference> + '_ {
    fields.and_then(Value::as_array).into_iter().flatten()
        .filter_map(|f| f.get("enum").and_then(Value::as_str).map(|e| Reference::Enum(e.to_owned())))
}

fn trigger_functions(triggers: Option<&Value>) -> impl Iterator<Item = Reference> + '_ {
    triggers.and_then(Value::as_array).into_iter().flatten()
        .filter_map(|t| t.get("function").and_then(Value::as_str).map(|f| Reference::Function(f.to_owned())))
}

/// The objects that `op` names besides the one it changes.
fn references(op: &LOp) -> Vec<Reference> {
    let mut out = vec![];
    match op {
        LOp::CreateModel { model } => {
            out.extend(relation_targets(model.get("relations")));
            out.extend(field_enums(model.get("fields")));
            out.extend(trigger_functions(model.get("triggers")));
        }
        LOp::AddField { field, relation, .. } => {
            if let Some(r) = relation { out.extend(relation_targets(Some(&Value::Array(vec![r.clone()])))); }
            if let Some(f) = field { out.extend(field_enums(Some(&Value::Array(vec![f.clone()])))); }
        }
        LOp::AlterField { set, .. } => {
            if let Some(e) = set.get("enum").and_then(Value::as_str) { out.push(Reference::Enum(e.to_owned())); }
        }
        LOp::AddTrigger { trigger, .. } | LOp::AlterTrigger { trigger, .. } => out.extend(trigger_functions(Some(&Value::Array(vec![trigger.clone()])))),
        LOp::MoveModel { from, .. } => out.push(Reference::Model(from.clone())),
        LOp::SetExtensionState { key, value: Some(list) } if logical::partitions_root(key).is_some() => {
            for p in list.as_array().into_iter().flatten() { out.extend(relation_targets(p.get("objects").and_then(|o| o.get("relations")))); }
        }
        _ => {}
    }
    out
}

/// Whether a field that names the enum `name` means `value`: a field names an enum of an app as `app.Name`.
fn is_enum(value: &Value, name: &str) -> bool {
    let bare = logical::name_of(value);
    bare == name || value.get("app").and_then(Value::as_str).is_some_and(|a| name.strip_prefix(a).and_then(|n| n.strip_prefix('.')) == Some(bare))
}

/// Which history owns each object of a change.
struct Owners<'a> {
    layout: &'a Layout,
    old: &'a State,
    new: &'a State,
}

impl Owners<'_> {
    fn of_model(&self, identity: &str) -> usize {
        let found = self.new.models.iter().chain(&self.old.models).find(|m| logical::name_of(m) == identity);
        match found.map_or_else(|| app_of_identity(identity), table_app) {
            "" => self.layout.project_index(),
            label => self.layout.of_label(label),
        }
    }

    fn enum_app(&self, name: &str) -> Option<String> {
        let found = self.new.enums.iter().chain(&self.old.enums).find(|e| is_enum(e, name));
        found.and_then(|e| e.get("app").and_then(Value::as_str)).map(str::to_owned)
    }

    fn function_owner(&self, name: &str) -> usize {
        let uses = |m: &&Value| m.get("triggers").and_then(Value::as_array).is_some_and(|t| t.iter().any(|t| t.get("function").and_then(Value::as_str) == Some(name)));
        match self.new.models.iter().chain(&self.old.models).find(uses) {
            Some(m) => self.of_model(logical::name_of(m)),
            None => self.layout.project_index(),
        }
    }

    fn of_reference(&self, r: &Reference) -> usize {
        match r {
            Reference::Model(id) => self.of_model(id),
            Reference::Enum(name) => self.enum_app(name).map_or(self.layout.project_index(), |a| self.layout.of_label(&a)),
            Reference::Function(name) => self.function_owner(name),
        }
    }

    fn exists_before(&self, r: &Reference) -> bool {
        match r {
            Reference::Model(id) => self.old.models.iter().any(|m| logical::name_of(m) == id),
            Reference::Enum(name) => self.old.enums.iter().any(|e| is_enum(e, name)),
            Reference::Function(name) => self.old.functions.iter().any(|f| logical::name_of(f) == name),
        }
    }

    /// The histories whose existing tables have a column of `value`: a change of the enum also changes the CHECK or the type of these columns.
    fn enum_users(&self, value: &Value) -> BTreeSet<usize> {
        self.old.models.iter().filter(|m| field_enums(m.get("fields")).any(|r| matches!(&r, Reference::Enum(name) if is_enum(value, name))))
            .map(|m| self.of_model(logical::name_of(m))).collect()
    }

    /// The enums of the columns of the table that `op` changes. SQLite can build the whole table again, with the CHECK of the values that the file knows.
    fn table_enums(&self, op: &LOp) -> Vec<Reference> {
        let from = match op {
            LOp::CreateModel { .. } => return vec![],
            LOp::RenameModel { from, .. } | LOp::MoveModel { from, .. } => Some(from.as_str()),
            _ => None,
        };
        let names = [op.model(), from];
        self.old.models.iter().chain(&self.new.models).filter(|m| names.contains(&Some(logical::name_of(m)))).flat_map(|m| field_enums(m.get("fields"))).collect()
    }

    /// The history that owns the object an operation changes.
    fn of_op(&self, op: &LOp) -> usize {
        match op {
            LOp::CreateEnum { r#enum } | LOp::AlterEnum { r#enum } => r#enum.get("app").and_then(Value::as_str).map_or(self.layout.project_index(), |a| self.layout.of_label(a)),
            LOp::DeleteEnum { name } => self.enum_app(name).map_or(self.layout.project_index(), |a| self.layout.of_label(&a)),
            LOp::CreateFunction { function } | LOp::AlterFunction { function } => self.function_owner(logical::name_of(function)),
            LOp::DeleteFunction { name } => self.function_owner(name),
            LOp::SetExtensionState { key, .. } if logical::partitions_root(key).is_some() => logical::partitions_root(key).map_or(self.layout.project_index(), |m| self.of_model(m)),
            LOp::CreateExtension { .. } | LOp::DropExtension { .. } | LOp::SetIdentities { .. } | LOp::SetExtensionState { .. } => self.layout.project_index(),
            other => other.model().map_or(self.layout.project_index(), |m| self.of_model(m)),
        }
    }

    fn of_operation(&self, op: &Operation) -> usize {
        logical_ops(op).first().map_or(self.layout.project_index(), |l| self.of_op(l))
    }
}

/// A file that `makemigrations` writes.
#[derive(Clone, Debug)]
pub struct Planned {
    pub history: usize,
    /// The file name without `.json`.
    pub name: String,
    pub file: MigrationFile,
}

/// An operation with the histories whose new objects it names.
struct Item {
    op: Operation,
    /// The histories (other than the owner) that this operation needs a new file of.
    needs_new: BTreeSet<usize>,
    /// The histories (other than the owner) whose existing files it needs.
    needs_old: BTreeSet<usize>,
    /// The references that point at each of those histories.
    refs: Vec<(usize, Reference)>,
}

/// A directed cycle among the histories of `edges` (`a -> b`: the file of `a` needs the file of `b`).
fn find_cycle(edges: &BTreeMap<usize, BTreeSet<usize>>) -> Option<Vec<usize>> {
    fn walk(n: usize, edges: &BTreeMap<usize, BTreeSet<usize>>, path: &mut Vec<usize>, done: &mut BTreeSet<usize>) -> Option<Vec<usize>> {
        if let Some(at) = path.iter().position(|p| *p == n) { return Some(path[at..].to_vec()); }
        if done.contains(&n) { return None; }
        path.push(n);
        for &next in edges.get(&n).into_iter().flatten() {
            if let Some(c) = walk(next, edges, path, done) { return Some(c); }
        }
        path.pop();
        done.insert(n);
        None
    }
    let mut done = BTreeSet::new();
    edges.keys().find_map(|&n| walk(n, edges, &mut vec![], &mut done))
}

/// The files of the next migration for the whole project: the operations of one diff against the replay of every history,
/// each operation in the history that owns its object, with the dependencies between the new files and the old ones.
/// A cycle between two new files splits: the foreign key that closes it goes into a second file of its history.
pub fn next_in(layout: &Layout, project: &Project, opts: &MakeOptions) -> Result<Vec<Planned>> {
    if layout.is_single() {
        let (name, file) = files::next(&layout.histories[0].dir, project, opts)?;
        return Ok(vec![Planned { history: 0, name, file }]);
    }
    let graph = layout.graph()?;
    for (at, node) in graph.nodes.iter().enumerate() {
        render::check_placeholders(&project.lowering, layout.histories[node.history].writer_app(), &node.record, node.entry.dir(), &node.file, &graph.state_before(at))?;
    }
    let previous = graph.latest_state();
    let operations = super::generate(project, &previous, opts.online);
    let owners = Owners { layout, old: &previous, new: &project.state };
    // An enum that this run alters is new for the operations that name it: a column needs the CHECK of the new values.
    let altered: Vec<Value> = operations.iter().flat_map(logical_ops).filter_map(|l| match l {
        LOp::AlterEnum { r#enum } => Some(r#enum.clone()),
        _ => None,
    }).collect();
    let in_old_file = |r: &Reference| owners.exists_before(r) && !matches!(r, Reference::Enum(name) if altered.iter().any(|e| is_enum(e, name)));
    let mut items: BTreeMap<usize, Vec<Item>> = BTreeMap::new();
    for op in operations {
        let owner = owners.of_operation(&op);
        let mut item = Item { op, needs_new: BTreeSet::new(), needs_old: BTreeSet::new(), refs: vec![] };
        for l in logical_ops(&item.op) {
            for r in references(l).into_iter().chain(owners.table_enums(l)) {
                let to = owners.of_reference(&r);
                if to == owner { continue; }
                if in_old_file(&r) { item.needs_old.insert(to); } else { item.needs_new.insert(to); }
                item.refs.push((to, r));
            }
            if let LOp::AlterEnum { r#enum } = l {
                item.needs_old.extend(owners.enum_users(r#enum).into_iter().filter(|h| *h != owner));
            }
        }
        items.entry(owner).or_default().push(item);
    }
    // later[h]: the operations that move into a second file of history h
    let mut later: BTreeMap<usize, Vec<Item>> = BTreeMap::new();
    let mut guard = 0;
    loop {
        let edges: BTreeMap<usize, BTreeSet<usize>> = items.iter()
            .map(|(h, list)| (*h, list.iter().flat_map(|i| i.needs_new.iter().copied()).filter(|g| items.contains_key(g)).collect())).collect();
        let Some(cycle) = find_cycle(&edges) else { break };
        guard += 1;
        // Move out of the history of the cycle that has a foreign key to split: the last one by name keeps the first file.
        // Prefer an edge that a split removes: a model that also needs an enum or a function of `g` would move as a whole and keep the edge.
        let candidates: Vec<(usize, usize)> = (0..cycle.len()).rev().map(|k| (cycle[k], cycle[(k + 1) % cycle.len()])).filter(|(h, g)| edges[h].contains(g)).collect();
        let breaks = |h: usize, g: usize| items[&h].iter().filter(|i| i.needs_new.contains(&g)).all(|i| match i.op.kind {
            OpKind::Logical(LOp::CreateModel { .. }) => i.refs.iter().all(|(to, r)| *to != g || matches!(r, Reference::Model(_)) || in_old_file(r)),
            _ => true,
        });
        let (h, g) = candidates.iter().copied().find(|(h, g)| breaks(*h, *g)).or_else(|| candidates.first().copied())
            .ok_or("the migration dependencies of one run form a cycle")?;
        let list = items.get_mut(&h).ok_or("a cycle names a history without operations")?;
        let mut moved = vec![];
        let mut kept = vec![];
        let mut moved_models: Vec<String> = vec![];
        for mut item in std::mem::take(list) {
            if !item.needs_new.contains(&g) { kept.push(item); continue; }
            match &mut item.op.kind {
                OpKind::Logical(LOp::CreateModel { model }) => {
                    let id = logical::name_of(model).to_owned();
                    let mut split = vec![];
                    if let Some(rels) = model.get_mut("relations").and_then(Value::as_array_mut) {
                        let mut keep = vec![];
                        for r in std::mem::take(rels) {
                            let to_g = r.get("foreign_key").and_then(Value::as_bool).unwrap_or(false)
                                && r.get("target").and_then(Value::as_str).is_some_and(|t| owners.of_model(t) == g && !owners.exists_before(&Reference::Model(t.to_owned())));
                            if to_g { split.push(r) } else { keep.push(r) }
                        }
                        *rels = keep;
                    }
                    let mut adds = vec![];
                    for r in split {
                        let target = r.get("target").and_then(Value::as_str).unwrap_or("").to_owned();
                        let add = Operation::logical(LOp::AddField { model: id.clone(), field: None, relation: Some(r) });
                        adds.push(Item { op: add, needs_new: BTreeSet::from([g]), needs_old: BTreeSet::new(), refs: vec![(g, Reference::Model(target))] });
                    }
                    // what the model still names in `g` (an enum, a function) keeps its edge
                    let rest: Vec<(usize, Reference)> = item.refs.iter().filter(|(to, r)| !(*to == g && matches!(r, Reference::Model(_)))).cloned().collect();
                    item.needs_new = rest.iter().filter(|(to, r)| !in_old_file(r) && *to != h).map(|(to, _)| *to).collect();
                    item.refs = rest;
                    // the model comes before the foreign keys that add to it
                    if item.needs_new.contains(&g) { moved_models.push(id); moved.push(item); } else { kept.push(item); }
                    moved.extend(adds);
                }
                _ => moved.push(item),
            }
        }
        // the partitions of a model that moved follow it
        let (follow, kept): (Vec<Item>, Vec<Item>) = kept.into_iter().partition(|i| matches!(&i.op.kind, OpKind::Logical(LOp::SetExtensionState { key, .. }) if logical::partitions_root(key).is_some_and(|m| moved_models.iter().any(|x| x == m))));
        moved.extend(follow);
        *list = kept;
        if moved.is_empty() || guard > 16 {
            return Err(format!("the histories {} and {} need each other and the cycle cannot split; give the two apps one `migrations` folder", layout.histories[h].name, layout.histories[g].name));
        }
        later.entry(h).or_default().extend(moved);
    }
    // names and keys
    let template = opts.template;
    let name_of_first = |list: &[Item], existing: &[MigrationEntry]| -> String {
        match opts.name {
            Some(n) => files::slug(n),
            None if existing.is_empty() => "initial".into(),
            None => list.iter().flat_map(|i| logical_ops(&i.op)).next().map_or_else(|| "manual".into(), |l| files::slug(&l.summary())),
        }
    };
    let mut planned: Vec<(usize, String, Vec<Item>, bool)> = vec![];
    for (h, list) in items {
        let existing = files::list(&layout.histories[h].dir)?;
        let mut key = template.next_key(&existing);
        if !list.is_empty() {
            let name = template.render(key, &name_of_first(&list, &existing));
            planned.push((h, name, list, false));
            key += 1;
        }
        if let Some(second) = later.remove(&h) {
            let name = template.render(key, &name_of_first(&second, &[MigrationEntry { name: "x".into(), path: PathBuf::new() }]));
            planned.push((h, name, second, true));
        }
    }
    for (h, second) in later {
        // a history whose every operation moved
        let existing = files::list(&layout.histories[h].dir)?;
        let name = template.render(template.next_key(&existing), &name_of_first(&second, &existing));
        planned.push((h, name, second, true));
    }
    // the file of a history that others wait for: its first file, or its only file when every operation moved to the second
    let mut first_new: BTreeMap<usize, String> = BTreeMap::new();
    for p in &planned { first_new.entry(p.0).or_insert_with(|| layout.histories[p.0].record(&p.1)); }
    let project_new = planned.iter().find(|p| layout.histories[p.0].project && !p.3 && p.2.iter().any(|i| logical_ops(&i.op).iter().any(|l| matches!(l, LOp::CreateExtension { .. }))));
    // the first file of a folder fixes the history name
    let fresh: BTreeSet<usize> = planned.iter().map(|p| p.0).filter(|h| !layout.histories[*h].project && files::list(&layout.histories[*h].dir).is_ok_and(|l| l.is_empty())).collect();
    let mut named = BTreeSet::new();
    let mut out = vec![];
    for (h, name, list, _second) in &planned {
        let mut deps: BTreeSet<String> = BTreeSet::new();
        for item in list {
            for g in &item.needs_old {
                if let Some(i) = graph.latest_of(*g) { deps.insert(graph.nodes[i].record.clone()); }
            }
            for g in &item.needs_new {
                match first_new.get(g) {
                    Some(r) => { deps.insert(r.clone()); }
                    None => { if let Some(i) = graph.latest_of(*g) { deps.insert(graph.nodes[i].record.clone()); } }
                }
            }
        }
        if let Some(p) = project_new {
            if p.0 != *h { deps.insert(layout.histories[p.0].record(&p.1)); }
        }
        let mut file = MigrationFile::new(list.iter().map(|i| i.op.clone()).collect());
        file.dependencies = deps.into_iter().collect();
        if fresh.contains(h) && named.insert(*h) { file.history = Some(layout.histories[*h].name.clone()); }
        out.push(Planned { history: *h, name: name.clone(), file });
    }
    out.sort_by_key(|p| (p.history, p.name.clone()));
    Ok(out)
}

/// Writes the files of [`next_in`]. Gives the path of each. `empty` writes one empty file when nothing changed:
/// in the history that the layout is scoped to, else in the project history.
pub fn make_in(layout: &Layout, project: &Project, opts: &MakeOptions) -> Result<Vec<(usize, MigrationEntry, MigrationFile)>> {
    if layout.is_single() {
        return Ok(files::make(&layout.histories[0].dir, project, opts)?.map(|(entry, file)| (0, entry, file)).into_iter().collect());
    }
    let mut planned = next_in(layout, project, opts)?;
    if planned.is_empty() && opts.empty {
        let h = layout.only.unwrap_or_else(|| layout.project_index());
        let existing = files::list(&layout.histories[h].dir)?;
        let name = opts.template.render(opts.template.next_key(&existing), &opts.name.map_or_else(|| "manual".into(), files::slug));
        let mut file = MigrationFile::new(vec![]);
        if existing.is_empty() && !layout.histories[h].project { file.history = Some(layout.histories[h].name.clone()); }
        planned.push(Planned { history: h, name, file });
    }
    let mut out = vec![];
    for p in planned {
        let dir = &layout.histories[p.history].dir;
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(format!("{}.json", p.name));
        std::fs::write(&path, p.file.render()).map_err(|e| format!("{}: {e}", path.display()))?;
        out.push((p.history, MigrationEntry { name: p.name, path }, p.file));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp() -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("monorm-histories-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn app(label: &str, entry: &str, package: Option<&str>, migrations: Option<&str>) -> AppUnit {
        AppUnit { label: label.into(), title: None, package: package.map(str::to_owned), entry: PathBuf::from(entry), files: vec![], prefix: String::new(), managed: None, migrations: migrations.map(PathBuf::from) }
    }

    fn write(dir: &Path, name: &str, deps: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        let mut file = MigrationFile::new(vec![]);
        file.dependencies = deps.iter().map(|d| (*d).to_owned()).collect();
        std::fs::write(dir.join(format!("{name}.json")), file.render()).unwrap();
    }

    fn all(labels: &[&str]) -> BTreeSet<String> {
        labels.iter().map(|l| (*l).to_owned()).collect()
    }

    #[test]
    fn default_folders_and_history_names() {
        let root = temp();
        let apps = vec![
            app("orders", root.join("apps/orders/schema.prisma").to_str().unwrap(), None, None),
            app("billing", root.join("apps/billing/schema.prisma").to_str().unwrap(), None, Some("shared")),
            app("people", root.join("apps/people/schema.prisma").to_str().unwrap(), None, Some("shared")),
            app("auth", root.join("pkgs/auth/schema.prisma").to_str().unwrap(), Some("monorm-auth"), None),
            app("legacy", root.join("pkgs/legacy/schema.prisma").to_str().unwrap(), Some("legacy-pkg"), None),
            app("ghost", root.join("apps/ghost/schema.prisma").to_str().unwrap(), None, None),
        ];
        let shipped = root.join("pkgs/auth/migrations");
        std::fs::create_dir_all(&shipped).unwrap();
        let apps: Vec<AppUnit> = apps.into_iter().map(|mut a| { if let Some(m) = &a.migrations { a.migrations = Some(root.join(m)); } a }).collect();
        let layout = Layout::of(&apps, &all(&["orders", "billing", "people", "auth", "legacy"]), &root, "migrations").unwrap();
        let names: Vec<&str> = layout.histories.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["project", "auth", "billing", "legacy", "orders"]);
        assert!(layout.histories[0].project);
        assert!(layout.histories[1].shipped);
        assert!(!layout.histories[3].shipped);
        assert_eq!(layout.histories[2].labels, ["billing", "people"]);
        assert_eq!(layout.histories[2].dir, root.join("shared"));
        assert_eq!(layout.histories[4].dir, root.join("apps/orders/migrations"));
        assert_eq!(layout.histories[3].dir, root.join("migrations/legacy"));
        assert_eq!(layout.find("people"), Some(2));
        assert_eq!(layout.find("project"), Some(0));
        assert_eq!(layout.find("orders"), Some(4));
        assert_eq!(layout.find("ghost"), None);
        assert!(!names.contains(&"ghost"));
    }

    fn named(dir: &Path, history: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let mut file = MigrationFile::new(vec![]);
        file.history = Some(history.into());
        std::fs::write(dir.join("0001_initial.json"), file.render()).unwrap();
    }

    fn shared(root: &Path, labels: &[&str]) -> Vec<AppUnit> {
        labels.iter().map(|l| app(l, root.join(format!("apps/{l}/schema.prisma")).to_str().unwrap(), None, Some(root.join("shared").to_str().unwrap()))).collect()
    }

    #[test]
    fn the_history_key_of_the_first_file_names_a_shared_folder() {
        let root = temp();
        named(&root.join("shared"), "billing");
        // the apps come in another order, and one more app joined the folder: the name stays
        for labels in [&["billing", "people"][..], &["people", "billing"], &["accounts", "billing", "people"]] {
            let layout = Layout::of(&shared(&root, labels), &all(labels), &root, "migrations").unwrap();
            assert_eq!(layout.histories[1].name, "billing", "{labels:?}");
            assert_eq!(layout.histories[1].labels.len(), labels.len());
        }
        // a folder without a file takes the label of the first app
        let fresh = temp();
        let layout = Layout::of(&shared(&fresh, &["people", "billing"]), &all(&["people", "billing"]), &fresh, "migrations").unwrap();
        assert_eq!(layout.histories[1].name, "people");
    }

    #[test]
    fn a_history_name_must_be_one_unused_word() {
        for bad in ["", "a/b", "project"] {
            let root = temp();
            named(&root.join("shared"), bad);
            let e = Layout::of(&shared(&root, &["billing"]), &all(&["billing"]), &root, "migrations").unwrap_err();
            assert!(e.contains("not valid"), "{bad}: {e}");
        }
        let root = temp();
        named(&root.join("one"), "same");
        named(&root.join("two"), "same");
        let apps = vec![app("a", root.join("a/s.prisma").to_str().unwrap(), None, Some(root.join("one").to_str().unwrap())), app("b", root.join("b/s.prisma").to_str().unwrap(), None, Some(root.join("two").to_str().unwrap()))];
        let e = Layout::of(&apps, &all(&["a", "b"]), &root, "migrations").unwrap_err();
        assert!(e.contains("two migration folders") && e.contains("same"), "{e}");
    }

    #[test]
    fn the_label_project_is_reserved() {
        let root = temp();
        let apps = vec![app("project", root.join("a/schema.prisma").to_str().unwrap(), None, None)];
        assert!(Layout::of(&apps, &all(&["project"]), &root, "migrations").unwrap_err().contains("project history"));
    }

    #[test]
    fn the_graph_follows_dependencies_and_ties_go_by_history_name() {
        let root = temp();
        let layout = Layout { histories: vec![
            History { name: "a".into(), dir: root.join("a"), labels: vec![], shipped: false, project: false },
            History { name: "b".into(), dir: root.join("b"), labels: vec![], shipped: false, project: false },
        ], only: None };
        write(&root.join("a"), "0001_x", &["b/0001_y"]);
        write(&root.join("a"), "0002_x", &[]);
        write(&root.join("b"), "0001_y", &[]);
        let g = layout.graph().unwrap();
        let order: Vec<&str> = g.nodes.iter().map(|n| n.record.as_str()).collect();
        assert_eq!(order, ["b/0001_y", "a/0001_x", "a/0002_x"]);
        assert_eq!(g.ancestors(1), [0]);
    }

    #[test]
    fn a_missing_dependency_and_a_cycle_are_errors() {
        let root = temp();
        let layout = Layout { histories: vec![
            History { name: "a".into(), dir: root.join("a"), labels: vec![], shipped: false, project: false },
            History { name: "b".into(), dir: root.join("b"), labels: vec![], shipped: false, project: false },
        ], only: None };
        write(&root.join("a"), "0001_x", &["b/0009_none"]);
        assert!(layout.graph().unwrap_err().contains("b/0009_none"));
        write(&root.join("a"), "0001_x", &["b/0001_y"]);
        write(&root.join("b"), "0001_y", &["a/0001_x"]);
        let e = layout.graph().unwrap_err();
        assert!(e.contains("cycle") && e.contains("a/0001_x") && e.contains("b/0001_y"), "{e}");
    }

    #[test]
    fn a_dependency_on_a_replaced_file_resolves_to_the_squash_file() {
        let root = temp();
        let layout = Layout { histories: vec![
            History { name: "a".into(), dir: root.join("a"), labels: vec![], shipped: false, project: false },
            History { name: "b".into(), dir: root.join("b"), labels: vec![], shipped: false, project: false },
        ], only: None };
        write(&root.join("a"), "0001_x", &[]);
        write(&root.join("a"), "0002_y", &[]);
        let mut squash = MigrationFile::new(vec![]);
        squash.replaces = vec!["0001_x".into(), "0002_y".into()];
        std::fs::write(root.join("a/0002_squashed.json"), squash.render()).unwrap();
        write(&root.join("b"), "0001_z", &["a/0001_x"]);
        let g = layout.graph().unwrap();
        let z = g.index_of("b/0001_z").unwrap();
        assert_eq!(g.nodes[g.nodes[z].preds[0]].record, "a/0002_squashed");
    }

    #[test]
    fn a_file_without_the_key_has_no_dependencies() {
        let text = r#"{ "version": 2, "operations": [] }"#;
        assert!(MigrationFile::parse(text).unwrap().dependencies.is_empty());
    }

    fn two(root: &Path) -> Layout {
        Layout { histories: vec![
            History { name: "project".into(), dir: root.join("p"), labels: vec![], shipped: false, project: true },
            History { name: "a".into(), dir: root.join("a"), labels: vec!["a".into()], shipped: false, project: false },
            History { name: "b".into(), dir: root.join("b"), labels: vec!["b".into()], shipped: false, project: false },
        ], only: None }
    }

    #[test]
    fn an_override_belongs_to_the_history_of_its_base_app() {
        let root = temp();
        let layout = two(&root);
        let state = State { models: vec![
            serde_json::json!({"name": "a.User", "table": "user"}),
            serde_json::json!({"name": "b.MyUser", "table_app": "a", "table": "user"}),
            serde_json::json!({"name": "b.Note", "table": "note"}),
        ], ..State::default() };
        let owners = Owners { layout: &layout, old: &State::default(), new: &state };
        assert_eq!(owners.of_model("b.MyUser"), layout.of_label("a"));
        assert_eq!(owners.of_model("b.Note"), layout.of_label("b"));
        // an app whose only model is an override of a base in another app owns no history of its own
        let only_override = State { models: vec![state.models[1].clone()], ..State::default() };
        let apps = vec![app("a", "a/s.prisma", None, None), app("b", "b/s.prisma", None, None)];
        let layout = Layout::of_state(&apps, &only_override, &root, "migrations").unwrap();
        assert!(layout.histories.iter().any(|h| h.labels == ["a"]) && layout.histories.iter().all(|h| h.labels != ["b"]));
    }

    #[test]
    fn makemigrations_checks_the_placeholders_of_each_history_as_its_own_app() {
        use serde_json::json;
        let root = temp();
        let layout = two(&root);
        let model = |app: &str, table: &str| json!({"name": "Invoice", "app": app, "table": table, "fields": [{"name": "id", "column": "id", "type": "big_int", "primary_key": true}]});
        let ir: crate::ir::SchemaIr = serde_json::from_value(json!({"models": [model("a", "a_invoice"), model("b", "b_invoice")]})).unwrap();
        let project = Project::of(&ir, &ir, &[]).unwrap();
        let opts = MakeOptions::default();
        assert_eq!(make_in(&layout, &project, &opts).unwrap().len(), 2);
        let seed = |text: &str, needs: &str| format!(r#"{{"version": 2, "dependencies": [{needs}], "operations": [{{"run_sql": {{"sql": "{text}", "portable": true, "reverse_sql": "noop"}}}}]}}"#);
        let first = |history: &str| std::fs::read_dir(root.join(history)).unwrap().map(|e| e.unwrap().path()).next().unwrap().file_stem().unwrap().to_string_lossy().into_owned();
        // both apps have `Invoice` and each file needs the files of both: a file of the history of each finds its own
        let needs = format!(r#""a/{}", "b/{}""#, first("a"), first("b"));
        std::fs::write(root.join("a/0002_seed.json"), seed("SELECT * FROM {{Invoice}}", &needs)).unwrap();
        std::fs::write(root.join("b/0002_seed.json"), seed("SELECT * FROM {{Invoice}}", &needs)).unwrap();
        assert!(next_in(&layout, &project, &opts).is_ok());
        std::fs::write(root.join("b/0002_seed.json"), seed("SELECT * FROM {{Nope}}", &needs)).unwrap();
        let e = next_in(&layout, &project, &opts).unwrap_err();
        assert!(e.contains("b/0002_seed: operation 1") && e.contains("{{Nope}}: unknown model Nope"), "{e}");
    }

    #[test]
    fn a_changed_enum_orders_the_files_of_the_tables_that_use_it() {
        use serde_json::json;
        let root = temp();
        let layout = two(&root);
        let model = |name: &str| json!({"name": name, "app": "b", "table": name.to_lowercase(), "fields": [
            {"name": "id", "column": "id", "type": "big_int", "primary_key": true},
            {"name": "kind", "column": "kind", "type": "int", "enum": "a.Kind"}]});
        let project = |values: &[&str], models: &[&str]| {
            let values: Vec<_> = values.iter().enumerate().map(|(i, v)| json!({"name": v, "value": i + 1})).collect();
            let ir: crate::ir::SchemaIr = serde_json::from_value(json!({
                "enums": [{"name": "Kind", "app": "a", "db_name": "kind", "storage": "int", "values": values}],
                "models": models.iter().map(|m| model(m)).collect::<Vec<_>>()})).unwrap();
            Project::of(&ir, &ir, &[]).unwrap()
        };
        let opts = MakeOptions::default();
        let made = |p: &Project| -> Vec<(String, Vec<String>)> {
            make_in(&layout, p, &opts).unwrap().into_iter().map(|(h, e, f)| (layout.histories[h].record(&e.name), f.dependencies)).collect()
        };
        let first = made(&project(&["x"], &["Old"]));
        assert_eq!(first.len(), 2);
        let second = made(&project(&["x", "y"], &["Old", "New"]));
        // the enum file needs the old table, and the new table needs the enum file
        assert_eq!(second.iter().map(|(_, d)| d.clone()).collect::<Vec<_>>(), [vec![first[1].0.clone()], vec![second[0].0.clone()]]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_label_scopes_a_layout_and_an_unknown_name_lists_the_histories() {
        let root = temp();
        let layout = two(&root);
        write(&root.join("a"), "0001_x", &[]);
        write(&root.join("a"), "0002_y", &[]);
        write(&root.join("b"), "0001_z", &["a/0001_x"]);
        let a = layout.scoped("a").unwrap();
        assert_eq!(a.only, Some(1));
        assert_eq!(layout.scoped("b").unwrap().only, Some(2));
        let e = layout.scoped("nowhere").unwrap_err();
        assert!(e.contains("nowhere") && e.contains("a"), "{e}");
        // a bare name needs a scope; a full record does not
        assert!(layout.resolve("0001_x").unwrap_err().contains("<history>/<file>"));
        assert_eq!(layout.resolve("a/0002_y").unwrap().1.name, "0002_y");
        assert_eq!(a.resolve("0002").unwrap().1.name, "0002_y");
        // a record of another history is not in the scope
        assert!(a.resolve("b/0001_z").is_err());
    }

    #[test]
    fn a_target_stops_at_the_named_file_or_the_newest_of_the_scope() {
        let root = temp();
        let layout = two(&root);
        write(&root.join("a"), "0001_x", &[]);
        write(&root.join("a"), "0002_y", &[]);
        write(&root.join("b"), "0001_z", &[]);
        let g = layout.graph().unwrap();
        assert_eq!(layout.stop_of(&g, None).unwrap(), None);
        let a = layout.scoped("a").unwrap();
        let newest = a.stop_of(&g, None).unwrap().unwrap();
        assert_eq!(g.nodes[newest].record, "a/0002_y");
        let first = a.stop_of(&g, Some("0001")).unwrap().unwrap();
        assert_eq!(g.nodes[first].record, "a/0001_x");
        // the project history has no file, so scoping to it is an error
        assert!(layout.scoped("project").unwrap().stop_of(&g, None).unwrap_err().contains("no migrations"));
    }
}
