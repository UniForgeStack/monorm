//! Compile `@json.type("pkg.Type")` declarations into binding metadata for a Json column.
use monorm::{
    extension::{validate_field_adapters, views_keeping, FieldAdapter},
    ir::{ColType, FieldIr, SchemaIr},
};

const ADAPTER: &str = "json.type.v1";

/// The full name of a type: dotted identifiers, at least a package and a name (`shop.Order`).
fn type_name_ok(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    parts.len() >= 2
        && parts.iter().all(|p| {
            let mut chars = p.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// The reason a field cannot hold one checked JSON value.
fn refusal(field: &FieldIr) -> Option<&'static str> {
    if field.nested.is_some() {
        return Some("a typed Json field inside a nested type is not supported");
    }
    if field.ty != ColType::Json || field.enum_name.is_some() {
        return Some("a Json field is required");
    }
    if field.array {
        return Some("a list of typed Json fields is not supported; use a list type of the validator schema");
    }
    None
}

/// A view writes the table of its root, so its rows get the typed fields of the root.
/// The copy is idempotent: a view field that has a record keeps it.
fn copy_adapters_to_views(ir: &mut SchemaIr) {
    let owners: Vec<FieldAdapter> = ir.behavior.field_adapters.iter().filter(|a| a.adapter == ADAPTER).cloned().collect();
    let mut copies = Vec::new();
    for owner in owners {
        let has = |model: &str| ir.behavior.field_adapters.iter().any(|a| a.model == model && a.field == owner.field);
        for view in views_keeping(ir, &owner.model, &owner.field, has).keeping {
            copies.push(FieldAdapter { model: view, ..owner.clone() });
        }
    }
    ir.behavior.field_adapters.extend(copies);
}

pub fn lower(ir: &mut SchemaIr) -> Result<(), String> {
    // Validate the entire batch before mutation, so a failed definition is atomic.
    validate_field_adapters(ir)?;
    let mut contributions: Vec<FieldAdapter> = Vec::new();
    for declaration in &ir.behavior.declarations {
        if declaration.attribute != "json.type" || declaration.lowered {
            continue;
        }
        let fail = |message: &str| declaration.error_with("@", message);
        let name = declaration.field.as_ref().ok_or_else(|| fail("field declaration required"))?;
        let model = ir.models.iter().find(|m| m.identity() == declaration.model).ok_or_else(|| fail("unknown model"))?;
        let field = model.fields.iter().find(|f| f.name == *name).ok_or_else(|| fail("unknown field"))?;
        if let Some(reason) = refusal(field) {
            return Err(fail(reason));
        }
        let type_name = declaration
            .positional
            .first()
            .and_then(|s| s.as_str())
            .filter(|s| type_name_ok(s))
            .ok_or_else(|| fail("the full type name is required, for example \"pkg.Type\""))?;
        let taken = |a: &FieldAdapter| a.model == model.identity() && a.field == *name;
        if ir.behavior.field_adapters.iter().any(taken) || contributions.iter().any(taken) {
            return Err(fail("duplicate field adapter"));
        }
        contributions.push(FieldAdapter {
            model: model.identity(),
            field: name.clone(),
            adapter: ADAPTER.into(),
            options: serde_json::json!({"type": type_name}),
            null_only: false,
        });
    }
    ir.behavior.field_adapters.extend(contributions);
    copy_adapters_to_views(ir);
    validate_field_adapters(ir)
}

// The package entry point; Rust callers keep the rlib API.
monorm::extension!(("monorm.json.fields", lower));

#[cfg(test)]
mod tests {
    use super::*;
    use monorm::ir::ModelIr;
    use serde_json::json;

    fn schema(ty: &str) -> SchemaIr {
        serde_json::from_value(json!({"models":[{"name":"Doc","table":"docs","fields":[
            {"name":"id","column":"id","type":"int","primary_key":true},
            {"name":"body","column":"body","type":ty,"nullable":true}]}],
            "behavior":{"declarations":[{"attribute":"json.type","model":"Doc","field":"body","arguments":{},"positional":["shop.Pet"],"location":{"file":"schema.prisma","line":3,"column":9}}]}})).unwrap()
    }

    /// Declared effect `behavior.field_adapters.json`; the pass changes that section only.
    #[test]
    fn lowering_changes_only_its_declared_effects() {
        let effects = monorm::extension::pass_effects(&schema("json"), lower).unwrap();
        assert_eq!(effects.into_iter().collect::<Vec<_>>(), ["behavior.field_adapters"]);
    }

    #[test]
    fn a_record_names_the_type_and_allows_every_filter() {
        let mut ir = schema("json");
        lower(&mut ir).unwrap();
        let record = &ir.behavior.field_adapters[0];
        assert_eq!((record.adapter.as_str(), record.null_only), (ADAPTER, false));
        assert_eq!(record.options, json!({"type": "shop.Pet"}));
        ir.behavior.declarations[0].lowered = true;
        lower(&mut ir).unwrap();
        assert_eq!(ir.behavior.field_adapters.len(), 1);
    }

    #[test]
    fn a_view_gets_the_record_of_its_root_once() {
        let mut ir = schema("json");
        let mut view: ModelIr = ir.models[0].clone();
        view.name = "Draft".into();
        ir.models.push(view);
        ir.behavior.model_views.push(monorm::extension::ModelView { model: "Draft".into(), source: "Doc".into(), root: "Doc".into(), row_filter: None, insert_table: None });
        lower(&mut ir).unwrap();
        ir.behavior.declarations[0].lowered = true;
        lower(&mut ir).unwrap();
        let models: Vec<_> = ir.behavior.field_adapters.iter().map(|a| a.model.as_str()).collect();
        assert_eq!(models, ["Doc", "Draft"]);
    }

    #[test]
    fn a_field_that_is_not_json_is_refused_without_mutation() {
        for ty in ["string", "bytes", "int"] {
            let mut ir = schema(ty);
            assert!(lower(&mut ir).unwrap_err().contains("a Json field is required"), "{ty}");
            assert!(ir.behavior.field_adapters.is_empty());
        }
    }

    #[test]
    fn a_bad_type_name_is_refused() {
        for name in ["Pet", "", "shop.", "shop..Pet", "1shop.Pet", "shop.Pe t"] {
            let mut ir = schema("json");
            ir.behavior.declarations[0].positional = vec![json!(name)];
            assert!(lower(&mut ir).unwrap_err().contains("full type name"), "{name:?}");
        }
    }

    #[test]
    fn an_enum_a_list_a_nested_field_or_a_second_adapter_is_refused() {
        type Case = (&'static str, fn(&mut SchemaIr), &'static str);
        let cases: [Case; 5] = [
            ("enum", |ir| ir.models[0].fields[1].enum_name = Some("Kind".into()), "a Json field is required"),
            ("list", |ir| ir.models[0].fields[1].array = true, "a list of typed Json fields"),
            ("nested", |ir| ir.models[0].fields[1].nested = Some(serde_json::from_value(json!({"type": "Inner", "storage": "json", "field": "inner"})).unwrap()), "nested type"),
            ("two declarations", |ir| ir.behavior.declarations.push(ir.behavior.declarations[0].clone()), "duplicate field adapter"),
            ("another adapter", |ir| ir.behavior.field_adapters.push(FieldAdapter { model: "Doc".into(), field: "body".into(), adapter: "other.v1".into(), options: json!({}), null_only: false }), "duplicate field adapter"),
        ];
        for (label, edit, expected) in cases {
            let mut ir = schema("json");
            edit(&mut ir);
            let before = ir.behavior.field_adapters.len();
            let error = lower(&mut ir).unwrap_err();
            assert!(error.contains(expected), "{label}: {error}");
            assert_eq!(ir.behavior.field_adapters.len(), before, "{label}");
        }
    }

    #[test]
    fn a_check_a_default_and_an_index_are_allowed() {
        let mut ir = schema("json");
        let field = &mut ir.models[0].fields[1];
        field.check = Some("body IS NOT NULL".into());
        field.default = Some(json!({}));
        field.index = true;
        lower(&mut ir).unwrap();
        assert_eq!(ir.behavior.field_adapters.len(), 1);
    }
}
