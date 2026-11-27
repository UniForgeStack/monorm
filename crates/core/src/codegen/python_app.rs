//! One generated Python module per app. Each module embeds the batch of its app and the project settings.
//! It defines its classes into the default registry and imports no other app module.
use super::python::{generate_plain, AppView, Generated};
use crate::dsl::{AppUnit, SchemaUnit};
use crate::ir::SchemaIr;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What the generator knows about the apps of a project besides the IR.
pub struct AppSources<'a> {
    pub apps: &'a [AppUnit],
    pub units: &'a [SchemaUnit],
    /// The full dotted module path of each app, by label.
    pub modules: &'a BTreeMap<String, String>,
}

fn label_of(identity: &str) -> &str { identity.split_once('.').map_or("", |(label, _)| label) }

/// The hash of the whole project: a module that was generated from another state of the project does not match.
pub fn project_hash(ir: &SchemaIr) -> Result<String, String> {
    let digest = Sha256::digest(super::embedded_schema_json_compact(ir)?.as_bytes());
    Ok(digest.iter().take(8).map(|b| format!("{b:02x}")).collect())
}

/// The class names a model exports besides itself.
const MODEL_SUFFIXES: [&str; 5] = ["Insert", "Update", "UpdateRow", "QuerySet", "Attach"];

/// One module per app, in label order.
pub fn generate_apps(ir: &SchemaIr, options: &super::Options, input: &AppSources) -> Result<Vec<(String, Generated)>, String> {
    let batches = crate::app_split::split_by_app(ir)?;
    let hash = project_hash(ir)?;
    let identities: BTreeMap<String, String> = ir.models.iter().map(|m| (m.identity(), input.modules.get(&m.app).cloned().ok_or_else(|| format!("no module for the app {}", m.app)))).map(|(k, v)| v.map(|v| (k, v))).collect::<Result<_, _>>()?;
    let mut out = Vec::new();
    for (label, batch) in &batches {
        // Models of no app (a schema file of the old form) belong to the root file.
        let app = input.apps.iter().find(|a| if label.is_empty() { a.package.is_none() } else { &a.label == label }).ok_or_else(|| format!("no app has the label {label}"))?;
        // Own models keep their plain name. A model of another app takes its plain name unless that is taken, then `<label>_<Name>`.
        let mut taken: BTreeSet<String> = ir.models.iter().filter(|m| &m.app == label).map(|m| m.name.clone()).collect();
        let mut names: HashMap<String, String> = ir.models.iter().filter(|m| &m.app == label).map(|m| (m.identity(), m.name.clone())).collect();
        names.extend(ir.enums.iter().filter(|e| !e.app.is_empty()).map(|e| (e.identity(), e.name.clone())));
        names.extend(ir.types.iter().filter(|t| !t.app.is_empty()).map(|t| (t.identity(), t.name.clone())));
        let mut foreign: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
        let mut other: Vec<&crate::ir::ModelIr> = ir.models.iter().filter(|m| &m.app != label).collect();
        other.sort_by(|a, b| (&a.app, &a.name).cmp(&(&b.app, &b.name)));
        for m in other {
            let display = if taken.contains(&m.name) { format!("{}_{}", m.app, m.name) } else { m.name.clone() };
            if !taken.insert(display.clone()) { return Err(format!("{} cannot take a name in the module of {label}", m.identity())); }
            names.insert(m.identity(), display.clone());
            let module = input.modules[&m.app].as_str();
            let list = foreign.entry(module).or_default();
            list.push((m.name.clone(), display.clone()));
            list.extend(MODEL_SUFFIXES.iter().map(|s| (format!("{}{s}", m.name), format!("{display}{s}"))));
            // The path class types a relation to the model in the stub.
            list.push((format!("_{}Path", m.name), format!("_{display}Path")));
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
        // Enums and types of other apps: the stub imports those that its classes use.
        for other_app in input.apps.iter().filter(|a| a.label != app.label) {
            let module = input.modules[&other_app.label].as_str();
            for unit in input.units.iter().filter(|u| owned(&other_app.files, u)) {
                let list = foreign.entry(module).or_default();
                list.extend(unit.enums.iter().map(|n| (n.clone(), n.clone())));
                for n in &unit.types { list.extend([n.clone(), format!("{n}Input"), format!("{n}Patch")].into_iter().map(|n| (n.clone(), n))); }
            }
            for t in ir.behavior.type_models.iter().filter(|t| label_of(&t.name) == other_app.label) {
                let name = names.get(&t.name).cloned().unwrap_or_else(|| t.name.rsplit_once('.').map_or(t.name.clone(), |(_, n)| n.to_owned()));
                let plain_name = t.name.rsplit_once('.').map_or(t.name.as_str(), |(_, n)| n);
                foreign.entry(module).or_default().push((format!("{plain_name}Fields"), format!("{name}Fields")));
            }
        }
        view.foreign = foreign.into_iter().map(|(m, v)| (m.to_owned(), v)).collect();
        view.project = serde_json::to_string(&serde_json::json!({ "label": label, "hash": hash, "models": identities })).map_err(|e| e.to_string())?;
        let source = app.entry.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let json = super::embedded_schema_json(batch)?;
        out.push((label.clone(), generate_plain(&plain, &schema, &source, options, Some(json), Some(&view))?));
    }
    Ok(out)
}
