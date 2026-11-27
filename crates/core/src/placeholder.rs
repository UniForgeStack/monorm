//! Table and column placeholders in SQL text: `{{Model}}`, `{{Model.field}}`.
//!
//! A placeholder is `{{`, one to three identifiers joined by dots, and `}}`. Any other text with `{{` stays as it is.
//! The text of a model name is its identity ([`crate::model_ref::identity`]), so `{{label.Model}}` works when an app has a label.
//! A placeholder with a model becomes the quoted table name; with a field it becomes the quoted column name.

use std::collections::HashMap;

use monorm::sql::ident;

use crate::ir::{ConstraintIr, ModelIr, SchemaIr};

/// One placeholder in a text: the byte range of `{{...}}` and its dotted parts.
#[derive(Debug, PartialEq, Eq)]
pub struct Placeholder<'a> {
    pub start: usize,
    pub end: usize,
    pub path: Vec<&'a str>,
}

fn is_ident(part: &str) -> bool {
    let mut chars = part.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The placeholders of `text`, in order.
pub fn scan(text: &str) -> Vec<Placeholder<'_>> {
    let mut found = vec![];
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|i| i + from) {
        let inner = open + 2;
        let Some(close) = text[inner..].find("}}").map(|i| i + inner) else { break };
        let path: Vec<&str> = text[inner..close].split('.').collect();
        if path.len() <= 3 && path.iter().all(|p| is_ident(p)) {
            found.push(Placeholder { start: open, end: close + 2, path });
            from = close + 2;
        } else {
            // `{{{x}}}` and the like: the next `{{` may start inside this one
            from = open + 1;
        }
    }
    found
}

/// `text` with each placeholder replaced by what `resolve` gives for its path. The first error stops it.
pub fn substitute(text: &str, mut resolve: impl FnMut(&[&str]) -> Result<String, String>) -> Result<String, String> {
    if !text.contains("{{") { return Ok(text.to_owned()); }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for p in scan(text) {
        out.push_str(&text[at..p.start]);
        out.push_str(&resolve(&p.path)?);
        at = p.end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// The final table of each model and the final column of each of its fields, by model identity.
pub struct Names {
    models: HashMap<String, (String, HashMap<String, String>)>,
}

impl Names {
    pub fn of(models: &[ModelIr]) -> Names {
        let mut names = Names { models: HashMap::new() };
        names.add(models);
        names
    }

    /// Adds the models; a model that is already known keeps the later entry.
    pub fn add(&mut self, models: &[ModelIr]) {
        for m in models {
            let columns = m.fields.iter().map(|f| (f.name.clone(), f.column.clone())).collect();
            self.models.insert(crate::model_ref::identity(&m.app, &m.name), (m.table.clone(), columns));
        }
    }

    /// The quoted table name for a path of one part (a model), or the quoted column name for a model and a field.
    /// A model identity can hold a dot (`label.Model`), so the longest model prefix wins.
    pub fn resolve(&self, path: &[&str]) -> Result<String, String> {
        for cut in (1..=path.len()).rev() {
            let model = path[..cut].join(".");
            let Some((table, columns)) = self.models.get(&model) else { continue };
            return match &path[cut..] {
                [] => Ok(ident(table)),
                [field] => columns.get(*field).map(|c| ident(c)).ok_or_else(|| format!("{{{{{}}}}}: model {model} has no field {field}", path.join("."))),
                _ => continue,
            };
        }
        Err(format!("{{{{{}}}}}: unknown model {}", path.join("."), path[..path.len().min(2)].join(".")))
    }

    /// The text with every placeholder resolved.
    pub fn substitute(&self, text: &str) -> Result<String, String> {
        substitute(text, |path| self.resolve(path))
    }
}

/// Replaces the placeholders in every raw SQL text of the IR: field expressions and defaults, index and check expressions,
/// trigger, policy and view bodies, functions and write-rule conditions.
/// An expression that the compiler rendered (a native slot) stays as it is. The first error names the model and the attribute.
pub fn resolve_ir(ir: &mut SchemaIr) -> Result<(), String> {
    let mut names = Names::of(&ir.models);
    if let Some(storage) = &ir.behavior.storage { names.add(&storage.models); }
    let native = ir.native_expression_slots.clone();
    let resolve_models = |models: &mut [ModelIr]| -> Result<(), String> {
        for m in models {
            let model = m.name.clone();
            let is_native = |path: &str| native.iter().any(|(mm, p)| *mm == model && p == path);
            let at = |what: String, text: &mut String, skip: bool| -> Result<(), String> {
                if skip { return Ok(()); }
                *text = names.substitute(text).map_err(|e| format!("model {model}, {what}: {e}"))?;
                Ok(())
            };
            for f in &mut m.fields {
                let n = f.name.clone();
                if let Some(t) = &mut f.check { at(format!("field {n} check"), t, is_native(&format!("field:{n}")))?; }
                if let Some(g) = &mut f.generated { at(format!("field {n} generated"), &mut g.sql, is_native(&format!("generated:{n}")))?; }
                for (what, t) in [("default", &mut f.default_sql), ("read_sql", &mut f.read_sql), ("write_sql", &mut f.write_sql)] {
                    if let Some(t) = t { at(format!("field {n} {what}"), t, false)?; }
                }
            }
            for (i, ix) in m.indexes.iter_mut().enumerate() {
                for (k, key) in ix.columns.iter_mut().enumerate() {
                    if let Some(t) = &mut key.expr { at(format!("index {i} key {k}"), t, is_native(&format!("index:{i}:key:{k}")))?; }
                }
                if let Some(t) = &mut ix.where_ { at(format!("index {i} where"), t, is_native(&format!("index:{i}:where")))?; }
            }
            for (i, c) in m.constraints.iter_mut().enumerate() {
                match c {
                    ConstraintIr::Check { expr, .. } => at(format!("check {i}"), expr, is_native(&format!("check:{i}")))?,
                    ConstraintIr::Exclude { elements, where_, .. } => {
                        for (k, e) in elements.iter_mut().enumerate() {
                            if let Some(t) = &mut e.column.expr { at(format!("exclude {i} key {k}"), t, is_native(&format!("exclude:{i}:key:{k}")))?; }
                        }
                        if let Some(t) = where_ { at(format!("exclude {i} where"), t, is_native(&format!("exclude:{i}:where")))?; }
                    }
                    _ => {}
                }
            }
            for t in &mut m.triggers {
                let n = t.name.clone();
                for (what, text) in [("when", &mut t.when), ("body", &mut t.body)] {
                    if let Some(text) = text { at(format!("trigger {n} {what}"), text, false)?; }
                }
            }
            for p in &mut m.policies {
                let n = p.name.clone();
                for (what, text) in [("using", &mut p.using), ("with check", &mut p.with_check)] {
                    if let Some(text) = text { at(format!("policy {n} {what}"), text, false)?; }
                }
            }
            if let Some(v) = &mut m.sql_view { at("view body".into(), &mut v.body, false)?; }
        }
        Ok(())
    };
    resolve_models(&mut ir.models)?;
    if let Some(storage) = &mut ir.behavior.storage { resolve_models(&mut storage.models)?; }
    for f in &mut ir.functions {
        f.body = names.substitute(&f.body).map_err(|e| format!("function {}: {e}", f.name))?;
    }
    for rule in &mut ir.behavior.write_rules {
        if let Some(sql) = rule.condition.as_mut().and_then(|c| c.sql.as_mut()) {
            *sql = names.substitute(sql).map_err(|e| format!("model {}, write rule {}: {e}", rule.model, rule.name))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names() -> Names {
        let post: ModelIr = serde_json::from_value(json!({
            "name": "Post", "table": "blog_post",
            "fields": [{"name": "title", "column": "post_title", "type": "text"}],
        })).unwrap();
        Names::of(&[post])
    }

    #[test]
    fn a_model_gives_its_table_and_a_field_its_column() {
        let n = names();
        assert_eq!(n.substitute("UPDATE {{Post}} SET {{Post.title}} = 1").unwrap(), "UPDATE \"blog_post\" SET \"post_title\" = 1");
    }

    #[test]
    fn other_text_with_braces_stays() {
        let n = names();
        for text in ["{{ Post }}", "{{}}", "{{a.b.c.d}}", "{{1x}}", "{x}", "'{{'", "{{Post", "a }} b {{ c"] {
            assert_eq!(n.substitute(text).unwrap(), text, "{text}");
        }
        assert_eq!(n.substitute("{{{Post}}}").unwrap(), "{\"blog_post\"}");
    }

    #[test]
    fn an_unknown_model_or_field_is_an_error() {
        let n = names();
        assert!(n.substitute("{{Nope}}").unwrap_err().contains("unknown model Nope"));
        assert!(n.substitute("{{Post.nope}}").unwrap_err().contains("model Post has no field nope"));
        assert!(n.substitute("{{Nope.x}}").unwrap_err().contains("unknown model Nope.x"));
    }
}
