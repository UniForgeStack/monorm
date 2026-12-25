//! Extensions that ship their passes as native libraries: select, check, load and run them.
//! It names no extension. The passes of libraries and the passes compiled into the artifact run in one order.
use sha2::{Digest, Sha256};
use monorm::abi::{owns_bytes, AbiVersionFn, Arg, Buffer, Context, DropStateFn, FreeFn, HookFn, HooksFn, InitFn, OrmArg, OrmContext, OrmValue, RunPassFn, Value, STATUS_ERROR, STATUS_OK, STATUS_PANIC, SYMBOL_ABI_VERSION, SYMBOL_DROP_STATE, SYMBOL_FREE, SYMBOL_HOOKS, SYMBOL_INIT, SYMBOL_RUN_PASS};
use monorm::extension::{attribute_namespace, PackageStamp, ABI_VERSION, SCHEMA_CONTRACT, SCHEMA_CONTRACT_VERSION};
use monorm::ir::SchemaIr;
use monorm::version::ContractVersion;
use monorm::resolve::resolve;
use crate::behavior::{capture_storage, validate_declarations, validate_requirements, Manifest, Pass};
use monorm::extension::Phase;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

/// Fail when a library pass of any phase adds or changes a database object of an unmanaged model, and
/// restore the `managed` flag that an older library drops on an IR round trip.
fn guard_unmanaged_models(before: &SchemaIr, after: &mut SchemaIr, extension: &str) -> Result<(), String> {
    fn physical(ir: &SchemaIr) -> &[monorm::ir::ModelIr] {
        ir.behavior.storage.as_ref().map_or(ir.models.as_slice(), |s| s.models.as_slice())
    }
    for model in physical(before).iter().filter(|m| !m.managed) {
        let error = || format!("extension {extension} adds or changes database objects for unmanaged model {}", model.name);
        let Some(next) = physical(after).iter().find(|m| m.table == model.table)
            .or_else(|| physical(after).iter().find(|m| m.name == model.name)) else { continue };
        let objects = |m: &monorm::ir::ModelIr| serde_json::json!([
            m.partition, m.indexes, m.constraints, m.triggers, m.rls, m.policies
        ]);
        let adds_trigger = after.behavior.added_triggers.iter().any(|a| a.model == model.name
            && !before.behavior.added_triggers.iter().any(|b| b.model == a.model
                && serde_json::to_value(&b.trigger).ok() == serde_json::to_value(&a.trigger).ok()));
        let bound_functions = |schema: &SchemaIr| {
            serde_json::to_value(schema.functions.iter()
                .filter(|f| model.triggers.iter().any(|t| t.function.as_deref() == Some(&f.name)))
                .collect::<Vec<_>>()).expect("function IR serializes")
        };
        if objects(model) != objects(next) || adds_trigger
            || bound_functions(before) != bound_functions(after)
        {
            return Err(error());
        }
        let table = next.table.clone();
        for m in after.models.iter_mut().chain(after.behavior.storage.iter_mut().flat_map(|s| &mut s.models)) {
            if m.table == table { m.managed = false; }
        }
    }
    Ok(())
}

/// A library built before contract 5.22 writes its own `EnumIr`, which has no `check`.
fn preserve_enum_checks(before: &SchemaIr, after: &mut SchemaIr) {
    for previous in before.enums.iter().filter(|e| !e.check) {
        if let Some(e) = after.enums.iter_mut().find(|e| e.name == previous.name && e.app == previous.app) { e.check = false; }
    }
}

/// Older extension libraries round-trip the IR without the display metadata added to newer contracts.
fn preserve_display_labels(before: &SchemaIr, after: &mut SchemaIr) {
    fn preserve(label: &mut Option<String>, previous: &Option<String>) {
        if label.is_none() { label.clone_from(previous); }
    }
    for (key, title) in &before.app_titles {
        after.app_titles.entry(key.clone()).or_insert_with(|| title.clone());
    }
    for previous in before.types.iter().filter(|t| t.label.is_some() || t.fields.iter().any(|f| f.display_label().is_some())) {
        let Some(ty) = after.types.iter_mut().find(|t| t.name == previous.name && t.app == previous.app) else { continue };
        preserve(&mut ty.label, &previous.label);
        for prior in previous.fields.iter().filter(|f| f.display_label().is_some()) {
            let Some(field) = ty.fields.iter_mut().find(|f| f.name == prior.name) else { continue };
            preserve(&mut field.label, &prior.label);
            if let (Some(leaf), Some(prior)) = (&mut field.leaf, &prior.leaf) {
                preserve(&mut leaf.label, &prior.label);
            }
        }
    }
    fn has_label(field: &monorm::ir::FieldIr) -> bool {
        field.label.is_some() || field.nested.as_ref().is_some_and(|n| n.label.is_some())
    }
    for previous in before.models.iter().filter(|m| m.label.is_some() || m.fields.iter().any(has_label) || m.relations.iter().any(|r| r.title.is_some())) {
        let Some(model) = after.models.iter_mut().find(|m| m.name == previous.name && m.app == previous.app) else { continue };
        preserve(&mut model.label, &previous.label);
        for prior in previous.fields.iter().filter(|f| has_label(f)) {
            let Some(field) = model.fields.iter_mut().find(|f| f.name == prior.name) else { continue };
            preserve(&mut field.label, &prior.label);
            if let (Some(nested), Some(prior)) = (&mut field.nested, &prior.nested) {
                preserve(&mut nested.label, &prior.label);
            }
        }
        for prior in previous.relations.iter().filter(|r| r.title.is_some()) {
            if let Some(relation) = model.relations.iter_mut().find(|r| r.name == prior.name) {
                preserve(&mut relation.title, &prior.title);
            }
        }
    }
}

/// The file that describes an extension package, beside its library.
pub const MANIFEST_FILE: &str = "monorm-extension.toml";

/// A native library after the ABI check. The library stays loaded for the life of the process.
struct Native {
    library: libloading::Library,
    run: RunPassFn,
    free: FreeFn,
    abi: ContractVersion,
    /// The optional symbols of ABI 0.2; resolved the first time a manifest that declares `exports` opens the library.
    symbols: OnceLock<HookSymbols>,
}

/// The `init`, `drop_state` and hook table of a library, not the `exports` of a manifest.
struct HookSymbols {
    init: Option<InitFn>,
    drop_state: Option<DropStateFn>,
    hooks: Vec<(String, HookFn)>,
}

impl HookSymbols {
    fn find(&self, name: &str) -> Option<HookFn> { self.hooks.iter().find(|(n, _)| n == name).map(|(_, f)| *f) }
}

/// The error for a library that lacks `symbol` (a NUL-terminated name); `why` is empty or ends the clause that says why the library needs it.
fn no_symbol(id: &str, path: &Path, symbol: &[u8], why: &str) -> String {
    format!("extension {id}: {} has no `{}`{why}; build it with monorm::extension!", path.display(), String::from_utf8_lossy(&symbol[..symbol.len() - 1]))
}

/// The error of a pass, an `init` or a hook (`what`) that ended with `status` and `text`.
fn call_error(id: &str, what: &str, status: i32, text: &str) -> String {
    if status == STATUS_PANIC { format!("extension {id}: {what} panicked: {text}") } else { format!("extension {id}: {what}: {text}") }
}

/// The error for an extension whose manifest declares no `exports`: it has no hooks to open.
fn no_exports(id: &str) -> String { format!("extension {id}: the manifest declares no exports") }

static LIBRARIES: Mutex<BTreeMap<PathBuf, Arc<Native>>> = Mutex::new(BTreeMap::new());

/// An installed extension that the schema selected.
pub struct Dynamic {
    pub manifest: Manifest,
    /// SHA-256 of the raw manifest bytes, independent of the parsed contract shape.
    pub manifest_hash: String,
    dir: PathBuf,
    path: PathBuf,
}

/// What one run of the passes keeps between its setup and its end.
struct Run<'a> {
    natives: BTreeMap<&'a str, Arc<Native>>,
    owner_of: BTreeMap<String, String>,
    previous: Vec<crate::behavior::Declaration>,
}

/// The selected libraries and the one run order of all passes.
pub struct Plan {
    /// The manifests of the artifact and of the selected libraries.
    pub manifests: Vec<Manifest>,
    dynamic: Vec<Dynamic>,
    order: Vec<Pass>,
}

/// The manifest fields that every release reads in one way. A later release can add fields, so
/// this struct ignores the unknown ones: the loader checks the versions and the namespaces first,
/// and parses the whole manifest only for a selected package.
#[derive(Deserialize)]
struct Header {
    id: String,
    schema_contract: Option<ContractVersion>,
    abi: Option<ContractVersion>,
    #[serde(default)]
    attributes: Vec<HeaderAttribute>,
}

#[derive(Deserialize)]
struct HeaderAttribute {
    name: String,
    #[serde(default)]
    spread: bool,
}

impl Header {
    /// The version errors of `Manifest::check_contracts`, from the header fields alone.
    fn check_versions(&self) -> Result<(), String> {
        if let Some(schema) = self.schema_contract { schema.check("schema contract", SCHEMA_CONTRACT_VERSION, &self.id)?; }
        if let Some(abi) = self.abi { abi.check("ABI", ABI_VERSION, &self.id)?; }
        Ok(())
    }

    fn uses(&self, namespaces: &BTreeSet<String>, spreads: bool) -> bool {
        self.attributes.iter().any(|a| spreads && a.spread || namespaces.contains(attribute_namespace(&a.name)))
    }
}

/// The text of the manifest file `path` of extension `id`, and its header.
fn read_header(id: &str, path: &Path) -> Result<(String, Header), String> {
    let failed = |e: &dyn std::fmt::Display| format!("extension {id}: {}: {e}", path.display());
    let text = std::fs::read_to_string(path).map_err(|e| failed(&e))?;
    let header = toml::from_str(&text).map_err(|e| failed(&e))?;
    Ok((text, header))
}

fn parse_manifest(id: &str, path: &Path, text: &str, header: &Header) -> Result<Dynamic, String> {
    if header.id != id {
        return Err(format!("extension {id}: {} describes {}; fix the extension id or the manifest path", path.display(), header.id));
    }
    let manifest: Manifest = toml::from_str(text).map_err(|e| {
        // A later minor can add a field. The version error tells the user what to do; an unknown field does not.
        header.check_versions().err().unwrap_or_else(|| format!("extension {id}: {}: {e}", path.display()))
    })?;
    // A hook ABI value has no bytes form: the `Bytes` column type is not an export type.
    for e in &manifest.exports {
        for (key, ty) in [("input", e.input), ("output", e.output)] {
            if ty == Some(crate::ir::ColType::Bytes) {
                return Err(format!("extension {id}: {}: export {}: {key} = \"bytes\" is not an export type: a hook value has no bytes form", path.display(), e.id));
            }
        }
    }
    let dir = path.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    Ok(Dynamic { manifest, manifest_hash: format!("{:x}", Sha256::digest(text.as_bytes())), dir, path: path.to_path_buf() })
}

/// Reads `manifest`, the file that `id` names.
pub fn read_manifest(id: &str, manifest: &Path) -> Result<Dynamic, String> {
    let (text, header) = read_header(id, manifest)?;
    parse_manifest(id, manifest, &text, &header)
}

/// What only a selected library must satisfy; an unrelated installed package never fails a compile.
fn check_library(d: &Dynamic) -> Result<(), String> {
    if d.manifest.abi.is_some() { return Ok(()); }
    Err(format!("extension {}: {} has no `abi`, so it has no library to load; add `abi` and `library`", d.manifest.id, d.path.display()))
}

/// The attribute that a `...Name` line stands for; `resolve` lets one manifest at most own it.
pub(crate) fn spread_owner<'a>(manifests: impl IntoIterator<Item = &'a Manifest>) -> Option<&'a monorm::extension::Attribute> {
    manifests.into_iter().flat_map(|m| &m.attributes).find(|a| a.spread)
}

/// Chooses the extensions of `available` that the schema uses (an attribute namespace in `used`) or names
/// in `generator { extensions }`, then checks them with `statics`, the manifests of the artifact.
/// `spreads`: a model has a `...Name` line, so the extension that owns spreads is in use too.
/// A named id of `statics` selects nothing: the artifact has it.
/// `None` when no library is selected: the artifact alone lowers the schema.
pub fn plan(available: &[(String, PathBuf)], used: &BTreeSet<String>, spreads: bool, named: &[String], statics: &[Manifest]) -> Result<Option<Plan>, String> {
    let mut seen: BTreeMap<&str, &Path> = BTreeMap::new();
    let mut selected: Vec<Dynamic> = vec![];
    let mut unreadable: Vec<String> = vec![];
    for (id, path) in available {
        if let Some(first) = seen.insert(id, path) {
            return Err(format!("extension {id} is installed twice: {} and {}; uninstall one of them", first.display(), path.display()));
        }
        let wanted = named.iter().any(|n| n == id);
        // An unrelated package only has to show its attribute names: a broken or newer one never fails a compile.
        match read_header(id, path) {
            Ok((text, header)) if wanted || header.uses(used, spreads) => {
                let dynamic = parse_manifest(id, path, &text, &header)?;
                check_library(&dynamic)?;
                selected.push(dynamic);
            }
            Ok(_) => {}
            Err(error) if wanted => return Err(error),
            Err(error) => unreadable.push(error),
        }
    }
    if let Some(missing) = named.iter().find(|n| !available.iter().any(|(id, _)| id == *n) && !statics.iter().any(|m| m.id == **n)) {
        return Err(format!("generator names extension {missing}, which is not installed; install its package or pass --extension {missing}=<path to {MANIFEST_FILE}>"));
    }
    if !unreadable.is_empty() {
        if spreads && spread_owner(statics.iter().chain(selected.iter().map(|d| &d.manifest))).is_none() {
            return Err(format!("no installed extension owns a spread (`...Name`) in a model; these installed manifests do not parse, and one of them can be the owner: {}", unreadable.join("; ")));
        }
        let owned: BTreeSet<&str> = statics.iter().chain(selected.iter().map(|d| &d.manifest))
            .flat_map(|m| &m.attributes).map(|a| attribute_namespace(&a.name)).collect();
        // A package that does not parse can own the namespace: the user sees why nothing owns it.
        if let Some(namespace) = used.iter().find(|n| !owned.contains(n.as_str())) {
            return Err(format!("no installed extension owns the attribute namespace {namespace}; these installed manifests do not parse, and one of them can be the owner: {}", unreadable.join("; ")));
        }
    }
    if selected.is_empty() { return Ok(None); }
    let all: Vec<Manifest> = statics.iter().cloned().chain(selected.iter().map(|d| d.manifest.clone())).collect();
    let resolved = resolve(all, &|_, _, _| Ok(()))?;
    Ok(Some(Plan { manifests: resolved.manifests, dynamic: selected, order: resolved.passes }))
}

impl Plan {
    /// Loads each library and checks its ABI version, so a mismatch fails before any pass runs.
    fn load(&self) -> Result<BTreeMap<&str, Arc<Native>>, String> {
        self.dynamic.iter().map(|d| Ok((d.manifest.id.as_str(), open(d)?))).collect()
    }

    /// Runs every pass of the artifact and of the libraries in the resolved order.
    /// `run_static` runs a compiled pass by id and tells whether the artifact has it.
    pub fn lower(&self, ir: &mut SchemaIr, language: Option<&str>, run_static: &dyn Fn(&mut SchemaIr, &str) -> Result<bool, String>) -> Result<(), String> {
        self.lower_collecting(ir, language, run_static, &mut vec![])
    }

    /// [`Plan::lower`] that also collects the warnings of the expression arguments.
    /// Each argument is checked before the first behavior pass, once the earlier passes have settled the model shape.
    pub fn lower_collecting(&self, ir: &mut SchemaIr, language: Option<&str>, run_static: &dyn Fn(&mut SchemaIr, &str) -> Result<bool, String>, warnings: &mut Vec<crate::dsl::expr::Warning>) -> Result<(), String> {
        self.lower_staged(ir, language, run_static, warnings, None)
    }

    /// [`Plan::lower_collecting`] that also stores in `logical` the schema after the passes of the `logical` phase.
    /// That schema holds no table-dependent or database-dependent object: [`Plan::lower_resume`] runs the later passes on it.
    pub fn lower_staged(&self, ir: &mut SchemaIr, language: Option<&str>, run_static: &dyn Fn(&mut SchemaIr, &str) -> Result<bool, String>, warnings: &mut Vec<crate::dsl::expr::Warning>, logical: Option<&mut Option<SchemaIr>>) -> Result<(), String> {
        let run = self.begin(ir, language, false)?;
        let mut resolved = false;
        self.passes(&run, ir, run_static, warnings, &mut resolved, |phase| phase <= Phase::Logical)?;
        if let Some(out) = logical { *out = Some(ir.clone()); }
        // Back fields are derived from the keys, so the logical state holds none; a second run adds nothing.
        crate::backfields::add(ir)?;
        self.passes(&run, ir, run_static, warnings, &mut resolved, |phase| phase > Phase::Logical)?;
        self.finish(run, ir, language, warnings, resolved)
    }

    /// Runs the passes after the `logical` phase on `ir`, a schema that [`Plan::lower_staged`] stopped at (or a replay of it).
    pub fn lower_resume(&self, ir: &mut SchemaIr, language: Option<&str>, run_static: &dyn Fn(&mut SchemaIr, &str) -> Result<bool, String>, warnings: &mut Vec<crate::dsl::expr::Warning>) -> Result<(), String> {
        let run = self.begin(ir, language, true)?;
        let mut resolved = false;
        crate::backfields::add(ir)?;
        self.passes(&run, ir, run_static, warnings, &mut resolved, |phase| phase > Phase::Logical)?;
        self.finish(run, ir, language, warnings, resolved)
    }

    /// The setup of a run: the checks, the loaded libraries, the storage capture and the package stamps.
    fn begin(&self, ir: &mut SchemaIr, language: Option<&str>, resume: bool) -> Result<Run<'_>, String> {
        if ir.behavior.schema_contract != 0 && ir.behavior.schema_contract != SCHEMA_CONTRACT {
            return Err(format!("schema contract {} unavailable (artifact {}); rebuild native artifact", ir.behavior.schema_contract, SCHEMA_CONTRACT));
        }
        validate_declarations(ir, &self.manifests, language)?;
        let natives = self.load()?;
        let owner_of: BTreeMap<String, String> = self.dynamic.iter()
            .flat_map(|d| d.manifest.passes.iter().map(move |p| (p.id.clone(), d.manifest.id.clone()))).collect();
        capture_storage(ir)?;
        // A resumed run keeps the declarations where they stand: the earlier passes marked their own, as in one run.
        let previous: Vec<_> = if resume { vec![] } else { ir.behavior.declarations.iter().filter(|d| d.lowered).cloned().collect() };
        if !resume { ir.behavior.declarations.retain(|d| !d.lowered); }
        for d in &self.dynamic {
            let attributes = d.manifest.attributes.iter().map(|a| a.name.clone()).collect();
            let passes = ir.behavior.packages.get(&d.manifest.id).map(|p| p.passes.clone()).unwrap_or_default();
            ir.behavior.packages.insert(d.manifest.id.clone(), PackageStamp { version: d.manifest.version.clone(), manifest_hash: d.manifest_hash.clone(), passes, attributes,
                dependencies: d.manifest.dependencies.clone(), languages: d.manifest.languages.clone(), databases: d.manifest.databases.clone(),
                language_members: d.manifest.language_sections().map(|(l, s)| (l.to_owned(), s.clone())).collect(),
            });
        }
        if resume {
            // The passes of the earlier phases ran in the run that made the logical state; the stamp lists them first, as in one run.
            for pass in self.order.iter().filter(|p| p.phase <= Phase::Logical) {
                if let Some(owner) = owner_of.get(pass.id.as_str()) {
                    let stamp = ir.behavior.packages.get_mut(owner).expect("stamped above");
                    if !stamp.passes.contains(&pass.id) { stamp.passes.push(pass.id.clone()); }
                }
            }
        }
        Ok(Run { natives, owner_of, previous })
    }

    /// Runs the passes of the phases that `phases` accepts, in the resolved order.
    fn passes(&self, run: &Run<'_>, ir: &mut SchemaIr, run_static: &dyn Fn(&mut SchemaIr, &str) -> Result<bool, String>, warnings: &mut Vec<crate::dsl::expr::Warning>, resolved: &mut bool, phases: impl Fn(Phase) -> bool) -> Result<(), String> {
        for pass in self.order.iter().filter(|p| phases(p.phase)) {
            if !*resolved && pass.phase >= Phase::Behavior {
                crate::dsl::expr_arg::resolve(ir, &self.manifests, warnings)?;
                *resolved = true;
            }
            match run.owner_of.get(pass.id.as_str()) {
                Some(owner) => {
                    let owner = owner.as_str();
                    let generated = generated_fields(ir);
                    let relations = conditioned_relations(ir);
                    let mut lowered = run.natives[owner].call(owner, &pass.id, ir)?;
                    guard_unmanaged_models(ir, &mut lowered, owner)?;
                    preserve_display_labels(ir, &mut lowered);
                    preserve_enum_checks(ir, &mut lowered);
                    *ir = lowered;
                    // A library built before contract 5.1 parses and writes its own `FieldIr`, which has no `generated`.
                    let kept = generated_fields(ir);
                    if let Some((model, field)) = generated.into_iter().find(|key| !kept.contains(key)) {
                        return Err(format!("pass {} of {owner} removed the generated column {model}.{field}; the library was built for an older schema contract: rebuild it", pass.id));
                    }
                    let kept = conditioned_relations(ir);
                    if let Some((model, relation)) = relations.into_iter().find(|(key, fields)| kept.get(key).is_some_and(|kept| fields.0 && !kept.0 || fields.1 && !kept.1)).map(|(key, _)| key) {
                        return Err(format!("pass {} of {owner} removed fixed conditions or union members from {model}.{relation}; rebuild the library for schema contract 5.9", pass.id));
                    }
                    ir.behavior.packages.get_mut(owner).expect("stamped above").passes.push(pass.id.clone());
                }
                None => {
                    if !run_static(ir, &pass.id)? { return Err(format!("pass {} is not compiled into this artifact; rebuild with its extension", pass.id)); }
                }
            }
        }
        Ok(())
    }

    /// The end of a run: the expression arguments, the placeholders, the lowered marks and the checks.
    fn finish(&self, run: Run<'_>, ir: &mut SchemaIr, language: Option<&str>, warnings: &mut Vec<crate::dsl::expr::Warning>, resolved: bool) -> Result<(), String> {
        if !resolved { crate::dsl::expr_arg::resolve(ir, &self.manifests, warnings)?; }
        crate::dsl::expr_arg::reject_placeholders(ir)?;
        for declaration in &mut ir.behavior.declarations { declaration.lowered = true; }
        ir.behavior.declarations.extend(run.previous);
        ir.behavior.lowered_models = ir.models.iter().map(|m| m.identity()).collect();
        ir.behavior.schema_contract = SCHEMA_CONTRACT;
        validate_requirements(ir, &self.manifests, language)?;
        self.evaluate_expression_hooks(ir)?;
        ir.stamp_schema_contract();
        Ok(())
    }

    /// Calls each expression hook (point 6 or 7) of a library that reads no context once, with `init` of its extension,
    /// and stores the expression in the record. `define()` then loads no library for the hook.
    fn evaluate_expression_hooks(&self, ir: &mut SchemaIr) -> Result<(), String> {
        use monorm::{ir::ClientDefaultIr, writes::AssignValue};
        let (once, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut ir.behavior.hooks).into_iter()
            .partition(|h| matches!(h.point, 6 | 7) && !h.reads_context && self.dynamic.iter().any(|d| d.manifest.id == h.source));
        ir.behavior.hooks = kept;
        let mut states: BTreeMap<String, (Library, State)> = BTreeMap::new();
        for hook in once {
            let at = format!("{}.{}", hook.model, hook.field.as_deref().unwrap_or_default());
            if !states.contains_key(&hook.source) {
                let library = self.library(&hook.source)?;
                let state = library.init(ir.behavior.extension_data.get(&hook.source).unwrap_or(&serde_json::Value::Null))?;
                states.insert(hook.source.clone(), (library, state));
            }
            let (_, state) = &states[&hook.source];
            let json = match state.call(&hook.export, &[], &Context::default())? {
                Value::Json(text) => serde_json::from_str::<serde_json::Value>(&text).map_err(|e| format!("{at}: hook {} returned json that does not parse: {e}", hook.export))?,
                other => return Err(format!("{at}: hook {} must return json (query IR), not {other:?}", hook.export)),
            };
            let (columns, what) = if hook.point == 6 { (true, "write assignment") } else { (false, "expression default") };
            crate::writes::parse_expr(&json, columns).map_err(|e| format!("{at}: the {what} hook {} of {}: {e}", hook.export, hook.source))?;
            if hook.point == 6 {
                let record = ir.behavior.write_assignments.iter_mut()
                    .find(|a| a.source == hook.source && a.model == hook.model && Some(&a.field) == hook.field.as_ref() && a.value == (AssignValue::ExprHook { export: hook.export.clone() }));
                record.expect("validated binding names a record").value = AssignValue::Expr(json);
            } else {
                let field = ir.models.iter_mut().find(|m| m.name == hook.model).and_then(|m| m.fields.iter_mut().find(|f| Some(&f.name) == hook.field.as_ref()));
                field.expect("validated binding names a field").client_default = Some(ClientDefaultIr::Expr(json));
            }
        }
        Ok(())
    }
}

/// The platform keys of the bundled libraries; they match `platformKey()` of the npm package and `monorm-extension-package`.
/// A musl build adds `-musl`: a musl process cannot load a glibc library.
fn platform_key() -> Option<&'static str> {
    key_of(std::env::consts::OS, std::env::consts::ARCH, cfg!(target_env = "musl"))
}

fn key_of(os: &str, arch: &str, musl: bool) -> Option<&'static str> {
    Some(match (os, arch, musl) {
        ("macos", "aarch64", false) => "darwin-arm64",
        ("linux", "x86_64", false) => "linux-x64",
        ("linux", "x86_64", true) => "linux-x64-musl",
        ("linux", "aarch64", false) => "linux-arm64",
        ("linux", "aarch64", true) => "linux-arm64-musl",
        ("windows", "x86_64", false) => "win32-x64",
        _ => return None,
    })
}

fn library_path(d: &Dynamic) -> PathBuf {
    library_in(&d.dir, d.manifest.library.as_deref().unwrap_or_default(), platform_key())
}

/// A package that holds several platforms (the npm tarball) keeps each library in `<platform>/`: Linux x86-64 and arm64 share a file name.
/// A package of one platform keeps it next to the manifest.
fn library_in(dir: &Path, name: &str, key: Option<&str>) -> PathBuf {
    let file = if Path::new(name).extension().is_some() { name.to_owned() }
        else { format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX) };
    key.map(|key| dir.join(key).join(&file)).filter(|in_platform| in_platform.is_file()).unwrap_or_else(|| dir.join(file))
}

fn open(d: &Dynamic) -> Result<Arc<Native>, String> {
    let id = &d.manifest.id;
    let path = library_path(d);
    let path = path.canonicalize().map_err(|e| format!("extension {id}: no library for platform {} at {}: {e}; build or reinstall the package", platform_key().unwrap_or("(unknown)"), path.display()))?;
    let mut cache = LIBRARIES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(native) = cache.get(&path) {
        native.check_manifest(d)?;
        native.resolve_hooks(d, &path)?;
        return Ok(native.clone());
    }
    // SAFETY: loading a library runs its initializers; the user chose to install this extension.
    let library = unsafe { libloading::Library::new(&path) }.map_err(|e| format!("extension {id}: cannot load {} on platform {}: {e}", path.display(), platform_key().unwrap_or("(unknown)")))?;
    // SAFETY: the symbol types are the ABI of monorm::abi; the ABI version is checked below before any other call.
    let (abi, run, free) = unsafe {
        let abi = *library.get::<AbiVersionFn>(SYMBOL_ABI_VERSION).map_err(|_| no_symbol(id, &path, SYMBOL_ABI_VERSION, ""))?;
        let run = *library.get::<RunPassFn>(SYMBOL_RUN_PASS).map_err(|_| no_symbol(id, &path, SYMBOL_RUN_PASS, ""))?;
        let free = *library.get::<FreeFn>(SYMBOL_FREE).map_err(|_| no_symbol(id, &path, SYMBOL_FREE, ""))?;
        (abi, run, free)
    };
    // SAFETY: `abi` takes no argument and reads nothing.
    let reported = ContractVersion::from_bits(unsafe { abi() });
    reported.check("ABI", ABI_VERSION, id)?;
    let native = Arc::new(Native { library, run, free, abi: reported, symbols: OnceLock::new() });
    native.check_manifest(d)?;
    native.resolve_hooks(d, &path)?;
    cache.insert(path, native.clone());
    Ok(native)
}

impl Native {
    /// For a manifest that declares `exports`: resolves `monorm_ext_init`, `monorm_ext_drop_state` and `monorm_ext_hooks` once,
    /// then checks on every open that the hook table has a hook for each export. A library that a cache hit returns is checked again.
    fn resolve_hooks(&self, d: &Dynamic, path: &Path) -> Result<(), String> {
        if d.manifest.exports.is_empty() { return Ok(()); }
        let id = &d.manifest.id;
        let symbols = match self.symbols.get() {
            Some(symbols) => symbols,
            None => { let read = self.read_symbols(id, path)?; self.symbols.get_or_init(|| read) }
        };
        match d.manifest.exports.iter().find(|e| symbols.find(&e.id).is_none()) {
            Some(export) => Err(format!("extension {id}: the manifest declares the export {}, but the hook table of {} has no hook of that name; fix the export id or add the hook to `extension!`", export.id, path.display())),
            None => Ok(()),
        }
    }

    fn read_symbols(&self, id: &str, path: &Path) -> Result<HookSymbols, String> {
        let missing = |symbol: &[u8]| no_symbol(id, path, symbol, ", and the manifest declares exports");
        // SAFETY: the symbol types are the ABI of monorm::abi; the ABI version was checked before this call.
        let (init, drop_state, table) = unsafe {
            let init = self.library.get::<InitFn>(SYMBOL_INIT).ok().map(|s| *s);
            let drop_state = self.library.get::<DropStateFn>(SYMBOL_DROP_STATE).ok().map(|s| *s);
            let hooks = *self.library.get::<HooksFn>(SYMBOL_HOOKS).map_err(|_| missing(SYMBOL_HOOKS))?;
            (init, drop_state, hooks())
        };
        if init.is_some() && drop_state.is_none() { return Err(missing(SYMBOL_DROP_STATE)); }
        let mut hooks = vec![];
        if !table.is_null() {
            // SAFETY: the table and its entries are immutable statics of the library, which stays loaded.
            let table = unsafe { &*table };
            let entries = if table.len == 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(table.entries, table.len) } };
            for entry in entries {
                // SAFETY: the name is a static string of the library.
                let name = unsafe { std::slice::from_raw_parts(entry.name_ptr, entry.name_len) };
                let name = std::str::from_utf8(name).map_err(|_| format!("extension {id}: a hook name is not UTF-8"))?;
                hooks.push((name.to_owned(), entry.call));
            }
        }
        Ok(HookSymbols { init, drop_state, hooks })
    }

    /// The symbols of a library that a manifest with `exports` opened.
    fn symbols(&self, id: &str) -> Result<&HookSymbols, String> {
        self.symbols.get().ok_or_else(|| no_exports(id))
    }

    fn check_manifest(&self, d: &Dynamic) -> Result<(), String> {
        if Some(self.abi) == d.manifest.abi { return Ok(()); }
        Err(format!("extension {}: the library reports ABI {}, the manifest says {}; rebuild the library or fix the manifest", d.manifest.id, self.abi, d.manifest.abi.map_or_else(String::new, |v| v.to_string())))
    }

    fn call(&self, id: &str, pass: &str, ir: &SchemaIr) -> Result<SchemaIr, String> {
        let json = serde_json::to_vec(ir).map_err(|e| e.to_string())?;
        let mut out = Buffer { ptr: std::ptr::null_mut(), len: 0 };
        // SAFETY: the ranges are valid for the call and `out` is writable; the buffer is freed once, by its owner.
        let (status, text) = unsafe {
            let status = (self.run)(pass.as_ptr(), pass.len(), json.as_ptr(), json.len(), &mut out);
            let text = if out.ptr.is_null() { vec![] } else { std::slice::from_raw_parts(out.ptr, out.len).to_vec() };
            (self.free)(out.ptr, out.len);
            (status, text)
        };
        if status == STATUS_OK {
            return serde_json::from_slice(&text).map_err(|e| format!("extension {id}: pass {pass} returned an IR that does not parse: {e}"));
        }
        Err(call_error(id, &format!("pass {pass}"), status, &String::from_utf8_lossy(&text)))
    }
}

/// An opened library of a manifest that declares `exports`: its hooks and its state.
#[derive(Clone)]
pub struct Library { native: Arc<Native>, id: String, exports: Vec<monorm::extension::Export> }

/// The state that `monorm_ext_init` returned. Dropping it calls `monorm_ext_drop_state` once.
pub struct State { native: Arc<Native>, id: String, raw: *mut c_void }

/// A hook that `State::hook` resolved by name. It holds the library, so the pointer stays valid, and only the states of that library call it.
#[derive(Clone)]
pub struct Hook { native: Arc<Native>, call: HookFn, name: String }

impl Hook {
    pub fn name(&self) -> &str { &self.name }
}

/// A hook that is a function of this process, with no library on disk, for tests of the planner and the executor.
#[cfg(feature = "testing")]
pub fn in_process_hook(name: &str, call: HookFn) -> (State, Hook) {
    unsafe extern "C" fn no_run(_: *const u8, _: usize, _: *const u8, _: usize, _: *mut Buffer) -> i32 { STATUS_OK }
    unsafe extern "C" fn free(ptr: *mut u8, len: usize) {
        // SAFETY: the hooks of the tests leak their buffers with `Value::leak`.
        unsafe { monorm::abi::free(ptr, len) }
    }
    #[cfg(unix)]
    let library: libloading::Library = libloading::os::unix::Library::this().into();
    #[cfg(windows)]
    let library: libloading::Library = libloading::os::windows::Library::this().expect("the process has a module handle").into();
    let hooks = vec![(name.to_owned(), call)];
    let native = Arc::new(Native { library, run: no_run, free, abi: ABI_VERSION, symbols: OnceLock::from(HookSymbols { init: None, drop_state: None, hooks }) });
    let hook = Hook { native: native.clone(), call, name: name.to_owned() };
    (State { native, id: "in-process".to_owned(), raw: std::ptr::null_mut() }, hook)
}

// SAFETY: a state is `Send + Sync` by the ABI (see `monorm::abi`): the host may call the hooks of one state
// from several threads at once and drop it on another thread. `raw` is the only field that is not `Send + Sync` by itself.
unsafe impl Send for State {}
// SAFETY: see `Send`.
unsafe impl Sync for State {}

impl Plan {
    /// Opens the library of the selected extension `id`. A manifest without `exports` has no hooks to open.
    pub fn library(&self, id: &str) -> Result<Library, String> {
        let d = self.dynamic.iter().find(|d| d.manifest.id == id).ok_or_else(|| format!("extension {id} is not a selected library"))?;
        if d.manifest.exports.is_empty() { return Err(no_exports(id)); }
        Ok(Library { native: open(d)?, id: id.to_owned(), exports: d.manifest.exports.clone() })
    }
}

/// Opens the library of the package installed in `dir`. `define()` calls this for each package that has hook bindings.
/// It reads the manifest and checks the library against it (`check_library`, then the ABI and the hook table in `open`).
/// `hooks::bind` then checks each bound export.
pub fn open_package(id: &str, dir: &Path) -> Result<Library, String> {
    let d = read_manifest(id, &dir.join(MANIFEST_FILE))?;
    check_library(&d)?;
    if d.manifest.exports.is_empty() { return Err(no_exports(id)); }
    Ok(Library { native: open(&d)?, id: id.to_owned(), exports: d.manifest.exports.clone() })
}

impl Library {
    /// The manifest entry of the export `id`.
    pub fn export(&self, id: &str) -> Option<&monorm::extension::Export> { self.exports.iter().find(|e| e.id == id) }

    /// Calls `monorm_ext_init` with the JSON of the `extension_data` entry. A library without `init` gets no state.
    pub fn init(&self, data: &serde_json::Value) -> Result<State, String> {
        let symbols = self.native.symbols(&self.id)?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        if let Some(init) = symbols.init {
            let json = serde_json::to_vec(data).map_err(|e| e.to_string())?;
            let mut error = Buffer { ptr: std::ptr::null_mut(), len: 0 };
            // SAFETY: the range and the out pointers are valid for the call; the buffer is freed once, by its owner.
            let (status, text) = unsafe {
                let status = init(json.as_ptr(), json.len(), &mut raw, &mut error);
                let text = if error.ptr.is_null() { vec![] } else { std::slice::from_raw_parts(error.ptr, error.len).to_vec() };
                (self.native.free)(error.ptr, error.len);
                (status, text)
            };
            if status != STATUS_OK { return Err(call_error(&self.id, "init", status, &String::from_utf8_lossy(&text))); }
        }
        Ok(State { native: self.native.clone(), id: self.id.clone(), raw })
    }
}

impl State {
    /// Looks up the hook `name` of the library once, so that a write does not search the table again.
    pub fn hook(&self, name: &str) -> Option<Hook> {
        let call = self.native.symbols(&self.id).ok()?.find(name)?;
        Some(Hook { native: self.native.clone(), call, name: name.to_owned() })
    }

    /// Calls the hook `name` with the arguments and the request context.
    pub fn call(&self, name: &str, args: &[Arg], context: &Context) -> Result<Value, String> {
        let hook = self.hook(name).ok_or_else(|| format!("extension {}: no hook {name}", self.id))?;
        self.call_hook(&hook, args, context)
    }

    /// Calls a resolved hook. A hook that fails with its own text gives that text and nothing else: the caller names the place.
    pub fn call_hook(&self, hook: &Hook, args: &[Arg], context: &Context) -> Result<Value, String> {
        if !Arc::ptr_eq(&self.native, &hook.native) {
            return Err(format!("extension {}: the hook {} belongs to another library", self.id, hook.name));
        }
        let raw_args: Vec<OrmArg> = args.iter().map(Arg::borrow).collect();
        let raw_context: Vec<OrmArg> = context.values.iter().map(Arg::borrow).collect();
        let ctx = OrmContext { args: raw_context.as_ptr(), len: raw_context.len() };
        let mut out = OrmValue::NULL;
        // SAFETY: the arguments live through the call and `out` is writable; the state is the one that `init` returned.
        let status = unsafe { (hook.call)(self.raw, raw_args.as_ptr(), raw_args.len(), &ctx, &mut out) };
        // SAFETY: the library wrote `out` on every status. It is copied here; only a tag that `owns_bytes` holds a buffer, and it is freed once.
        let value = unsafe {
            let value = Value::from_raw(&out);
            if owns_bytes(out.tag) { (self.native.free)(out.ptr as *mut u8, out.len); }
            value
        };
        let what = || format!("hook {}", hook.name);
        match (status, value) {
            (STATUS_OK, Ok(value)) => Ok(value),
            (STATUS_OK, Err(e)) => Err(format!("extension {}: {} returned a value that does not read: {e}", self.id, what())),
            (STATUS_ERROR, Ok(Value::Text(text))) => Err(text),
            (status, value) => {
                let text = match value {
                    Ok(Value::Text(text)) => text,
                    Ok(other) => format!("{other:?}"),
                    Err(e) => format!("the value that came with status {status} does not read: {e}"),
                };
                Err(call_error(&self.id, &what(), status, &text))
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if self.raw.is_null() { return; }
        if let Some(drop_state) = self.native.symbols.get().and_then(|s| s.drop_state) {
            // SAFETY: `raw` is the state that `init` of this library returned, and it drops once.
            unsafe { drop_state(self.raw) };
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_old_extension_round_trip_keeps_display_labels() {
        let source = r#"
app settings {
  title = "Publishing"
}
type Address {
  city String @label("City")
  @@label("Postal address")
}
model Author {
  id Int @id
  address Address @label("Home")
  books Book[] @label("Published books")
}
model Book {
  id Int @id
  author_id Int
  author Author @relation(fields: [author_id], references: [id]) @label("Written by")
}
"#;
        let plain = source.lines()
            .filter(|line| !line.contains("@@label") && !line.contains("title ="))
            .map(|line| line.split(" @label").next().unwrap())
            .collect::<Vec<_>>().join("\n");
        let before = crate::dsl::compile(source, None).unwrap();
        let mut after = crate::dsl::compile(&plain, None).unwrap();
        super::preserve_display_labels(&before, &mut after);
        assert_eq!(serde_json::to_value(before).unwrap(), serde_json::to_value(after).unwrap());
    }

    #[test]
    fn an_old_library_gets_the_check_flag_of_an_enum_back() {
        let source = "enum Phase {\n  open\n  done\n  @@storage(text, check: false)\n}\nmodel Job {\n  id Int @id\n  phase Phase\n}";
        let before = crate::dsl::compile(source, None).unwrap();
        let mut json = serde_json::to_value(&before).unwrap();
        json["enums"][0].as_object_mut().unwrap().remove("check").unwrap();
        let mut after: SchemaIr = serde_json::from_value(json).unwrap();
        assert!(after.enums[0].check);
        super::preserve_enum_checks(&before, &mut after);
        assert!(!after.enums[0].check);
    }

    use super::*;
    use monorm::abi::TAG_INT;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn install(dir: &Path, id: &str, body: &str) -> (String, PathBuf) {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(MANIFEST_FILE);
        std::fs::write(&path, format!("id = \"{id}\"\nversion = \"1.0.0\"\nschema_contract = \"5.0\"\nabi = \"0.2\"\nlibrary = \"none\"\nlanguages = [\"python\"]\ndatabases = [\"sqlite\"]\n{body}")).unwrap();
        (id.to_owned(), path)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("monorm-loader-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        dir
    }

    fn select(available: &[(String, PathBuf)], used: &BTreeSet<String>, named: &[String]) -> Result<Option<Plan>, String> {
        plan(available, used, false, named, &[])
    }

    fn used(namespace: &str) -> BTreeSet<String> { [namespace.to_owned()].into() }

    const TAG: &str = "[[attributes]]\nname = \"acme.tag\"\ntarget = \"model\"\n";
    const KIT: &str = "[[attributes]]\nname = \"kit.x\"\ntarget = \"model\"\n";

    fn this_library() -> libloading::Library {
        #[cfg(unix)]
        { libloading::os::unix::Library::this().into() }
        #[cfg(windows)]
        { libloading::os::windows::Library::this().expect("the process has a module handle").into() }
    }

    unsafe extern "C" fn no_run(_: *const u8, _: usize, _: *const u8, _: usize, _: *mut Buffer) -> i32 { STATUS_OK }

    unsafe extern "C" fn real_free(ptr: *mut u8, len: usize) {
        // SAFETY: the tests give it only the buffers that `Value::leak` made.
        unsafe { monorm::abi::free(ptr, len) }
    }

    /// A hook that writes `$value` to `out` and returns `$status`.
    macro_rules! hook {
        ($status:expr, $value:expr) => {{
            unsafe extern "C" fn hook(_: *const c_void, _: *const OrmArg, _: usize, _: *const OrmContext, out: *mut OrmValue) -> i32 {
                // SAFETY: `State::call` passes a writable `out`.
                unsafe { *out = $value };
                $status
            }
            hook as HookFn
        }};
    }

    /// A library that is no file: its `free` and its hooks are functions of the test binary.
    fn fake(free: FreeFn, hooks: &[(&str, HookFn)]) -> Arc<Native> {
        let hooks = hooks.iter().map(|(name, hook)| ((*name).to_owned(), *hook)).collect();
        Arc::new(Native { library: this_library(), run: no_run, free, abi: ABI_VERSION, symbols: OnceLock::from(HookSymbols { init: None, drop_state: None, hooks }) })
    }

    fn call(native: &Arc<Native>, name: &str) -> Result<Value, String> {
        State { native: native.clone(), id: "x".into(), raw: std::ptr::null_mut() }.call(name, &[], &Context::default())
    }

    #[test]
    fn a_platform_directory_wins_over_the_file_next_to_the_manifest() {
        let dir = scratch("library-in");
        std::fs::create_dir_all(dir.join("linux-arm64")).unwrap();
        let file = format!("{}x{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
        assert_eq!(library_in(&dir, "x", Some("linux-arm64")), dir.join(&file));
        std::fs::write(dir.join("linux-arm64").join(&file), "").unwrap();
        assert_eq!(library_in(&dir, "x", Some("linux-arm64")), dir.join("linux-arm64").join(&file));
        assert_eq!(library_in(&dir, "x", Some("linux-x64")), dir.join(&file));
        assert_eq!(library_in(&dir, "x", None), dir.join(&file));
        assert_eq!(library_in(&dir, "x.bin", Some("linux-arm64")), dir.join("x.bin"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_platform_key_adds_musl_for_a_musl_linux_build() {
        assert_eq!(key_of("linux", "x86_64", false), Some("linux-x64"));
        assert_eq!(key_of("linux", "x86_64", true), Some("linux-x64-musl"));
        assert_eq!(key_of("linux", "aarch64", true), Some("linux-arm64-musl"));
        assert_eq!(key_of("macos", "aarch64", false), Some("darwin-arm64"));
        assert_eq!(key_of("macos", "aarch64", true), None);
        // On a musl build (the musl CI job) the key of this process is a musl key.
        assert_eq!(platform_key().is_some_and(|key| key.ends_with("-musl")), cfg!(target_env = "musl"));
    }

    #[test]
    fn a_missing_library_error_names_the_platform_key() {
        let dir = scratch("missing-library");
        let error = open(&manifest_with_exports(&dir, &["a.one"])).err().unwrap();
        let key = platform_key().expect("the test platform has a key");
        assert!(error.starts_with("extension acme.audit: no library for platform ") && error.contains(key), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_library_that_does_not_load_names_the_platform_key() {
        let dir = scratch("bad-library");
        let manifest = manifest_with_exports(&dir, &["a.one"]);
        std::fs::write(library_path(&manifest), "not a library").unwrap();
        let error = open(&manifest).err().unwrap();
        let key = platform_key().expect("the test platform has a key");
        assert!(error.starts_with("extension acme.audit: cannot load ") && error.contains(&format!("on platform {key}: ")), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_scalar_value_holds_no_buffer_to_free() {
        static FREED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn free(_: *mut u8, _: usize) { FREED.fetch_add(1, Ordering::SeqCst); }
        // A library may leave any bytes in the `ptr` and `len` of a scalar.
        let native = fake(free, &[("x.int", hook!(STATUS_OK, OrmValue { tag: TAG_INT, int: 7, float: 0.0, ptr: 0x10 as *const u8, len: 99 }))]);
        assert_eq!(call(&native, "x.int"), Ok(Value::Int(7)));
        assert_eq!(FREED.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_text_value_is_freed_once_with_its_own_range() {
        static FREED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        unsafe extern "C" fn free(ptr: *mut u8, len: usize) {
            FREED.lock().unwrap().push(len);
            // SAFETY: `Value::leak` made the buffer.
            unsafe { monorm::abi::free(ptr, len) }
        }
        let native = fake(free, &[("x.text", hook!(STATUS_OK, Value::Text("hello".into()).leak()))]);
        assert_eq!(call(&native, "x.text"), Ok(Value::Text("hello".into())));
        assert_eq!(*FREED.lock().unwrap(), [5]);
    }

    #[test]
    fn a_failed_hook_keeps_its_name_and_its_status_when_its_value_does_not_read() {
        let native = fake(real_free, &[
            ("x.error", hook!(STATUS_ERROR, OrmValue { tag: 99, ..OrmValue::NULL })),
            ("x.panic", hook!(STATUS_PANIC, OrmValue { tag: 99, ..OrmValue::NULL })),
            ("x.ok", hook!(STATUS_OK, OrmValue { tag: 99, ..OrmValue::NULL })),
            ("x.boom", hook!(STATUS_ERROR, Value::Text("boom".into()).leak())),
            ("x.crash", hook!(STATUS_PANIC, Value::Text("boom".into()).leak())),
        ]);
        let reason = "the value that came with status";
        assert_eq!(call(&native, "x.error").unwrap_err(), format!("extension x: hook x.error: {reason} 1 does not read: unknown value tag 99"));
        assert_eq!(call(&native, "x.panic").unwrap_err(), format!("extension x: hook x.panic panicked: {reason} 2 does not read: unknown value tag 99"));
        assert_eq!(call(&native, "x.ok").unwrap_err(), "extension x: hook x.ok returned a value that does not read: unknown value tag 99");
        assert_eq!(call(&native, "x.boom").unwrap_err(), "boom");
        assert_eq!(call(&native, "x.crash").unwrap_err(), "extension x: hook x.crash panicked: boom");
        assert_eq!(call(&native, "x.gone").unwrap_err(), "extension x: no hook x.gone");
    }

    #[test]
    fn a_resolved_hook_runs_only_on_a_state_of_its_own_library() {
        let first = fake(real_free, &[("x.ok", hook!(STATUS_OK, Value::Text("one".into()).leak()))]);
        let second = fake(real_free, &[("x.ok", hook!(STATUS_OK, Value::Text("two".into()).leak()))]);
        let state = |native: &Arc<Native>| State { native: native.clone(), id: "x".into(), raw: std::ptr::null_mut() };
        let hook = state(&first).hook("x.ok").expect("the table has the hook");
        assert!(state(&first).hook("x.gone").is_none());
        assert_eq!(state(&first).call_hook(&hook, &[], &Context::default()), Ok(Value::Text("one".into())));
        let error = state(&second).call_hook(&hook, &[], &Context::default()).unwrap_err();
        assert_eq!(error, "extension x: the hook x.ok belongs to another library");
    }

    #[test]
    fn a_state_may_cross_threads() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<State>();
        assert_send_sync::<Library>();
    }

    fn manifest_with_exports(dir: &Path, ids: &[&str]) -> Dynamic {
        let exports: String = ids.iter().map(|id| format!("[[exports]]\nid = \"{id}\"\npoint = 1\ninput = \"string\"\noutput = \"string\"\n")).collect();
        let (id, path) = install(dir, "acme.audit", &exports);
        read_manifest(&id, &path).unwrap()
    }

    #[test]
    fn the_hook_table_has_a_hook_for_each_export_of_the_manifest() {
        let dir = scratch("table");
        let native = fake(real_free, &[("a.one", hook!(STATUS_OK, OrmValue::NULL))]);
        let library = Path::new("libacme.so");
        assert_eq!(native.resolve_hooks(&manifest_with_exports(&dir, &["a.one"]), library), Ok(()));
        // The symbols are resolved already, as on the second open of a library: the check runs again.
        let error = native.resolve_hooks(&manifest_with_exports(&dir, &["a.one", "a.gone"]), library).unwrap_err();
        assert!(error.contains("extension acme.audit") && error.contains("the export a.gone") && error.contains("libacme.so") && error.contains("no hook of that name"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_manifest_without_exports_has_no_library_to_open() {
        let dir = scratch("noexports");
        let (id, path) = install(&dir, "acme.audit", TAG);
        let plan = select(&[(id, path)], &BTreeSet::new(), &["acme.audit".into()]).unwrap().unwrap();
        // The library `none` does not exist: the refusal comes before any load.
        assert_eq!(plan.library("acme.audit").err().unwrap(), "extension acme.audit: the manifest declares no exports");
        assert_eq!(plan.library("acme.gone").err().unwrap(), "extension acme.gone is not a selected library");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_export_cannot_declare_bytes_as_its_type() {
        // The value of a hook may be bytes at run time, but a column type has no bytes: the manifest refuses it.
        let dir = scratch("bytes");
        let (id, path) = install(&dir, "acme.audit", "[[exports]]\nid = \"a.bytes\"\npoint = 1\ninput = \"bytes\"\noutput = \"string\"\n");
        let error = read_manifest(&id, &path).err().unwrap();
        assert!(error.starts_with("extension acme.audit: ") && error.contains("input = \"bytes\"") && error.contains("not an export type"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn it_selects_an_extension_by_the_namespace_that_the_schema_uses() {
        let dir = scratch("select");
        let available = [install(&dir.join("a"), "acme.audit", TAG), install(&dir.join("b"), "other.kit", KIT)];
        let plan = select(&available, &used("acme"), &[]).unwrap().unwrap();
        assert_eq!(plan.manifests.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["acme.audit"]);
        assert!(select(&available, &BTreeSet::new(), &[]).unwrap().is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_spread_selects_its_owner_and_names_the_manifests_that_can_own_it() {
        let dir = scratch("spread");
        let owner = "[[attributes]]\nname = \"mix.in\"\ntarget = \"model\"\nspread = true\n[[attributes.positional]]\nkind = \"model_list\"\nrequired = true\n";
        let broken = dir.join("broken.toml");
        let tag = install(&dir.join("a"), "acme.audit", TAG);
        std::fs::write(&broken, "id = [").unwrap();
        let broken = ("acme.broken".to_owned(), broken);
        let available = [tag.clone(), install(&dir.join("b"), "acme.mix", owner), broken.clone()];
        let ids = |spreads| plan(&available, &BTreeSet::new(), spreads, &[], &[]).unwrap().map(|p| p.manifests.iter().map(|m| m.id.clone()).collect::<Vec<_>>());
        assert_eq!(ids(true), Some(vec!["acme.mix".to_owned()]));
        assert_eq!(ids(false), None);
        let error = plan(&[tag, broken], &BTreeSet::new(), true, &[], &[]).err().unwrap();
        assert!(error.contains("spread") && error.contains("do not parse") && error.contains("acme.broken"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_generator_key_selects_an_extension_without_an_attribute() {
        let dir = scratch("named");
        let available = [install(&dir, "acme.audit", TAG)];
        assert!(select(&available, &BTreeSet::new(), &["acme.audit".into()]).unwrap().is_some());
        let error = select(&available, &BTreeSet::new(), &["acme.gone".into()]).err().unwrap();
        assert!(error.contains("acme.gone") && error.contains("not installed") && error.contains("--extension"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_generator_key_may_name_an_extension_that_the_artifact_has() {
        let compiled: Manifest = toml::from_str("id = \"acme.compiled\"\nversion = \"1.0.0\"\nschema_contract = \"5.0\"\nlanguages = []\ndatabases = []\n").unwrap();
        assert!(plan(&[], &BTreeSet::new(), false, &["acme.compiled".into()], &[compiled]).unwrap().is_none());
    }

    #[test]
    fn two_installed_packages_with_one_id_name_both_paths() {
        let dir = scratch("twice");
        let available = [install(&dir.join("a"), "acme.audit", TAG), install(&dir.join("b"), "acme.audit", TAG)];
        let error = select(&available, &BTreeSet::new(), &[]).err().unwrap();
        assert!(error.contains("installed twice") && error.contains("/a/") && error.contains("/b/"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_manifest_must_match_its_id_and_describe_a_library() {
        let dir = scratch("manifest");
        let (_, path) = install(&dir, "acme.audit", TAG);
        assert!(read_manifest("acme.other", &path).err().unwrap().contains("describes acme.audit"));
        std::fs::write(&path, "id = \"acme.audit\"\nversion = \"1\"\nschema_contract = 5\nlanguages = []\ndatabases = []\n").unwrap();
        assert!(check_library(&read_manifest("acme.audit", &path).unwrap()).err().unwrap().contains("no `abi`"));
        assert!(read_manifest("acme.audit", &dir.join("gone.toml")).err().unwrap().contains("gone.toml"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_wrong_id_fails_only_for_a_package_that_the_compile_selects() {
        let dir = scratch("id");
        let (_, path) = install(&dir, "acme.audit", TAG);
        let available = [("acme.other".to_owned(), path)];
        assert!(select(&available, &BTreeSet::new(), &[]).unwrap().is_none());
        for selected in [select(&available, &used("acme"), &[]), select(&available, &BTreeSet::new(), &["acme.other".into()])] {
            assert!(selected.err().unwrap().contains("describes acme.audit"));
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_selected_extensions_with_one_attribute_conflict() {
        let dir = scratch("conflict");
        let available = [install(&dir.join("a"), "acme.audit", TAG), install(&dir.join("b"), "acme.rival", TAG)];
        let error = select(&available, &used("acme"), &[]).err().unwrap();
        assert!(error.contains("acme.tag") && error.contains("acme.audit") && error.contains("acme.rival"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_unrelated_package_that_is_no_library_never_fails_a_compile() {
        let dir = scratch("unrelated");
        let (_, other) = install(&dir.join("b"), "other.kit", KIT);
        std::fs::write(&other, format!("id = \"other.kit\"\nversion = \"1\"\nschema_contract = \"5.0\"\nlanguages = []\ndatabases = []\n{KIT}")).unwrap();
        let available = [install(&dir.join("a"), "acme.audit", TAG), ("other.kit".to_owned(), other.clone())];
        assert!(select(&available, &used("acme"), &[]).unwrap().is_some());
        let error = select(&available, &used("kit"), &[]).err().unwrap();
        assert!(error.contains("no `abi`"), "{error}");
        let error = select(&available, &BTreeSet::new(), &["other.kit".into()]).err().unwrap();
        assert!(error.contains("no `abi`"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_manifest_of_a_later_release_fails_only_for_a_package_that_the_compile_selects() {
        // The later release adds a key to the manifest, or to one of its attributes.
        let later = format!("{}.{}", SCHEMA_CONTRACT_VERSION.major, SCHEMA_CONTRACT_VERSION.minor + 1);
        for (name, extra) in [("later", format!("future_field = true\n{KIT}")), ("later-attribute", format!("{KIT}field_type = \"Money\"\nfuture_key = true\n")), ("later-adapters", format!("{KIT}\n[python]\nfield_adapters = [{{ adapter = \"a.b.v1\", install = \"install\", value = \"X\" }}]\n"))] {
            let dir = scratch(name);
            let (_, newer) = install(&dir.join("b"), "other.kit", &extra);
            std::fs::write(&newer, std::fs::read_to_string(&newer).unwrap().replace("schema_contract = \"5.0\"", &format!("schema_contract = \"{later}\""))).unwrap();
            let available = [install(&dir.join("a"), "acme.audit", TAG), ("other.kit".to_owned(), newer)];
            assert!(select(&available, &used("acme"), &[]).unwrap().is_some());
            for selected in [select(&available, &used("kit"), &[]), select(&available, &BTreeSet::new(), &["other.kit".into()])] {
                let error = selected.err().unwrap();
                assert!(error.contains("other.kit") && error.contains(&format!("schema contract {later}")) && error.contains(&format!("schema contract {SCHEMA_CONTRACT_VERSION}")) && error.contains("newer than this engine") && error.contains("update the ORM"), "{error}");
            }
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn an_unknown_field_without_a_newer_version_is_a_manifest_error() {
        let dir = scratch("unknown");
        let (id, path) = install(&dir, "acme.audit", &format!("future_field = true\n{TAG}"));
        let error = select(&[(id, path)], &used("acme"), &[]).err().unwrap();
        assert!(error.contains("future_field"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_manifest_that_does_not_parse_is_named_only_when_no_other_extension_owns_the_namespace() {
        let dir = scratch("broken");
        let (_, broken) = install(&dir.join("b"), "other.kit", KIT);
        std::fs::write(&broken, "id = \"other.kit\"\nversion = [").unwrap();
        let available = [install(&dir.join("a"), "acme.audit", TAG), ("other.kit".to_owned(), broken.clone())];
        assert!(select(&available, &used("acme"), &[]).unwrap().is_some());
        assert!(select(&available, &BTreeSet::new(), &[]).unwrap().is_none());
        let error = select(&available, &used("kit"), &[]).err().unwrap();
        assert!(error.contains("namespace kit") && error.contains("do not parse") && error.contains(&broken.display().to_string()), "{error}");
        let error = select(&available, &BTreeSet::new(), &["other.kit".into()]).err().unwrap();
        assert!(error.contains(&broken.display().to_string()) && !error.contains("namespace"), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_missing_library_file_names_the_path() {
        let dir = scratch("library");
        let (id, path) = install(&dir, "acme.audit", TAG);
        let plan = select(&[(id, path)], &BTreeSet::new(), &["acme.audit".into()]).unwrap().unwrap();
        let error = plan.load().err().unwrap();
        assert!(error.contains("acme.audit") && (error.contains("libnone") || error.contains("none.dll")), "{error}");
        std::fs::remove_dir_all(&dir).ok();
    }

    const PHASES: [Phase; 8] = [Phase::Expansion, Phase::Declaration, Phase::Logical, Phase::Storage, Phase::Behavior, Phase::LateBehavior, Phase::Validation, Phase::Generation];

    /// A schema with the unmanaged model `Legacy`; `extra` sets more fields of the model. A phase from `Storage` on has the physical snapshot.
    fn legacy(extra: serde_json::Value, phase: Phase) -> SchemaIr {
        let mut model = serde_json::json!({ "name": "Legacy", "table": "legacy", "managed": false, "fields": [] });
        model.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let mut ir: SchemaIr = serde_json::from_value(serde_json::json!({ "models": [model] })).unwrap();
        if phase >= Phase::Storage { ir.behavior.storage = Some(monorm::extension::PhysicalSchema { models: ir.models.clone() }); }
        ir
    }

    fn guard(before: &SchemaIr, after: &SchemaIr) -> Result<SchemaIr, String> {
        let mut after = after.clone();
        guard_unmanaged_models(before, &mut after, "acme.audit").map(|()| after)
    }

    #[test]
    fn a_pass_in_any_phase_cannot_add_an_object_to_an_unmanaged_model() {
        let trigger = serde_json::json!({ "name": "t", "timing": "after", "events": ["insert"], "function": "f" });
        let objects = [
            ("index", serde_json::json!({ "indexes": [{ "columns": [] }] })),
            ("constraint", serde_json::json!({ "constraints": [{ "kind": "check", "expr": "true" }] })),
            ("trigger", serde_json::json!({ "triggers": [trigger] })),
            ("policy", serde_json::json!({ "policies": [{ "name": "p" }] })),
            ("rls", serde_json::json!({ "rls": { "enabled": true } })),
            ("partition", serde_json::json!({ "partition": { "strategy": "range", "keys": [] } })),
        ];
        for phase in PHASES {
            for (kind, extra) in &objects {
                let error = guard(&legacy(serde_json::json!({}), phase), &legacy(extra.clone(), phase)).err()
                    .unwrap_or_else(|| panic!("a {kind} passed in {phase:?}"));
                assert!(error.contains("acme.audit") && error.contains("Legacy"), "{error}");
            }
        }
    }

    #[test]
    fn a_pass_in_any_phase_cannot_change_an_object_that_an_unmanaged_model_has() {
        let before = serde_json::json!({ "indexes": [{ "columns": [] }] });
        let after = serde_json::json!({ "indexes": [{ "columns": [], "unique": true }] });
        for phase in PHASES {
            assert!(guard(&legacy(before.clone(), phase), &legacy(after.clone(), phase)).is_err(), "{phase:?}");
        }
    }

    #[test]
    fn a_pass_that_adds_a_trigger_record_or_changes_a_bound_function_fails() {
        let trigger = serde_json::json!({ "name": "t", "timing": "after", "events": ["insert"], "function": "f" });
        let function = |body: &str| serde_json::json!({ "name": "f", "returns": "trigger", "body": body });
        for phase in PHASES {
            let before = legacy(serde_json::json!({}), phase);
            let mut after = before.clone();
            after.behavior.added_triggers.push(monorm::extension::AddedTrigger { model: "Legacy".into(), trigger: serde_json::from_value(trigger.clone()).unwrap() });
            assert!(guard(&before, &after).is_err(), "added trigger in {phase:?}");

            let mut before = legacy(serde_json::json!({ "triggers": [trigger.clone()] }), phase);
            before.functions.push(serde_json::from_value(function("old")).unwrap());
            let mut after = before.clone();
            after.functions = vec![serde_json::from_value(function("new")).unwrap()];
            assert!(guard(&before, &after).is_err(), "bound function in {phase:?}");
        }
    }

    #[test]
    fn a_pass_that_leaves_an_unmanaged_model_alone_passes_and_an_old_library_gets_the_flag_back() {
        for phase in PHASES {
            let before = legacy(serde_json::json!({ "indexes": [{ "columns": [] }] }), phase);
            let same = guard(&before, &before).unwrap();
            assert!(same.models.iter().all(|m| !m.managed), "{phase:?}");

            // A library built before contract 5.11 writes the model back without `managed`.
            let mut dropped = serde_json::to_value(&before).unwrap();
            dropped["models"][0].as_object_mut().unwrap().remove("managed");
            if phase >= Phase::Storage { dropped["behavior"]["storage"]["models"][0].as_object_mut().unwrap().remove("managed"); }
            let dropped: SchemaIr = serde_json::from_value(dropped).unwrap();
            assert!(dropped.models[0].managed, "the test input lost the flag");
            let fixed = guard(&before, &dropped).unwrap();
            assert!(fixed.models.iter().chain(fixed.behavior.storage.iter().flat_map(|s| &s.models)).all(|m| !m.managed), "{phase:?}");
        }
    }

    #[test]
    fn a_managed_model_is_not_guarded() {
        let mut before = legacy(serde_json::json!({}), Phase::Storage);
        before.models[0].managed = true;
        before.behavior.storage.as_mut().unwrap().models[0].managed = true;
        let after = legacy(serde_json::json!({ "indexes": [{ "columns": [] }] }), Phase::Storage);
        assert!(guard(&before, &after).is_ok());
    }
}

/// The models and fields of the IR that hold a generated column.
fn generated_fields(ir: &SchemaIr) -> std::collections::HashSet<(String, String)> {
    ir.models.iter().flat_map(|m| m.fields.iter().filter(|f| f.generated.is_some()).map(|f| (m.name.clone(), f.name.clone()))).collect()
}

/// Condition and union fields that older extension libraries could drop on an IR round trip.
fn conditioned_relations(ir: &SchemaIr) -> BTreeMap<(String, String), (bool, bool)> {
    ir.models.iter().flat_map(|m| m.relations.iter().map(|r| {
        ((m.name.clone(), r.name.clone()), (!r.conditions.is_empty(), !r.members.is_empty()))
    })).collect()
}
