//! Applying and reverting the migrations of a directory (`monorm_core::migrate::files`) on
//! a database. The bindings and the `monorm` CLI all run this one implementation.
//!
//! A migration is a list of operations. [`monorm_core::migrate::render`] turns a range of them into
//! transaction groups. Each atomic group runs in one transaction under an advisory lock, with
//! the progress of its migration recorded in the same transaction. An operation with
//! `"atomic": false` runs alone outside a transaction, under a session lock, and marks itself
//! started before it runs.
//!
//! The `monorm_migration_state` table holds one row: the physical state that the database has after the
//! last run (the lowering of the applied operations, as a schema snapshot). Each group stores it in the
//! transaction that records its progress. [`plan_refresh`] compares it with the lowering of the replay under
//! the current code and settings: a difference is a refresh, which [`run_refresh`] runs in its own transaction
//! before the pending migrations, after [`plan_up`] checked them. [`plan_down`] refuses to start while a refresh is pending.
//!
//! The `monorm_migrations` table holds one row for each migration that has started. `ops_done` is
//! the number of operations applied from the start of the list, `ops_total` the length of the
//! list and `started` the operation that runs outside a transaction. A migration is applied when
//! `ops_done` equals `ops_total`. A migration that stopped halfway is refused by a plain run, which
//! prints the `--ops` slice that continues it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use monorm_core::dialect::Dialect;
use monorm_core::migrate::files::{self, MigrationEntry};
use monorm_core::migrate::histories::{Graph, Layout};
use monorm_core::migrate::logical::{self, Lowering, State};
use monorm_core::migrate::ops::MigrationFile;
use monorm_core::migrate::pg::ident;
use monorm_core::migrate::render::{self, Body, CodeCall, Direction, Group, Item, Rendered};
use monorm_core::migrate::Step;

use crate::db::{Driver, Executor, SessionLock, Transaction};
use crate::error::{Error, Result};

pub const TABLE: &str = "monorm_migrations";
/// The table of the one row that holds the applied physical state.
pub const STATE_TABLE: &str = "monorm_migration_state";
/// Arbitrary constant: the advisory lock serializing concurrent migrators.
pub const LOCK_ID: i64 = 0x6F72_6D6D;

/// One migration file.
#[derive(Debug, Clone)]
pub struct Migration {
    /// The record name: `<history name>/<file name>`, or the bare file name in a plain project.
    pub name: String,
    /// The `.json` file.
    pub path: PathBuf,
    /// The index of its history in the layout.
    pub history: usize,
    /// The file name without `.json`, and the part of the record name before it.
    stem: String,
    prefix: String,
    /// The app of its history for a plain `{{Model}}` in its SQL (`""` when no one app owns the history).
    app: String,
    /// The graph that holds it and its place there.
    node: Option<(Arc<Graph>, usize)>,
}

impl Migration {
    fn of(layout: &Layout, graph: &Arc<Graph>, i: usize) -> Migration {
        let n = &graph.nodes[i];
        Migration { name: n.record.clone(), path: n.entry.path.clone(), history: n.history, stem: n.entry.name.clone(), prefix: layout.histories[n.history].prefix(), app: layout.histories[n.history].writer_app().to_owned(), node: Some((graph.clone(), i)) }
    }

    #[cfg(test)]
    fn bare(name: &str) -> Migration {
        Migration { name: name.into(), path: PathBuf::new(), history: 0, stem: name.into(), prefix: String::new(), app: String::new(), node: None }
    }

    fn entry(&self) -> MigrationEntry {
        MigrationEntry { name: self.stem.clone(), path: self.path.clone() }
    }

    /// The file name without `.json`.
    pub fn stem(&self) -> &str {
        &self.stem
    }

    /// The directory of the file, and of the scripts it names.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub fn file(&self) -> Result<MigrationFile> {
        files::read(&self.entry()).map_err(Error::Migration)
    }

    /// The record names of the migrations this one replaces: empty unless it is a squash file.
    pub fn replaces(&self) -> Result<Vec<String>> {
        Ok(self.file()?.replaces.into_iter().map(|r| format!("{}{r}", self.prefix)).collect())
    }

    /// Hex SHA-256 of the file and the `.sql` files it names.
    pub fn checksum(&self) -> Result<String> {
        files::file_checksum(&self.entry()).map_err(Error::Migration)
    }

    /// The state before this migration: the replay of the migrations it needs.
    fn state_before(&self) -> Result<monorm_core::migrate::logical::State> {
        match &self.node {
            Some((graph, i)) => Ok(graph.state_before(*i)),
            None => files::state_before(self.dir(), &self.stem).map_err(Error::Migration),
        }
    }
}

/// The graph of the histories of `layout`, and its migrations in apply order, without the files that a squash file replaces.
fn load_graph(layout: &Layout) -> Result<(Arc<Graph>, Vec<Migration>)> {
    let graph = Arc::new(layout.graph().map_err(Error::Migration)?);
    let all = (0..graph.nodes.len()).map(|i| Migration::of(layout, &graph, i)).collect();
    Ok((graph, all))
}

/// The migrations of `layout` in apply order, without the files that a squash file replaces.
pub fn list(layout: impl Into<Layout>) -> Result<Vec<Migration>> {
    Ok(load_graph(&layout.into())?.1)
}

/// The place of `name` in the order of `statuses`: names compare by order key, not as text.
fn position(statuses: &[Status], name: &str) -> Result<usize> {
    statuses.iter().position(|s| s.migration.name == name).ok_or_else(|| Error::Migration(format!("no migration named {name}")))
}

/// A migration by name or number (`"3"`, `"0003"`, `"0003_add_tags"`), or `<history>/<name>` when the layout has several histories.
pub fn find(layout: impl Into<Layout>, name: &str) -> Result<Migration> {
    let layout = layout.into();
    let (graph, mut all) = load_graph(&layout)?;
    let at = layout.node_of(&graph, name).map_err(Error::Migration)?;
    Ok(all.swap_remove(at))
}

#[derive(Debug, Clone)]
pub struct Status {
    pub migration: Migration,
    pub applied: bool,
    /// When it was applied, as Postgres prints a `timestamptz`.
    pub applied_at: Option<String>,
    /// The operations done and the operations in all, for a migration that stopped halfway.
    pub partial: Option<(usize, usize)>,
}

/// What [`plan_down`] reverts.
#[derive(Debug, Clone)]
pub enum Down {
    /// The last `n` applied migrations.
    Steps(usize),
    /// Every migration after this one; `"zero"` reverts all.
    To(String),
}

/// The operations of one migration to run: numbers from 1, both ends included.
pub type Slice = (usize, Option<usize>);

fn lit(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

const ALLOW_HINT: &str = "pass --allow-destructive (Python: allow_destructive=True, TypeScript: { allowDestructive: true })";

/// One cell of a one-row query as a flag: `1` is true. A missing row is false.
async fn flag(conn: &dyn Executor, sql: String) -> Result<bool> {
    let rows = conn.query_text(sql).await?;
    Ok(rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()).is_some_and(|v| v == "1"))
}

/// Whether `table` exists. A missing table counts as empty, so a replay on a fresh
/// database needs no flag.
async fn exists(conn: &dyn Executor, table: &str) -> Result<bool> {
    let sql = match conn.dialect() {
        Dialect::Postgres => format!("SELECT CAST(to_regclass({}) IS NOT NULL AS integer)", lit(&ident(table))),
        Dialect::Sqlite => format!("SELECT CAST(EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = {}) AS integer)", lit(table)),
    };
    flag(conn, sql).await
}

/// Refuses a group when an operation in it can delete the data of a table with rows.
/// `what` starts the error text: the migration, and for a rollback its direction.
/// `in_tx` is true for a migration transaction: on PostgreSQL the check then locks the
/// table first, as the step itself will, so a write that commits later cannot slip past.
/// SQLite holds the write lock for the whole transaction already.
async fn gate(conn: &dyn Executor, what: &str, group: &Group, in_tx: bool) -> Result<()> {
    let mut seen: Vec<String> = vec![];
    for step in group_steps(group) {
        for d in &step.destructive {
            if seen.contains(&d.table) {
                continue;
            }
            if exists(conn, &d.table).await? {
                if in_tx && conn.dialect() == Dialect::Postgres {
                    conn.batch(format!("LOCK TABLE {} IN ACCESS EXCLUSIVE MODE", ident(&d.table))).await?;
                }
                if flag(conn, format!("SELECT CAST(EXISTS (SELECT 1 FROM {}) AS integer)", ident(&d.table))).await? {
                    return Err(Error::Migration(format!("{what} {}, and {} has rows; {ALLOW_HINT}", d.describe(), d.table)));
                }
            }
            seen.push(d.table.clone());
        }
    }
    Ok(())
}

fn group_steps(group: &Group) -> impl Iterator<Item = &Step> {
    group.items.iter().flat_map(|i| match &i.body {
        Body::Sql(s) => s.as_slice(),
        Body::Code(_) => &[],
    })
}

async fn has_column(conn: &dyn Executor, column: &str) -> Result<bool> {
    let sql = match conn.dialect() {
        Dialect::Postgres => format!("SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass({}) AND attname = {} AND NOT attisdropped", lit(TABLE), lit(column)),
        Dialect::Sqlite => format!("SELECT 1 FROM pragma_table_info({}) WHERE name = {}", lit(TABLE), lit(column)),
    };
    Ok(!conn.query_text(sql).await?.is_empty())
}

async fn ensure_table(conn: &dyn Executor) -> Result<()> {
    conn.batch(format!("CREATE TABLE IF NOT EXISTS {STATE_TABLE} (id integer PRIMARY KEY, state text NOT NULL)")).await?;
    let (timestamp, flag) = match conn.dialect() {
        Dialect::Postgres => ("timestamptz NOT NULL DEFAULT now()", "boolean NOT NULL DEFAULT false"),
        Dialect::Sqlite => ("text NOT NULL DEFAULT CURRENT_TIMESTAMP", "integer NOT NULL DEFAULT 0"),
    };
    conn.batch(format!(
        "CREATE TABLE IF NOT EXISTS {TABLE} (name text PRIMARY KEY, checksum text NOT NULL, applied_at {timestamp}, baseline {flag}, \
         ops_done integer NOT NULL DEFAULT 0, ops_total integer NOT NULL DEFAULT 0, started integer)"
    ))
    .await?;
    // A table made by an older version lacks columns; add them once, under the migration lock.
    // The lock helper reads the progress columns, so this does its own transaction.
    let mut missing = vec![];
    for (column, ddl) in [("baseline", flag), ("ops_done", "integer NOT NULL DEFAULT 0"), ("ops_total", "integer NOT NULL DEFAULT 0"), ("started", "integer")] {
        if !has_column(conn, column).await? {
            missing.push(format!("ALTER TABLE {TABLE} ADD COLUMN {}{column} {ddl}", if conn.dialect() == Dialect::Postgres { "IF NOT EXISTS " } else { "" }));
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let tx = conn.begin_migration().await?;
    let run = async {
        if conn.dialect() == Dialect::Postgres {
            take_xact_lock(&*tx).await?;
        }
        for sql in missing {
            tx.batch(sql).await?;
        }
        Ok::<_, Error>(())
    };
    match run.await {
        Ok(()) => Ok(tx.commit().await?),
        Err(e) => {
            let _ = Transaction::rollback(&*tx).await;
            Err(e)
        }
    }
}

/// Applied migrations that `baseline` recorded without running them.
async fn baselined(conn: &dyn Executor) -> Result<Vec<String>> {
    let rows = conn.query_text(format!("SELECT name FROM {TABLE} WHERE baseline ORDER BY name")).await?;
    Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
}

/// The row of one migration.
#[derive(Debug, Clone)]
struct Row {
    checksum: String,
    applied_at: String,
    done: usize,
    total: usize,
    started: Option<usize>,
}

impl Row {
    fn complete(&self) -> bool {
        self.done >= self.total
    }
}

fn count(cell: Option<String>) -> usize {
    cell.and_then(|v| v.parse().ok()).unwrap_or(0)
}

async fn applied(conn: &dyn Executor) -> Result<BTreeMap<String, Row>> {
    let rows = conn.query_text(format!("SELECT name, checksum, CAST(applied_at AS text), ops_done, ops_total, started FROM {TABLE} ORDER BY name")).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let mut it = r.into_iter();
            match (it.next().flatten(), it.next().flatten(), it.next().flatten()) {
                (Some(n), Some(c), Some(a)) => {
                    let (done, total, started) = (count(it.next().flatten()), count(it.next().flatten()), it.next().flatten().and_then(|v| v.parse().ok()));
                    Some((n, Row { checksum: c, applied_at: a, done, total, started }))
                }
                _ => None,
            }
        })
        .collect())
}

/// Every migration of `dir` and whether it is applied. Migrations recorded in the
/// database but missing from the directory are an error.
pub async fn status(conn: &dyn Executor, layout: impl Into<Layout>) -> Result<Vec<Status>> {
    Ok(statuses_of(conn, &layout.into()).await?.1)
}

/// [`status`] with the graph that its statuses follow, one for each node.
async fn statuses_of(conn: &dyn Executor, layout: &Layout) -> Result<(Arc<Graph>, Vec<Status>)> {
    ensure_table(conn).await?;
    read_statuses(conn, layout).await
}

/// [`statuses_of`] for a database that has the bookkeeping tables: it creates nothing.
async fn read_statuses(conn: &dyn Executor, layout: &Layout) -> Result<(Arc<Graph>, Vec<Status>)> {
    let (graph, all) = load_graph(layout)?;
    let mut done = applied(conn).await?;
    let mut out: Vec<Status> = vec![];
    for m in all {
        let replaces = m.replaces()?;
        let mut row = None;
        if replaces.is_empty() {
            row = done.remove(&m.name);
        } else {
            match squash_state(&m, &replaces, &done) {
                Squash::Own => row = done.remove(&m.name),
                Squash::Fresh => {}
                Squash::Replaced => {
                    let rows: Vec<Row> = replaces.iter().filter_map(|r| done.remove(r)).collect();
                    row = rows.into_iter().max_by(|a, b| a.applied_at.cmp(&b.applied_at));
                    if let Some(r) = &mut row {
                        r.done = r.total;
                    }
                }
                Squash::Partial(n) => {
                    return Err(Error::Migration(format!(
                        "the database applied {n} of the {} migrations that {} replaces; migrate it with a release before the squash",
                        replaces.len(),
                        m.name
                    )))
                }
                Squash::Unfinished(r) => {
                    return Err(Error::Migration(format!("{r}, which {} replaces, is only partly applied; finish it first", m.name)))
                }
            }
        }
        let partial = row.as_ref().filter(|r| !r.complete()).map(|r| (r.done, r.total));
        out.push(Status { applied: row.as_ref().is_some_and(Row::complete), applied_at: row.map(|r| r.applied_at), partial, migration: m });
    }
    if !done.is_empty() {
        let names: Vec<&str> = done.keys().map(String::as_str).collect();
        return Err(Error::Migration(format!(
            "the database has migrations missing from the directory: {}{}",
            names.join(", "),
            if layout.is_single() || names.iter().any(|n| n.contains('/')) { "" } else { "; a database from before the apps keeps bare names: prefix each with its history name and `/` in the monorm_migrations table" }
        )));
    }
    Ok((graph, out))
}

/// How the database stands to a squash file (one with `replaces`).
#[derive(Debug, PartialEq, Eq)]
enum Squash {
    /// The squash file itself is recorded (it ran, or the database adopted it).
    Own,
    /// All the replaced migrations are recorded and the squash file is not: adoption is due.
    Replaced,
    Fresh,
    /// Only this many of the replaced migrations are recorded.
    Partial(usize),
    /// A replaced migration is recorded but not finished.
    Unfinished(String),
}

fn squash_state(m: &Migration, replaces: &[String], done: &BTreeMap<String, Row>) -> Squash {
    if done.contains_key(&m.name) {
        return Squash::Own;
    }
    if let Some(r) = replaces.iter().find(|r| done.get(*r).is_some_and(|row| !row.complete())) {
        return Squash::Unfinished(r.clone());
    }
    match replaces.iter().filter(|r| done.contains_key(*r)).count() {
        0 => Squash::Fresh,
        n if n == replaces.len() => Squash::Replaced,
        n => Squash::Partial(n),
    }
}

/// A migration is applied only when every migration it needs is: the applied ones are a prefix of each history and of its dependencies.
/// They must be unchanged since. A migration that stopped halfway must be the last one with a row.
fn verify(graph: &Graph, statuses: &[Status], applied: &BTreeMap<String, Row>) -> Result<()> {
    let pending = |i: usize| !statuses[i].applied && !applied.contains_key(&statuses[i].migration.name);
    for (i, s) in statuses.iter().enumerate() {
        let m = &s.migration;
        let row = applied.get(&m.name);
        if pending(i) {
            continue;
        }
        if let Some(p) = graph.ancestors(i).into_iter().find(|p| pending(*p)) {
            let p = &statuses[p].migration;
            return Err(Error::Migration(if p.history == m.history {
                format!("{} is applied but the earlier {} is not; renumber the unapplied migration after the applied ones", m.name, p.name)
            } else {
                format!("{} is applied but {}, which it needs, is not", m.name, p.name)
            }));
        }
        if let Some(row) = row {
            if row.checksum != m.checksum()? {
                return Err(Error::Migration(format!("{} changed after it was applied", m.name)));
            }
        }
    }
    Ok(())
}

/// For each squash file whose replaced migrations are all recorded and which is not yet: records the
/// file and forgets the replaced rows, in one transaction under the migration lock, with no SQL of the
/// file run. The new row is baselined when any replaced row was. Gives the files it adopted.
pub async fn adopt(conn: &dyn Executor, layout: impl Into<Layout>) -> Result<Vec<Migration>> {
    let mut done = vec![];
    for m in list(layout)? {
        let replaces = m.replaces()?;
        if replaces.is_empty() {
            continue;
        }
        ensure_table(conn).await?;
        let sum = m.checksum()?;
        let total = m.file()?.operations.len();
        let names = replaces.iter().map(|n| lit(n)).collect::<Vec<_>>().join(", ");
        let any = match conn.dialect() {
            Dialect::Postgres => "COALESCE(bool_or(baseline), false)",
            Dialect::Sqlite => "COALESCE(MAX(baseline), 0)",
        };
        let record = format!(
            "INSERT INTO {TABLE} (name, checksum, ops_done, ops_total, baseline) SELECT {}, {}, {total}, {total}, {any} FROM {TABLE} WHERE name IN ({names})",
            lit(&m.name),
            lit(&sum)
        );
        let forget = format!("DELETE FROM {TABLE} WHERE name IN ({names}) AND name <> {}", lit(&m.name));
        let ran = locked(conn, |now| (squash_state(&m, &replaces, now) == Squash::Replaced).then(|| vec![record, forget])).await?;
        if ran {
            done.push(m);
        }
    }
    Ok(done)
}

/// The replaced files that stay on disk must still match what the database recorded for them.
fn verify_replaced(layout: &Layout, rows: &BTreeMap<String, Row>) -> Result<()> {
    for h in &layout.histories {
        for entry in files::list(&h.dir).map_err(Error::Migration)? {
            let record = h.record(&entry.name);
            let Some(row) = rows.get(&record) else { continue };
            if row.checksum != files::file_checksum(&entry).map_err(Error::Migration)? {
                return Err(Error::Migration(format!("{record} changed after it was applied")));
            }
        }
    }
    Ok(())
}

/// [`adopt`] after the checks of [`status`] and [`verify`], so a partly applied database or a changed checksum fails before anything is written.
async fn adopt_if_ready(conn: &dyn Executor, layout: &Layout) -> Result<()> {
    if list(layout)?.iter().any(|m| m.replaces().is_ok_and(|r| !r.is_empty())) {
        let (graph, statuses) = statuses_of(conn, layout).await?;
        let rows = applied(conn).await?;
        verify(&graph, &statuses, &rows)?;
        verify_replaced(layout, &rows)?;
        adopt(conn, layout).await?;
    }
    Ok(())
}

/// In one transaction holding the migration lock: runs the statements `scripts` gives for
/// the rows present by then (none: nothing to do), and commits.
async fn locked(conn: &dyn Executor, scripts: impl FnOnce(&BTreeMap<String, Row>) -> Option<Vec<String>>) -> Result<bool> {
    let tx = conn.begin_migration().await?;
    let run = async {
        if conn.dialect() == Dialect::Postgres {
            take_xact_lock(&*tx).await?;
        }
        let Some(scripts) = scripts(&applied(&*tx).await?) else { return Ok(false) };
        for sql in scripts {
            tx.batch(sql).await?;
        }
        Ok::<_, Error>(true)
    };
    match run.await {
        Ok(ran) => {
            tx.commit().await?;
            crate::db::forget_cascades(conn);
            Ok(ran)
        }
        Err(e) => {
            let _ = Transaction::rollback(&*tx).await;
            Err(e)
        }
    }
}

/// What a host that runs code is: the language of its `run_code` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Python,
    TypeScript,
}

impl Host {
    pub fn name(self) -> &'static str {
        match self {
            Host::Python => "python",
            Host::TypeScript => "typescript",
        }
    }

    /// The `file:function` entry of `call` for this host.
    pub fn entry(self, call: &CodeCall) -> Option<&str> {
        match self {
            Host::Python => call.python.as_deref(),
            Host::TypeScript => call.typescript.as_deref(),
        }
    }
}

/// The work of one migration: the operations `range` in `direction`, rendered into groups.
#[derive(Debug, Clone)]
pub struct Plan {
    pub migration: Migration,
    pub direction: Direction,
    /// The operations to run, from 1, both ends included.
    pub range: (usize, usize),
    /// The number of operations in the file.
    pub total: usize,
    pub rendered: Rendered,
    pub checksum: String,
    /// The error text starts with this: the migration, and for a rollback its direction.
    pub what: String,
    /// For each group, the applied physical state after it (a schema snapshot as JSON): what the group stores.
    states: Vec<String>,
    /// The applied physical state after the range, for a plan with no group.
    end_state: String,
}

impl Plan {
    /// For each group, the progress (`ops_done`) before it and after it.
    pub fn bounds(&self) -> Vec<(usize, usize)> {
        let (a, b) = self.range;
        let groups = &self.rendered.groups;
        let low = |g: &Group| g.items.iter().map(|i| i.first).min().unwrap_or(a);
        let mut out = vec![];
        for (k, g) in groups.iter().enumerate() {
            match self.direction {
                Direction::Up => {
                    let before = if k == 0 { a - 1 } else { out.last().map_or(a - 1, |p: &(usize, usize)| p.1) };
                    let after = groups.get(k + 1).map_or(b, |n| low(n) - 1);
                    out.push((before, after));
                }
                Direction::Down => {
                    let before = if k == 0 { b } else { out.last().map_or(b, |p: &(usize, usize)| p.1) };
                    let after = if k + 1 == groups.len() { a - 1 } else { low(g) - 1 };
                    out.push((before, after));
                }
            }
        }
        out
    }

    /// The code calls of the plan, in run order.
    pub fn code_calls(&self) -> impl Iterator<Item = (&Item, &CodeCall)> {
        self.rendered.items().filter_map(|i| match &i.body {
            Body::Code(c) => Some((i, c)),
            Body::Sql(_) => None,
        })
    }
}

/// The error text of the `--ops` slice that continues a migration that stopped halfway.
fn continue_hint(m: &Migration, done: usize, total: usize, direction: Direction) -> String {
    match direction {
        Direction::Up => format!("migrate {} --ops {}-{total}", m.name, done + 1),
        Direction::Down => format!("rollback {} --ops 1-{done}", m.name),
    }
}

/// Reads `--ops` text: `A-B` (both ends included) or `A-` (to the end); numbers start at 1.
pub fn parse_slice(text: &str) -> Result<Slice> {
    let bad = || Error::Migration(format!("--ops takes A-B or A- (operation numbers from 1), not {text:?}"));
    let (a, b) = text.split_once('-').ok_or_else(bad)?;
    let a: usize = a.trim().parse().map_err(|_| bad())?;
    let b = match b.trim() {
        "" => None,
        b => Some(b.parse::<usize>().map_err(|_| bad())?),
    };
    if a < 1 || b.is_some_and(|b| b < a) {
        return Err(bad());
    }
    Ok((a, b))
}

fn slice_range(slice: Slice, limit: usize) -> Result<(usize, usize)> {
    let (a, b) = (slice.0, slice.1.unwrap_or(limit));
    if a < 1 || a > b {
        return Err(Error::Migration(format!("--ops {a}-{b} is not a range of operations (numbers start at 1)")));
    }
    Ok((a, b))
}

/// The plan of one migration. The lowering of every run happens here, so a migration that does not lower fails before any change.
fn render_plan(lowering: &Lowering, m: &Migration, direction: Direction, range: (usize, usize), what: String, held: &mut [usize]) -> Result<Plan> {
    let dir = m.dir().to_path_buf();
    let file = m.file()?;
    let total = file.operations.len();
    let start = m.state_before()?;
    let others = m.node.as_ref().map(|(graph, i)| {
        let mut counts = held.to_vec();
        counts[*i] = 0;
        replay_counts(graph, &counts)
    });
    let states = render::Start { needs: &start, database: others.as_ref().unwrap_or(&start) };
    let rendered = render::render(lowering, &m.app, &m.name, &dir, &file, states, direction, Some(range)).map_err(Error::Migration)?;
    let mut plan = Plan { migration: m.clone(), direction, range, total, rendered, checksum: m.checksum()?, what, states: vec![], end_state: String::new() };
    // The state after `n` operations of the file, lowered once for each distinct `n`.
    let mut known: Vec<(usize, String)> = vec![];
    let mut after = |n: usize| -> Result<String> {
        if let Some((_, json)) = known.iter().find(|(k, _)| *k == n) {
            return Ok(json.clone());
        }
        let state = match &m.node {
            Some((graph, i)) => {
                let mut counts = held.to_vec();
                counts[*i] = n.min(total);
                replay_counts(graph, &counts)
            }
            None => logical::replay_operations(start.clone(), &file.operations[..n.min(total)]),
        };
        let json = lowered_json(lowering, &state)?;
        known.push((n, json.clone()));
        Ok(json)
    };
    plan.states = plan.bounds().into_iter().map(|(_, n)| after(n)).collect::<Result<_>>()?;
    let end = if direction == Direction::Up { range.1 } else { range.0 - 1 };
    plan.end_state = after(end)?;
    if let Some((_, i)) = &m.node {
        held[*i] = end.min(total);
    }
    Ok(plan)
}

/// The state that the first `counts[i]` operations of each file `i` replay to, in apply order. The stored state follows this:
/// it holds every applied file, not only the files that the one migration in hand needs.
fn replay_counts(graph: &Graph, counts: &[usize]) -> State {
    let mut state = State::default();
    for (n, k) in graph.nodes.iter().zip(counts) {
        let ops = &n.file.operations;
        state = logical::replay_operations(state, &ops[..(*k).min(ops.len())]);
    }
    state
}

/// For each file of the graph, how many of its operations the database has applied.
fn done_counts(statuses: &[Status]) -> Vec<usize> {
    statuses.iter().map(|s| if s.applied { usize::MAX } else { s.partial.map_or(0, |(done, _)| done) }).collect()
}

/// The physical state of `state` for the dialect of `lowering`, as the JSON that the state table holds.
fn lowered_json(lowering: &Lowering, state: &State) -> Result<String> {
    let snapshot = render::lowered(lowering, state).map_err(Error::Migration)?;
    monorm_core::migrate::stored_state_json(&snapshot).map_err(Error::Migration)
}

/// The refusals that hold before anything runs: a step outside a transaction needs a direct connection
/// on PostgreSQL (SQLite runs it in its own transaction), and code needs a host with an entry for its language.
fn check_plan(conn: &dyn Executor, plan: &Plan, host: Option<Host>) -> Result<()> {
    let name = &plan.migration.name;
    for g in plan.rendered.groups.iter().filter(|g| !g.atomic) {
        let first = g.items.first().map_or(0, |i| i.first);
        if conn.dialect() == Dialect::Postgres && conn.pooler_transactions() {
            return Err(Error::Migration(format!(
                "{name}: operation {first} runs outside a transaction and needs a session lock, which needs {}",
                crate::db::POOLER_LOCK_REFUSAL
            )));
        }
    }
    for (item, call) in plan.code_calls() {
        match host {
            None => {
                return Err(Error::Migration(format!(
                    "{name}: operation {} runs code (run_code); apply it with the Python or TypeScript Migrator (python -m monorm migrate, npx monorm migrate), not with this program",
                    item.first
                )))
            }
            Some(h) if h.entry(call).is_none() => {
                return Err(Error::Migration(format!("{name}: operation {} has no run_code entry for {}; add a \"{}\" entry or run it from a host that has one", item.first, h.name(), h.name())))
            }
            _ => {}
        }
    }
    Ok(())
}

/// The destructive check of every group of `plan`, with no lock. [`begin_group`] checks again in its
/// transaction.
async fn precheck(conn: &dyn Executor, plan: &Plan) -> Result<()> {
    for g in &plan.rendered.groups {
        gate(conn, &plan.what, g, false).await?;
    }
    Ok(())
}

/// A partial row may belong to a run that still holds the migration lock. Waits for that run, so a
/// plan never refuses a migration that another migrator is about to finish.
async fn wait_for_running(conn: &dyn Executor) -> Result<()> {
    if conn.dialect() == Dialect::Postgres && applied(conn).await?.values().any(|r| !r.complete()) {
        locked(conn, |_| None).await?;
    }
    Ok(())
}

/// The plans [`upgrade`] runs: the pending migrations up to and including `target` (default: all), after
/// the same checks. With `slice` (`--ops A-B`), `target` names one migration and the plan is the slice of
/// its operations that follows the ones done. Unless `allow_destructive`, a destructive operation on a table
/// with rows is refused. This check holds no lock: [`begin_group`] checks again in its transaction.
pub async fn plan_up(conn: &dyn Executor, lowering: &Lowering, layout: impl Into<Layout>, target: Option<&str>, slice: Option<Slice>, host: Option<Host>, allow_destructive: bool) -> Result<Vec<Plan>> {
    let layout = layout.into();
    let lowering = lowering.with_dialect(conn.dialect());
    adopt_if_ready(conn, &layout).await?;
    ensure_table(conn).await?;
    wait_for_running(conn).await?;
    let (graph, statuses) = statuses_of(conn, &layout).await?;
    let rows = applied(conn).await?;
    verify(&graph, &statuses, &rows)?;
    let mut held = done_counts(&statuses);
    let before = replay_counts(&graph, &held);
    let mut plans = vec![];
    if let Some(slice) = slice {
        let name = target.ok_or_else(|| Error::Migration("--ops needs one named migration".into()))?;
        let m = statuses[layout.node_of(&graph, name).map_err(Error::Migration)?].migration.clone();
        let row = rows.get(&m.name);
        let total = m.file()?.operations.len();
        let done = row.map_or(0, |r| r.done.min(r.total));
        if row.is_some_and(Row::complete) {
            return Err(Error::Migration(format!("{} is already applied", m.name)));
        }
        let at = position(&statuses, &m.name)?;
        if let Some(p) = graph.ancestors(at).into_iter().map(|p| &statuses[p]).find(|s| !s.applied && !rows.contains_key(&s.migration.name)) {
            return Err(Error::Migration(format!("the earlier {} is not applied", p.migration.name)));
        }
        let (a, b) = slice_range(slice, total)?;
        if b > total {
            return Err(Error::Migration(format!("{} has {total} operations; --ops {a}-{b} is out of range", m.name)));
        }
        if a != done + 1 {
            return Err(Error::Migration(format!("{} has {done} of {total} operations applied; the next slice starts at {} (--ops {}-)", m.name, done + 1, done + 1)));
        }
        plans.push(render_plan(&lowering, &m, Direction::Up, (a, b), m.name.clone(), &mut held)?);
    } else {
        let stop = layout.stop_of(&graph, target).map_err(Error::Migration)?.map(|at| graph.closure(at));
        for s in statuses.iter().enumerate().filter(|(i, s)| !s.applied && stop.as_ref().is_none_or(|set| set.contains(i))).map(|(_, s)| s) {
            let m = &s.migration;
            if let Some((done, total)) = s.partial {
                return Err(Error::Migration(format!(
                    "{} stopped after {done} of {total} operations; continue it with `{}`",
                    m.name,
                    continue_hint(m, done, total, Direction::Up)
                )));
            }
            let total = m.file()?.operations.len();
            plans.push(render_plan(&lowering, m, Direction::Up, (1, total.max(1)), m.name.clone(), &mut held)?);
        }
    }
    check_end(&lowering, &graph, &held)?;
    if lowering.dialect == Dialect::Postgres { check_new_enums(&graph, &before, &held)?; }
    for p in &plans {
        check_plan(conn, p, host)?;
    }
    if !allow_destructive {
        for p in &plans {
            precheck(conn, p).await?;
        }
    }
    Ok(plans)
}

/// Refuses a run whose last state is not a schema of the project, such as identities that name a model that no file makes.
/// A run with a target can stop where the identities name models of the files that are left. It is refused only if the state after all files is not a schema either.
fn check_end(lowering: &Lowering, graph: &Graph, held: &[usize]) -> Result<()> {
    let end = replay_counts(graph, held);
    lowering.schema(&end).or_else(|_| lowering.schema(&graph.latest_state())).map(drop).map_err(Error::Migration)
}

/// Refuses a run that creates an enum type with the name of a type of PostgreSQL: a project with another `provider` can hold one.
/// An old history that a later file corrects, or that the database already has, still runs.
fn check_new_enums(graph: &Graph, before: &State, held: &[usize]) -> Result<()> {
    let types = |state: &State| state.enums.iter().filter(|e| e["storage"] == "native").filter_map(|e| {
        let text = |key: &str| Some(e.get(key)?.as_str()?.to_owned());
        text("db_name").filter(|t| monorm_core::migrate::pg_catalog::is_type(t)).and_then(|t| Some((text("name")?, t)))
    }).collect::<Vec<_>>();
    let (before, last) = (types(before), types(&graph.latest_state()));
    match types(&replay_counts(graph, held)).iter().find(|e| last.contains(e) && !before.contains(e)) {
        Some((name, db_name)) => Err(Error::Migration(monorm_core::migrate::pg_catalog::enum_refusal(name, db_name))),
        None => Ok(()),
    }
}

/// The plans [`downgrade`] runs, newest migration first, after the checks. With `slice`, `down` is
/// `Down::To` no migration: `name` is the one newest migration, and the plan is the operations of
/// the slice, which must end at the operations done.
#[allow(clippy::too_many_arguments)]
pub async fn plan_down(conn: &dyn Executor, lowering: &Lowering, layout: impl Into<Layout>, down: Down, slice: Option<(&str, Slice)>, host: Option<Host>, force: bool, allow_destructive: bool) -> Result<Vec<Plan>> {
    let layout = layout.into();
    let lowering = lowering.with_dialect(conn.dialect());
    adopt_if_ready(conn, &layout).await?;
    ensure_table(conn).await?;
    wait_for_running(conn).await?;
    let (graph, statuses) = statuses_of(conn, &layout).await?;
    let rows = applied(conn).await?;
    verify(&graph, &statuses, &rows)?;
    refuse_pending_refresh(conn, &lowering, &graph, &statuses).await?;
    let started_all: Vec<usize> = statuses.iter().enumerate().filter(|(_, s)| s.applied || s.partial.is_some()).map(|(i, _)| i).collect();
    let in_scope = |i: &usize| layout.only.is_none_or(|h| statuses[*i].migration.history == h);
    let started: Vec<(usize, &Status)> = started_all.iter().filter(|i| in_scope(i)).map(|i| (*i, &statuses[*i])).collect();
    let mut plans = vec![];
    let revert: Vec<&Status> = if let Some((name, _)) = slice {
        let m = statuses[layout.node_of(&graph, name).map_err(Error::Migration)?].migration.clone();
        match started.last() {
            Some((_, last)) if last.migration.name == m.name => vec![*last],
            Some((_, last)) => return Err(Error::Migration(format!("{} is not the newest applied migration ({} is); roll back the newer ones first", m.name, last.migration.name))),
            None => return Err(Error::Migration(format!("{} is not applied", m.name))),
        }
    } else {
        match down {
            Down::To(t) => {
                let keep = if t == "zero" { None } else { Some(layout.node_of(&graph, &t).map_err(Error::Migration)?) };
                if let Some(k) = keep.filter(|k| !in_scope(k)) {
                    return Err(Error::Migration(format!("{} is not in the history that this command works on", statuses[k].migration.name)));
                }
                started.into_iter().filter(|(i, _)| keep.is_none_or(|k| *i > k)).map(|(_, s)| s).collect()
            }
            Down::Steps(n) => {
                let skip = started.len().saturating_sub(n);
                started.into_iter().skip(skip).map(|(_, s)| s).collect()
            }
        }
    };
    // A migration that stays applied must not need a migration that this run reverts.
    let reverted: BTreeSet<usize> = revert.iter().filter_map(|s| position(&statuses, &s.migration.name).ok()).collect();
    for &j in started_all.iter().filter(|j| !reverted.contains(j)) {
        if let Some(i) = graph.ancestors(j).into_iter().find(|i| reverted.contains(i)) {
            return Err(Error::Migration(format!(
                "{} needs {}, which this run reverts; roll back {} first",
                statuses[j].migration.name, statuses[i].migration.name, statuses[j].migration.name
            )));
        }
    }
    if slice.is_none() {
        if let Some(s) = revert.iter().find(|s| s.partial.is_some()) {
            let (done, total) = s.partial.unwrap_or((0, 0));
            return Err(Error::Migration(format!(
                "{} stopped after {done} of {total} operations; roll back what is done with `{}`",
                s.migration.name,
                continue_hint(&s.migration, done, total, Direction::Down)
            )));
        }
    }
    if !force {
        let marked = baselined(conn).await?;
        if let Some(s) = revert.iter().find(|s| marked.contains(&s.migration.name)) {
            return Err(Error::Migration(format!(
                "{} was baselined: the database had its schema before, so reverting it would drop live tables; pass --force to revert it anyway",
                s.migration.name
            )));
        }
    }
    let mut held = done_counts(&statuses);
    for s in revert.iter().rev() {
        let m = &s.migration;
        let row = rows.get(&m.name);
        let total = m.file()?.operations.len();
        let done = row.map_or(total, |r| r.done.min(r.total));
        let range = match slice {
            Some((_, sl)) => {
                let (a, b) = slice_range(sl, done)?;
                if b != done {
                    return Err(Error::Migration(format!("{} has {done} of {total} operations applied; a rollback slice must end at {done} (--ops {a}-{done})", m.name)));
                }
                (a, b)
            }
            None => (1, done.max(1)),
        };
        plans.push(render_plan(&lowering, m, Direction::Down, range, format!("rolling back {}", m.name), &mut held)?);
    }
    for p in &plans {
        check_plan(conn, p, host)?;
    }
    if !allow_destructive {
        for p in &plans {
            precheck(conn, p).await?;
        }
    }
    Ok(plans)
}

/// The SQL that stores the applied physical state.
fn state_sql(json: &str) -> String {
    format!("INSERT INTO {STATE_TABLE} (id, state) VALUES (1, {}) ON CONFLICT (id) DO UPDATE SET state = excluded.state", lit(json))
}

async fn stored_state(conn: &dyn Executor) -> Result<Option<String>> {
    let rows = conn.query_text(format!("SELECT state FROM {STATE_TABLE} WHERE id = 1")).await?;
    Ok(rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()))
}

/// The logical state that the applied operations replay to; `None` when no migration has started.
fn applied_state(graph: &Graph, statuses: &[Status]) -> Option<State> {
    let any = statuses.iter().any(|s| s.applied || s.partial.is_some());
    any.then(|| replay_counts(graph, &done_counts(statuses)))
}

/// Whether two snapshots (as JSON) are the same state.
fn same_state(a: &str, b: &str) -> Result<bool> {
    let read = |t: &str| serde_json::from_str::<serde_json::Value>(t).map_err(|e| Error::Migration(format!("the stored database state cannot be read: {e}")));
    Ok(read(a)? == read(b)?)
}

/// The stored state against the lowering of the applied operations.
enum Stand {
    /// No migration has started; the flag says that a state is stored all the same.
    Fresh(bool),
    /// Migrations are applied and no state is stored (a database that older code migrated): the lowering is the state.
    Unstored(String),
    Current,
    /// The lowering differs: the replay, its lowering as JSON, and the stored state.
    Stale { state: State, json: String, stored: String },
}

async fn stand(conn: &dyn Executor, lowering: &Lowering, graph: &Graph, statuses: &[Status]) -> Result<Stand> {
    let stored = stored_state(conn).await?;
    let Some(state) = applied_state(graph, statuses) else { return Ok(Stand::Fresh(stored.is_some())) };
    let json = lowered_json(lowering, &state)?;
    Ok(match stored {
        None => Stand::Unstored(json),
        Some(s) if same_state(&s, &json)? => Stand::Current,
        Some(stored) => Stand::Stale { state, json, stored },
    })
}

/// The steps from the stored state to the lowering of `state`.
fn refresh_of(lowering: &Lowering, state: &State, stored: &str) -> Result<Vec<Step>> {
    let stored = monorm_core::migrate::parse_stored_state(stored).map_err(|e| Error::Migration(format!("the stored database state cannot be read: {e}")))?;
    render::refresh_steps(lowering, &stored, state).map_err(Error::Migration)
}

/// What the stored state needs before the pending migrations run: the steps that bring the database from its stored
/// physical state to the lowering of the applied migrations, and the write that stores the new state.
pub struct Refresh {
    /// The SQL of the refresh; empty when only the stored state changes.
    pub steps: Vec<Step>,
    stand: Stand,
}

/// The refresh of the applied migrations under `lowering`, read from the database with no change to it. The caller runs it with
/// [`run_refresh`] after it checked the pending migrations.
pub async fn plan_refresh(conn: &dyn Executor, lowering: &Lowering, layout: impl Into<Layout>) -> Result<Refresh> {
    let lowering = lowering.with_dialect(conn.dialect());
    let (graph, statuses) = statuses_of(conn, &layout.into()).await?;
    refresh_in(conn, &lowering, &graph, &statuses).await
}

async fn refresh_in(conn: &dyn Executor, lowering: &Lowering, graph: &Graph, statuses: &[Status]) -> Result<Refresh> {
    let stand = stand(conn, lowering, graph, statuses).await?;
    let steps = match &stand {
        Stand::Stale { state, stored, .. } => refresh_of(lowering, state, stored)?,
        _ => vec![],
    };
    Ok(Refresh { steps, stand })
}

/// The steps of the refresh that [`run_refresh`] would run, for a database that has the bookkeeping tables and no
/// change to it: `None` when there are none, or when a table is missing (nothing is created, so a read-only role can ask).
pub async fn pending_refresh(conn: &dyn Executor, lowering: &Lowering, layout: impl Into<Layout>) -> Result<Option<Vec<Step>>> {
    if !exists(conn, TABLE).await? || !exists(conn, STATE_TABLE).await? {
        return Ok(None);
    }
    let lowering = lowering.with_dialect(conn.dialect());
    let (graph, statuses) = read_statuses(conn, &layout.into()).await?;
    let steps = refresh_in(conn, &lowering, &graph, &statuses).await?.steps;
    Ok((!steps.is_empty()).then_some(steps))
}

/// Runs the refresh that [`plan_refresh`] planned and stores the new state, in a transaction of its own under the
/// migration lock, with the destructive gate. The stored state is read again under the lock: a migrator that wrote
/// it meanwhile wins. Call it before the groups of the pending migrations; [`plan_up`] writes nothing.
pub async fn run_refresh(conn: &dyn Executor, refresh: &Refresh, allow_destructive: bool) -> Result<()> {
    if matches!(refresh.stand, Stand::Fresh(false) | Stand::Current) {
        return Ok(());
    }
    let group = Group { atomic: true, items: vec![Item { first: 0, last: 0, body: Body::Sql(refresh.steps.clone()) }] };
    let tx = conn.begin_migration().await?;
    let run = async {
        if conn.dialect() == Dialect::Postgres {
            take_xact_lock(&*tx).await?;
        }
        let now = stored_state(&*tx).await?;
        match &refresh.stand {
            // a migration that started meanwhile stores its own state
            Stand::Fresh(_) => {
                if now.is_some() && applied(&*tx).await?.is_empty() {
                    tx.batch(format!("DELETE FROM {STATE_TABLE}")).await?;
                }
            }
            // a migrator that ran meanwhile stored a state
            Stand::Unstored(json) => {
                if now.is_none() {
                    tx.batch(state_sql(json)).await?;
                }
            }
            Stand::Stale { json, stored, .. } => {
                match &now {
                    Some(now) if same_state(now, json)? => return Ok(()),
                    Some(now) if same_state(now, stored)? => {}
                    _ => return Err(Error::Migration("the stored database state changed while this run waited for the lock; run it again".into())),
                }
                if !allow_destructive {
                    gate(&*tx, "the refresh", &group, true).await?;
                }
                for s in &refresh.steps {
                    tx.batch(s.sql.clone()).await?;
                }
                tx.batch(state_sql(json)).await?;
            }
            Stand::Current => {}
        }
        Ok::<_, Error>(())
    };
    match run.await {
        Ok(()) => {
            tx.commit().await?;
            crate::db::forget_cascades(conn);
            Ok(())
        }
        Err(e) => {
            let _ = Transaction::rollback(&*tx).await;
            Err(e)
        }
    }
}

/// [`plan_refresh`] and [`run_refresh`] in one call, for a caller that applies the plans of [`plan_up`] itself (the Python and
/// TypeScript migrators). Gives the steps that it ran.
pub async fn refresh(conn: &dyn Executor, lowering: &Lowering, layout: impl Into<Layout>, allow_destructive: bool) -> Result<Vec<Step>> {
    let planned = plan_refresh(conn, lowering, layout).await?;
    run_refresh(conn, &planned, allow_destructive).await?;
    Ok(planned.steps)
}

/// The check of [`plan_down`]: a rollback starts from the state that the stored state says, so a pending refresh comes first.
async fn refuse_pending_refresh(conn: &dyn Executor, lowering: &Lowering, graph: &Graph, statuses: &[Status]) -> Result<()> {
    // No write here, as this check holds no lock: the rollback stores the lowering of the remaining replay.
    if let Stand::Stale { state, stored, .. } = stand(conn, lowering, graph, statuses).await? {
        let steps = refresh_of(lowering, &state, &stored)?;
        if !steps.is_empty() {
            return Err(Error::Migration(format!(
                "the database needs a refresh before a rollback: its stored state differs from the lowering of the applied migrations ({}); run `migrate` for the refresh first",
                steps.iter().take(3).map(|s| s.summary.as_str()).collect::<Vec<_>>().join("; ")
            )));
        }
    }
    Ok(())
}

/// The SQL that records the progress of `plan` after a group: the row is added by the first group of a
/// migration, deleted when a rollback reaches the start, and updated otherwise.
fn progress_sql(plan: &Plan, exists: bool, done: usize, started: Option<usize>) -> String {
    let name = lit(&plan.migration.name);
    let started = started.map_or("NULL".to_owned(), |n| n.to_string());
    match plan.direction {
        Direction::Down if done == 0 => format!("DELETE FROM {TABLE} WHERE name = {name}"),
        _ if !exists => format!(
            "INSERT INTO {TABLE} (name, checksum, ops_done, ops_total, started) VALUES ({name}, {}, {done}, {}, {started})",
            lit(&plan.checksum),
            plan.total
        ),
        _ => format!("UPDATE {TABLE} SET ops_done = {done}, started = {started} WHERE name = {name}"),
    }
}

/// Whether the row of `plan` stands where the group expects: the progress before it.
fn expected(plan: &Plan, rows: &BTreeMap<String, Row>, before: usize) -> bool {
    let row = rows.get(&plan.migration.name);
    match plan.direction {
        Direction::Up => row.map_or(0, |r| r.done) == before && row.is_none_or(|r| r.started.is_none() || r.started == Some(before + 1)),
        Direction::Down => row.is_some_and(|r| r.done == before),
    }
}

/// Starts group `k` of `plan`, an atomic one: a migration transaction holding the migration lock. `None`
/// when another migrator ran the group meanwhile. The caller runs the items with [`run_item`] (and the
/// code itself), then [`finish_group`] (or rolls back). Unless `allow_destructive`, a destructive
/// operation on a table with rows is refused here, after the lock, so a row inserted since [`plan_up`]
/// still counts.
pub async fn begin_group(conn: &dyn Executor, plan: &Plan, k: usize, allow_destructive: bool) -> Result<Option<Arc<dyn Transaction>>> {
    let (before, _) = plan.bounds()[k];
    let tx = conn.begin_migration().await?;
    let run = async {
        if conn.dialect() == Dialect::Postgres {
            take_xact_lock(&*tx).await?;
        }
        if !expected(plan, &applied(&*tx).await?, before) {
            return Ok(false);
        }
        if !allow_destructive {
            gate(&*tx, &plan.what, &plan.rendered.groups[k], true).await?;
        }
        Ok::<_, Error>(true)
    };
    match run.await {
        Ok(true) => Ok(Some(tx)),
        Ok(false) => {
            let _ = Transaction::rollback(&*tx).await;
            Ok(None)
        }
        Err(e) => {
            let _ = Transaction::rollback(&*tx).await;
            Err(e)
        }
    }
}

/// Runs the SQL steps of one item in the transaction of [`begin_group`].
pub async fn run_item(tx: &dyn Transaction, item: &Item) -> Result<()> {
    if let Body::Sql(steps) = &item.body {
        for s in steps {
            tx.batch(s.sql.clone()).await?;
        }
    }
    Ok(())
}

/// Records the progress of group `k` in the transaction of [`begin_group`] and commits; rolls back on error.
pub async fn finish_group(tx: &dyn Transaction, plan: &Plan, k: usize) -> Result<()> {
    let (before, after) = plan.bounds()[k];
    let exists = !(plan.direction == Direction::Up && before == 0);
    let record = async {
        tx.batch(progress_sql(plan, exists, after, None)).await?;
        tx.batch(state_sql(&plan.states[k])).await
    };
    match record.await {
        Ok(_) => {
            tx.commit().await?;
            crate::db::forget_cascades(tx);
            Ok(())
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(e.into())
        }
    }
}

/// A plan with no group to run still moves the progress to the end of its slice.
pub async fn record_empty(conn: &dyn Executor, plan: &Plan) -> Result<()> {
    let (a, b) = plan.range;
    let (before, after) = match plan.direction {
        Direction::Up => (a - 1, b),
        Direction::Down => (b, a - 1),
    };
    let sql = |exists: bool| progress_sql(plan, exists, after, None);
    let up = plan.direction == Direction::Up;
    locked(conn, |rows| {
        if !expected(plan, rows, before) {
            return None;
        }
        Some(vec![sql(!(up && before == 0)), state_sql(&plan.end_state)])
    })
    .await?;
    Ok(())
}

/// The index that `group` builds outside a transaction, as the SQL names it (quoted when it needs it).
fn building_index(group: &Group) -> Option<String> {
    const HEAD: [&str; 2] = ["CREATE INDEX CONCURRENTLY", "CREATE UNIQUE INDEX CONCURRENTLY"];
    const IF_NOT_EXISTS: &str = "IF NOT EXISTS";
    group.items.iter().filter_map(|i| match &i.body { Body::Sql(steps) => Some(steps), Body::Code(_) => None }).flatten().find_map(|step| {
        let sql = step.sql.trim_start();
        let rest = HEAD.iter().find(|h| sql.len() >= h.len() && sql[..h.len()].eq_ignore_ascii_case(h)).map(|h| sql[h.len()..].trim_start())?;
        let rest = if rest.len() >= IF_NOT_EXISTS.len() && rest[..IF_NOT_EXISTS.len()].eq_ignore_ascii_case(IF_NOT_EXISTS) { rest[IF_NOT_EXISTS.len()..].trim_start() } else { rest };
        let end = if rest.starts_with('"') {
            let mut at = 1;
            loop {
                at += rest[at..].find('"')? + 1;
                if rest[at..].starts_with('"') { at += 1 } else { break at }
            }
        } else {
            rest.find(char::is_whitespace)?
        };
        Some(rest[..end].to_owned())
    })
}

/// Takes the transaction lock of the migration lock by polling, never by a blocked
/// `pg_advisory_xact_lock`: a blocked statement holds a snapshot, and a no-transaction
/// `CREATE INDEX CONCURRENTLY` of the session-lock holder waits for it (`deadlock detected`).
async fn take_xact_lock(tx: &dyn Executor) -> Result<()> {
    loop {
        let rows = tx.query_text(format!("SELECT CAST(pg_try_advisory_xact_lock({LOCK_ID}) AS text)")).await?;
        if rows.first().and_then(|r| r.first()).and_then(|v| v.as_deref()) == Some("true") {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Takes the migration lock by polling, never by a blocked `pg_advisory_lock`: a blocked
/// statement holds a snapshot, and the `CREATE INDEX CONCURRENTLY` of the holder waits for it.
async fn take_migration_lock(driver: &dyn Driver) -> Result<Arc<dyn SessionLock>> {
    loop {
        if let Some(lock) = driver.session_lock(LOCK_ID, true, true, None).await? {
            return Ok(lock);
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Runs group `k` of `plan`, one operation outside a transaction, on PostgreSQL: under a session lock,
/// marks the operation started, runs it, then records the progress. A failed `CREATE INDEX CONCURRENTLY`
/// leaves an INVALID index, and a rerun drops it before the build. `false` when another migrator ran
/// the group meanwhile. SQLite has no such mode: the group runs in a transaction of its own.
pub async fn run_outside(driver: &dyn Driver, plan: &Plan, k: usize, allow_destructive: bool) -> Result<bool> {
    let group = &plan.rendered.groups[k];
    if driver.dialect() != Dialect::Postgres {
        let Some(tx) = begin_group(driver, plan, k, allow_destructive).await? else { return Ok(false) };
        for item in &group.items {
            if let Err(e) = run_item(&*tx, item).await {
                let _ = Transaction::rollback(&*tx).await;
                return Err(e);
            }
        }
        finish_group(&*tx, plan, k).await?;
        return Ok(true);
    }
    let (before, after) = plan.bounds()[k];
    let number = group.items.first().map_or(0, |i| i.first);
    ensure_table(driver).await?;
    let lock = take_migration_lock(driver).await?;
    let run = async {
        let rows = applied(driver).await?;
        if !expected(plan, &rows, before) {
            return Ok(false);
        }
        if !allow_destructive {
            gate(driver, &plan.what, group, false).await?;
        }
        let exists = rows.contains_key(&plan.migration.name);
        // Marking the start needs a row for a migration that has none yet.
        driver.batch(match (plan.direction, exists) {
            (Direction::Up, false) => progress_sql(plan, false, 0, Some(number)),
            _ => format!("UPDATE {TABLE} SET started = {number} WHERE name = {}", lit(&plan.migration.name)),
        }).await?;
        if plan.direction == Direction::Up {
            if let Some(target) = building_index(group) {
                let valid = driver.query_text(format!("SELECT CAST(indisvalid AS integer) FROM pg_index WHERE indexrelid = to_regclass({})", lit(&target))).await?;
                if valid.into_iter().next().and_then(|r| r.into_iter().next().flatten()).is_some_and(|v| v == "0") {
                    driver.batch(format!("DROP INDEX CONCURRENTLY {target}")).await?;
                }
            }
        }
        for item in &group.items {
            run_item_outside(driver, item).await?;
        }
        // A statement outside a transaction commits by itself. The transaction lock would wait
        // for this process's own session lock.
        driver.batch(format!("{}; {}", progress_sql(plan, true, after, None), state_sql(&plan.states[k]))).await?;
        Ok::<_, Error>(true)
    };
    let out = run.await;
    let released = lock.release().await;
    let ran = out?;
    released?;
    crate::db::forget_cascades(driver);
    Ok(ran)
}

async fn run_item_outside(conn: &dyn Executor, item: &Item) -> Result<()> {
    if let Body::Sql(steps) = &item.body {
        for s in steps {
            conn.batch(s.sql.clone()).await?;
        }
    }
    Ok(())
}

/// Runs the SQL of every group of `plan` (the plan has no code: [`plan_up`] refuses it without a host).
pub async fn apply(conn: &dyn Driver, plan: &Plan, allow_destructive: bool) -> Result<bool> {
    if plan.rendered.groups.is_empty() {
        record_empty(conn, plan).await?;
        return Ok(true);
    }
    for (k, g) in plan.rendered.groups.iter().enumerate() {
        if g.atomic {
            let Some(tx) = begin_group(conn, plan, k, allow_destructive).await? else { return Ok(false) };
            for item in &g.items {
                if let Err(e) = run_item(&*tx, item).await {
                    let _ = Transaction::rollback(&*tx).await;
                    return Err(e);
                }
            }
            finish_group(&*tx, plan, k).await?;
        } else if !run_outside(conn, plan, k, allow_destructive).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Applies pending migrations up to and including `target` (default: all); gives the ones it applied. With
/// `slice`, applies those operations of the one migration `target`. A migration with code (`run_code`)
/// is refused before anything runs: the Python or TypeScript migrator applies it. Before the groups of the
/// pending migrations, the refresh of the applied state runs (see [`run_refresh`]); `on_refresh` gets its
/// steps first, when there are any.
pub async fn upgrade_with(conn: &dyn Driver, lowering: &Lowering, layout: impl Into<Layout>, target: Option<&str>, slice: Option<Slice>, allow_destructive: bool, on_refresh: impl FnOnce(&[Step])) -> Result<Vec<Migration>> {
    let layout = layout.into();
    let plans = plan_up(conn, lowering, &layout, target, slice, None, allow_destructive).await?;
    let planned = plan_refresh(conn, lowering, &layout).await?;
    if !planned.steps.is_empty() {
        on_refresh(&planned.steps);
    }
    run_refresh(conn, &planned, allow_destructive).await?;
    let mut done = vec![];
    for plan in plans {
        if apply(conn, &plan, allow_destructive).await? {
            done.push(plan.migration);
        } else if slice.is_some() {
            return Err(Error::Migration(format!("{} changed while this run waited for the lock; run it again", plan.migration.name)));
        }
    }
    Ok(done)
}

/// [`upgrade_with`] with no use for the refresh steps.
pub async fn upgrade(conn: &dyn Driver, lowering: &Lowering, layout: impl Into<Layout>, target: Option<&str>, slice: Option<Slice>, allow_destructive: bool) -> Result<Vec<Migration>> {
    upgrade_with(conn, lowering, layout, target, slice, allow_destructive, |_| {}).await
}

/// The names of the applied migrations, in order.
pub async fn applied_names(conn: &dyn Executor) -> Result<Vec<String>> {
    ensure_table(conn).await?;
    Ok(applied(conn).await?.into_iter().filter(|(_, r)| r.complete()).map(|(n, _)| n).collect())
}

/// Records the first migration of `dir` as applied without running it, for a database
/// that already has its schema (`monorm pull`). Refused once any migration is applied.
pub async fn baseline(conn: &dyn Executor, dir: &Path) -> Result<Migration> {
    let first = list(dir)?.into_iter().next().ok_or_else(|| Error::Migration(format!("no migration in {}", dir.display())))?;
    ensure_table(conn).await?;
    let total = first.file()?.operations.len();
    let record = format!(
        "INSERT INTO {TABLE} (name, checksum, ops_done, ops_total, baseline) VALUES ({}, {}, {total}, {total}, {})",
        lit(&first.name),
        lit(&first.checksum()?),
        if conn.dialect() == Dialect::Postgres { "true" } else { "1" }
    );
    let mut applied = vec![];
    let ran = locked(conn, |now| {
        applied = now.keys().cloned().collect();
        now.is_empty().then(|| vec![record])
    })
    .await?;
    if !ran {
        return Err(Error::Migration(format!("the database already has applied migrations ({}); baseline only marks the first", applied.join(", "))));
    }
    Ok(first)
}

/// Reverts applied migrations, newest first; gives the ones it reverted. A baselined
/// migration was never run here, so its reverse would drop live tables: refused
/// unless `force`, before anything is reverted. A reverse that is missing is refused
/// before anything is reverted, and so is a destructive one unless `allow_destructive`.
pub async fn downgrade(conn: &dyn Driver, lowering: &Lowering, layout: impl Into<Layout>, down: Down, slice: Option<(&str, Slice)>, force: bool, allow_destructive: bool) -> Result<Vec<Migration>> {
    let plans = plan_down(conn, lowering, layout, down, slice, None, force, allow_destructive).await?;
    let mut done = vec![];
    for plan in plans {
        if apply(conn, &plan, allow_destructive).await? {
            done.push(plan.migration);
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(done: usize, total: usize) -> Row {
        Row { checksum: String::new(), applied_at: String::new(), done, total, started: None }
    }

    #[test]
    fn a_row_is_complete_when_all_operations_are_done() {
        assert!(row(3, 3).complete());
        assert!(row(0, 0).complete());
        assert!(!row(2, 3).complete());
    }

    #[test]
    fn a_squash_file_with_one_replaced_row_is_a_partial_database() {
        let m = Migration::bare("0003_squash");
        let replaces = vec!["0001_a".to_owned(), "0002_b".to_owned()];
        let rows = BTreeMap::from([("0001_a".to_owned(), row(1, 1))]);
        assert_eq!(squash_state(&m, &replaces, &rows), Squash::Partial(1));
        let rows = BTreeMap::from([("0001_a".to_owned(), row(1, 1)), ("0002_b".to_owned(), row(1, 1))]);
        assert_eq!(squash_state(&m, &replaces, &rows), Squash::Replaced);
        assert_eq!(squash_state(&m, &replaces, &BTreeMap::new()), Squash::Fresh);
        let rows = BTreeMap::from([("0001_a".to_owned(), row(1, 2))]);
        assert_eq!(squash_state(&m, &replaces, &rows), Squash::Unfinished("0001_a".into()));
    }
}
