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

/// What the operations that move to a later file take from the earlier file.
#[derive(Default)]
struct Moved {
    /// The objects that they create or rename.
    created: Vec<Reference>,
    /// The new names of the tables that they change: the operations of one table stay together.
    tables: BTreeSet<String>,
    /// The database names that they take or free.
    names: BTreeSet<String>,
    /// The old objects that the tables use.
    uses: Vec<Reference>,
    /// The fields that their old relations point to, by model.
    targets: BTreeSet<(String, String)>,
}

impl Moved {
    fn add(&mut self, op: &LOp, owners: &Owners) {
        self.names.extend(owners.names(op));
        match op {
            LOp::CreateModel { model } => self.created.push(Reference::Model(logical::name_of(model).to_owned())),
            LOp::RenameModel { to, .. } | LOp::MoveModel { to, .. } => self.created.push(Reference::Model(to.clone())),
            LOp::CreateEnum { r#enum } => self.created.push(Reference::Enum(logical::enum_identity(r#enum))),
            _ => {}
        }
        let Some(table) = table_of(op).filter(|t| !self.tables.contains(*t)) else { return };
        self.tables.insert(table.to_owned());
        let Some(old) = owners.old_model(table) else { return };
        self.uses.extend(field_enums(old.get("fields")).chain(relation_targets(old.get("relations"))).chain(trigger_functions(old.get("triggers"))));
        for r in old.get("relations").and_then(Value::as_array).into_iter().flatten() {
            let to = r.get("to").map(|to| to.as_array().map_or(std::slice::from_ref(to), Vec::as_slice)).unwrap_or_default();
            let Some(target) = r.get("target").and_then(Value::as_str) else { continue };
            self.targets.extend(to.iter().filter_map(Value::as_str).map(|to| (owners.new_name(target).to_owned(), to.to_owned())));
        }
    }

    /// Whether `op` must move too. A move of more than necessary is safe if the operations of a table stay together.
    fn takes(&self, op: &LOp, owners: &Owners) -> bool {
        // a new foreign key can need a moved field or key of an existing model
        let needs = |r: &Reference| self.created.contains(r) || matches!(r, Reference::Model(name) if self.tables.contains(name) && owners.old_model(name).is_some());
        if !self.names.is_disjoint(&owners.names(op)) || references(op).iter().any(needs) { return true; }
        match op {
            // the table must have its new name before the moved operations
            LOp::CreateModel { .. } | LOp::RenameModel { .. } | LOp::MoveModel { .. } => false,
            LOp::DeleteModel { name } => self.uses.contains(&Reference::Model(name.clone())),
            // the operation has the name without the app
            LOp::DeleteEnum { name } => self.uses.iter().any(|r| matches!(r, Reference::Enum(e) if e.rsplit('.').next() == Some(name))),
            LOp::DeleteFunction { name } => self.uses.contains(&Reference::Function(name.clone())),
            // no state tells which columns use an extension
            LOp::DropExtension { .. } => true,
            LOp::RemoveField { model, name } if self.targets.contains(&(model.clone(), name.clone())) => true,
            LOp::RemoveConstraint { model, .. } if self.targets.iter().any(|(target, _)| target == model) => true,
            _ => table_of(op).is_some_and(|t| self.tables.contains(t)),
        }
    }
}

/// The model whose table an operation changes.
fn table_of(op: &LOp) -> Option<&str> {
    match op {
        LOp::SetExtensionState { key, .. } => logical::partitions_root(key),
        other => other.model(),
    }
}

/// What the files of a run must know about the check flag of an enum.
#[derive(Default)]
struct CheckFlag {
    /// The members of every version.
    members: BTreeSet<String>,
    /// The histories with an existing file that can turn the check on or off.
    flipped: BTreeSet<usize>,
    /// Whether this run can turn the check on or off.
    flips_now: bool,
}

impl CheckFlag {
    /// `history` is the one of an existing file, or none for an operation of this run.
    fn note(&mut self, history: Option<usize>, op: &LOp, value: &Value) {
        self.members.extend(value.get("values").and_then(Value::as_array).into_iter().flatten().map(|v| logical::name_of(v).to_owned()));
        if !matches!(op, LOp::AlterEnum { .. }) || !logical::sets_check(value) { return; }
        match history {
            Some(h) => { self.flipped.insert(h); }
            None => self.flips_now = true,
        }
    }
}

/// Which history owns each object of a change.
struct Owners<'a> {
    layout: &'a Layout,
    old: &'a State,
    new: &'a State,
    /// The models that the run renames, from the old name to the new one.
    renames: BTreeMap<String, String>,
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

    fn new_name<'n>(&'n self, old: &'n str) -> &'n str {
        self.renames.get(old).map_or(old, String::as_str)
    }

    fn old_model(&self, new: &str) -> Option<&Value> {
        self.old.models.iter().find(|m| self.new_name(logical::name_of(m)) == new)
    }

    /// The names of tables, enum types, indexes and constraints that an operation takes or frees.
    fn names(&self, op: &LOp) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let name = |v: &Value| v.get("name").and_then(Value::as_str).map(str::to_owned);
        match op {
            LOp::CreateModel { .. } | LOp::DeleteModel { .. } | LOp::RenameModel { .. } | LOp::MoveModel { .. } => {
                let model = op.model().unwrap_or_default();
                for m in self.new.models.iter().find(|m| logical::name_of(m) == model).into_iter().chain(self.old_model(model)) {
                    out.insert(logical::state_table(m));
                    out.extend(["indexes", "constraints"].iter().filter_map(|k| m.get(k)?.as_array()).flatten().filter_map(name));
                }
            }
            LOp::AlterModel { name, set } if set.contains_key("table") => {
                out.extend(self.new.models.iter().find(|m| logical::name_of(m) == name).into_iter().chain(self.old_model(name)).map(logical::state_table));
            }
            LOp::AddIndex { index: v, .. } | LOp::RemoveIndex { index: v, .. } | LOp::AddConstraint { constraint: v, .. } | LOp::RemoveConstraint { constraint: v, .. } => out.extend(name(v)),
            LOp::RenameIndex { from, to, .. } | LOp::RenameConstraint { from, to, .. } => out.extend([from.clone(), to.clone()]),
            LOp::CreateEnum { r#enum } | LOp::AlterEnum { r#enum } => out.extend(r#enum.get("db_name").and_then(Value::as_str).map(str::to_owned)),
            LOp::DeleteEnum { name } => out.extend(self.old.enums.iter().find(|e| is_enum(e, name)).and_then(|e| e.get("db_name")).and_then(Value::as_str).map(str::to_owned)),
            _ => {}
        }
        out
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

/// A new file: its history, and its place among the new files of that history.
type Slot = (usize, usize);

/// An operation with what it needs from the other histories.
#[derive(Clone)]
struct Item {
    /// The place in the diff, and in the operations that a split of that one gives.
    at: (usize, usize),
    op: Operation,
    /// The histories (other than the owner) whose existing files it needs.
    needs_old: BTreeSet<usize>,
    /// The objects of other histories that this run creates or changes before the operation can run.
    waits_for: Vec<(usize, Reference)>,
}

/// The new file with the operation that gives a reference its new form.
fn slot_of(files: &BTreeMap<Slot, Vec<Item>>, history: usize, r: &Reference) -> Option<Slot> {
    let gives = |op: &LOp| match (op, r) {
        (LOp::CreateModel { model }, Reference::Model(id)) => logical::name_of(model) == id,
        (LOp::RenameModel { to, .. } | LOp::MoveModel { to, .. }, Reference::Model(id)) => to == id,
        (LOp::CreateEnum { r#enum } | LOp::AlterEnum { r#enum }, Reference::Enum(name)) => is_enum(r#enum, name),
        (LOp::CreateFunction { function } | LOp::AlterFunction { function }, Reference::Function(name)) => logical::name_of(function) == name,
        _ => false,
    };
    let mut of_history = files.range((history, 0)..=(history, usize::MAX)).filter(|(_, list)| !list.is_empty());
    let first = of_history.clone().next().map(|(slot, _)| *slot);
    of_history.find(|(_, list)| list.iter().flat_map(|i| logical_ops(&i.op)).any(gives)).map(|(slot, _)| *slot).or(first)
}

/// A directed cycle among the new files of `edges` (`a -> b`: the file `a` needs the file `b`).
fn find_cycle(edges: &BTreeMap<Slot, BTreeSet<Slot>>) -> Option<Vec<Slot>> {
    fn walk(n: Slot, edges: &BTreeMap<Slot, BTreeSet<Slot>>, path: &mut Vec<Slot>, done: &mut BTreeSet<Slot>) -> Option<Vec<Slot>> {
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
/// A cycle between two new files splits: the operations that close it, and those that need their result, go into a later file of their history.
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
    let renames = operations.iter().flat_map(logical_ops).filter_map(|l| match l {
        LOp::RenameModel { from, to } | LOp::MoveModel { from, to } => Some((from.clone(), to.clone())),
        _ => None,
    }).collect();
    let owners = Owners { layout, old: &previous, new: &project.state, renames };
    // An enum that this run alters is new for the operations that name it: a column needs the CHECK of the new values.
    let altered: Vec<Value> = operations.iter().flat_map(logical_ops).filter_map(|l| match l {
        LOp::AlterEnum { r#enum } => Some(r#enum.clone()),
        _ => None,
    }).collect();
    let in_old_file = |r: &Reference| owners.exists_before(r) && !matches!(r, Reference::Enum(name) if altered.iter().any(|e| is_enum(e, name)));
    let mut flags: BTreeMap<String, CheckFlag> = BTreeMap::new();
    let existing = graph.nodes.iter().flat_map(|n| n.file.operations.iter().map(|op| (Some(n.history), op)));
    let mut note = |history: Option<usize>, op: &Operation| {
        for l in logical_ops(op) {
            if let LOp::CreateEnum { r#enum } | LOp::AlterEnum { r#enum } = l { flags.entry(logical::enum_identity(r#enum)).or_default().note(history, l, r#enum); }
        }
    };
    existing.clone().for_each(|(history, op)| note(history, op));
    operations.iter().for_each(|op| note(None, op));
    let names_member = |op: &LOp, name: &str, flag: &CheckFlag| serde_json::to_value(op).is_ok_and(|mut v| crate::dsl::names_enum(&mut v, name, &flag.members));
    // files[(h, 0)]: the operations of history h; a split moves operations to (h, 1) and up
    let mut files: BTreeMap<Slot, Vec<Item>> = BTreeMap::new();
    for (at, op) in operations.into_iter().enumerate() {
        let owner = owners.of_operation(&op);
        let mut needs_old = BTreeSet::new();
        let mut waits_for = vec![];
        for l in logical_ops(&op) {
            for r in references(l).into_iter().chain(owners.table_enums(l)) {
                let to = owners.of_reference(&r);
                if in_old_file(&r) { needs_old.insert(to); } else { waits_for.push((to, r)); }
            }
            // An expression has the form that fits the check flag of its time, so each replay keeps the order of the two.
            for (name, flag) in flags.iter().filter(|(name, f)| (f.flips_now || !f.flipped.is_empty()) && names_member(l, name, f)) {
                needs_old.extend(&flag.flipped);
                if flag.flips_now { waits_for.push((owners.of_reference(&Reference::Enum(name.clone())), Reference::Enum(name.clone()))); }
            }
            if let LOp::AlterEnum { r#enum } = l {
                needs_old.extend(owners.enum_users(r#enum));
                if logical::sets_check(r#enum) {
                    let name = logical::enum_identity(r#enum);
                    needs_old.extend(existing.clone().filter(|(_, op)| logical_ops(op).iter().any(|o| names_member(o, &name, &flags[&name]))).filter_map(|(h, _)| h));
                }
            }
        }
        needs_old.remove(&owner);
        waits_for.retain(|(to, _)| *to != owner);
        files.entry((owner, 0)).or_default().push(Item { at: (at, 0), op, needs_old, waits_for });
    }
    let mut guard = 0;
    loop {
        let mut edges: BTreeMap<Slot, BTreeSet<Slot>> = files.iter()
            .map(|(slot, list)| (*slot, list.iter().flat_map(|i| &i.waits_for).filter_map(|(g, r)| slot_of(&files, *g, r)).collect())).collect();
        for (h, k) in files.keys().filter(|(_, k)| *k > 0) { edges.entry((*h, *k)).or_default().insert((*h, k - 1)); }
        let Some(cycle) = find_cycle(&edges) else { break };
        guard += 1;
        // Move out of the history of the cycle that has a foreign key to split: the last one by name keeps the first file.
        // Prefer an edge that a split removes: a model that also needs an enum or a function of `to` would move as a whole.
        let mut candidates: Vec<(Slot, Slot)> = (0..cycle.len()).rev().map(|k| (cycle[k], cycle[(k + 1) % cycle.len()])).filter(|(from, to)| from.0 != to.0).collect();
        let waits_on = |item: &Item, to: Slot| -> Vec<Reference> { item.waits_for.iter().filter(|(g, r)| slot_of(&files, *g, r) == Some(to)).map(|(_, r)| r.clone()).collect() };
        let splits = |from: Slot, to: Slot| files[&from].iter().all(|i| !matches!(i.op.kind, OpKind::Logical(LOp::CreateModel { .. })) || waits_on(i, to).iter().all(|r| matches!(r, Reference::Model(_))));
        let split = |(from, to): (Slot, Slot)| -> (Vec<Item>, Vec<Item>) {
            let mut moved = vec![];
            let mut kept = vec![];
            for mut item in files[&from].iter().cloned() {
                let waits = waits_on(&item, to);
                if waits.is_empty() { kept.push(item); continue; }
                let OpKind::Logical(LOp::CreateModel { model }) = &mut item.op.kind else { moved.push(item); continue };
                if waits.iter().any(|r| !matches!(r, Reference::Model(_))) { moved.push(item); continue; }
                // the model stays, and its foreign keys to the other file become operations of their own
                let id = logical::name_of(model).to_owned();
                let relations = model.get_mut("relations").and_then(Value::as_array_mut).map(std::mem::take).unwrap_or_default();
                let (split, keep): (Vec<Value>, Vec<Value>) = relations.into_iter().partition(|r| relation_targets(Some(&Value::Array(vec![r.clone()]))).any(|t| waits.contains(&t)));
                model["relations"] = Value::Array(keep);
                for (n, r) in split.into_iter().enumerate() {
                    let waits_for = relation_targets(Some(&Value::Array(vec![r.clone()]))).map(|t| (to.0, t)).collect();
                    moved.push(Item { at: (item.at.0, n + 1), op: Operation::logical(LOp::AddField { model: id.clone(), field: None, relation: Some(r) }), needs_old: BTreeSet::new(), waits_for });
                }
                item.waits_for.retain(|(_, r)| !waits.contains(r));
                kept.push(item);
            }
            // what needs the result of a moved operation moves with it
            let mut taken = Moved::default();
            let mut next = 0;
            while next < moved.len() {
                for i in &moved[next..] { logical_ops(&i.op).into_iter().for_each(|l| taken.add(l, &owners)); }
                next = moved.len();
                let (follow, stay): (Vec<Item>, Vec<Item>) = kept.into_iter().partition(|i| logical_ops(&i.op).into_iter().any(|l| taken.takes(l, &owners)));
                moved.extend(follow);
                kept = stay;
            }
            (kept, moved)
        };
        candidates.sort_by_key(|(from, to)| !splits(*from, *to));
        let (first, to) = *candidates.first().ok_or("the migration dependencies of one run form a cycle")?;
        // a file that moves as a whole keeps the cycle
        let found = candidates.iter().map(|c| (c.0, split(*c))).find(|(_, (kept, moved))| !kept.is_empty() && !moved.is_empty());
        let Some((from, (kept, moved))) = found.filter(|_| guard <= 64) else {
            return Err(format!("the histories {} and {} need each other and the cycle cannot split; give the two apps one `migrations` folder", layout.histories[first.0].name, layout.histories[to.0].name));
        };
        files.insert(from, kept);
        let later = files.entry((from.0, from.1 + 1)).or_default();
        later.extend(moved);
        later.sort_by_key(|i| i.at);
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
    files.retain(|_, list| !list.is_empty());
    let mut names: BTreeMap<Slot, String> = BTreeMap::new();
    let mut key = 0;
    for (slot, list) in &files {
        let first = names.keys().next_back().is_none_or(|last| last.0 != slot.0);
        let mut existing = files::list(&layout.histories[slot.0].dir)?;
        if first { key = template.next_key(&existing); } else { key += 1; }
        // only the first file of a history can be its initial one
        if !first { existing.push(MigrationEntry { name: "x".into(), path: PathBuf::new() }); }
        names.insert(*slot, template.render(key, &name_of_first(list, &existing)));
    }
    let record = |slot: &Slot| layout.histories[slot.0].record(&names[slot]);
    let project_new = files.iter().find(|((h, k), list)| *k == 0 && layout.histories[*h].project && list.iter().flat_map(|i| logical_ops(&i.op)).any(|l| matches!(l, LOp::CreateExtension { .. }))).map(|(slot, _)| *slot);
    // the first file of a folder fixes the history name
    let fresh: BTreeSet<usize> = files.keys().map(|s| s.0).filter(|h| !layout.histories[*h].project && files::list(&layout.histories[*h].dir).is_ok_and(|l| l.is_empty())).collect();
    let mut named = BTreeSet::new();
    let mut out = vec![];
    for (slot, list) in &files {
        let h = slot.0;
        let latest = |g: usize| graph.latest_of(g).map(|i| graph.nodes[i].record.clone());
        let mut deps: BTreeSet<String> = list.iter().flat_map(|i| &i.needs_old).filter_map(|g| latest(*g)).collect();
        deps.extend(list.iter().flat_map(|i| &i.waits_for).filter_map(|(g, r)| slot_of(&files, *g, r).map(|s| record(&s)).or_else(|| latest(*g))));
        if let Some(p) = project_new.filter(|p| p.0 != h) { deps.insert(record(&p)); }
        let mut file = MigrationFile::new(list.iter().map(|i| i.op.clone()).collect());
        file.dependencies = deps.into_iter().collect();
        if fresh.contains(&h) && named.insert(h) { file.history = Some(layout.histories[h].name.clone()); }
        out.push(Planned { history: h, name: names[slot].clone(), file });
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
        let owners = Owners { layout: &layout, old: &State::default(), new: &state, renames: BTreeMap::new() };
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
    fn a_flip_of_the_enum_check_flag_and_the_expressions_of_another_app_replay_in_the_order_of_their_files() {
        use serde_json::json;
        // a tie goes to `a`, so each app has the enum once
        for (owner, user) in [("a", "b"), ("b", "a")] {
            let root = temp();
            let layout = two(&root);
            let (phase, job) = (format!("{owner}.Phase"), format!("{user}.Job"));
            let project = |off: bool, filters: &[&str]| {
                let filter = |member: &&str| {
                    let mut expression = json!({"text": format!("phase == {member}")});
                    if off { expression["members"] = json!({&phase: {*member: member}}); }
                    json!({"model": job, "field": null, "attribute": "x.filter", "positional": [{"$expression": expression}]})
                };
                let mut state = State {
                    enums: vec![json!({"name": "Phase", "app": owner, "native": false, "values": [{"name": "open", "value": "open"}, {"name": "late", "value": "late"}]})],
                    models: vec![json!({"name": job, "table": "job", "fields": [{"name": "phase", "column": "phase", "type": "enum", "enum": phase}], "checks": [], "relations": [], "indexes": [], "constraints": [], "triggers": [], "policies": []})],
                    attributes: filters.iter().map(filter).collect(),
                    ..State::default()
                };
                if off { state.enums[0] = json!({"name": "Phase", "app": owner, "native": false, "values": [], "check": false}); }
                Project { state, ..Project::of_lowered(&crate::ir::SchemaIr::default()).unwrap() }
            };
            let steps: [(bool, &[&str]); 8] = [
                (false, &["open"]), (true, &["open"]), (true, &["open", "late"]), (false, &["open", "late"]),
                (false, &["late"]), (true, &["late", "open"]), (true, &[]), (false, &["late"]),
            ];
            for (step, (off, filters)) in steps.into_iter().enumerate() {
                let project = project(off, filters);
                assert!(!make_in(&layout, &project, &MakeOptions::default()).unwrap().is_empty());
                let graph = layout.graph().unwrap();
                let order: Vec<_> = graph.nodes.iter().map(|n| &n.record).collect();
                assert_eq!(graph.latest_state(), project.state, "{owner}, step {step}: {order:?}");
                assert_eq!(make_in(&layout, &project, &MakeOptions::default()).unwrap().len(), 0, "{owner}, step {step}");
            }
        }
    }

    fn an_enum(app: &str, name: &str, members: &[&str]) -> Value {
        let values: Vec<Value> = members.iter().map(|m| serde_json::json!({"name": m, "value": m})).collect();
        serde_json::json!({"name": name, "app": app, "db_name": name.to_lowercase(), "storage": "text", "values": values})
    }

    fn unchecked_enum(app: &str, name: &str) -> Value {
        serde_json::json!({"name": name, "app": app, "db_name": name.to_lowercase(), "storage": "text", "values": [], "check": false})
    }

    fn a_field(name: &str, of: Option<&str>) -> Value {
        match of {
            Some(e) => serde_json::json!({"name": name, "column": format!("{name}_c"), "type": "text", "enum": e}),
            None => serde_json::json!({"name": name, "column": format!("{name}_c"), "type": "int"}),
        }
    }

    fn a_model(name: &str, fields: &[Value]) -> Value {
        let table = name.replace('.', "_").to_lowercase();
        serde_json::json!({"name": name, "table": table, "fields": fields, "relations": [], "indexes": [], "constraints": [], "triggers": [], "policies": []})
    }

    fn a_relation(name: &str, target: &str) -> Value {
        serde_json::json!({"name": name, "kind": "one", "foreign_key": true, "from": "id", "to": "id", "target": target})
    }

    /// Moves the histories to the state and gives the new files by record; the files replay to the state and a second run writes nothing.
    fn step(layout: &Layout, enums: Vec<Value>, models: Vec<Value>) -> BTreeMap<String, MigrationFile> {
        step_to(layout, State { enums, models, ..State::default() })
    }

    fn step_to(layout: &Layout, mut state: State) -> BTreeMap<String, MigrationFile> {
        for list in [&mut state.enums, &mut state.models] { list.sort_by_key(|v| logical::name_of(v).to_owned()); }
        let mut project = Project { state, ..Project::of_lowered(&crate::ir::SchemaIr::default()).unwrap() };
        project.hints.models.insert("a.Renamed".into(), "a.Other".into());
        let made = make_in(layout, &project, &MakeOptions::default()).unwrap();
        let graph = layout.graph().unwrap();
        // a split changes the order of the items, which no diff reads
        let sorted = |mut state: State| {
            for m in &mut state.models { for list in ["indexes", "constraints"] { m[list].as_array_mut().unwrap().sort_by_key(Value::to_string); } }
            state
        };
        assert_eq!(sorted(graph.latest_state()), sorted(project.state.clone()));
        // a file sees only the files that it depends on, so each one finds what its operations name
        for (at, node) in graph.nodes.iter().enumerate() {
            let before = graph.state_before(at);
            let created: BTreeSet<&str> = node.file.operations.iter().flat_map(logical_ops).filter_map(|l| match l { LOp::CreateModel { model } => Some(logical::name_of(model)), LOp::RenameModel { to, .. } => Some(to), _ => None }).collect();
            for model in node.file.operations.iter().flat_map(logical_ops).filter(|l| !matches!(l, LOp::CreateModel { .. })).filter_map(LOp::model) {
                assert!(created.contains(model) || before.models.iter().any(|m| logical::name_of(m) == model), "{} has no {model}", node.record);
            }
        }
        assert_eq!(make_in(layout, &project, &MakeOptions::default()).unwrap().len(), 0);
        made.into_iter().map(|(h, entry, file)| (layout.histories[h].record(&entry.name), file)).collect()
    }

    fn kinds(file: &MigrationFile) -> Vec<String> {
        file.operations.iter().flat_map(logical_ops).map(|l| serde_json::to_value(l).unwrap().as_object().unwrap().keys().next().unwrap().clone()).collect()
    }

    fn needs(file: &MigrationFile, app: &str) -> bool {
        file.dependencies.iter().any(|d| d.starts_with(&format!("{app}/")))
    }

    #[test]
    fn the_operations_that_need_a_moved_field_move_with_it() {
        use serde_json::json;
        let layout = two(&temp());
        let (qty, id) = (a_field("qty", None), a_field("id", None));
        step(&layout, vec![], vec![a_model("a.Job", &[id.clone(), qty.clone()]), a_model("b.Job", &[id.clone(), qty.clone()])]);
        let job = |app: &str, of: &str| {
            let mut job = a_model(&format!("{app}.Job"), &[id.clone(), qty.clone(), a_field("kind", Some(of))]);
            job["indexes"] = json!([{"columns": [{"field": "id"}, {"field": "qty"}]}, {"columns": [{"field": "id"}, {"field": "kind"}]}]);
            job["constraints"] = json!([{"kind": "check", "name": "other", "expr": "qty_c > 0"}, {"kind": "check", "name": "raw", "expr": "kind_c <> 'x'"}]);
            job
        };
        let made = step(&layout, vec![an_enum("a", "Ea", &["open"]), an_enum("b", "Eb", &["open"])], vec![job("a", "b.Eb"), job("b", "a.Ea")]);
        assert_eq!(made.len(), 3);
        let later = made.iter().find(|(name, _)| name.contains("/0003")).unwrap().1;
        assert_eq!(kinds(later), ["add_field", "add_index", "add_index", "add_constraint", "add_constraint"]);
        assert!(serde_json::to_string(&later.operations).unwrap().contains("kind_c <> 'x'"));
    }

    /// Two apps in a cycle that moves a new relation of `a.Job` to a second file of `a`; gives the kinds of the two files of `a`.
    fn split_of_a(before: (Vec<Value>, Vec<Value>), after: (Vec<Value>, Vec<Value>)) -> [Vec<String>; 2] {
        split_of(before, vec![], after)
    }

    /// The run also removes `functions`.
    fn split_of(before: (Vec<Value>, Vec<Value>), functions: Vec<Value>, after: (Vec<Value>, Vec<Value>)) -> [Vec<String>; 2] {
        let layout = two(&temp());
        let id = a_field("id", None);
        step_to(&layout, State { enums: before.0, models: before.1, functions, ..State::default() });
        let (mut enums, mut models) = after;
        enums.push(an_enum("a", "Ea", &["open"]));
        models.push(a_model("b.New", &[id, a_field("kind", Some("a.Ea"))]));
        let made = step(&layout, enums, models);
        let of_a: Vec<_> = made.iter().filter(|(name, _)| name.starts_with("a/")).map(|(_, f)| kinds(f)).collect();
        of_a.try_into().unwrap_or_else(|all| panic!("{all:?}"))
    }

    /// `model` with the relation that closes the cycle.
    fn with_new(mut model: Value) -> Value {
        model["relations"].as_array_mut().unwrap().push(a_relation("new", "b.New"));
        model
    }

    fn with_relation(mut model: Value, target: &str) -> Value {
        model["relations"] = serde_json::json!([a_relation("to", target)]);
        model
    }

    fn at_table(mut model: Value, table: &str) -> Value {
        model["table"] = table.into();
        model["mapped"] = true.into();
        model
    }

    #[test]
    fn a_removal_stays_in_the_first_file_if_no_moved_operation_needs_it() {
        let id = a_field("id", None);
        let job = a_model("a.Job", std::slice::from_ref(&id));
        let other = a_model("a.Other", &[id.clone(), a_field("old", None)]);
        let [first, later] = split_of_a(
            (vec![an_enum("a", "Unused", &["x"])], vec![job.clone(), other, a_model("a.Gone", std::slice::from_ref(&id))]),
            (vec![], vec![with_new(job), a_model("a.Other", &[id])]),
        );
        assert_eq!(first, ["create_enum", "delete_enum", "remove_field", "delete_model"]);
        assert_eq!(later, ["add_field"]);
    }

    #[test]
    fn a_removed_field_and_the_field_that_takes_its_column_stay_in_one_file() {
        let id = a_field("id", None);
        let mut neu = a_field("neu", None);
        neu["column"] = "old_c".into();
        let [first, later] = split_of_a(
            (vec![], vec![a_model("a.Job", &[id.clone(), a_field("old", None)])]),
            (vec![], vec![with_new(a_model("a.Job", &[id, neu]))]),
        );
        assert_eq!(first, ["create_enum"]);
        assert_eq!(later, ["add_field", "add_field", "remove_field"]);
    }

    #[test]
    fn a_removed_object_that_a_moved_operation_uses_moves_with_it() {
        use serde_json::json;
        let id = a_field("id", None);
        let plain = a_model("a.Job", std::slice::from_ref(&id));
        let kind = a_model("a.Job", &[id.clone(), a_field("kind", Some("a.Unused"))]);
        let mut related = plain.clone();
        related["relations"] = json!([a_relation("gone", "a.Gone")]);
        let mut to_code = a_relation("part", "a.Part");
        to_code["to"] = "code".into();
        let mut coded = plain.clone();
        coded["relations"] = json!([to_code]);
        let mut triggered = plain.clone();
        triggered["triggers"] = json!([{"name": "t", "function": "f"}]);
        let gone = a_model("a.Gone", std::slice::from_ref(&id));
        let part = |fields: &[Value]| a_model("a.Part", fields);
        let mut unique = part(&[id.clone(), a_field("code", None)]);
        unique["constraints"] = json!([{"kind": "unique", "name": "part_code", "columns": ["code"]}]);
        let function = json!({"name": "f", "body": "RETURN NEW;"});
        let [other, renamed] = ["a.Other", "a.Renamed"].map(|name| move |mut m: Value| { m["name"] = name.into(); m["table"] = "a_other".into(); m });
        let mut to_renamed = plain.clone();
        to_renamed["relations"] = json!([a_relation("part", "a.Other")]);
        to_renamed["relations"][0]["to"] = "code".into();
        let mut pair = plain.clone();
        pair["relations"] = json!([a_relation("part", "a.Part")]);
        pair["relations"][0]["to"] = json!(["id", "code"]);
        type Row = (&'static str, Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>);
        let rows: [Row; 7] = [
            ("delete_enum", vec![an_enum("a", "Unused", &["x"])], vec![], vec![kind], vec![]),
            ("delete_function", vec![], vec![function], vec![triggered], vec![]),
            ("delete_model", vec![], vec![], vec![related, gone], vec![]),
            ("remove_field", vec![], vec![], vec![coded.clone(), part(&[id.clone(), a_field("code", None)])], vec![part(std::slice::from_ref(&id))]),
            ("remove_constraint", vec![], vec![], vec![coded, unique], vec![part(&[id.clone(), a_field("code", None)])]),
            ("remove_field", vec![], vec![], vec![pair, part(&[id.clone(), a_field("code", None)])], vec![part(std::slice::from_ref(&id))]),
            ("remove_field", vec![], vec![], vec![to_renamed, other(part(&[id.clone(), a_field("code", None)]))], vec![renamed(part(std::slice::from_ref(&id)))]),
        ];
        for (kind, enums, functions, models, rest) in rows {
            let [first, later] = split_of((enums, models), functions, (vec![], [vec![with_new(plain.clone())], rest].concat()));
            assert!(first.iter().all(|k| k == "create_enum" || k == "rename_model"), "{kind}: {first:?}");
            assert!(later.iter().any(|k| k == kind), "{kind}: {later:?}");
        }
        // the moved operations are on a renamed model
        let kind = other(a_model("a.Other", &[id.clone(), a_field("kind", Some("a.Unused"))]));
        let [first, later] = split_of_a((vec![an_enum("a", "Unused", &["x"])], vec![kind]), (vec![], vec![with_new(renamed(plain))]));
        assert_eq!(first, ["rename_model", "create_enum"]);
        assert_eq!(later, ["add_field", "delete_enum", "remove_field"]);
    }

    #[test]
    fn a_split_new_model_stays_with_the_new_models_that_point_to_it() {
        use serde_json::json;
        let id = a_field("id", None);
        let model = |name: &str, targets: &[&str]| {
            let mut m = a_model(name, std::slice::from_ref(&id));
            m["relations"] = json!(targets.iter().enumerate().map(|(n, t)| a_relation(&format!("to{n}"), t)).collect::<Vec<_>>());
            m
        };
        let layout = two(&temp());
        // each model points to the other app and to itself, and a third model of each app points to it
        let made = step(&layout, vec![], vec![
            model("a.A", &["b.B", "a.A"]), model("a.A2", &["a.A"]),
            model("b.B", &["b.B", "a.A"]), model("b.B2", &["b.B"]),
        ]);
        let made: Vec<_> = made.values().map(kinds).collect();
        assert_eq!(made, [vec!["create_model", "create_model"], vec!["create_model", "create_model"], vec!["add_field"]]);
    }

    #[test]
    fn a_new_foreign_key_follows_the_moved_changes_of_its_target() {
        use serde_json::json;
        let id = a_field("id", None);
        let kind = |name: &str| a_model(name, &[id.clone(), a_field("kind", Some("a.Ea"))]);
        let mut coded = kind("b.Job");
        coded["fields"].as_array_mut().unwrap().push(a_field("code", None));
        coded["constraints"] = json!([{"kind": "unique", "name": "job_code", "columns": ["code"]}]);
        let layout = two(&temp());
        step(&layout, vec![an_enum("a", "Ea", &["open"])], vec![kind("b.Job")]);
        let mut new = with_relation(a_model("b.New", std::slice::from_ref(&id)), "b.Job");
        new["relations"][0]["to"] = "code".into();
        let needs_new = with_relation(a_model("a.Needs", std::slice::from_ref(&id)), "b.New");
        // `b.Job` waits for the enum, `b.New` for `b.Job` and `a.Needs` for `b.New`, so the file of `b` cannot split
        let made = step(&layout, vec![an_enum("a", "Ea", &["open", "done"])], vec![coded, new, needs_new]);
        let of = |app: &str| made.iter().filter(|(name, _)| name.starts_with(app)).map(|(_, f)| kinds(f)).collect::<Vec<_>>();
        assert_eq!(of("a/"), [vec!["alter_enum", "create_model"], vec!["add_field"]]);
        assert_eq!(of("b/"), [["add_field", "add_constraint", "create_model"]]);
    }

    #[test]
    fn a_removed_extension_waits_for_the_last_file_of_the_project() {
        use serde_json::json;
        let layout = two(&temp());
        let id = a_field("id", None);
        let job = a_model("Job", &[id.clone(), a_field("x", None)]);
        step_to(&layout, State { models: vec![job], extensions: vec![json!({"name": "citext"})], ..State::default() });
        let models = vec![with_new(a_model("Job", std::slice::from_ref(&id))), a_model("b.New", &[id, a_field("kind", Some("Ep"))])];
        let mut kind = an_enum("", "Ep", &["open"]);
        kind.as_object_mut().unwrap().remove("app");
        let made = step(&layout, vec![kind], models);
        let of_project: Vec<_> = made.iter().filter(|(name, _)| !name.contains("b/")).map(|(_, f)| kinds(f)).collect();
        assert_eq!(of_project, [vec!["create_enum"], vec!["add_field", "drop_extension", "remove_field"]]);
    }

    #[test]
    fn a_new_or_renamed_model_that_another_app_needs_stays_in_the_first_file() {
        let id = a_field("id", None);
        for name in ["a.Fresh", "a.Renamed"] {
            let layout = two(&temp());
            step(&layout, vec![], vec![a_model("a.Other", std::slice::from_ref(&id))]);
            let mut new = a_model("b.New", std::slice::from_ref(&id));
            new["relations"] = serde_json::json!([a_relation("back", name)]);
            let mut model = with_new(a_model(name, std::slice::from_ref(&id)));
            model["table"] = "a_other".into();
            let made = step(&layout, vec![], vec![model, new]);
            assert_eq!(made.values().map(kinds).filter(|k| k == &["add_field"]).count(), 1, "{name}");
            assert_eq!(made.len(), 3, "{name}");
        }
    }

    #[test]
    fn the_partitions_of_a_moved_model_move_with_it() {
        use serde_json::json;
        let layout = two(&temp());
        let id = a_field("id", None);
        let mut job = a_model("a.Job", std::slice::from_ref(&id));
        job["indexes"] = json!([{"name": "ix", "columns": [{"field": "id"}]}]);
        step(&layout, vec![], vec![job]);
        let mut fresh = a_model("a.Fresh", std::slice::from_ref(&id));
        fresh["indexes"] = json!([{"name": "ix", "columns": [{"field": "id"}]}]);
        let models = vec![with_new(a_model("a.Job", std::slice::from_ref(&id))), fresh, a_model("b.New", &[id, a_field("kind", Some("a.Ea"))])];
        let residue = BTreeMap::from([(logical::partitions_key("a.Fresh"), json!([{"of": "a.Fresh", "objects": {"name": "a.Part"}}]))]);
        let made = step_to(&layout, State { enums: vec![an_enum("a", "Ea", &["open"])], models, residue, ..State::default() });
        let of_a: Vec<_> = made.iter().filter(|(name, _)| name.starts_with("a/")).map(|(_, f)| kinds(f)).collect();
        assert_eq!(of_a[0], ["create_enum"]);
        assert!(of_a[1].iter().any(|k| k == "set_extension_state"), "{of_a:?}");
    }

    #[test]
    fn the_operations_that_free_and_take_a_name_stay_in_one_file() {
        use serde_json::json;
        let model = |name: &str| a_model(name, &[a_field("id", None)]);
        let indexed = |mut m: Value, name: &str| { m["indexes"] = json!([{"name": name, "columns": [{"field": "id"}]}]); m };
        let unique = |mut m: Value, name: &str| { m["constraints"] = json!([{"kind": "unique", "name": name, "columns": ["id"]}]); m };
        let to = |mut m: Value, target: &str| { m["relations"] = json!([a_relation("to", target)]); m };
        let related = |m: Value| to(m, "a.Gone");
        let an_enum_at = |name: &str, db_name: &str| { let mut e = an_enum("a", name, &["x"]); e["db_name"] = db_name.into(); e };
        let (job, other, gone) = (model("a.Job"), model("a.Other"), model("a.Gone"));
        let of_unused = a_model("a.Job", &[a_field("id", None), a_field("kind", Some("a.Unused"))]);
        let of_taker = a_model("a.Fresh", &[a_field("id", None), a_field("kind", Some("a.Taker"))]);
        // `a.Job` changes in the second file and frees the name; the operation that takes it is on another object
        type State = (Vec<Value>, Vec<Value>);
        let rows: [(&str, State, State, &[&str]); 14] = [
            ("table of a new model", (vec![], vec![related(job.clone()), gone.clone()]), (vec![], vec![at_table(model("a.Fresh"), "a_gone")]), &["create_model"]),
            ("table of an old model", (vec![], vec![related(job.clone()), gone.clone(), other.clone()]), (vec![], vec![at_table(other.clone(), "a_gone")]), &["alter_model"]),
            ("table of a renamed model", (vec![], vec![related(job.clone()), gone.clone(), other.clone()]), (vec![], vec![at_table(indexed(model("a.Renamed"), "ix"), "a_gone")]), &["rename_model", "add_index"]),
            ("index", (vec![], vec![indexed(job.clone(), "ix"), other.clone()]), (vec![], vec![indexed(other.clone(), "ix")]), &["add_index"]),
            ("renamed index", (vec![], vec![indexed(job.clone(), "ix"), indexed(other.clone(), "iy")]), (vec![], vec![indexed(other.clone(), "ix")]), &["rename_index"]),
            ("index of a deleted model", (vec![], vec![related(job.clone()), indexed(gone.clone(), "ix"), other.clone()]), (vec![], vec![indexed(other, "ix")]), &["add_index"]),
            ("index of a new model", (vec![], vec![indexed(job.clone(), "ix")]), (vec![], vec![indexed(model("a.Fresh"), "ix")]), &["create_model"]),
            ("constraint", (vec![], vec![unique(job.clone(), "uq"), model("a.Other")]), (vec![], vec![unique(model("a.Other"), "uq")]), &["add_constraint"]),
            ("renamed constraint", (vec![], vec![unique(job.clone(), "uq"), unique(model("a.Other"), "ur")]), (vec![], vec![unique(model("a.Other"), "uq")]), &["rename_constraint"]),
            ("constraint of a new model", (vec![], vec![unique(job.clone(), "uq")]), (vec![], vec![unique(model("a.Fresh"), "uq")]), &["create_model"]),
            ("relation to the new model", (vec![], vec![related(job.clone()), gone.clone(), model("a.User")]), (vec![], vec![at_table(model("a.Fresh"), "a_gone"), to(model("a.User"), "a.Fresh")]), &["create_model"]),
            ("relation to the renamed model", (vec![], vec![related(job.clone()), gone.clone(), model("a.Other"), model("a.User")]), (vec![], vec![at_table(model("a.Renamed"), "a_gone"), to(model("a.User"), "a.Renamed")]), &["rename_model"]),
            ("new enum", (vec![an_enum("a", "Unused", &["x"])], vec![of_unused.clone()]), (vec![an_enum_at("Taker", "unused")], vec![of_taker]), &["create_enum", "create_model"]),
            ("old enum", (vec![an_enum("a", "Unused", &["x"]), an_enum("a", "Taker", &["x"])], vec![of_unused]), (vec![an_enum_at("Taker", "unused")], vec![]), &["alter_enum"]),
        ];
        for (name, before, (enums, models), takers) in rows {
            let [first, later] = split_of_a(before, (enums, [vec![with_new(job.clone())], models].concat()));
            assert_eq!(first, ["create_enum"], "{name}");
            assert!(takers.iter().all(|k| later.iter().any(|l| l == k)), "{name}: {later:?}");
        }
    }

    #[test]
    fn a_file_waits_for_the_check_flag_of_an_enum_only_if_an_expression_names_a_member() {
        use serde_json::json;
        for (text, waits) in [("qty > 0", false), ("kind == open", true)] {
            let layout = two(&temp());
            let fields = [a_field("id", None), a_field("qty", None)];
            step(&layout, vec![an_enum("a", "Ea", &["open", "late"])], vec![a_model("b.Job", &fields)]);
            let mut job = a_model("b.Job", &fields);
            let mut expression = json!({"text": text});
            if waits { expression["members"] = json!({"a.Ea": {"open": "open"}}); }
            job["indexes"] = json!([{"columns": [{"field": "qty"}], "where": {"$expression": expression}}]);
            let made = step(&layout, vec![unchecked_enum("a", "Ea")], vec![job]);
            assert_eq!(made.iter().filter(|(name, _)| name.starts_with("b/")).map(|(_, f)| needs(f, "a")).collect::<Vec<_>>(), [waits], "{text}");
        }
    }

    #[test]
    fn a_changed_enum_waits_for_each_table_with_a_column_of_it_and_a_later_change_of_the_table_waits_for_the_enum() {
        let layout = two(&temp());
        let fields = [a_field("id", None), a_field("kind", Some("a.Ea"))];
        step(&layout, vec![an_enum("a", "Ea", &["open"])], vec![a_model("b.Job", &fields)]);
        let made = step(&layout, vec![an_enum("a", "Ea", &["open", "late"])], vec![a_model("b.Job", &fields)]);
        assert_eq!(made.len(), 1);
        assert!(made.values().all(|f| needs(f, "b")));
        // a rebuild of the table writes its `CHECK` again
        let more = [fields[0].clone(), fields[1].clone(), a_field("qty", None)];
        let made = step(&layout, vec![an_enum("a", "Ea", &["open", "late"])], vec![a_model("b.Job", &more)]);
        assert!(made.values().all(|f| f.dependencies.iter().any(|d| d.starts_with("a/0002"))));
    }

    #[test]
    fn a_file_waits_for_the_later_file_that_creates_its_object() {
        let root = temp();
        let mut layout = two(&root);
        layout.histories.push(History { name: "c".into(), dir: root.join("c"), labels: vec!["c".into()], shipped: false, project: false });
        let job = |app: &str, of: &str| a_model(&format!("{app}.Job"), &[a_field("id", None), a_field("kind", Some(of))]);
        let mut user = a_model("c.User", &[a_field("id", None)]);
        user["relations"] = serde_json::json!([a_relation("ja", "a.Job"), a_relation("jb", "b.Job")]);
        let made = step(&layout, vec![an_enum("a", "Ea", &["open"]), an_enum("b", "Eb", &["open"])], vec![job("a", "b.Eb"), job("b", "a.Ea"), user]);
        let later = made.keys().find(|name| name.contains("/0002")).unwrap();
        let of_c = made.iter().find(|(name, _)| name.starts_with("c/")).unwrap().1;
        assert!(of_c.dependencies.contains(later), "{:?}", of_c.dependencies);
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
