//! ContentType synthesis and explicit identity generation. Ordinary compilation is read-only.
pub use monorm::identity::*;
use std::{collections::{BTreeSet, HashMap}, path::{Path, PathBuf}};
use crate::ir::{EnumIr, EnumStorage, EnumValueIr, SchemaIr};

/// The one identity file of a project, for the models of every app.
pub const MANIFEST_FILE: &str = "monorm.identities.json";

/// The identity file of a project: beside the settings file, or beside the entry file when the project has no settings file.
pub fn manifest_path(schema: &Path, settings_dir: Option<&Path>) -> PathBuf {
    let dir = settings_dir.or_else(|| schema.parent()).unwrap_or(Path::new(""));
    dir.join(MANIFEST_FILE)
}

/// The identity file that an entry file had before the project had one file.
pub fn legacy_manifest_path(entry: &Path) -> PathBuf { entry.with_extension("identities.json") }

/// Reads the identity file of the project. When it does not exist yet, the old files of the entries are read instead:
/// one file as it is, several files merged. Two files that give one model or one ID two meanings are an error.
pub fn read_project(path: &Path, legacy: &[PathBuf]) -> Result<IdentityManifest, String> {
    if path.exists() { return read(path); }
    let mut found: Vec<(&PathBuf, IdentityManifest)> = vec![];
    for old in legacy {
        if old.is_file() && !found.iter().any(|(p, _)| *p == old) { found.push((old, read(old)?)); }
    }
    let mut it = found.into_iter();
    let Some((_, mut merged)) = it.next() else { return read(path) };
    for (file, next) in it {
        for entry in next.entries {
            if let Some(same) = merged.entries.iter().find(|e| e.id == entry.id || e.model == entry.model) {
                if same.id == entry.id && same.model == entry.model { continue; }
                return Err(format!(
                    "{} gives {} the ID {}, but another identity file has {} with the ID {}; keep one of them, then run monorm identities",
                    file.display(), entry.model, entry.id, same.model, same.id));
            }
            merged.entries.push(entry);
        }
    }
    merged.validate()?;
    Ok(merged)
}

pub fn reconcile(previous: &IdentityManifest, models: &[String], renames: &[(String, String)], restores: &[String]) -> Result<IdentityManifest, String> {
    previous.validate()?;
    let names: BTreeSet<_> = models.iter().cloned().collect();
    if names.len() != models.len() { return Err("duplicate model names in application schema".into()); }
    let mut next = previous.clone();
    rekey(&mut next, &names, renames)?;
    let mut used = BTreeSet::new();
    for (old, new) in renames {
        if old == new || !names.contains(new) || !used.insert(old) || !used.insert(new) {
            return Err(format!("invalid identity rename {old}={new}; new must exist, and each name may be used once"));
        }
        if next.active().any(|e| &e.model == new) { return Err(format!("{new} already has an active identity")); }
        // With no identity file, no model has an identity to keep: the new name gets a fresh one.
        if previous.entries.is_empty() { continue; }
        let entry = next.entries.iter_mut().find(|e| !e.retired && &e.model == old)
            .ok_or_else(|| format!("no active identity for rename source {old}"))?;
        if !entry.previous_names.contains(old) { entry.previous_names.push(old.clone()); }
        entry.previous_names.retain(|n| n != new);
        entry.model = new.clone();
    }
    let mut restored = BTreeSet::new();
    for name in restores {
        if !names.contains(name) || !restored.insert(name) || next.active().any(|e| &e.model == name) {
            return Err(format!("invalid identity restoration {name}"));
        }
        let candidates: Vec<_> = next.entries.iter().enumerate().filter(|(_, e)| e.retired && &e.model == name).map(|(i, _)| i).collect();
        match candidates.as_slice() {
            [i] => { let entry = &mut next.entries[*i]; entry.retired = false; entry.restorations += 1; }
            _ => return Err(format!("restoration {name} needs exactly one retired identity; select/repair identity metadata explicitly")),
        }
    }
    for entry in &mut next.entries { if !names.contains(&entry.model) { entry.retired = true; } }
    let missing: Vec<_> = names.iter().filter(|name| !next.active().any(|e| &e.model == *name)).cloned().collect();
    let mut max = next.entries.iter().map(|e| e.id).max().unwrap_or(0);
    for model in missing {
        max = max.checked_add(1).ok_or("ContentType IDs exhausted; cannot allocate above signed 32-bit maximum")?;
        next.entries.push(ModelIdentity { id: max, model, retired: false, previous_names: vec![], restorations: 0 });
    }
    next.entries.sort_by_key(|e| e.id);
    previous.validate_successor(&next)?;
    Ok(next)
}

/// An active entry of the old form (a plain name) becomes the `label.Name` of the one model that has this name, with its ID kept.
/// A plain name that two apps declare needs an explicit rename, so the build never guesses which model owns the ID.
fn rekey(next: &mut IdentityManifest, names: &BTreeSet<String>, renames: &[(String, String)]) -> Result<(), String> {
    for index in 0..next.entries.len() {
        let entry = &next.entries[index];
        if entry.retired || entry.model.contains('.') || names.contains(&entry.model) || renames.iter().any(|(old, _)| old == &entry.model) { continue; }
        let matches: Vec<_> = names.iter().filter(|n| n.rsplit_once('.').is_some_and(|(_, tail)| tail == entry.model)).collect();
        match matches.as_slice() {
            [] => {}
            [one] if !next.active().any(|e| &e.model == *one) => {
                let entry = &mut next.entries[index];
                let old = std::mem::replace(&mut entry.model, (*one).clone());
                entry.previous_names.push(old);
            }
            [one] => return Err(format!("the identity {} already exists, so the entry {} cannot move to it", one, entry.model)),
            many => return Err(format!(
                "the identity entry {} (ID {}) fits {}; run monorm identities --rename {}={}",
                entry.model, entry.id, many.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(" and "), entry.model, many[0])),
        }
    }
    Ok(())
}

/// One line per allocation, rename, retirement, or restoration from `previous` to `next`.
pub fn changes(previous: &IdentityManifest, next: &IdentityManifest) -> Vec<String> {
    let mut out = vec![];
    for e in &next.entries {
        let Some(old) = previous.entries.iter().find(|o| o.id == e.id) else {
            out.push(format!("added {} = {}", e.model, e.id));
            continue;
        };
        if old.model != e.model { out.push(format!("renamed {} -> {} ({})", old.model, e.model, e.id)); }
        if !old.retired && e.retired { out.push(format!("retired {} ({})", e.model, e.id)); }
        if old.retired && !e.retired { out.push(format!("restored {} = {}", e.model, e.id)); }
    }
    out
}

pub fn content_type(manifest: &IdentityManifest) -> Result<EnumIr, String> {
    manifest.validate()?;
    let mut values: Vec<_> = manifest.active().map(|e| EnumValueIr { name: e.model.replace('.', "_"), value: e.id.into(), label: None, comment: None }).collect();
    values.sort_by_key(|v| v.value.as_i64());
    if values.is_empty() { return Err("ContentType needs at least one concrete stored model".into()); }
    Ok(EnumIr { name: "ContentType".into(), app: String::new(), db_name: "contenttype".into(), storage: EnumStorage::Int, check: true, values, comment: None, label: None })
}

pub fn validate(ir: &SchemaIr, manifests: &[crate::behavior::Manifest]) -> Result<(), String> { check(ir, manifests, false) }

/// Like [`validate`], for a state between two migration files. The project history sets the identities and the history of an app
/// makes its models, so the active identities and the models can differ there.
pub(crate) fn validate_between(ir: &SchemaIr, manifests: &[crate::behavior::Manifest]) -> Result<(), String> { check(ir, manifests, true) }

fn check(ir: &SchemaIr, manifests: &[crate::behavior::Manifest], between: bool) -> Result<(), String> {
    let Some(manifest) = &ir.identities else { return Ok(()); };
    manifest.validate()?;
    let proxies = view_models(ir, manifests);
    let identities: Vec<String> = ir.models.iter().map(|m| m.identity()).collect();
    let actual: BTreeSet<_> = ir.models.iter().zip(&identities).filter(|(_, id)| !proxies.contains(id.as_str())).map(|(_, id)| id.as_str()).collect();
    let expected: BTreeSet<_> = manifest.active().map(|e| e.model.as_str()).collect();
    if !between && actual != expected { return Err("stale identity manifest: active models differ from the application schema; run monorm identities".into()); }
    for v in &ir.behavior.model_views {
        let view = ir.models.iter().find(|m| m.identity() == v.model).ok_or_else(|| format!("unknown view identity {}", v.model))?;
        let root = ir.models.iter().find(|m| m.identity() == v.root && (between || expected.contains(m.identity().as_str())))
            .ok_or_else(|| format!("view {} needs a resolved concrete storage identity", v.model))?;
        if view.table != root.table { return Err(format!("view {} does not share storage identity {}", v.model, v.root)); }
    }
    let wanted = content_type(manifest)?;
    let enums: Vec<_> = ir.enums.iter().filter(|e| e.name == "ContentType").collect();
    if enums != vec![&wanted] { return Err("ContentType does not match frozen model identities; regenerate the compiled schema".into()); }
    validate_names(ir, &proxies)?;
    Ok(())
}

/// The models that own no stored identity: the written views, and the declarations of a `view_source` or `no_table` attribute.
/// A generated manifest checks the schema before the extension passes run, so a `no_table` model is still in `ir.models` then.
fn view_models<'a>(ir: &'a SchemaIr, manifests: &[crate::behavior::Manifest]) -> BTreeSet<&'a str> {
    let sources: BTreeSet<_> = manifests.iter().flat_map(|m| &m.attributes).filter(|a| a.view_source || a.no_table).map(|a| a.name.as_str()).collect();
    ir.behavior.model_views.iter().map(|v| v.model.as_str())
        .chain(ir.behavior.declarations.iter().filter(|d| sources.contains(d.attribute.as_str())).map(|d| d.model.as_str())).collect()
}

fn validate_names(ir: &SchemaIr, proxies: &BTreeSet<&str>) -> Result<(), String> {
    let mut tables = HashMap::new();
    let mut symbols = HashMap::new();
    for reserved in ["ContentType", "Model", "QuerySet", "Registry", "define", "Decimal", "UUID", "datetime", "date", "IntEnum", "Enum", "Instance", "ModelClass", "Column", "RelationPath", "RelatedSet", "ManyRelatedSet", "Hop", "Compat", "Expression", "SchemaIR", "JsonValue", "In", "Many", "Date", "Object", "Promise", "Readonly"] {
        symbols.insert(reserved.to_string(), "generated/runtime symbol".to_string());
    }
    for model in &ir.models {
        if ["class", "def", "import", "from", "return", "for", "while", "if", "else", "try", "except", "finally", "with", "as", "pass", "lambda", "async", "await", "None", "True", "False", "global", "nonlocal", "yield", "raise", "assert", "del", "elif", "break", "continue", "and", "or", "not", "in", "is", "enum", "interface", "export", "default", "new", "const", "let", "function", "extends", "implements", "null"].contains(&model.name.as_str()) {
            return Err(format!("model {} is a reserved language name", model.name));
        }
        // PostgreSQL identifiers are quoted and truncated at a UTF-8 boundary;
        // SQLite identifiers compare ASCII case-insensitively.
        let table = if ir.dialect == crate::dialect::Dialect::Sqlite { model.table.to_ascii_lowercase() } else {
            let mut end = model.table.len().min(63);
            while !model.table.is_char_boundary(end) { end -= 1; }
            model.table[..end].to_owned()
        };
        if let Some(old) = if proxies.contains(model.identity().as_str()) { None } else { tables.insert(table, model.identity()) } {
            return Err(format!("models {old} and {} share a physical table identity", model.identity()));
        }
        for name in [model.name.clone(), format!("{}Insert", model.name), format!("{}Update", model.name), format!("{}UpdateRow", model.name), format!("{}QuerySet", model.name), format!("{}Model", model.name), format!("{}Spec", model.name), format!("{}Fields", model.name), format!("{}Path", model.name), format!("{}Data", model.name)] {
            // One name in two apps is not a collision here: `generate` refuses it until every app has its own module.
            if let Some(old) = symbols.insert(name.clone(), model.identity()).filter(|old| old.rsplit('.').next() != Some(model.name.as_str())) {
                return Err(format!("model {} generated name {name} collides with {old}", model.identity()));
            }
        }
        // Python Enum reserves sunder names and mro; names must work in both bindings.
        if !proxies.contains(model.identity().as_str()) && (model.name.starts_with('_') || model.name == "mro") {
            return Err(format!("model {} cannot be a ContentType member", model.name));
        }
    }
    for e in ir.enums.iter().filter(|e| e.name != "ContentType") {
        if let Some(old) = symbols.insert(e.name.clone(), e.name.clone()) { return Err(format!("enum {} collides with {old}", e.name)); }
    }
    Ok(())
}

pub fn read(path: &Path) -> Result<IdentityManifest, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}; run monorm identities to generate frozen IDs", path.display()))?;
    let manifest: IdentityManifest = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    manifest.validate()?;
    Ok(manifest)
}

/// Atomic replacement avoids partial manifests. No ordinary compile call uses it.
pub fn write(path: &Path, manifest: &IdentityManifest) -> Result<(), String> {
    use std::io::Write;
    manifest.validate()?;
    let text = serde_json::to_string_pretty(manifest).map_err(|e| e.to_string())? + "\n";
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos();
    let temporary = path.with_extension(format!("identities.tmp.{}.{stamp}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|e| e.to_string())?;
        file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&temporary, path).map_err(|e| e.to_string())
    })();
    if result.is_err() { let _ = std::fs::remove_file(&temporary); }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(values: &[&str]) -> Vec<String> { values.iter().map(|s| (*s).into()).collect() }
    #[test]
    fn allocation_retirement_reuse_and_restore() {
        let first = reconcile(&Default::default(), &names(&["Post", "Photo"]), &[], &[]).unwrap();
        assert_eq!(first.active().map(|e| (&*e.model, e.id)).collect::<Vec<_>>(), vec![("Photo", 1), ("Post", 2)]);
        let added = reconcile(&first, &names(&["Post", "Photo", "Account"]), &[], &[]).unwrap();
        assert_eq!(added.active().find(|e| e.model == "Account").unwrap().id, 3);
        let removed = reconcile(&added, &names(&["Photo", "Account"]), &[], &[]).unwrap();
        assert!(removed.entries.iter().find(|e| e.id == 2).unwrap().retired);
        let reused = reconcile(&removed, &names(&["Photo", "Account", "Post"]), &[], &[]).unwrap();
        assert_eq!(reused.active().find(|e| e.model == "Post").unwrap().id, 4);
        let restored = reconcile(&removed, &names(&["Photo", "Account", "Post"]), &[], &names(&["Post"])).unwrap();
        assert_eq!(restored.active().find(|e| e.model == "Post").unwrap().id, 2);
        removed.validate_successor(&restored).unwrap();
        assert_eq!(changes(&added, &removed), vec!["retired Post (2)"]);
        assert_eq!(changes(&removed, &restored), vec!["restored Post = 2"]);
        assert_eq!(changes(&removed, &reused), vec!["added Post = 4"]);
        let mut forged = removed.clone();
        forged.entries.iter_mut().find(|e| e.id == 2).unwrap().retired = false;
        assert!(removed.validate_successor(&forged).unwrap_err().contains("without explicit restoration"));
    }
    #[test]
    fn rename_and_reintroduction_in_one_generation() {
        let first = reconcile(&Default::default(), &names(&["Post"]), &[], &[]).unwrap();
        let next = reconcile(&first, &names(&["Article", "Post"]), &[("Post".into(), "Article".into())], &[]).unwrap();
        assert_eq!(next.active().map(|e| (&*e.model, e.id)).collect::<Vec<_>>(), vec![("Article", 1), ("Post", 2)]);
    }
    #[test]
    fn a_rename_with_no_identity_file_allocates_the_new_name() {
        let made = reconcile(&Default::default(), &names(&["billing.Invoice"]), &[("orders.Invoice".into(), "billing.Invoice".into())], &[]).unwrap();
        assert_eq!(made.active().map(|e| (&*e.model, e.id)).collect::<Vec<_>>(), vec![("billing.Invoice", 1)]);
        assert!(reconcile(&Default::default(), &names(&["billing.Invoice"]), &[("orders.Invoice".into(), "billing.Missing".into())], &[]).is_err());
    }
    #[test]
    fn explicit_rename_keeps_identity() {
        let first = reconcile(&Default::default(), &names(&["Post"]), &[], &[]).unwrap();
        let renamed = reconcile(&first, &names(&["Article"]), &[("Post".into(), "Article".into())], &[]).unwrap();
        assert_eq!(renamed.entries[0].id, 1);
        assert_eq!(renamed.entries[0].previous_names, names(&["Post"]));
        first.validate_successor(&renamed).unwrap();
        let mut forged = renamed.clone(); forged.entries[0].previous_names.clear();
        assert!(first.validate_successor(&forged).unwrap_err().contains("reassigned"));
    }
    #[test]
    fn a_plain_name_entry_moves_to_the_one_label_identity_and_keeps_its_id() {
        let first = reconcile(&Default::default(), &names(&["Post", "Tag"]), &[], &[]).unwrap();
        let moved = reconcile(&first, &names(&["blog.Post", "blog.Tag"]), &[], &[]).unwrap();
        let ids: Vec<_> = moved.active().map(|e| (e.model.as_str(), e.id)).collect();
        assert_eq!(ids, vec![("blog.Post", 1), ("blog.Tag", 2)].into_iter().collect::<Vec<_>>(), "{ids:?}");
        assert_eq!(moved.entries.iter().find(|e| e.model == "blog.Post").unwrap().previous_names, names(&["Post"]));
        first.validate_successor(&moved).unwrap();
        assert_eq!(reconcile(&moved, &names(&["blog.Post", "blog.Tag"]), &[], &[]).unwrap().entries, moved.entries);
    }
    #[test]
    fn a_plain_name_entry_that_two_apps_fit_needs_an_explicit_rename() {
        let first = reconcile(&Default::default(), &names(&["Order"]), &[], &[]).unwrap();
        let e = reconcile(&first, &names(&["orders.Order", "sales.Order"]), &[], &[]).unwrap_err();
        assert!(e.contains("fits orders.Order and sales.Order") && e.contains("monorm identities --rename Order=orders.Order"), "{e}");
        let chosen = reconcile(&first, &names(&["orders.Order", "sales.Order"]), &[("Order".into(), "orders.Order".into())], &[]).unwrap();
        assert_eq!(chosen.active().find(|e| e.model == "orders.Order").unwrap().id, 1);
        assert_eq!(chosen.active().find(|e| e.model == "sales.Order").unwrap().id, 2);
    }
    #[test]
    fn content_type_values_of_a_label_identity_use_an_underscore() {
        let m = reconcile(&Default::default(), &names(&["orders.Order"]), &[], &[]).unwrap();
        let e = content_type(&m).unwrap();
        assert_eq!(e.values.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), vec!["orders_Order"]);
    }
    #[test]
    fn rename_chain_can_return_to_original_name() {
        let original = reconcile(&Default::default(), &names(&["Post"]), &[], &[]).unwrap();
        let article = reconcile(&original, &names(&["Article"]), &[("Post".into(), "Article".into())], &[]).unwrap();
        let entry = reconcile(&article, &names(&["Entry"]), &[("Article".into(), "Entry".into())], &[]).unwrap();
        let restored_name = reconcile(&entry, &names(&["Post"]), &[("Entry".into(), "Post".into())], &[]).unwrap();

        assert_eq!(restored_name.entries[0].id, original.entries[0].id);
        assert_eq!(restored_name.entries[0].model, "Post");
        assert_eq!(restored_name.entries[0].previous_names, names(&["Article", "Entry"]));
        for previous in [&original, &article, &entry] {
            previous.validate_successor(&restored_name).unwrap();
        }
    }
    #[test]
    fn rejects_conflicts_and_exhaustion() {
        let mut manifest = reconcile(&Default::default(), &names(&["Post"]), &[], &[]).unwrap();
        manifest.entries.push(manifest.entries[0].clone());
        assert!(manifest.validate().is_err());
        manifest.entries.pop(); manifest.entries[0].id = 0;
        assert!(manifest.validate().is_err());
        manifest.entries[0].id = i32::MAX;
        assert!(reconcile(&manifest, &names(&["Post", "Photo"]), &[], &[]).unwrap_err().contains("exhausted"));
        assert!(manifest.validate_successor(&Default::default()).is_err());
    }
    #[test]
    fn generation_and_split_compile_are_read_only() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.test-tmp").join(format!("monorm-identities-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("schema.prisma");
        let post = "model Post {\nid Int @id\n@@map(\"posts\")\n}";
        let tag = "model Tag {\nid Int @id\ncontent_type ContentType\nobject_id Int\n}";
        std::fs::write(&path, format!("{post}\n{tag}")).unwrap();
        assert!(crate::dsl::compile_file(&path).unwrap_err().contains("monorm identities"));
        let manifest = crate::dsl::generate_identities(&path, &[], &[]).unwrap();
        let before = std::fs::read(manifest_path(&path, None)).unwrap();
        let one = crate::dsl::compile_file(&path).unwrap();
        crate::dsl::check(one).unwrap();
        std::fs::write(root.join("post.prisma"), post).unwrap();
        std::fs::write(&path, format!("import \"post.prisma\"\n{tag}")).unwrap();
        let split = crate::dsl::compile_project_file(&path).unwrap();
        assert_eq!(split.ir.identities.as_ref(), Some(&manifest));
        assert!(split.inputs.contains(&manifest_path(&path, None)));
        assert!(split.units.iter().all(|u| u.enums.contains(&"ContentType".into())));
        let (_, schema) = crate::dsl::check(split.ir).unwrap();
        assert_eq!(crate::migrate::snapshot(&schema).unwrap().identities, Some(manifest));
        assert_eq!(std::fs::read(manifest_path(&path, None)).unwrap(), before);
        std::fs::write(&path, format!("{tag}\nmodel Account {{\nid Int @id\n}}\n{post}")).unwrap();
        assert!(crate::dsl::compile_file(&path).unwrap_err().contains("stale"));
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn generation_rejects_name_and_table_collisions() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.test-tmp").join(format!("monorm-identity-names-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let tag = "model Tag {\nid Int @id\nkind ContentType\n}\n";
        for (models, error) in [
            ("model Model {\nid Int @id\n}", "collides"),
            ("model Post {\nid Int @id\n}\nmodel PostInsert {\nid Int @id\n}", "collides"),
            ("model Post {\nid Int @id\n@@map(\"t\")\n}\nmodel Photo {\nid Int @id\n@@map(\"t\")\n}", "physical table"),
            ("model Post {\nid Int @id\n}\nmodel Post {\nid Int @id\n}", "declared twice"),
        ] {
            let path = root.join("schema.prisma");
            std::fs::write(&path, format!("{tag}{models}")).unwrap();
            let err = crate::dsl::generate_identities(&path, &[], &[]).unwrap_err();
            assert!(err.contains(error), "{models}: {err}");
            assert!(!manifest_path(&path, None).exists());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn generation_checks_plain_schemas_but_defers_extension_schemas() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.test-tmp").join(format!("monorm-identity-check-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("schema.prisma");
        let invalid = "model Tag {\nid Int @id\nkind ContentType\n}\nmodel Note {\nid Int @id\nother Int @id\n}\n";
        std::fs::write(&path, invalid).unwrap();
        assert!(crate::dsl::generate_identities(&path, &[], &[]).unwrap_err().contains("exactly one primary key"));
        assert!(!manifest_path(&path, None).exists());
        // Lowering needs the compiled extension, so compilation reports the error later.
        std::fs::write(&path, invalid.replace("model Note {\n", "model Note {\n@@app.audit\n")).unwrap();
        crate::dsl::generate_identities(&path, &[], &[]).unwrap();
        assert!(manifest_path(&path, None).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn ordinary_enum_named_content_type_does_not_activate_extension() {
        let source = "enum ContentType {\nPost @value(7)\n@@storage(int)\n}\nmodel Tag {\nid Int @id\nt ContentType\n}";
        crate::dsl::check(crate::dsl::compile(source, None).unwrap()).unwrap();
        // A stray manifest beside the schema does not override the handwritten enum.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.test-tmp").join(format!("monorm-handwritten-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("schema.prisma");
        std::fs::write(&path, source).unwrap();
        write(&manifest_path(&path, None), &reconcile(&Default::default(), &names(&["Post"]), &[], &[]).unwrap()).unwrap();
        crate::dsl::check(crate::dsl::compile_file(&path).unwrap()).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    fn ir(dialect: &str) -> SchemaIr {
        let manifest = reconcile(&Default::default(), &["Post".into(), "Tag".into()], &[], &[]).unwrap();
        let generated = content_type(&manifest).unwrap();
        serde_json::from_value(serde_json::json!({"dialect":dialect,"identities":manifest,"enums":[generated],"models":[
            {"name":"Post","table":"posts","fields":[{"name":"id","column":"id","type":"int","primary_key":true}]},
            {"name":"Tag","table":"tags","fields":[{"name":"id","column":"id","type":"int","primary_key":true},{"name":"kind","column":"kind","type":"int","enum":"ContentType"}]}
        ]})).unwrap()
    }
    #[test]
    fn normalized_proxy_is_not_a_concrete_identity() {
        let mut ir = ir("sqlite");
        let mut view = serde_json::to_value(&ir.models[0]).unwrap(); view["name"] = "PublicPost".into();
        ir.models.push(serde_json::from_value(view).unwrap());
        ir.behavior.model_views.push(monorm::extension::ModelView {
            model: "PublicPost".into(), source: "Post".into(), root: "Post".into(), row_filter: None, insert_table: None,
        });
        validate(&ir, &[]).unwrap();
        ir.behavior.model_views.clear();
        assert!(validate(&ir, &[]).unwrap_err().contains("stale"));
    }
    #[test]
    fn dialect_integer_ddl_and_snapshot_identity_reassignment() {
        for dialect in ["postgres", "sqlite"] {
            let (_, schema) = crate::dsl::check(ir(dialect)).unwrap();
            let ddl = crate::migrate::create_all(&schema).unwrap().join("\n");
            assert!(ddl.contains("IN (1, 2)"), "{ddl}");
            assert!(!ddl.contains("CREATE TYPE"));
            let previous = crate::migrate::snapshot(&schema).unwrap();
            let mut renamed = ir(dialect);
            renamed.models[0].name = "Article".into();
            renamed.identities = Some(reconcile(previous.identities.as_ref().unwrap(), &["Article".into(), "Tag".into()], &[("Post".into(), "Article".into())], &[]).unwrap());
            renamed.enums = vec![content_type(renamed.identities.as_ref().unwrap()).unwrap()];
            let (_, schema) = crate::dsl::check(renamed).unwrap();
            let plan = crate::migrate::plan(&schema, &previous).unwrap();
            assert!(plan.up.iter().any(|s| s.summary.contains("identities")));
            let mut forged = previous;
            forged.identities.as_mut().unwrap().entries[0].model = "WrongModel".into();
            assert!(crate::migrate::plan(&schema, &forged).unwrap_err().contains("reassigned"));
        }
    }
}
