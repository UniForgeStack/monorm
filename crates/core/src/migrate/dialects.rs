//! The project in logical form for each supported dialect, and the lowering of a migration for each.
//!
//! One migration set serves every dialect, so the logical state must not depend on the dialect that
//! compiled it. A difference is an error: it names the model and the part of it that differs.

use std::path::Path;


use super::logical::{self, name_of, Project, State};
use super::ops::MigrationFile;
use super::render::{self, Direction};
use crate::dialect::Dialect;
use crate::dsl::{self, CompiledProject, Installed};

/// Every dialect that a migration can lower for.
pub const DIALECTS: [Dialect; 2] = [Dialect::Postgres, Dialect::Sqlite];

/// A compiled project with its logical form.
pub struct Compiled {
    /// The compile result for the first dialect, as the other commands read it.
    pub compiled: CompiledProject,
    pub project: Project,
    /// A dialect on which the project does not compile is skipped, with a line here.
    pub warnings: Vec<String>,
}

/// Compiles the schema file `path` for its own dialect, then for each other dialect, and compares the logical states.
pub fn compile(path: &Path, installed: &Installed) -> Result<Compiled, String> {
    let compiled = dsl::compile_project_file_with(path, installed)?;
    let logical = compiled.logical.as_ref().ok_or("this compile mode has no logical stage")?;
    let project = Project::of(logical, &compiled.ir, &installed.extensions)?;
    let own = compiled.ir.dialect;
    let mut warnings = vec![];
    if installed.dialect.is_none() {
        for dialect in DIALECTS.into_iter().filter(|d| *d != own) {
            let other = Installed { dialect: Some(dialect), ..installed.clone() };
            let state = dsl::compile_project_file_with(path, &other).and_then(|c| logical::normalize(c.logical.as_ref().ok_or("no logical stage")?));
            match state {
                Ok(state) => {
                    if let Some(difference) = difference(&project.state, &state) {
                        return Err(format!("the schema is not the same on {} and {}: {difference}; one migration set must serve both", own.name(), dialect.name()));
                    }
                }
                Err(e) => warnings.push(format!("warning: the project does not compile on {}, so its migrations are not checked there: {e}", dialect.name())),
            }
        }
    }
    Ok(Compiled { compiled, project, warnings })
}

/// The first model or part of the project that the two states do not share, in words; `None` when equal.
fn difference(a: &State, b: &State) -> Option<String> {
    let (a, b) = (&logical::untagged(a), &logical::untagged(b));
    for (x, y) in a.models.iter().zip(&b.models) {
        if x != y {
            let part = match (x.as_object(), y.as_object()) {
                (Some(x), Some(y)) => x.keys().chain(y.keys()).find(|k| x.get(*k) != y.get(*k)).cloned(),
                _ => None,
            };
            return Some(format!("model {} differs{}", name_of(x), part.map(|p| format!(" in {p}")).unwrap_or_default()));
        }
    }
    if a.models.len() != b.models.len() {
        let longer = if a.models.len() > b.models.len() { &a.models } else { &b.models };
        return Some(format!("model {} exists on one of them only", name_of(&longer[a.models.len().min(b.models.len())])));
    }
    let parts: [(&str, bool); 5] = [("enums", a.enums != b.enums), ("extensions", a.extensions != b.extensions), ("functions", a.functions != b.functions), ("attributes", a.attributes != b.attributes), ("identities", a.identities != b.identities)];
    if let Some((part, _)) = parts.iter().find(|(_, differs)| *differs) { return Some(format!("the {part} differ")); }
    (a.residue != b.residue).then(|| "the project settings differ".to_owned())
}

/// The lines for each dialect on which `file` (the migration `name`, after `start`) does not lower, in either direction.
pub fn lowering_warnings(lowering: &logical::Lowering, app: &str, dir: &Path, name: &str, file: &MigrationFile, start: &State) -> Vec<String> {
    let mut out = vec![];
    for dialect in DIALECTS {
        let lowering = lowering.with_dialect(dialect);
        for direction in [Direction::Up, Direction::Down] {
            if let Err(e) = render::render(&lowering, app, name, dir, file, start, direction, None) {
                let way = if direction == Direction::Up { "up" } else { "down" };
                out.push(format!("warning: {name} does not lower for {} ({way}): {e}", dialect.name()));
                break;
            }
        }
    }
    out
}
