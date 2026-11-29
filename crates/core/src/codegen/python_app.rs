//! One generated Python module per app. Each module embeds the batch of its app and the project settings.
//! It defines its classes into the default registry and imports no other app module.
use super::python::{generate_plain, AppView, Generated};
use crate::dsl::{AppUnit, SchemaUnit};
use crate::ir::SchemaIr;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What the generator knows about the apps of a project besides the IR.
pub struct AppSources<'a> {
    pub apps: &'a [AppUnit],
    pub units: &'a [SchemaUnit],
    /// The full dotted module path of each app, by label.
    pub modules: &'a BTreeMap<String, String>,
}

fn label_of(identity: &str) -> &str { identity.split_once('.').map_or("", |(label, _)| label) }

/// The class names a model exports besides itself.
const MODEL_SUFFIXES: [&str; 5] = ["Insert", "Update", "UpdateRow", "QuerySet", "Attach"];

/// One module per app, in label order.
pub fn generate_apps(ir: &SchemaIr, options: &super::Options, input: &AppSources) -> Result<Vec<(String, Generated)>, String> {
    let batches = crate::app_split::split_by_app(ir)?;
    let hash = super::project_hash(ir)?;
    let identities: BTreeMap<String, String> = ir.models.iter().map(|m| (m.identity(), input.modules.get(&m.app).cloned().ok_or_else(|| format!("no module for the app {}", m.app)))).map(|(k, v)| v.map(|v| (k, v))).collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (label, batch) in &batches {
        // Models of no app (a schema file of the old form) belong to the root file.
        let app = input.apps.iter().find(|a| if label.is_empty() { a.package.is_none() } else { &a.label == label }).ok_or_else(|| format!("no app has the label {label}"))?;
        let table = super::app_names(ir, label)?;
        let names = table.names;
        let keys: HashMap<String, String> = names.iter().map(|(identity, display)| (display.clone(), identity.clone())).collect();
        let options = &options.in_view(ir, &names)?;
        let mut foreign: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
        for f in &table.foreign {
            let module = input.modules.get(&f.app).ok_or_else(|| format!("no module for the app {}", f.app))?.as_str();
            let list = foreign.entry(module).or_default();
            let (plain, display) = (&f.plain, &f.display);
            match f.kind {
                super::NameKind::Model => {
                    list.push((plain.clone(), display.clone()));
                    list.extend(MODEL_SUFFIXES.iter().map(|s| (format!("{plain}{s}"), format!("{display}{s}"))));
                    // The path class types a relation to the model in the stub.
                    list.push((format!("_{plain}Path"), format!("_{display}Path")));
                }
                super::NameKind::TypeModel => list.push((format!("{plain}Fields"), format!("{display}Fields"))),
                super::NameKind::Enum => list.push((plain.clone(), display.clone())),
                super::NameKind::Type => list.extend(["", "Input", "Patch"].iter().map(|s| (format!("{plain}{s}"), format!("{display}{s}")))),
            }
        }
        let (plain, schema) = super::display_view(ir, names.clone())?;
        let owned = |files: &[std::path::PathBuf], unit: &SchemaUnit| files.contains(&unit.path);
        let mut view = AppView { models: BTreeSet::new(), type_models: BTreeSet::new(), enums: BTreeSet::new(), types: BTreeSet::new(), foreign: Vec::new(), project: String::new() };
        view.models = ir.models.iter().filter(|m| &m.app == label).map(|m| m.name.clone()).collect();
        for t in &ir.behavior.type_models {
            if label_of(&t.name) == label { view.type_models.insert(names.get(&t.name).cloned().unwrap_or_else(|| t.name.rsplit_once('.').map_or(t.name.clone(), |(_, n)| n.to_owned()))); }
        }
        for unit in input.units.iter().filter(|u| owned(&app.files, u)) {
            view.enums.extend(unit.enums.iter().cloned());
            view.types.extend(unit.types.iter().cloned());
        }
        view.foreign = foreign.into_iter().map(|(m, v)| (m.to_owned(), v)).collect();
        view.project = serde_json::to_string(&serde_json::json!({ "label": label, "hash": hash, "models": identities })).map_err(|e| e.to_string())?;
        let source = app.entry.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let json = super::embedded_schema_json(batch)?;
        out.push((label.clone(), generate_plain(&plain, &schema, &source, options, Some(json), Some(&view), &keys)?));
    }
    Ok(out)
}
