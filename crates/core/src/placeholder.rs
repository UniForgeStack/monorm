//! Table and column placeholders in SQL text: `{{Model}}`, `{{Model.field}}`.
//!
//! A placeholder is `{{`, one to three identifiers joined by dots, and `}}`. Any other text with `{{` stays as it is.
//! A model name is its identity ([`crate::model_ref::identity`]), so `{{label.Model}}` works when an app has a label.
//! A plain name finds a model of the writer's own app first, then the one other app that has it, as in a schema file.
//! The table is the final one: the prefix of its app is in it.
//! A placeholder with a model becomes the quoted table name; with a field it becomes the quoted column name.

use std::collections::HashMap;

use monorm::sql::ident;

use serde_json::Value;

use crate::ir::{ModelIr, SchemaIr};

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
    declared: Vec<(String, String)>,
}

impl Names {
    pub fn of(models: &[ModelIr]) -> Names {
        let mut names = Names { models: HashMap::new(), declared: vec![] };
        names.add(models);
        names
    }

    /// Adds the models; a model that is already known keeps the later entry.
    pub fn add(&mut self, models: &[ModelIr]) {
        for m in models {
            let columns = m.fields.iter().map(|f| (f.name.clone(), f.column.clone())).collect();
            self.models.insert(crate::model_ref::identity(&m.app, &m.name), (m.table.clone(), columns));
            self.declared.retain(|(app, name)| !(*app == m.app && *name == m.name));
            self.declared.push((m.app.clone(), m.name.clone()));
        }
    }

    /// The final table name of each model, by model identity.
    pub fn tables(&self) -> std::collections::BTreeMap<String, String> {
        self.models.iter().map(|(identity, (table, _))| (identity.clone(), table.clone())).collect()
    }

    /// The quoted table name for a path of one part (a model), or the quoted column name for a model and a field.
    /// `writer_app` is the app of the text that holds the placeholder (`""` for a text that no app owns).
    /// A model identity can hold a dot (`label.Model`), so the longest model prefix wins; a plain name goes through the app scope.
    pub fn resolve(&self, writer_app: &str, path: &[&str]) -> Result<String, String> {
        for cut in (1..=path.len()).rev() {
            let written = path[..cut].join(".");
            let model = if cut == 1 && !self.models.contains_key(&written) {
                let scope = crate::model_ref::Scope::new(self.declared.iter().map(|(a, n)| (a.as_str(), n.as_str())));
                let found = scope.find(writer_app, &written).map_err(|e| format!("{{{{{}}}}}: {e}", path.join(".")))?;
                let Some(identity) = found else { continue };
                identity
            } else { written };
            let Some((table, columns)) = self.models.get(&model) else { continue };
            return match &path[cut..] {
                [] => Ok(ident(table)),
                [field] => columns.get(*field).map(|c| ident(c)).ok_or_else(|| format!("{{{{{}}}}}: model {model} has no field {field}", path.join("."))),
                _ => continue,
            };
        }
        Err(format!("{{{{{}}}}}: unknown model {}", path.join("."), path[..path.len().min(2)].join(".")))
    }

    /// The text with every placeholder resolved, as a text of the app `writer_app` writes it.
    pub fn substitute_for(&self, writer_app: &str, text: &str) -> Result<String, String> {
        substitute(text, |path| self.resolve(writer_app, path))
    }

    /// [`Names::substitute_for`] a text that no app owns.
    pub fn substitute(&self, text: &str) -> Result<String, String> {
        self.substitute_for("", text)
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
            let m_app = m.app.clone();
            let Value::Object(mut json) = serde_json::to_value(&*m).map_err(|e| e.to_string())? else { continue };
            let mut changed = false;
            crate::raw_sql::walk(&mut json, |slot, text| {
                if slot.path.as_ref().is_some_and(|p| native.iter().any(|(mm, np)| *mm == model && np == p)) { return Ok(()); }
                let resolved = names.substitute_for(&m_app, text).map_err(|e| format!("model {model}, {}: {e}", slot.label))?;
                if resolved != *text { *text = resolved; changed = true; }
                Ok(())
            })?;
            if changed { *m = serde_json::from_value(Value::Object(json)).map_err(|e| e.to_string())?; }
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
            let app = rule.model.split_once('.').map_or("", |(app, _)| app);
            *sql = names.substitute_for(app, sql).map_err(|e| format!("model {}, write rule {}: {e}", rule.model, rule.name))?;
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

    #[test]
    fn the_table_map_holds_the_final_table_of_each_model_identity() {
        let tag: ModelIr = serde_json::from_value(json!({"name": "Tag", "table": "blog_tag", "fields": []})).unwrap();
        let mut n = names();
        n.add(&[tag]);
        let tables: Vec<(String, String)> = n.tables().into_iter().collect();
        assert_eq!(tables, [("Post".to_string(), "blog_post".to_string()), (crate::model_ref::identity("", "Tag"), "blog_tag".to_string())]);
    }

    fn two_apps() -> Names {
        let model = |app: &str, table: &str| -> ModelIr {
            serde_json::from_value(json!({"name": "Invoice", "app": app, "table": table, "fields": [{"name": "total", "column": "total_c", "type": "int"}]})).unwrap()
        };
        let note: ModelIr = serde_json::from_value(json!({"name": "Note", "app": "billing", "table": "note", "fields": []})).unwrap();
        Names::of(&[model("orders", "ord_invoice"), model("billing", "invoice"), note])
    }

    #[test]
    fn an_identity_gives_the_table_with_the_prefix_of_its_app() {
        let n = two_apps();
        assert_eq!(n.substitute("{{orders.Invoice}} {{billing.Invoice.total}}").unwrap(), "\"ord_invoice\" \"total_c\"");
    }

    #[test]
    fn a_plain_name_finds_the_own_app_first_then_the_one_other_app() {
        let n = two_apps();
        assert_eq!(n.substitute_for("orders", "{{Invoice}}").unwrap(), "\"ord_invoice\"");
        assert_eq!(n.substitute_for("billing", "{{Invoice}}").unwrap(), "\"invoice\"");
        assert_eq!(n.substitute_for("orders", "{{Note}}").unwrap(), "\"note\"");
        let err = n.substitute("{{Invoice}}").unwrap_err();
        assert!(err.contains("ambiguous") && err.contains("orders.Invoice"), "{err}");
        assert!(n.substitute("{{shop.Invoice}}").unwrap_err().contains("unknown model shop.Invoice"));
    }
}
