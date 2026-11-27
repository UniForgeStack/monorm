//! Prepared write records: the columns the ORM assigns on writes, the delete rewrite and the
//! instance guards that extensions pushed into `Requirements`. Core checks neutral rules only
//! (the field exists and has a fitting type); the role rules stay in the extensions.
use std::collections::HashMap;

pub use monorm::writes::{AssignValue, ScopedField, UpsertDefault, WriteKind, WriteRule};

use crate::behavior::Requirements;
use crate::ir::{ColType, Expr, FieldIr};
use crate::schema::{Model, Result};

/// One column assigned on the listed statement kinds.
#[derive(Clone, Debug)]
pub struct PreparedAssignment {
    pub source: String,
    pub field: usize,
    pub on: Vec<WriteKind>,
    pub value: AssignValue,
    /// The parsed expression of an `AssignValue::Expr`.
    pub expr: Option<Expr>,
    pub upsert: UpsertDefault,
}

impl PreparedAssignment {
    pub fn applies_to(&self, kind: WriteKind) -> bool { self.on.contains(&kind) }
}

/// A field that holds the value of `scope.<key>`.
#[derive(Clone, Debug)]
pub struct PreparedScoped {
    pub source: String,
    pub field: usize,
    pub key: String,
}

/// A delete that becomes an update of `field` to the current time for the rows `guard` selects.
#[derive(Clone, Debug)]
pub struct PreparedDeleteRewrite {
    pub source: String,
    pub field: usize,
    pub guard: Expr,
}

fn position(models: &[Model], index: &HashMap<String, usize>, model: &str, field: &str, what: &str, ok: impl Fn(&FieldIr) -> bool) -> Result<(usize, usize)> {
    let m = *index.get(model).ok_or_else(|| format!("{what}: unknown model {model}; rebuild schema"))?;
    let p = models[m].field_pos(field)?;
    let f = &models[m].fields()[p];
    if f.array || !ok(f) { return Err(format!("{model}.{field}: wrong type for {what}; rebuild schema")); }
    Ok((m, p))
}

/// Parses the query IR JSON of a write record's expression. The statement has no parameters, no outer query
/// and no `EXCLUDED` row, so those nodes fail here; `columns` tells whether the row's own columns are in range.
pub fn parse_expr(json: &serde_json::Value, columns: bool) -> std::result::Result<Expr, String> {
    fn forbidden(json: &serde_json::Value, columns: bool) -> Option<String> {
        match json {
            serde_json::Value::Object(map) => {
                if let Some(tag) = map.get("t").and_then(|t| t.as_str()) {
                    if matches!(tag, "param" | "outer" | "excluded" | "in_select" | "exists") || (tag == "col" && !columns) {
                        return Some(tag.to_owned());
                    }
                }
                map.values().find_map(|v| forbidden(v, columns))
            }
            serde_json::Value::Array(items) => items.iter().find_map(|v| forbidden(v, columns)),
            _ => None,
        }
    }
    if let Some(tag) = forbidden(json, columns) { return Err(format!("an expression record cannot use `{tag}` nodes")); }
    serde_json::from_value(json.clone()).map_err(|e| format!("invalid expression IR: {e}"))
}

pub fn prepare(models: &mut [Model], index: &HashMap<String, usize>, r: &Requirements) -> Result<()> {
    for a in &r.write_assignments {
        let (m, p) = match &a.value {
            AssignValue::Now => position(models, index, &a.model, &a.field, "a time assignment", |f| f.ty == ColType::DateTime)?,
            AssignValue::Increment => position(models, index, &a.model, &a.field, "an increment assignment", |f| matches!(f.ty, ColType::Int | ColType::BigInt))?,
            AssignValue::Hook { export } => {
                let at = position(models, index, &a.model, &a.field, "a hook assignment", |_| true)?;
                let bound = r.hooks.iter().any(|h| h.point == 4 && h.source == a.source && h.model == a.model && h.field.as_deref() == Some(a.field.as_str()) && h.export == *export);
                if !bound { return Err(format!("{}.{}: the write assignment from {} runs hook {export}, but no point-4 binding names it; bind it to the field", a.model, a.field, a.source)); }
                at
            }
            AssignValue::Expr(_) => position(models, index, &a.model, &a.field, "an expression assignment", |_| true)?,
            AssignValue::ExprHook { export } => {
                let at = position(models, index, &a.model, &a.field, "an expression hook assignment", |_| true)?;
                let bound = r.hooks.iter().any(|h| h.point == 6 && h.source == a.source && h.model == a.model && h.field.as_deref() == Some(a.field.as_str()) && h.export == *export);
                if !bound { return Err(format!("{}.{}: the write assignment from {} runs expression hook {export}, but no point-6 binding names it; bind it to the field", a.model, a.field, a.source)); }
                at
            }
        };
        let on_insert = a.on.contains(&WriteKind::Insert);
        if on_insert && matches!(a.value, AssignValue::Increment) {
            return Err(format!("{}.{}: an insert assignment cannot increment a stored value", a.model, a.field));
        }
        let expr = match &a.value {
            AssignValue::Expr(json) => Some(parse_expr(json, !on_insert).map_err(|e| format!("{}.{}: the write assignment from {}: {e}", a.model, a.field, a.source))?),
            _ => None,
        };
        if a.on.is_empty() { return Err(format!("{}.{}: a write assignment from {} names no statement kind", a.model, a.field, a.source)); }
        if models[m].assignments.iter().any(|x| x.field == p) { return Err(format!("{}.{}: assigned by two write assignments", a.model, a.field)); }
        models[m].assignments.push(PreparedAssignment { source: a.source.clone(), field: p, on: a.on.clone(), value: a.value.clone(), expr, upsert: a.upsert });
    }
    for d in &r.delete_rewrites {
        let (m, p) = position(models, index, &d.model, &d.field, "a delete rewrite", |f| f.ty == ColType::DateTime)?;
        let guard: Expr = serde_json::from_value(d.guard.clone()).map_err(|e| format!("{} delete rewrite guard: {e}", d.model))?;
        crate::selection::validate_filter(&models[m], &guard)?;
        if let Some(first) = &models[m].delete_rewrite {
            return Err(format!("{}: delete rewrites from {} and {}; one per model", d.model, first.source, d.source));
        }
        models[m].delete_rewrite = Some(PreparedDeleteRewrite { source: d.source.clone(), field: p, guard });
    }
    for s in &r.scoped_fields {
        let (m, p) = position(models, index, &s.model, &s.field, "a scoped field", |f| f.ty != ColType::Json)?;
        if s.key.is_empty() { return Err(format!("{}.{}: the scope key of {} is empty", s.model, s.field, s.source)); }
        if let Some(first) = models[m].scoped.iter().find(|x| x.field == p || x.key == s.key) {
            return Err(format!("{}: {} and {} scope the field {} or the key {} twice", s.model, first.source, s.source, s.field, s.key));
        }
        models[m].scoped.push(PreparedScoped { source: s.source.clone(), field: p, key: s.key.clone() });
    }
    for g in &r.instance_guards {
        let (m, p) = position(models, index, &g.model, &g.field, "an instance guard", |_| true)?;
        if !models[m].guards.contains(&p) { models[m].guards.push(p); }
    }
    Ok(())
}

/// Write records live on the root of an ownership chain (a composed model). A record that names a model below the
/// root is an error that names the root. Each composed model then holds the prepared records of its root, with the
/// field positions of its own field list, so the composed write plan applies them at the root level.
pub fn resolve_composed(models: &mut [Model], owner_names: &[String], owner_links: &[crate::behavior::PreparedOwnerLink], r: &Requirements) -> Result<()> {
    if owner_links.is_empty() { return Ok(()); }
    let root_of = |owner: crate::behavior::OwnerId| {
        let mut current = owner;
        while let Some(link) = owner_links.iter().find(|l| l.child == current) { current = link.parent; }
        current
    };
    let composed: Vec<(usize, usize)> = models.iter().enumerate()
        .filter(|(_, m)| owner_links.iter().any(|l| l.child == m.owner))
        .filter_map(|(i, m)| {
            let root_name = &owner_names[root_of(m.owner).0];
            models.iter().position(|x| x.ir.is_identity(root_name)).map(|root| (i, root))
        })
        .collect();
    let records = r.write_assignments.iter().map(|x| (&x.model, &x.field, &x.source))
        .chain(r.delete_rewrites.iter().map(|x| (&x.model, &x.field, &x.source)))
        .chain(r.instance_guards.iter().map(|x| (&x.model, &x.field, &x.source)))
        .chain(r.scoped_fields.iter().map(|x| (&x.model, &x.field, &x.source)));
    for (model, field, source) in records {
        if let Some(&(_, root)) = composed.iter().find(|(i, _)| models[*i].ir.is_identity(model)) {
            return Err(format!("model {model}: a write record from {source} on {model}.{field} is not allowed on a model below the root of its ownership chain; declare it on {}", models[root].ir.name));
        }
    }
    for (i, root) in composed {
        let (assignments, delete_rewrite, scoped, guards) = {
            let r = &models[root];
            (r.assignments.clone(), r.delete_rewrite.clone(), r.scoped.clone(), r.guards.clone())
        };
        let own = |m: &Model, p: usize| -> Result<usize> {
            let name = &models[root].fields()[p].name;
            m.field_pos(name).map_err(|_| format!("model {}: the write records of the root {} name the field {name}, which the model does not have", m.ir.name, models[root].ir.name))
        };
        let mut moved = (vec![], delete_rewrite, vec![], vec![]);
        for a in assignments { let mut a = a; a.field = own(&models[i], a.field)?; moved.0.push(a); }
        if let Some(d) = moved.1.as_mut() { d.field = own(&models[i], d.field)?; }
        for s in scoped { let mut s = s; s.field = own(&models[i], s.field)?; moved.2.push(s); }
        for g in guards { moved.3.push(own(&models[i], g)?); }
        let m = &mut models[i];
        m.assignments = moved.0;
        m.delete_rewrite = moved.1;
        m.scoped = moved.2;
        m.guards = moved.3;
    }
    Ok(())
}
