//! Writes of inline rows.
//!
//! An inline with `save: with_parent` sends its rows in the body of the parent write, as one change set:
//! `inlines: {name: {create: [{set, inlines}], update: [{key, set, loaded, inlines}], delete: [key | {key, loaded}]}}`.
//! A row of any change set may carry `inlines` for its own child nodes: the children hang in the entry of the parent row, with no temporary ids.
//! An `update` entry with an empty `set` writes no row: it only holds the children. A `delete` entry takes the stored rows below it with it.
//! `check` reads and locks every stored row at every level, in a row scope pinned to its stored parent row, so a key under the wrong parent is a 404.
//! It applies the permissions, the caps and the page rules, and refuses the whole write when one row fails.
//! The locks go in this order: the page row, then depth first in the order of the tree; below one parent row, the rows of one node in the order of their encoded keys.
//! `apply` runs the checked rows in the transaction of the parent: per node the deletes (a row below the deleted row first), then the updates, then the creates;
//! the children of a row follow the row. `Changes::json` goes to the service of the parent, as a tree: a service writes the rows itself, and `locate` reads the key of its errors.
//! An inline with `save: row` has its own routes: the child page writes one row, inside the pins of the parent.
//!
//! A problem of a row has the path of the row: `tiers[7].rewards[+1].percent`. `[<key>]` is a stored row, `[+<i>]` the i-th created row of the node under its parent row.

#![allow(clippy::result_large_err)]

use std::collections::HashSet;

use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Extension;
use serde_json::{json, Map, Value};

use crate::key;
use crate::hostwrite::{by_field, key_object};
use crate::list::{self, RowScope};
use crate::permissions::Op;
use crate::server::{authorize, child_rows, deny, error_response, segment, reach, reject, Reach, Shared, State_, User};
use crate::site::{Column, Inline, InlineSave, MAX_INLINE_MAX, MAX_TREE_ROWS, Resource};
use crate::write::{self, Call, Pin, Problems, Root};

/// A boxed future: the walk of the tree calls itself, so its functions cannot be plain `async fn`.
type Later<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// Why a change set stops: a reply to send after a rollback, or a refusal to audit.
pub(crate) enum Fail {
    Reply(Response),
    Deny { resource: String, changes: Value },
}

struct Created {
    /// The bracket path of the row: `tiers[+0]`.
    path: String,
    set: Map<String, Value>,
    values: Vec<(String, sea_query::Value)>,
    /// The new rows below this row: creates only.
    below: Vec<Part>,
}

struct Updated {
    path: String,
    raw: String,
    key: Vec<Value>,
    set: Map<String, Value>,
    loaded: Map<String, Value>,
    changed: Vec<(String, sea_query::Value, Value)>,
    before: Vec<Value>,
    below: Vec<Part>,
}

struct Deleted {
    path: String,
    raw: String,
    key: Vec<Value>,
    before: Vec<Value>,
    /// The stored rows below this row, by node: they go first.
    below: Vec<Doomed>,
}

/// The stored rows of one node below a row that the request deletes.
struct Doomed {
    inline: Inline,
    audit: String,
    /// The columns and values that tie the stored rows to the deleted parent row.
    pins: Vec<(Column, Value)>,
    rows: RowScope,
    items: Vec<Deleted>,
}

struct Part {
    inline: Inline,
    /// The name of the node in the audit rows: `Offer.tiers.rewards`.
    audit: String,
    /// The child columns and the values that tie the rows to the parent. Empty while the parent is new.
    pins: Vec<(Column, Value)>,
    /// The row scope of the inline with the pins: what an update or delete may reach.
    rows: RowScope,
    creates: Vec<Created>,
    updates: Vec<Updated>,
    deletes: Vec<Deleted>,
}

impl Part {
    fn has_entries(&self) -> bool {
        !(self.creates.is_empty() && self.updates.is_empty() && self.deletes.is_empty())
    }
}

/// The checked rows of the inlines of one parent write.
pub(crate) struct Changes {
    parts: Vec<Part>,
}

impl Changes {
    pub(crate) fn is_empty(&self) -> bool {
        self.parts.iter().all(|p| !p.has_entries())
    }

    /// The change set as the service of the parent gets it, by inline name: see `node_json`.
    pub(crate) fn json(&self) -> Value {
        parts_json(&self.parts)
    }
}

/// One node as the service gets it: values by field name, keys as objects, the stored values before the change.
/// `model` names the child model; `pin` pairs each child field with the parent field and its value (null while the parent is new).
/// Each row has its bracket `path` and the `inlines` of its own children in the same shape; a stored row below a deleted row is a `delete` entry.
fn node_json(inline: &Inline, pins: &[(Column, Value)], create: Vec<Value>, update: Vec<Value>, delete: Vec<Value>) -> Value {
    let pin: Vec<Value> = inline.child_to.iter().zip(&inline.parent_from).enumerate().map(|(i, (c, f))| json!({"child": c.field, "parent": f.field, "value": pins.get(i).map(|(_, v)| v)})).collect();
    json!({"model": inline.resource.name, "pin": pin, "create": create, "update": update, "delete": delete})
}

fn parts_json(parts: &[Part]) -> Value {
    let mut out = Map::new();
    for p in parts {
        let child = &p.inline.resource;
        let create = p.creates.iter().map(|r| json!({"path": r.path, "set": by_field(child, &r.set), "inlines": parts_json(&r.below)})).collect();
        let update = p.updates.iter().map(|r| json!({"path": r.path, "key": key_object(child, &r.key), "set": by_field(child, &r.set), "loaded": by_field(child, &r.loaded), "before": before(child, &r.before), "inlines": parts_json(&r.below)})).collect();
        let delete = p.deletes.iter().map(|r| delete_json(child, r)).collect();
        out.insert(p.inline.name.clone(), node_json(&p.inline, &p.pins, create, update, delete));
    }
    Value::Object(out)
}

fn delete_json(child: &Resource, r: &Deleted) -> Value {
    let below: Map<String, Value> = r.below.iter().map(|d| (d.inline.name.clone(), node_json(&d.inline, &d.pins, Vec::new(), Vec::new(), d.items.iter().map(|i| delete_json(&d.inline.resource, i)).collect()))).collect();
    json!({"path": r.path, "key": key_object(child, &r.key), "before": before(child, &r.before), "inlines": below})
}

fn before(r: &Resource, cells: &[Value]) -> Value {
    Value::Object(r.detail.iter().zip(cells).map(|(d, v)| (d.field.clone(), v.clone())).collect())
}

fn bad(message: impl AsRef<str>) -> Fail {
    Fail::Reply(reject(StatusCode::BAD_REQUEST, "BadRequest", message.as_ref()))
}

fn items<'v>(spec: &'v Map<String, Value>, what: &str) -> Result<&'v [Value], Fail> {
    match spec.get(what) {
        None => Ok(&[]),
        Some(Value::Array(a)) if a.len() <= MAX_INLINE_MAX => Ok(a),
        Some(Value::Array(_)) => Err(bad(format!("\"{what}\" holds at most {MAX_INLINE_MAX} rows"))),
        Some(_) => Err(bad(format!("\"{what}\" is a list"))),
    }
}

fn pins_of(inline: &Inline, values: Vec<Value>) -> Vec<(Column, Value)> {
    inline.child_to.iter().cloned().zip(values).collect()
}

/// The inlines on the way from `page` down by node names: what the permission names of a node read.
fn node_path<'p>(page: &'p Resource, names: &[String]) -> Option<Vec<&'p Inline>> {
    let (mut at, mut out) = (page, Vec::new());
    for n in names {
        let inline = at.inlines.iter().find(|i| &i.name == n)?;
        out.push(inline);
        at = &inline.resource;
    }
    Some(out)
}

/// The values of the parent columns of `inline` in the cells of a row of `owner`: what pins the rows below it.
fn row_values(c: &Call<'_>, owner: &Resource, inline: &Inline, cells: &[Value]) -> Result<Vec<Value>, Response> {
    let mut values = Vec::new();
    for from in &inline.parent_from {
        let Some(at) = owner.detail.iter().position(|d| d.field == from.field && d.path.is_empty()) else {
            return Err(write::server_error(&c.meta, &format!("the page {:?} shows no field {:?} for the inline {:?}", owner.name, from.field, inline.name)));
        };
        values.push(cells[at].clone());
    }
    Ok(values)
}

/// The key values of a stored row of a change set, with its encoded key text.
/// The text, not the text that the client sent, is the path, the order of the locks and the "twice" check: `"01"` and `"1"` are one row.
fn stored_key(child: &Resource, name: &str, raw: &str, seen: &mut HashSet<String>) -> Result<(String, Vec<Value>), Fail> {
    let (_, key) = write::decode_key(child, raw).map_err(bad)?;
    let text = key::encode(&key);
    if !seen.insert(text.clone()) {
        return Err(bad(format!("{name:?}: the row {text:?} is in the change set twice")));
    }
    Ok((text, key))
}

/// The shape of the whole change set, before any read: names, lists, the rules for new and deleted rows, the size of the request.
fn scan(owner: &Resource, sets: Option<&Value>, new: Option<&str>, count: &mut usize) -> Result<(), Fail> {
    let Some(sets) = sets else { return Ok(()) };
    let Value::Object(sets) = sets else { return Err(bad("\"inlines\" is an object")) };
    for (name, spec) in sets {
        let Some(inline) = owner.inlines.iter().find(|i| &i.name == name) else { return Err(bad(format!("no inline {name:?}"))) };
        if inline.save != InlineSave::WithParent {
            return Err(bad(format!("the inline {name:?} saves by row")));
        }
        let Value::Object(spec) = spec else { return Err(bad(format!("the change set of {name:?} is an object"))) };
        if let Some(k) = spec.keys().find(|k| !matches!(k.as_str(), "create" | "update" | "delete")) {
            return Err(bad(format!("{name:?}: unknown key {k:?}")));
        }
        let (create, update, delete) = (items(spec, "create")?, items(spec, "update")?, items(spec, "delete")?);
        if let Some(what) = new.filter(|_| !update.is_empty() || !delete.is_empty()) {
            return Err(bad(format!("{name:?}: a new {what} has only new rows")));
        }
        *count += create.len() + update.len() + delete.len();
        if *count > MAX_TREE_ROWS {
            return Err(bad(format!("a change set holds at most {MAX_TREE_ROWS} rows")));
        }
        for item in create {
            scan(&inline.resource, item.get("inlines"), Some("row"), count)?;
        }
        for item in update {
            scan(&inline.resource, item.get("inlines"), None, count)?;
        }
        if delete.iter().any(|item| item.get("inlines").is_some()) {
            return Err(bad(format!("{name:?}: a deleted row cannot carry \"inlines\"")));
        }
    }
    Ok(())
}

/// Where the rows of a node hang.
#[derive(Clone, Copy)]
enum Parent<'p> {
    /// A row that this request creates: no stored child row.
    New,
    /// The record of the write, by key, in its row scope.
    Page(&'p [Value], &'p RowScope),
    /// A stored row of a node, by its locked cells.
    Row(&'p [Value]),
}

/// One walk over the change set: the call, the page that owns the permission names, the problems and the conflicts found so far.
struct Walk<'w, 'a> {
    s: &'w State_,
    c: &'w Call<'a>,
    /// The page that holds the permission names, and the nodes from it down to the resource of the call (a row inline route starts below the page).
    page: &'w Resource,
    above: &'w [String],
    problems: &'w mut Problems,
    conflicts: Map<String, Value>,
}

impl<'w, 'a> Walk<'w, 'a> {
    fn audit(&self, names: &[String]) -> String {
        let mut path = vec![self.page.name.clone()];
        path.extend(self.above.iter().chain(names).cloned());
        path.join(".")
    }

    /// May the user run `op` on the rows of this node: the inline flags, the page, the permission names and the write state of the model.
    fn gate(&self, names: &[String], inline: &Inline, op: Op) -> Result<(), Fail> {
        let (site, child) = (&self.s.site, &inline.resource);
        if op == Op::Delete && !inline.delete {
            return Err(Fail::Reply(reject(StatusCode::FORBIDDEN, "Forbidden", &format!("the inline {:?} does not delete rows", inline.name))));
        }
        if !child.allow.contains(&op) {
            return Err(Fail::Deny { resource: child.name.clone(), changes: json!({"reason": "allow"}) });
        }
        let full: Vec<String> = self.above.iter().chain(names).cloned().collect();
        let Some(path) = node_path(self.page, &full) else { return Err(bad(format!("no inline {:?}", inline.name))) };
        if !site.inline_allows(&self.c.grants, self.page, &path, op) {
            return Err(Fail::Deny { resource: child.name.clone(), changes: json!({"needs": site.inline_requires(self.page, &path, op)}) });
        }
        if let Some(reason) = write::write_reason(&site.schema, child, op) {
            return Err(Fail::Reply(reject(StatusCode::FORBIDDEN, "ReadOnly", &reason)));
        }
        Ok(())
    }

    /// The problems of one row, under its path: field messages by field, the others by row and in the form with the label of the node.
    fn row_problems(&mut self, path: &str, inline: &Inline, mut sub: Problems) {
        for (field, messages) in std::mem::take(&mut sub.fields) {
            self.problems.fields.entry(format!("{path}.{field}")).or_default().extend(messages);
        }
        self.row_messages(path, &inline.label, sub.form);
    }

    /// The nodes of `owner` that the change set names, in the order of the config, each as a checked part.
    /// `names` is the way to `owner`; `prefix` is the path of the parent row with a dot, or empty.
    fn children<'x>(&'x mut self, owner: &'x Resource, names: &'x [String], prefix: &'x str, sets: Option<&'x Value>, parent: Parent<'x>) -> Later<'x, Result<Vec<Part>, Fail>> {
        Box::pin(async move {
            let mut out = Vec::new();
            let Some(Value::Object(sets)) = sets else { return Ok(out) };
            for inline in &owner.inlines {
                let Some(Value::Object(spec)) = sets.get(&inline.name) else { continue };
                let mut at = names.to_vec();
                at.push(inline.name.clone());
                let part = self.node(owner, &at, prefix, inline, spec, parent).await?;
                if names.is_empty() || part.has_entries() {
                    out.push(part);
                }
            }
            Ok(out)
        })
    }

    /// One node below one parent row: permissions, the pins from the parent, the cap, then the new rows, then the stored rows in key order.
    fn node<'x>(&'x mut self, owner: &'x Resource, names: &'x [String], prefix: &'x str, inline: &'x Inline, spec: &'x Map<String, Value>, parent: Parent<'x>) -> Later<'x, Result<Part, Fail>> {
        Box::pin(async move {
            let (s, c) = (self.s, self.c);
            let site = &s.site;
            let (name, child) = (&inline.name, &inline.resource);
            let (create, update, delete) = (items(spec, "create")?, items(spec, "update")?, items(spec, "delete")?);
            for (op, count) in [(Op::Create, create.len()), (Op::Update, update.len()), (Op::Delete, delete.len())] {
                if count > 0 {
                    self.gate(names, inline, op)?;
                }
            }
            let unpinned = child_rows(s, child, &c.user, &c.scope).await.map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?;
            let (pins, rows) = match parent {
                Parent::New => (Vec::new(), unpinned.clone()),
                Parent::Page(key, parent_rows) => {
                    let related = site.inline_related(inline);
                    let values = match list::parent_values(site, owner, &related, c.scope.executor(), s.target, key, parent_rows).await {
                        Ok(Some(v)) => v,
                        Ok(None) => return Err(Fail::Reply(reject(StatusCode::NOT_FOUND, "NotFound", "no such record"))),
                        Err(e) => return Err(Fail::Reply(write::list_failure(&c.meta, e))),
                    };
                    let pins = pins_of(inline, values);
                    let rows = list::pin_scope(&unpinned, &pins).map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?;
                    (pins, rows)
                }
                Parent::Row(cells) => {
                    let pins = pins_of(inline, row_values(c, owner, inline, cells).map_err(Fail::Reply)?);
                    let rows = list::pin_scope(&unpinned, &pins).map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?;
                    (pins, rows)
                }
            };
            let pin_labels: Vec<&String> = inline.child_to.iter().map(|col| &col.label).collect();
            let mut part = Part { inline: inline.clone(), audit: self.audit(names), pins: pins.clone(), rows, creates: Vec::new(), updates: Vec::new(), deletes: Vec::new() };

            if !create.is_empty() {
                let existing = if pins.is_empty() {
                    0
                } else {
                    list::read_pinned(site, child, c.scope.executor(), s.target, s.viewer(), &pins, &unpinned, MAX_INLINE_MAX + 1, false).await.map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?.len()
                };
                if (existing + create.len()).saturating_sub(delete.len()) > inline.max {
                    let message = format!("{} holds at most {} rows.", inline.label, inline.max);
                    // Below the page the full node is a row: the message also goes to that row, so the form shows which one.
                    if let Some(parent_row) = prefix.strip_suffix('.') {
                        self.problems.rows.entry(parent_row.to_owned()).or_default().push(message.clone());
                    }
                    self.problems.form.push(message);
                }
            }
            let model = site.schema.model(child.model);
            for (i, item) in create.iter().enumerate() {
                let Some(set) = item.get("set").and_then(Value::as_object) else { return Err(bad(format!("{name:?}: a new row needs a \"set\" object"))) };
                let path = format!("{prefix}{name}[+{i}]");
                let mut sub = Problems::default();
                let values = write::convert_set(site, child, set, false, &mut sub);
                for label in pin_labels.iter().filter(|l| set.contains_key(**l)) {
                    sub.field(label, "The parent sets this field.");
                }
                for col in child.detail.iter().filter(|col| write::writable(col) && !pin_labels.contains(&&col.label)) {
                    if let Ok(f) = model.field(&col.field) {
                        if !f.nullable && !write::has_default(f) && !set.contains_key(&col.label) {
                            sub.field(&col.label, "This field is required.");
                        }
                    }
                }
                if sub.is_empty() {
                    write::check_picks(s, c, child, set, None, &mut sub).await.map_err(Fail::Reply)?;
                }
                self.row_problems(&path, inline, sub);
                let below = self.children(child, names, &format!("{path}."), item.get("inlines"), Parent::New).await?;
                part.creates.push(Created { path, set: set.clone(), values, below });
            }

            let guards = write::guard_labels(model, &child.detail);
            // The stored rows of one node: one list in the order of the encoded keys, the order of the row locks.
            let mut stored: Vec<(String, Vec<Value>, &Value, bool)> = Vec::new();
            let mut seen = HashSet::new();
            for item in update {
                let Some(raw) = item.get("key").and_then(Value::as_str) else { return Err(bad(format!("{name:?}: an updated row needs a \"key\""))) };
                let (raw, key) = stored_key(child, name, raw, &mut seen)?;
                stored.push((raw, key, item, false));
            }
            for item in delete {
                let raw = match item {
                    Value::String(raw) => raw.as_str(),
                    Value::Object(o) => match o.get("key").and_then(Value::as_str) {
                        Some(raw) => raw,
                        None => return Err(bad(format!("{name:?}: a deleted row needs a \"key\""))),
                    },
                    _ => return Err(bad(format!("{name:?}: a deleted row is a key"))),
                };
                let (raw, key) = stored_key(child, name, raw, &mut seen)?;
                stored.push((raw, key, item, true));
            }
            stored.sort_by(|a, b| a.0.cmp(&b.0));

            for (raw, key, item, is_delete) in stored {
                let path = format!("{prefix}{name}[{raw}]");
                if is_delete {
                    let loaded = item.get("loaded").and_then(Value::as_object).cloned().unwrap_or_default();
                    let record = fetch(s, c, child, &key, &part.rows, true).await?;
                    if record.flags.get("delete") == Some(&Value::Bool(false)) {
                        return Err(Fail::Deny { resource: child.name.clone(), changes: json!({"reason": "can", "rule": "delete"}) });
                    }
                    let fields: Vec<String> = loaded.keys().cloned().collect();
                    for (field, v) in write::conflicts(site, child, &record.cells, &loaded, &fields) {
                        self.conflicts.insert(format!("{path}.{field}"), v);
                    }
                    let below = self.doomed(child, names, &path, &inline.label, &record.cells).await?;
                    part.deletes.push(Deleted { path, raw, key, before: record.cells, below });
                    continue;
                }
                let has_children = item.get("inlines").is_some();
                let set = match item.get("set") {
                    Some(Value::Object(set)) => set.clone(),
                    None if has_children => Map::new(),
                    _ => return Err(bad(format!("{name:?}: an updated row needs a \"set\" object"))),
                };
                let loaded = item.get("loaded").and_then(Value::as_object).cloned().unwrap_or_default();
                // A row with no `set` is not written: it has no guard to compare.
                let own_guards: &[String] = if set.is_empty() { &[] } else { &guards };
                if let Some(g) = own_guards.iter().find(|g| !loaded.contains_key(*g)) {
                    return Err(bad(format!("{name:?}: \"loaded\" needs the guard field {g:?}")));
                }
                if let Some(n) = set.keys().find(|n| !loaded.contains_key(*n) && child.detail.iter().any(|d| &d.label == *n && write::writable(d))) {
                    return Err(bad(format!("{name:?}: \"loaded\" needs the value of {n:?}")));
                }
                let record = fetch(s, c, child, &key, &part.rows, true).await?;
                if record.flags.get("change") == Some(&Value::Bool(false)) {
                    return Err(Fail::Deny { resource: child.name.clone(), changes: json!({"reason": "can", "rule": "change"}) });
                }
                let mut compared: Vec<String> = set.keys().cloned().collect();
                compared.extend(own_guards.iter().cloned());
                for (field, v) in write::conflicts(site, child, &record.cells, &loaded, &compared) {
                    self.conflicts.insert(format!("{path}.{field}"), v);
                }
                let mut sub = Problems::default();
                let values = write::convert_set(site, child, &set, true, &mut sub);
                for label in pin_labels.iter().filter(|l| set.contains_key(**l)) {
                    sub.field(label, "The parent sets this field.");
                }
                let changed = write::changed_values(site, child, values, &record.cells);
                if sub.is_empty() {
                    let names: Vec<String> = changed.iter().map(|(n, _, _)| n.clone()).collect();
                    write::check_picks(s, c, child, &set, Some(&names), &mut sub).await.map_err(Fail::Reply)?;
                }
                self.row_problems(&path, inline, sub);
                let below = self.children(child, names, &format!("{path}."), item.get("inlines"), Parent::Row(&record.cells)).await?;
                part.updates.push(Updated { path, raw, key, set, loaded, changed, before: record.cells, below });
            }
            Ok(part)
        })
    }

    /// The stored rows below a row that the request deletes, node by node, each locked and checked for `delete`.
    /// `owner` is the node of the deleted row, `path` its path, `label` the label of its node.
    fn doomed<'x>(&'x mut self, owner: &'x Resource, names: &'x [String], path: &'x str, label: &'x str, cells: &'x [Value]) -> Later<'x, Result<Vec<Doomed>, Fail>> {
        Box::pin(async move {
            let (s, c) = (self.s, self.c);
            let site = &s.site;
            let mut out = Vec::new();
            for inline in &owner.inlines {
                let child = &inline.resource;
                let pins = pins_of(inline, row_values(c, owner, inline, cells).map_err(Fail::Reply)?);
                let unpinned = child_rows(s, child, &c.user, &c.scope).await.map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?;
                let rows = list::pin_scope(&unpinned, &pins).map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?;
                let found = list::read_pinned(site, child, c.scope.executor(), s.target, s.viewer(), &pins, &unpinned, inline.max + 1, true).await.map_err(|e| Fail::Reply(write::list_failure(&c.meta, e)))?;
                if found.is_empty() {
                    continue;
                }
                let mut at = names.to_vec();
                at.push(inline.name.clone());
                self.gate(&at, inline, Op::Delete)?;
                if found.len() > inline.max {
                    self.row_messages(path, label, vec![format!("holds more than {} {}: delete them on their page first", inline.max, inline.label)]);
                    continue;
                }
                let mut items = Vec::new();
                for row in found {
                    if row.flags.get("delete") == Some(&Value::Bool(false)) {
                        return Err(Fail::Deny { resource: child.name.clone(), changes: json!({"reason": "can", "rule": "delete"}) });
                    }
                    let row_path = format!("{path}.{}[{}]", inline.name, row.key);
                    let below = self.doomed(child, &at, &row_path, &inline.label, &row.cells).await?;
                    items.push(Deleted { path: row_path, key: write::key_of(child, &row.cells), raw: row.key, before: row.cells, below });
                }
                out.push(Doomed { inline: inline.clone(), audit: self.audit(&at), pins, rows, items });
            }
            Ok(out)
        })
    }

    /// Messages about the row at `path`: under the row in `rows`, and in the form with the label of its node.
    fn row_messages(&mut self, path: &str, label: &str, messages: Vec<String>) {
        if messages.is_empty() {
            return;
        }
        self.problems.rows.entry(path.to_owned()).or_default().extend(messages.iter().cloned());
        self.problems.form.extend(messages.into_iter().map(|m| format!("{label}: {m}")));
    }
}

/// Where a field key of a service error points.
#[derive(Debug, PartialEq)]
pub(crate) enum Spot {
    /// A field of the record (the key names no row).
    Record,
    /// A row of the change set the service got, and the field of that row (none: the whole row), with the label of the node of the row.
    Row { path: String, field: Option<String>, label: String },
    /// A key that looks like a path but names no row of the change set.
    Unknown,
}

/// The row path and the field in a key such as `tiers[+0].rewards[1].percent`: the row path ends at its last `]`.
fn split_path(key: &str) -> Option<(&str, Option<&str>)> {
    let mut at = 0;
    loop {
        let rest = &key[at..];
        let open = rest.find('[')?;
        let name = &rest[..open];
        if name.is_empty() || name.contains(['.', ']']) {
            return None;
        }
        let close = rest.find(']')?;
        let inner = rest.get(open + 1..close)?;
        let plain = |c: char| c.is_ascii_alphanumeric() || "%,._~-".contains(c);
        let digits = inner.strip_prefix('+').is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
        if !(digits || (!inner.is_empty() && inner.chars().all(plain))) {
            return None;
        }
        let end = at + close + 1;
        match key.get(end..) {
            Some("") => return Some((key, None)),
            Some(tail) => {
                let tail = tail.strip_prefix('.')?;
                if tail.is_empty() {
                    return None;
                }
                if tail.contains('[') {
                    at = end + 1;
                } else {
                    return Some((&key[..end], Some(tail)));
                }
            }
            None => return None,
        }
    }
}

/// The bracket paths of the rows in a change set as the service gets it (`Changes::json`).
fn row_paths(nodes: &Value, out: &mut HashSet<String>) {
    for node in nodes.as_object().into_iter().flat_map(Map::values) {
        for op in ["create", "update", "delete"] {
            for row in node[op].as_array().into_iter().flatten() {
                if let Some(path) = row["path"].as_str() {
                    out.insert(path.to_owned());
                }
                row_paths(&row["inlines"], out);
            }
        }
    }
}

/// Read the key of a service error: a field of a row of the change set (`tiers[+0].rewards[1].percent`), a whole row, or a field of the record.
/// `page` is the resource that the service writes and `sent` the change set it got.
pub(crate) fn locate(page: &Resource, sent: Option<&Value>, key: &str) -> Spot {
    if !key.contains(['[', ']']) {
        return Spot::Record;
    }
    let Some((row, field)) = split_path(key) else { return Spot::Unknown };
    let mut paths = HashSet::new();
    row_paths(sent.unwrap_or(&Value::Null), &mut paths);
    if !paths.contains(row) {
        return Spot::Unknown;
    }
    let mut at = page;
    let mut label = String::new();
    for segment in row.split("].") {
        let name = segment.split('[').next().unwrap_or(segment);
        match at.inlines.iter().find(|i| i.name == name) {
            Some(inline) => {
                label = inline.label.clone();
                at = &inline.resource;
            }
            None => return Spot::Unknown,
        }
    }
    Spot::Row { path: row.to_owned(), field: field.map(str::to_owned), label }
}

/// Read, lock and check the rows of the change set in the body. The caller runs `apply`, or sends `json` to a service.
/// `parent` is the key and the row scope of the parent record on an update; a new parent has none.
/// `pin` is set on an inline row route: the permission names start at the page above.
pub(crate) async fn check(s: &State_, c: &Call<'_>, pin: Option<&Pin<'_>>, parent_op: Op, parent: Option<(&[Value], &RowScope)>, problems: &mut Problems) -> Result<Changes, Fail> {
    let Some(sets) = c.body.get("inlines") else { return Ok(Changes { parts: Vec::new() }) };
    scan(&c.resource, Some(sets), (parent_op == Op::Create).then_some("record"), &mut 0)?;
    let (page, above): (&Resource, &[String]) = match pin.and_then(|p| p.root.as_ref()) {
        Some(Root { page, above }) => (&**page, above.as_slice()),
        None => (&*c.resource, &[]),
    };
    let mut walk = Walk { s, c, page, above, problems, conflicts: Map::new() };
    let parent = match parent {
        Some((key, rows)) => Parent::Page(key, rows),
        None => Parent::New,
    };
    let parts = walk.children(&c.resource, &[], "", Some(sets), parent).await?;
    if !walk.conflicts.is_empty() {
        return Err(Fail::Reply(write::conflict_response(walk.conflicts)));
    }
    Ok(Changes { parts })
}

/// One locked row of the inline, inside the row scope of the inline: 404 when it is not one of the rows of the parent.
async fn fetch(s: &State_, c: &Call<'_>, child: &Resource, key: &[Value], rows: &RowScope, lock: bool) -> Result<list::Record, Fail> {
    match list::read_record(&s.site, child, c.scope.executor(), s.target, s.viewer(), key, rows, lock).await {
        Ok(Some(r)) => Ok(r),
        Ok(None) => Err(Fail::Reply(reject(StatusCode::NOT_FOUND, "NotFound", "no such row"))),
        Err(e) => Err(Fail::Reply(write::list_failure(&c.meta, e))),
    }
}

/// Run the checked rows, per node: deletes, then updates, then creates, with one audit row per row under the path of the node.
/// `parent_cells` are the detail cells of a parent that the same request created. The caller rolls back on an error.
pub(crate) async fn apply(s: &State_, c: &Call<'_>, changes: &Changes, parent_cells: Option<&[Value]>) -> Result<(), Response> {
    for part in &changes.parts {
        apply_part(s, c, part, &c.resource, parent_cells).await?;
    }
    Ok(())
}

fn audit_extra(audit: &str) -> Map<String, Value> {
    Map::from_iter([("inline".to_owned(), json!(audit))])
}

fn apply_part<'x>(s: &'x State_, c: &'x Call<'_>, part: &'x Part, owner: &'x Resource, parent_cells: Option<&'x [Value]>) -> Later<'x, Result<(), Response>> {
    Box::pin(async move {
        let (inline, child) = (&part.inline, &part.inline.resource);
        let pins = match parent_cells {
            Some(cells) => new_pins(c, owner, inline, cells)?,
            None => part.pins.clone(),
        };
        let reach = Reach { rows: part.rows.clone(), labels: Vec::new(), change: false };
        for row in &part.deletes {
            remove(s, c, child, &part.audit, &reach, row).await?;
        }
        for row in &part.updates {
            if !row.changed.is_empty() {
                write::update_changed(s, c, child, &reach, &row.key, &row.changed).await?;
                let diff: Map<String, Value> = row.changed.iter().filter_map(|(n, _, to)| child.detail.iter().position(|d| &d.label == n).map(|at| (n.clone(), json!({"from": row.before[at], "to": to})))).collect();
                write::write_audit_for(s, c, child, "update", &row.raw, &row.before, Value::Object(diff), audit_extra(&part.audit)).await.map_err(|m| write::server_error(&c.meta, &m))?;
            }
            for below in &row.below {
                apply_part(s, c, below, child, None).await?;
            }
        }
        for row in &part.creates {
            let cells = write::plain_insert(s, c, child, row.values.clone(), &pins).await?;
            let raw = key::encode(&write::key_of(child, &cells));
            let diff: Map<String, Value> = child.detail.iter().zip(&cells).filter(|(_, v)| !v.is_null()).map(|(d, v)| (d.label.clone(), json!({"from": null, "to": v}))).collect();
            write::write_audit_for(s, c, child, "create", &raw, &cells, Value::Object(diff), audit_extra(&part.audit)).await.map_err(|m| write::server_error(&c.meta, &m))?;
            for below in &row.below {
                apply_part(s, c, below, child, Some(&cells)).await?;
            }
        }
        Ok(())
    })
}

/// Delete a row with the rows below it, bottom up: a row below goes before its parent, each with its own audit row.
fn remove<'x>(s: &'x State_, c: &'x Call<'_>, child: &'x Resource, audit: &'x str, reach: &'x Reach, row: &'x Deleted) -> Later<'x, Result<(), Response>> {
    Box::pin(async move {
        for doomed in &row.below {
            let inner = Reach { rows: doomed.rows.clone(), labels: Vec::new(), change: false };
            for item in &doomed.items {
                remove(s, c, &doomed.inline.resource, &doomed.audit, &inner, item).await?;
            }
        }
        write::delete_row(s, c, child, reach, &row.key).await?;
        let diff: Map<String, Value> = child.detail.iter().zip(&row.before).filter(|(_, v)| !v.is_null()).map(|(d, v)| (d.label.clone(), json!({"from": v, "to": null}))).collect();
        write::write_audit_for(s, c, child, "delete", &row.raw, &row.before, Value::Object(diff), audit_extra(audit)).await.map_err(|m| write::server_error(&c.meta, &m))
    })
}

/// The pins of the rows of a parent that this request created: the cells of the new record, matched to the columns by field.
fn new_pins(c: &Call<'_>, owner: &Resource, inline: &Inline, cells: &[Value]) -> Result<Vec<(Column, Value)>, Response> {
    Ok(pins_of(inline, row_values(c, owner, inline, cells)?))
}

/// End a call that `check` stopped: roll back and reply, or audit the refusal.
pub(crate) async fn refuse(s: &State_, c: Call<'_>, fail: Fail) -> Response {
    match fail {
        Fail::Reply(r) => {
            c.scope.rollback().await;
            r
        }
        Fail::Deny { resource, changes } => deny(&s.site, c.scope, &c.user, &resource, changes).await,
    }
}

/// The steps that every row route shares: user, parent page, inline (404 unless it saves by row), the permission of the operation,
/// the pins from the parent record, the body. `key_back` counts the URL segments from the end to the parent key.
async fn open_inline<'a>(s: &'a State_, user: Option<Extension<User>>, parent: &str, inline: &str, op: Op, req: Request, key_back: usize) -> Result<(Call<'a>, Pin<'a>), Box<Response>> {
    let (user, scope, grants) = authorize(s, user).await?;
    let (meta, uri) = write::meta_of(s, &req);
    // The view of the user: an inline whose parent field is hidden is not there for the user.
    let sight = s.site.sight(parent, &grants);
    let found = sight.as_ref().and_then(|p| p.inlines.iter().find(|i| i.name == inline && i.save == InlineSave::Row).map(|i| (p, i)));
    let Some((parent, inline)) = found else {
        scope.rollback().await;
        return Err(Box::new(reject(StatusCode::NOT_FOUND, "NotFound", &format!("no inline {inline:?} on {parent:?}"))));
    };
    let child = &inline.resource;
    let at = parent.inlines.iter().position(|i| i.name == inline.name).expect("the inline was found in this page");
    let child_sight = match &sight {
        Some(crate::sight::Sight::View(view)) => crate::sight::Sight::Inline(view.clone(), vec![at]),
        _ => crate::sight::Sight::Page(&s.site.resource(&parent.name).expect("the page of the view").inlines[at].resource),
    };
    if op == Op::Delete && !inline.delete {
        scope.rollback().await;
        return Err(Box::new(reject(StatusCode::FORBIDDEN, "Forbidden", &format!("the inline {:?} does not delete rows", inline.name))));
    }
    if !child.allow.contains(&op) {
        return Err(Box::new(deny(&s.site, scope, &user, &child.name, json!({"reason": "allow"})).await));
    }
    // A row write changes the parent: the parent `allow` and its read-only state hold, as on a write of the parent itself.
    if !parent.allow.contains(&Op::Update) {
        return Err(Box::new(deny(&s.site, scope, &user, &parent.name, json!({"reason": "allow"})).await));
    }
    if let Some(reason) = write::write_reason(&s.site.schema, parent, Op::Update).or_else(|| write::write_reason(&s.site.schema, child, op)) {
        scope.rollback().await;
        return Err(Box::new(reject(StatusCode::FORBIDDEN, "ReadOnly", &reason)));
    }
    if !s.site.inline_allows(&grants, parent, &[inline], op) {
        return Err(Box::new(deny(&s.site, scope, &user, &child.name, json!({"needs": s.site.inline_requires(parent, &[inline], op)})).await));
    }
    if s.bridge.is_none() && crate::hostwrite::route(&s.site.schema, child, op).is_some() {
        scope.rollback().await;
        return Err(Box::new(reject(StatusCode::FORBIDDEN, "ReadOnly", "this write needs host code, and this admin has no host")));
    }
    let (_, parent_key) = match write::decode_key(parent, segment(&uri, key_back)) {
        Ok(k) => k,
        Err(m) => {
            scope.rollback().await;
            return Err(Box::new(reject(StatusCode::BAD_REQUEST, "BadRequest", &m)));
        }
    };
    let (scope, parent_reach) = reach(s, parent, &user, &grants, Vec::new(), scope).await?;
    if parent.can.iter().any(|(name, _)| name == "change") {
        let locked = match list::read_record(&s.site, parent, scope.executor(), s.target, s.viewer(), &parent_key, &parent_reach.rows, false).await {
            Ok(Some(r)) => r.flags.get("change") == Some(&Value::Bool(false)),
            Ok(None) => {
                scope.rollback().await;
                return Err(Box::new(reject(StatusCode::NOT_FOUND, "NotFound", "no such record")));
            }
            Err(e) => {
                scope.rollback().await;
                return Err(Box::new(error_response(e)));
            }
        };
        if locked {
            return Err(Box::new(deny(&s.site, scope, &user, &parent.name, json!({"reason": "can", "rule": "change"})).await));
        }
    }
    let related = s.site.inline_related(inline);
    let values = match list::parent_values(&s.site, parent, &related, scope.executor(), s.target, &parent_key, &parent_reach.rows).await {
        Ok(Some(v)) => v,
        Ok(None) => {
            scope.rollback().await;
            return Err(Box::new(reject(StatusCode::NOT_FOUND, "NotFound", "no such record")));
        }
        Err(e) => {
            scope.rollback().await;
            return Err(Box::new(error_response(e)));
        }
    };
    let (pins, max, above) = (pins_of(inline, values), inline.max, vec![inline.name.clone()]);
    let root = Root { page: sight.expect("the view of the parent was read"), above };
    let pin = Pin { pins, max, root: Some(root) };
    let call = Call { resource: child_sight, user, grants, scope, meta, uri, body: Map::new() };
    Ok((write::read_body(call, req).await?, pin))
}

pub(crate) async fn row_create(axum::extract::State(s): Shared, user: Option<Extension<User>>, Path((name, _, inline)): Path<(String, String, String)>, req: Request) -> Response {
    match open_inline(&s, user, &name, &inline, Op::Create, req, 2).await {
        Ok((c, pin)) => write::create_in(&s, c, Some(&pin)).await,
        Err(r) => *r,
    }
}

pub(crate) async fn row_update(axum::extract::State(s): Shared, user: Option<Extension<User>>, Path((name, _, inline, _)): Path<(String, String, String, String)>, req: Request) -> Response {
    match open_inline(&s, user, &name, &inline, Op::Update, req, 3).await {
        Ok((c, pin)) => write::update_in(&s, c, Some(&pin)).await,
        Err(r) => *r,
    }
}

pub(crate) async fn row_destroy(axum::extract::State(s): Shared, user: Option<Extension<User>>, Path((name, _, inline, _)): Path<(String, String, String, String)>, req: Request) -> Response {
    match open_inline(&s, user, &name, &inline, Op::Delete, req, 3).await {
        Ok((c, pin)) => write::destroy_in(&s, c, Some(&pin)).await,
        Err(r) => *r,
    }
}
