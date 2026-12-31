//! bd's command line as the way to a project's tracker.
//!
//! The one module that spells `bd -C <path> --readonly …`, and the ways `bdi`
//! writes: the light-touch writes such as `bd -C <path> human respond …` that
//! `bdi bd` passes through, and the gate resolve and comment that settle a
//! gate. Each question the
//! seam asks is one bd invocation or two, answered in bd's own JSON and parsed
//! here and nowhere else. The roots to draw the rows under are read off the
//! rows themselves, in `app::tracker`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::Deserialize;

use chrono::{DateTime, Utc};
use serde::Deserializer;

use crate::collect::environment;
use crate::collect::run::{together, Env, FailureKind, RunFailure, Runner};
use crate::collect::tracker::{OpenFailure, Tracker, Trackers};
use crate::config::Project;
use crate::model::types::{object_written_either_way, Bead, Dependency, Edge, Printed, Status};

/// Parse a flat array of bd rows, however the answer that carried them was
/// asked for. `bd list`, `bd ready` and `bd query` all write the same row.
#[cfg(any(test, feature = "testing"))]
pub fn parse_beads(s: &str) -> anyhow::Result<Vec<Bead>> {
    parsed(s)
}

/// The same rows, each bead shared as a project's read holds it.
#[cfg(any(test, feature = "testing"))]
pub fn parse_shared_beads(s: &str) -> anyhow::Result<Vec<std::sync::Arc<Bead>>> {
    Ok(parse_beads(s)?
        .into_iter()
        .map(std::sync::Arc::new)
        .collect())
}

/// The rows in `s` as beads, each holding the row it was read from.
///
/// A `null` is no rows, because bd writes one for an empty answer: bd 1.3.0's
/// `bd gate list` does on a tracker with no open gates.
fn parsed(s: &str) -> anyhow::Result<Vec<Bead>> {
    const SHAPE: &str = "bd --json returned a shape we do not understand";
    match serde_json::from_str::<Option<Vec<ReadRow>>>(s) {
        Ok(read) => Ok(read
            .unwrap_or_default()
            .into_iter()
            .map(|ReadRow(bead)| bead)
            .collect()),
        // A row read out of its map has lost where in the answer it was, so
        // the answer is read again as rows to say where it broke.
        Err(unplaced) => Err(serde_json::from_str::<Vec<Row>>(s)
            .err()
            .unwrap_or(unplaced))
        .context(SHAPE),
    }
}

/// One row read straight into its bead, so that an answer of tens of
/// megabytes is never held as a map of every row at once.
struct ReadRow(Bead);

impl<'de> Deserialize<'de> for ReadRow {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        bead_of(Fields::deserialize(d)?)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

/// One row's fields, as the map they were read into.
pub(crate) type Fields = serde_json::Map<String, serde_json::Value>;

/// One row as a bead, its typed fields moved out of the map it was read into,
/// and holding the row as its text.
pub(crate) fn bead_of(written: Fields) -> serde_json::Result<Bead> {
    let printed = Printed::of(&written)?;
    Ok(Row::deserialize(serde_json::Value::Object(written))?.into_bead(printed))
}

/// One row of a bd listing, in the shape bd writes it, holding only the
/// fields `bdi` reads.
///
/// Unknown fields are ignored, and a field written as null reads as the one
/// bd left out; a field of any other wrong type is still an error.
///
/// `depth` is deliberately absent: bd flattens it under `--max-depth`, so the
/// tree recomputes nesting from the dependency edges instead.
#[derive(Deserialize)]
struct Row {
    id: String,
    #[serde(deserialize_with = "null_is_default")]
    title: String,
    #[serde(deserialize_with = "null_is_unrecognised")]
    status: Status,
    #[serde(default, deserialize_with = "null_is_default")]
    priority: u8,
    #[serde(default, deserialize_with = "null_is_default")]
    issue_type: String,
    /// bd writes the top of a chain as an empty parent, or leaves the field
    /// out; either reads as none.
    #[serde(default, deserialize_with = "empty_is_none")]
    parent: Option<String>,
    #[serde(default, deserialize_with = "none_is_empty")]
    dependencies: Vec<RowDependency>,
    #[serde(default, deserialize_with = "metadata_written")]
    metadata: Metadata,
    /// The row's `created_by`. The row's `owner` is an address and is not
    /// read: nothing draws it.
    #[serde(default)]
    created_by: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default, deserialize_with = "null_is_default")]
    labels: Vec<String>,
    #[serde(default)]
    created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    updated_at: Option<DateTime<Utc>>,
    #[serde(default)]
    started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    closed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    defer_until: Option<DateTime<Utc>>,
    #[serde(default)]
    due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    lease_expires_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "says_true")]
    ephemeral: bool,
}

/// One dependency as a row carries it.
#[derive(Deserialize)]
struct RowDependency {
    depends_on_id: String,
    #[serde(rename = "type")]
    edge: Edge,
}

/// The project and bead id in a dependency target. Another project's bead may
/// be written `<project>:<id>` or `external:<project>:<id>`, and bd keeps that
/// spelling in the edge, while the tree finds a blocker by its bare id in the
/// answer of the project the edge names.
fn named_bead(target: String) -> (Option<String>, String) {
    let written = target.strip_prefix("external:").unwrap_or(&target);
    match written.split_once(':') {
        Some((project, id)) => (Some(project.to_string()), id.to_string()),
        None => (None, target),
    }
}

impl Row {
    /// This row as a bead, holding the row as `printed`.
    fn into_bead(self, printed: Printed) -> Bead {
        let row = self;
        Bead {
            ephemeral: row.ephemeral,
            row: printed,
            id: row.id,
            title: row.title,
            status: row.status,
            priority: row.priority,
            issue_type: row.issue_type,
            parent: row.parent,
            dependencies: row
                .dependencies
                .into_iter()
                .map(|dependency| {
                    let (project, on) = named_bead(dependency.depends_on_id);
                    Dependency {
                        on,
                        edge: dependency.edge,
                        project,
                    }
                })
                .collect(),
            metadata: row.metadata.text,
            metadata_not_strings: row.metadata.not_strings,
            created_by: row.created_by,
            assignee: row.assignee,
            labels: row.labels,
            created_at: row.created_at,
            updated_at: row.updated_at,
            started_at: row.started_at,
            closed_at: row.closed_at,
            defer_until: row.defer_until,
            due_at: row.due_at,
            lease_expires_at: row.lease_expires_at,
        }
    }
}

/// bd omits a field it has nothing for, and `#[serde(default)]` covers that.
/// It does not extend to an explicit null. A tracker is read whole, so a row
/// bd wrote the other way costs not one bead's edges but every bead in that
/// project.
fn none_is_empty<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<RowDependency>, D::Error> {
    Ok(Option::<Vec<RowDependency>>::deserialize(d)?.unwrap_or_default())
}

/// bd spells an absent parent three ways — `""`, `null`, or no field — and
/// they all mean the top of a chain.
fn empty_is_none<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|parent| !parent.is_empty()))
}

/// Whether a flag is set, written as a boolean or as the text of one. Any
/// other value is a flag not set, so that one odd row loses no tracker.
fn says_true<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let written = serde_json::Value::deserialize(d)?;
    Ok(written == true || written == "true")
}

/// A field bd wrote as null holds what a field bd left out holds: nothing.
fn null_is_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A row whose status is null claims no status, which is outside bd's set
/// rather than any member of it. bdi says that on the screen instead of
/// picking a status the row does not claim.
fn null_is_unrecognised<'de, D: Deserializer<'de>>(d: D) -> Result<Status, D::Error> {
    Ok(Option::<Status>::deserialize(d)?.unwrap_or_else(|| Status::Other(String::new())))
}

/// A bead's metadata as `bdi` holds it: each value as the text it prints as,
/// and which of them were written as JSON other than a string.
#[derive(Default)]
struct Metadata {
    text: BTreeMap<String, String>,
    not_strings: BTreeSet<String>,
}

/// A bead's metadata is whatever JSON was written into it, and bdi draws it
/// as text. So each value is read as the text it prints as, and a value that
/// is not a string costs nothing.
///
/// bd wrote the object itself as a string spelling one until April 2026, so
/// a tracker that straddles that date holds rows of both shapes and both are
/// read here. Anything else bd could write there — a null, a number, a string
/// spelling something that is not an object — is read as no metadata.
///
/// A tracker is read whole, so the alternative is not a bead without its
/// badge — it is every bead in that project, gone.
fn metadata_written<'de, D: Deserializer<'de>>(d: D) -> Result<Metadata, D::Error> {
    Ok(Option::<serde_json::Value>::deserialize(d)?
        .as_ref()
        .and_then(object_written_either_way)
        .map(|fields| text_of_each(fields.into_owned()))
        .unwrap_or_default())
}

fn text_of_each(fields: serde_json::Map<String, serde_json::Value>) -> Metadata {
    let mut metadata = Metadata::default();
    for (key, value) in fields {
        let text = match value {
            serde_json::Value::String(text) => text,
            written => {
                metadata.not_strings.insert(key.clone());
                written.to_string()
            }
        };
        metadata.text.insert(key, text);
    }
    metadata
}

/// One row of `bd blocked --json`, which carries a blocker set no dep-tree
/// row has.
#[derive(Deserialize)]
struct BlockedRow {
    id: String,
    #[serde(default, deserialize_with = "each_id_written")]
    blocked_by: Vec<String>,
}

/// One row of `bd ready`, whose id is all that is read of it.
#[derive(Deserialize)]
struct ReadyRow {
    id: String,
}

/// The ids a blocker set holds, for a value that is an array of them.
///
/// Anything else bd could write there — a null, a lone string, an object, an
/// element that is not a string — is read as no blocker rather than as an
/// error. A tracker is read whole, so the alternative is not one bead without
/// its blockers but every blocked bead in that project, gone.
fn each_id_written<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Array(values) => values
            .into_iter()
            .filter_map(|value| match value {
                serde_json::Value::String(id) => Some(id),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// The most bd processes one CLI runs at once, across every project it reads.
///
/// Every bd process opens its own connections to the tracker's server, and
/// trackers often share one server whose connections are capped. Unbounded,
/// a run over twenty projects starting on a loaded machine ran nearly sixty
/// bd at once against a server already near its cap, and the server refused
/// some of them.
pub const MOST_AT_ONCE: usize = 16;

/// The [`MOST_AT_ONCE`] slots a CLI's bd processes run in. A call waits for a
/// slot to come free before it starts, and frees it once bd has exited.
#[derive(Default)]
struct Slots {
    taken: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    /// `run` once a slot is free, holding the slot until it returns or
    /// panics.
    fn run<T>(&self, run: impl FnOnce() -> T) -> T {
        let taken = self
            .freed
            .wait_while(self.taken.lock().unwrap(), |taken| *taken >= MOST_AT_ONCE)
            .unwrap();
        let _slot = self.took(taken);
        run()
    }

    /// As [`run`](Self::run), unless no slot comes free before `by`.
    fn run_by<T>(&self, by: Instant, run: impl FnOnce() -> T) -> Option<T> {
        let (taken, waited) = self
            .freed
            .wait_timeout_while(
                self.taken.lock().unwrap(),
                by.saturating_duration_since(Instant::now()),
                |taken| *taken >= MOST_AT_ONCE,
            )
            .unwrap();
        if waited.timed_out() {
            return None;
        }
        let slot = self.took(taken);
        (Instant::now() < by).then(|| {
            let _slot = slot;
            run()
        })
    }

    fn took(&self, mut taken: MutexGuard<'_, usize>) -> Slot<'_> {
        *taken += 1;
        Slot(self)
    }
}

/// How long one bd call is waited for, and how soon a failed dial of the
/// tracker's server is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Patience {
    /// Past this, bd is stopped and the tracker reads as not answering, so
    /// a call that never returns gives its slot back. Under a load of 53 to
    /// 79 the slowest bd calls measured took about 42s.
    deadline: Duration,
    /// The wait before a failed dial is tried again. Each wait after it is
    /// twice the one before, while the deadline has room for it.
    first_retry: Duration,
    /// How long after a tracker is opened its failed dials are still tried
    /// again, shared by every call its read makes.
    retrying_for: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            deadline: Duration::from_secs(60),
            first_retry: Duration::from_secs(1),
            retrying_for: Duration::from_secs(15),
        }
    }
}

/// Whether `failure` is a dial of the tracker's server that failed, refused
/// or timed out, which the next dial may get through. A server at its cap
/// drops a few connections in each heavy read and takes the next, while one
/// that says it is at its cap is not tried again.
fn dial_failed(failure: &RunFailure) -> bool {
    failure.kind == FailureKind::Unavailable
        && failure
            .ran
            .as_ref()
            .is_some_and(|ran| ran.unanswered && !ran.at_cap)
}

/// A slot taken, which frees itself however the call holding it ends.
struct Slot<'s>(&'s Slots);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.taken.lock().unwrap() -= 1;
        self.0.freed.notify_one();
    }
}

/// bd's CLI, reaching every project's tracker through one runner.
pub struct Cli<'r> {
    runner: &'r dyn Runner,
    /// The credential the shell `bdi` was launched from holds, which a
    /// project configuring none reaches its tracker on. Read once: the shell
    /// `bdi` was launched from does not change while it runs.
    ambient: Option<String>,
    /// The projects whose tracker refused `bd sql`: bd's embedded Dolt has
    /// no server for it to reach, and says so the same way on every
    /// refresh. Found out once per project, from the refusal itself, so the
    /// refusal is paid for once per run rather than once per refresh.
    refusing_sql: Mutex<BTreeSet<String>>,
    /// The slots every bd process this CLI runs takes one of, which another
    /// CLI in the same run may share.
    slots: Arc<Slots>,
    /// How long each of those processes is waited for.
    patience: Patience,
    /// The environments captured on earlier runs, which a project is read
    /// with while direnv says entering its directory would produce the same.
    cache: Option<environment::EnvironmentCache>,
}

impl<'r> Cli<'r> {
    pub fn new(runner: &'r dyn Runner) -> Self {
        Self {
            runner,
            ambient: environment::ambient_credential(),
            refusing_sql: Mutex::default(),
            slots: Arc::default(),
            patience: Patience::default(),
            cache: None,
        }
    }

    /// The same CLI, reading each project with the environment an earlier
    /// run captured for it wherever that is still what entering its
    /// directory would produce.
    pub fn caching_environments(self, cache: Option<environment::EnvironmentCache>) -> Self {
        Self { cache, ..self }
    }

    /// The same CLI, waiting for each bd call no longer than `deadline`.
    pub fn waiting_at_most(self, deadline: Duration) -> Self {
        Self {
            patience: Patience {
                deadline,
                ..self.patience
            },
            ..self
        }
    }
}

impl Cli<'_> {
    /// `project`'s tracker, opened in the environment its config asks for.
    fn reader(&self, project: &Project) -> Result<Reader<'_>, OpenFailure> {
        let env = environment::tracker_env(
            self.runner,
            project,
            self.ambient.as_deref(),
            self.cache.as_ref(),
        )?;
        Ok(Reader {
            runner: self.runner,
            name: project.name.clone(),
            path: project.path.clone(),
            env,
            refusing_sql: &self.refusing_sql,
            slots: &self.slots,
            patience: self.patience,
            opened: Instant::now(),
            probed: Mutex::default(),
        })
    }
}

impl Trackers for Cli<'_> {
    fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
        Ok(Box::new(self.reader(project)?))
    }
}

/// One project's tracker as bd reads it: in the project's directory, with the
/// environment its config asked for.
struct Reader<'r> {
    runner: &'r dyn Runner,
    name: String,
    path: PathBuf,
    env: Env,
    /// The run's memory of which projects' trackers refused `bd sql`,
    /// shared with every reader the run opens.
    refusing_sql: &'r Mutex<BTreeSet<String>>,
    /// The CLI's slots, shared with every reader it opens.
    slots: &'r Slots,
    /// How long each call is waited for.
    patience: Patience,
    /// When the tracker was opened, which its retries are counted from.
    opened: Instant,
    /// What the probe last answered, for `changed_since` to compare with.
    probed: Mutex<Option<Probed>>,
}

/// The probe's answer: the commit the tracker stood at, and the fingerprint
/// its tables' hashes fold into.
struct Probed {
    head: String,
    fingerprint: String,
}

impl Reader<'_> {
    /// One answer out of the tracker.
    ///
    /// `-C` names the tracker outright, and it outranks `BEADS_DIR` in both
    /// directions: a wrong variable still resolves the project, and a wrong
    /// directory is refused rather than resolved to something plausible. That
    /// is what makes entering the directory safe, because direnv can quietly
    /// do nothing. Clearing the inherited variables stays as well; together
    /// they mean a misconfiguration fails loudly.
    ///
    /// Every subcommand composed here is a read, and that rests on the command
    /// lines below rather than on bd. It does not mean a read leaves the
    /// tracker alone, because bd writes to one on its own account. bd 1.3.0
    /// leaves two lock files behind even on a read it answers. A bd older
    /// than 1.3.0 also rewrites `.beads/.local_version` and runs its schema
    /// auto-migration on finding itself newer than the bd that last opened that
    /// tracker, before the subcommand runs and whatever the subcommand is,
    /// `--readonly` included. `docs/design.md`'s *Reading a tracker is not
    /// leaving it alone* carries the measurement.
    /// `--readonly` vetoes bd's mutating subcommands,
    /// so a mutating call arriving here later is refused rather than run — a
    /// guard on the next edit, and a veto over subcommands rather than a
    /// property of the tracker's files. `sql` is outside even that: it is a
    /// general executor, bd's own help for it warns that direct database
    /// access bypasses the storage layer, and `--readonly` does not veto it —
    /// measured against this project's own tracker on 2026-09-01. What holds
    /// there instead is that `bdi` writes two statements and no others:
    /// `TABLE_HASHES`, a constant, and
    /// `changed_since`, which composes in a commit hash and refuses anything
    /// but letters and digits.
    fn asked(&self, subcommand: &[&str]) -> Result<String, RunFailure> {
        self.run(&["--readonly"], subcommand)
            .map_err(|failure| failure.reading(subcommand[0]))
    }

    /// `subcommand` run against this tracker and no other, under `flags`.
    fn run(&self, flags: &[&str], subcommand: &[&str]) -> Result<String, RunFailure> {
        let named = self.path.to_string_lossy();
        let mut argv = vec!["-C", named.as_ref()];
        argv.extend_from_slice(flags);
        argv.extend_from_slice(subcommand);
        self.answered_in_time(&argv)
    }

    /// bd run with `argv` and waited for no longer than the deadline, which
    /// runs from the first try. A failed dial is
    /// tried again while both the deadline and the read's time for retries
    /// have room for the wait before the next try. Each try takes a slot and
    /// gives it back before the wait, so a read waiting to try again holds up
    /// no other read, and a try that gets no slot while both still have room
    /// is not made.
    fn answered_in_time(&self, argv: &[&str]) -> Result<String, RunFailure> {
        let (mut ran, by) = self.slots.run(|| {
            let by = Instant::now() + self.patience.deadline;
            (self.tried(argv, by), by)
        });
        let retrying_by = by.min(self.opened + self.patience.retrying_for);
        let mut wait = self.patience.first_retry;
        loop {
            match ran {
                Err(failure) if dial_failed(&failure) && Instant::now() + wait < retrying_by => {
                    std::thread::sleep(wait);
                    wait *= 2;
                    ran = self
                        .slots
                        .run_by(retrying_by, || self.tried(argv, by))
                        .unwrap_or(Err(failure));
                }
                ran => return ran,
            }
        }
    }

    /// bd run once with `argv`, and stopped at `by`.
    fn tried(&self, argv: &[&str], by: Instant) -> Result<String, RunFailure> {
        let left = by.saturating_duration_since(Instant::now());
        self.runner
            .run_within("bd", argv, Some(&self.path), &self.env, left)
    }

    /// The hash of every table in the Dolt working set bar `leases`, with
    /// `config`'s a setting at a time, folded into one string: it moves when
    /// anything `bdi` reads is written, committed or not.
    ///
    /// Not the committed head, because `bdi` reads wisps and the head cannot
    /// see them. `wisps` and `wisp_%` are in `dolt_ignore`, so they live in
    /// the working set and never reach `dolt_log` — measured against this
    /// project's own tracker on 2026-09-01, one `bd create --ephemeral` left
    /// `hashof('HEAD')` identical either side of it and moved the working set.
    ///
    /// Not the whole working root either, because from beads 1.3.0 a lease
    /// heartbeat writes `leases` alone, an ignored table, and so moves the
    /// root every few minutes for as long as a bead is claimed. A badge on a
    /// lease field is left to lag, as `docs/configuration.md` says. Measured
    /// 2026-09-23 on throwaway 1.3.0 and
    /// 1.2.2 stores, this held still across two heartbeats and a full read,
    /// and moved on a claim, a wisp and a plain update.
    ///
    /// A row per table rather than one `GROUP_CONCAT`, because Dolt cuts that
    /// at `group_concat_max_len`, 1024 bytes, and ignores a `SET_VAR` hint
    /// raising it; a 1.3.0 tracker already comes to 956.
    fn tables_hashed(&self, out: &str) -> Result<String, RunFailure> {
        let rows: Vec<TableHash> =
            serde_json::from_str(out).map_err(|e| RunFailure::parse("bd", e).reading("sql"))?;
        let Some(first) = rows.first() else {
            return Err(RunFailure::parse("bd", "the answer holds no row").reading("sql"));
        };
        let fingerprint = rows
            .iter()
            .map(|row| format!("{}={}", row.name, row.h))
            .collect::<Vec<_>>()
            .join(",");
        *self.probed.lock().unwrap() = Some(Probed {
            head: first.head.clone(),
            fingerprint: fingerprint.clone(),
        });
        Ok(fingerprint)
    }

    /// What `bd sql` prints for `statement` in `format`, or `None` from a
    /// tracker that refuses `bd sql`. bd's embedded Dolt does, the same way
    /// every time, so the first refusal is remembered for the run and the
    /// statement is not asked again. A server that did not answer is asked
    /// again next time.
    fn sql(&self, format: &str, statement: &str) -> Option<Result<String, RunFailure>> {
        if self.refusing_sql.lock().unwrap().contains(&self.name) {
            return None;
        }
        match self.asked(&["sql", format, statement]) {
            Err(failure) if failure.kind == FailureKind::Unsupported => {
                self.refusing_sql.lock().unwrap().insert(self.name.clone());
                None
            }
            answer => Some(answer),
        }
    }

    /// A tracker's wisps, closed ones included.
    ///
    /// A second call, because bd keeps its ephemeral beads in a table a plain
    /// `bd list` does not read: measured against this project's own tracker on
    /// 2026-08-31, `bd list --all` answered 120 rows both before and after two
    /// wisps were written, and `bd list --wisp-type heartbeat` answered `[]`
    /// against a heartbeat wisp that existed. `bd query` is the one call that
    /// reads them, and it writes the same row `bd list` does.
    fn wisps(&self) -> Result<String, RunFailure> {
        self.asked(&["query", EPHEMERAL, "--all", "--limit", "0", "--json"])
    }

    /// Every bead the tracker holds, wisps and gates among them.
    ///
    /// Every listing asks for gates by name, because `bd list` leaves them
    /// out otherwise: on a throwaway bd 1.3.0 tracker holding three beads
    /// and a `gh:pr` gate on each, `bd list --all` answered the three beads
    /// and `--include-gates` all six. A gate is a bead the work waits on, so
    /// a tree drawn without it says the work waits on nothing.
    fn every_bead(&self) -> Result<Vec<Bead>, RunFailure> {
        let (listed, wisps) = together(
            || self.asked(&["list", "--all", "--include-gates", "--limit", "0", "--json"]),
            || self.wisps(),
        );
        let mut beads = rows(&listed?, "list")?;
        beads.extend(rows(&wisps?, "query")?);
        Ok(beads)
    }

    /// `bd ready` under `filter`, without the free text only the ids are read
    /// from. A bd older than `ready --brief` is asked for the whole rows.
    fn readied(&self, filter: &[&str]) -> Result<String, RunFailure> {
        let ask = |brief: &[&str]| {
            let mut asked = vec!["ready"];
            asked.extend_from_slice(filter);
            asked.extend_from_slice(brief);
            asked.extend_from_slice(&["--limit", "0", "--json"]);
            self.asked(&asked)
        };
        match ask(&["--brief"]) {
            Err(refused) if refused.kind == FailureKind::UnknownFlag => ask(&[]),
            answer => answer,
        }
    }

    /// Every bead Dolt's diff names between `commit` and the working set, or
    /// `None` where the store has no such commit, or no table or column the
    /// diff names.
    fn named_by_diff(&self, commit: &str) -> Result<Option<BTreeSet<String>>, RunFailure> {
        let Some(diff) = changed_since(commit) else {
            return Ok(None);
        };
        let out = match self.asked(&["sql", "--json", &diff]) {
            Err(failure) if failure.kind == FailureKind::Gone => return Ok(None),
            answer => answer?,
        };
        let rows: Vec<ChangedId> =
            serde_json::from_str(&out).map_err(|e| RunFailure::parse("bd", e).reading("sql"))?;
        Ok(Some(rows.into_iter().filter_map(|row| row.id).collect()))
    }
}

impl Tracker for Reader<'_> {
    /// bd over a Dolt server has a probe. bd over its embedded Dolt refuses
    /// it, and that refusal is what tells a tracker with no probe from a
    /// server that did not answer: the second is asked again next refresh,
    /// the first is remembered and never asked again this run. A store
    /// without a function or table the probe names has none either.
    fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
        match self.sql("--json", TABLE_HASHES)? {
            Err(failure) if failure.kind == FailureKind::Gone => None,
            out => Some(out.and_then(|out| self.tables_hashed(&out))),
        }
    }

    fn commit(&self) -> Option<String> {
        Some(self.probed.lock().unwrap().as_ref()?.head.clone())
    }

    /// The beads Dolt's diff names between `commit` and the working set,
    /// where every table that moved since `fingerprint` is one the diff
    /// accounts for. Any other table moving, or a commit the store no longer
    /// has, is a tracker read in full: degrade, never disappear.
    fn changed_since(
        &self,
        commit: &str,
        fingerprint: &str,
    ) -> Result<Option<BTreeSet<String>>, RunFailure> {
        let Some(probed) = self
            .probed
            .lock()
            .unwrap()
            .as_ref()
            .map(|probed| probed.fingerprint.clone())
        else {
            return Ok(None);
        };
        let (then, now) = (tables_of(fingerprint), tables_of(&probed));
        let moved = now
            .keys()
            .chain(then.keys())
            .filter(|table| now.get(*table) != then.get(*table));
        if !moved.into_iter().all(|table| ACCOUNTED_FOR.contains(table)) {
            return Ok(None);
        }
        self.named_by_diff(commit)
    }

    fn uncommitted(&self) -> Result<Option<BTreeSet<String>>, RunFailure> {
        match self.commit() {
            Some(commit) => self.named_by_diff(&commit),
            None => Ok(None),
        }
    }

    /// `ids` listed as the whole tracker is, so the rows are the ones it
    /// would have answered with, beside every wisp. More ids than one listing
    /// takes are listed in turn, so that the server holds one answer at a
    /// time.
    fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        let (listed, wisps) = together(
            || {
                let mut listed = Vec::new();
                for ids in ids.chunks(LISTED_AT_ONCE) {
                    let out = self.asked(&[
                        "list",
                        "--id",
                        &ids.join(","),
                        "--all",
                        "--include-gates",
                        "--limit",
                        "0",
                        "--json",
                    ])?;
                    listed.extend(rows(&out, "list")?);
                }
                Ok(listed)
            },
            || self.wisps(),
        );
        let mut beads = listed?;
        beads.extend(rows(&wisps?, "query")?);
        Ok(shared(beads))
    }

    /// One call per project rather than one per root, because a tree is
    /// drawn from dependency edges and `bd dep tree` cannot carry them: it
    /// walks dependents and dedupes, so what comes back is a spanning tree —
    /// each bead with the one edge the walk first reached it by, and every
    /// other edge into it missing. Measured against this project's own
    /// tracker on 2026-08-30, that walk carried 93 of the 176 edges among the
    /// beads it returned. It is also the reason `blocked` is asked for
    /// separately.
    ///
    /// `--all` is load-bearing: without it bd answers about open beads only,
    /// and a smaller correct-looking answer about a different population is
    /// the kind of wrong that reads as right.
    fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
        self.every_bead().map(shared)
    }

    /// bd computes readiness itself and treats it as a state of its own, so
    /// it is asked for rather than inferred from status.
    ///
    /// A bare `bd ready` leaves gates out as work nobody claims, and answers
    /// for them by the same rule when asked by type, so gates are asked for
    /// beside it.
    fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
        let (work, gates) = together(|| self.readied(&[]), || self.readied(&["--type", "gate"]));
        let mut ready = BTreeSet::new();
        for out in [work?, gates?] {
            let listed: Option<Vec<ReadyRow>> = serde_json::from_str(&out)
                .map_err(|e| RunFailure::parse("bd", e).reading("ready"))?;
            ready.extend(listed.unwrap_or_default().into_iter().map(|row| row.id));
        }
        Ok(ready)
    }

    /// A dep-tree row carries its tree parent, not its blocker set: a bead
    /// blocked by two others appears once, under one of them, with the second
    /// nowhere in the output. `bd blocked` takes no limit of its own.
    fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
        let out = self.asked(&["blocked", "--json"])?;
        let blocked: Vec<BlockedRow> = serde_json::from_str(&out)
            .map_err(|e| RunFailure::parse("bd", e).reading("blocked"))?;
        Ok(blocked
            .into_iter()
            .map(|row| (row.id, row.blocked_by))
            .collect())
    }
}

/// The probe, and with `changed_since` the whole of the SQL `bdi` writes.
///
/// `database()` is the one bd is already connected to. Views are left out
/// because they hold nothing of their own: bd's `ready_issues` and
/// `blocked_issues` are drawn from tables this already hashes.
///
/// `config` is hashed a setting at a time, because bd keeps what
/// `bd kv set` and `bd remember` store beside the settings, under `kv.`, and
/// nothing there changes how a row reads. Key and value are both hashed in
/// the server, because a setting may hold a credential.
const TABLE_HASHES: &str = "SELECT table_name AS name, dolt_hashof_table(table_name) AS h, \
     dolt_hashof('HEAD') AS head \
     FROM information_schema.tables WHERE table_schema = database() \
     AND table_type = 'BASE TABLE' AND table_name NOT IN ('leases', 'config') \
     UNION ALL SELECT CONCAT('config ', MD5(`key`)), MD5(value), dolt_hashof('HEAD') \
     FROM config WHERE `key` NOT LIKE 'kv.%' ORDER BY name";

/// One row `TABLE_HASHES` answers with.
#[derive(Deserialize)]
struct TableHash {
    name: String,
    h: String,
    head: String,
}

/// Each table's hash, read back out of the fingerprint they fold into.
fn tables_of(fingerprint: &str) -> BTreeMap<&str, &str> {
    fingerprint
        .split(',')
        .filter_map(|table| table.split_once('='))
        .collect()
}

/// The tables whose moves `changed_since` accounts for. The diff reads the
/// first four; the wisp tables are read whole on every read; the rest hold
/// nothing a row prints. Anything outside this, such as a setting or
/// `custom_statuses`, can change how every row reads, so its move is a read
/// in full.
const ACCOUNTED_FOR: [&str; 23] = [
    "issues",
    "labels",
    "comments",
    "dependencies",
    "wisps",
    "wisp_labels",
    "wisp_comments",
    "wisp_dependencies",
    "wisp_events",
    "wisp_child_counters",
    "wisp_id_tombstones",
    "events",
    "bd_events_journal",
    "bd_events_seq",
    "interactions",
    "provenance_events",
    "issue_counter",
    "child_counters",
    "local_metadata",
    "issue_versions",
    "store_epoch",
    "epoch_minted_addresses",
    "id_tombstones",
];

/// The most bytes in an id bd's schema holds, a `VARCHAR(255)` of characters
/// that take up to four each.
const LONGEST_ID: usize = 255 * 4;

/// The most bytes Linux takes in one argument, `MAX_ARG_STRLEN`, counting the
/// one that ends it.
const LONGEST_ARGUMENT: usize = 128 * 1024;

/// The most beads one listing by id names, so that the argument naming them
/// fits however long their ids are. Each takes a byte more than its id, for
/// the comma after it or the end of the argument.
const LISTED_AT_ONCE: usize = LONGEST_ARGUMENT / (LONGEST_ID + 1);

/// The SQL naming every bead whose row may differ between `commit` and the
/// working set, or `None` for a commit that is not a Dolt hash.
///
/// The one SQL `bdi` composes, and `commit` is the one value composed into
/// it: Dolt's `dolt_diff()` takes no bind parameters, so a commit is let in
/// only as letters and digits. A dependency moves the row at both its ends, because the
/// one it points at counts its dependents. `leases` is dolt-ignored, so its
/// diff names every live claim, whose lease the row carries.
fn changed_since(commit: &str) -> Option<String> {
    let is_a_hash = !commit.is_empty()
        && commit.len() <= 64
        && commit.bytes().all(|c| c.is_ascii_alphanumeric());
    if !is_a_hash {
        return None;
    }
    let diff = |table: &str| format!("dolt_diff('{commit}', 'WORKING', '{table}')");
    Some(format!(
        "SELECT COALESCE(to_id, from_id) AS id FROM {} \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM {} \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM {} \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM {} \
         UNION SELECT COALESCE(to_depends_on_issue_id, from_depends_on_issue_id) FROM {} \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM {}",
        diff("issues"),
        diff("labels"),
        diff("comments"),
        diff("dependencies"),
        diff("dependencies"),
        diff("leases"),
    ))
}

/// One row `changed_since` answers with. A dependency on something outside
/// the tracker names no bead at its far end.
#[derive(Deserialize)]
struct ChangedId {
    id: Option<String>,
}

/// The `bd query` expression that selects wisps and nothing else.
const EPHEMERAL: &str = "ephemeral=true";

/// `bd list`, `bd ready` and `bd query` all answer with the same rows, and
/// each names itself so a reader is sent back to the one that broke.
///
/// The root cause rather than the whole chain: `parse_beads` wraps the
/// parser's account in a sentence saying the answer was not understood, which
/// is what the phrase around this already says.
fn rows(out: &str, read: &str) -> Result<Vec<Bead>, RunFailure> {
    parsed(out).map_err(|e| RunFailure::parse("bd", e.root_cause()).reading(read))
}

/// `beads`, each to be shared. The list is given back the room it no longer
/// needs: collecting reuses the one the whole beads were in, which is many
/// times the size of a list of shared ones and lasts as long.
fn shared(beads: Vec<Bead>) -> Vec<Arc<Bead>> {
    let mut shared: Vec<Arc<Bead>> = beads.into_iter().map(Arc::new).collect();
    shared.shrink_to_fit();
    shared
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::{Dependency, Edge, Status};

    const FIXTURE: &str = include_str!("../../tests/fixtures/bd_list.json");

    fn fixture() -> Vec<Bead> {
        parse_beads(FIXTURE).expect("the captured rows parse")
    }

    fn row(id: &str) -> Bead {
        fixture()
            .into_iter()
            .find(|b| b.id == id)
            .unwrap_or_else(|| panic!("{id} is in the fixture"))
    }

    const JOINED: &str = include_str!("../../tests/fixtures/joined_bd_list.json");

    /// The bead as `bd show` gives it is in the rows `bd list` already
    /// writes, so showing one costs no further call. Asserted on a capture
    /// rather than a row typed here, because a key a capture carries is a
    /// measurement of what bd writes.
    #[test]
    fn a_captured_row_carries_the_description_the_notes_and_the_name() {
        let rows = parse_beads(JOINED).expect("the captured rows parse");
        let bead = rows
            .iter()
            .find(|b| b.id == "dun-9fw")
            .expect("dun-9fw is in the capture");

        let description = bead.row.text("description");
        let notes = bead.row.text("notes");
        assert!(
            description
                .as_deref()
                .is_some_and(|said| said.starts_with("`dunwich` reads a repository")),
            "{description:?}"
        );
        assert!(
            notes
                .as_deref()
                .is_some_and(|said| said.starts_with("Correction to this bead's roster")),
            "{notes:?}"
        );
        assert_eq!(bead.created_by.as_deref(), Some("Mira Vance"));
        assert_eq!(bead.assignee.as_deref(), Some("Mira Vance"));
    }

    /// bd leaves both out of a row that has neither, and a row it writes
    /// that way is a bead with nothing to say, not one that will not parse.
    #[test]
    fn a_row_without_a_description_or_notes_parses_with_neither() {
        let bead = row("bdi-2bb.4");

        assert_eq!(bead.row.text("description"), None);
        assert_eq!(bead.row.text("notes"), None);
    }

    /// A captured row names every bead it depends on, and the kinds differ
    /// within the one row: the tree cannot be built from the parent edges
    /// alone.
    #[test]
    fn a_captured_row_carries_every_edge_out_of_it() {
        assert_eq!(
            row("bdi-2bb.4").dependencies,
            vec![
                Dependency {
                    on: "bdi-2bb".to_string(),
                    edge: Edge::ParentChild,
                    project: None,
                },
                Dependency {
                    on: "bdi-2bb.3".to_string(),
                    edge: Edge::Blocks,
                    project: None,
                },
                Dependency {
                    on: "bdi-2bb.9".to_string(),
                    edge: Edge::Blocks,
                    project: None,
                },
            ]
        );
    }

    /// `bd dep add` across prefixes, captured on the oldest bd README
    /// supports and on the one this flake pins. Each tracker holds only
    /// `ark-`, and its one row depends on a `dun-` bead held somewhere else.
    const ACROSS_PROJECTS: [(&str, &str, &str); 2] = [
        (
            "1.1.0",
            include_str!("../../tests/fixtures/bd_1.1.0_a_dependency_on_another_project.json"),
            "dun-6hi",
        ),
        (
            "1.3.0",
            include_str!("../../tests/fixtures/bd_1.3.0_a_dependency_on_another_project.json"),
            "dun-2e7",
        ),
    ];

    /// `bd list --all --include-gates --limit 0 --json` on one tracker, by bd
    /// 1.3.4 and then by bd 1.4.0 once its migration had run, with nothing
    /// written between. The tracker holds an epic, its open work, a closed
    /// and a deferred bead, a question labelled `human`, a claim, a comment,
    /// agent metadata, and a gh:pr and a timer gate.
    ///
    /// bd 1.4.0 adds `comments_omitted` to a row whose bead has comments the
    /// listing leaves out, and differs in nothing else.
    #[test]
    fn a_tracker_migrated_to_bd_1_4_0_reads_as_it_did_before() {
        const COMMENTS_OMITTED: &str = ",\n    \"comments_omitted\": true";
        let migrated = include_str!("../../tests/fixtures/bd_1.4.0_list_all_migrated.json");
        assert_eq!(migrated.matches(COMMENTS_OMITTED).count(), 1);

        let before = parse_beads(include_str!(
            "../../tests/fixtures/bd_1.3.4_list_all_before_migrating.json"
        ))
        .expect("bd 1.3.4's rows parse");
        let after = parse_beads(migrated).expect("bd 1.4.0's rows parse");
        let after_but_the_new_field =
            parse_beads(&migrated.replace(COMMENTS_OMITTED, "")).expect("the rows still parse");

        assert_eq!(before.len(), 8, "the capture holds the whole tracker");
        assert_eq!(after.len(), before.len());
        assert_eq!(after_but_the_new_field, before);
    }

    #[test]
    fn a_dependency_on_another_projects_bead_is_read_as_any_other_edge() {
        for (bd, capture, theirs) in ACROSS_PROJECTS {
            let beads = parse_beads(capture).expect("the captured rows parse");

            assert_eq!(beads.len(), 1, "bd {bd}: the tracker holds only ark's bead");
            assert_eq!(
                beads[0].dependencies,
                vec![Dependency {
                    on: theirs.to_string(),
                    edge: Edge::Blocks,
                    project: None,
                }],
                "bd {bd}"
            );
        }
    }

    #[test]
    fn a_dependency_written_project_colon_id_keeps_the_project_it_names() {
        for (written, project) in [
            ("dun:dun-2e7", Some("dun")),
            ("external:dun:dun-2e7", Some("dun")),
            ("dun-2e7", None),
        ] {
            let json = format!(
                r#"[{{"id":"ark-1","title":"t","status":"open","dependencies":[
                  {{"depends_on_id":"{written}","type":"blocks"}}]}}]"#
            );
            let beads = parse_beads(&json).expect("the row parses");

            assert_eq!(
                beads[0].dependencies,
                vec![Dependency {
                    on: "dun-2e7".to_string(),
                    edge: Edge::Blocks,
                    project: project.map(str::to_string),
                }],
                "written {written}"
            );
        }
    }

    #[test]
    fn statuses_map_onto_the_enum() {
        assert_eq!(row("bdi-r5l").status, Status::InProgress);
        assert_eq!(row("bdi-2bb").status, Status::Open);
        assert_eq!(row("bdi-2bb.9").status, Status::Closed);
    }

    #[test]
    fn every_status_spelling_bd_writes_is_recognised() {
        let spellings = [
            "open",
            "in_progress",
            "blocked",
            "closed",
            "deferred",
            "pinned",
            "hooked",
        ];
        let expected = [
            Status::Open,
            Status::InProgress,
            Status::Blocked,
            Status::Closed,
            Status::Deferred,
            Status::Pinned,
            Status::Hooked,
        ];

        for (spelling, want) in spellings.iter().zip(expected) {
            let json = format!(r#"[{{"id":"x","title":"t","status":"{spelling}"}}]"#);
            assert_eq!(parse_beads(&json).unwrap()[0].status, want);
        }
    }

    #[test]
    fn a_status_a_later_bd_invents_is_kept_rather_than_rejected() {
        let json = r#"[{"id":"x","title":"t","status":"marinating"}]"#;
        let beads = parse_beads(json).expect("an unknown status still parses");
        assert_eq!(beads[0].status, Status::Other("marinating".to_string()));
    }

    #[test]
    fn an_edge_a_later_bd_invents_is_kept_rather_than_rejected() {
        let json = r#"[{"id":"x","title":"t","status":"open","dependencies":[
          {"depends_on_id":"y","type":"discovered-by"}]}]"#;
        let beads = parse_beads(json).expect("an unknown edge still parses");
        assert_eq!(
            beads[0].dependencies,
            vec![Dependency {
                on: "y".to_string(),
                edge: Edge::Other("discovered-by".to_string()),
                project: None,
            }]
        );
    }

    #[test]
    fn metadata_is_carried_inline_and_absent_metadata_is_an_empty_map() {
        let carrying = row("bdi-r5l");
        assert_eq!(
            carrying.metadata.get("agent_pane").map(String::as_str),
            Some("wCW:p2M")
        );

        assert!(row("bdi-2bb.3").metadata.is_empty());
    }

    /// A row's own fields travel beside its metadata, so a badge can read one
    /// bdi holds no field of its own for.
    #[test]
    fn a_rows_fields_are_carried_under_the_names_bd_spells_them() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open","issue_type":"feature",
             "external_ref":"https://jira.invalid/browse/HELIO-412",
             "metadata":{"jira":"ARKHAM-19","helio.ticket":"HELIO-9"}}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        assert_eq!(
            bead.value("external_ref").as_deref(),
            Some("https://jira.invalid/browse/HELIO-412")
        );
        assert_eq!(bead.value("id").as_deref(), Some("a"));
        assert_eq!(bead.value("issue_type").as_deref(), Some("feature"));
        assert_eq!(bead.value("metadata.jira").as_deref(), Some("ARKHAM-19"));
        assert_eq!(
            bead.value("metadata.helio.ticket").as_deref(),
            Some("HELIO-9"),
            "a key holding a dot of its own is named by the whole of it"
        );
    }

    /// A text `Bead` holds a field of its own for is drawable under bd's name
    /// for it, as one it holds only in the row is.
    #[test]
    fn a_text_held_in_a_field_is_drawable() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open","issue_type":"task",
             "parent":"p","created_by":"ada","assignee":"grace",
             "description":"what it is","notes":"what was noted"}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        for (key, text) in [
            ("id", "a"),
            ("title", "t"),
            ("issue_type", "task"),
            ("parent", "p"),
            ("created_by", "ada"),
            ("assignee", "grace"),
            ("description", "what it is"),
            ("notes", "what was noted"),
        ] {
            assert_eq!(bead.value(key).as_deref(), Some(text), "{key} is drawable");
        }
    }

    /// A text spelling an object is read as that object, as metadata written
    /// before April 2026 is, whether bdi holds a field for the text or not.
    #[test]
    fn a_text_held_in_a_field_that_spells_an_object_is_read_as_its_members() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open",
             "description":"{\"ticket\":\"HELIO-9\"}"}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        assert_eq!(bead.value("description.ticket").as_deref(), Some("HELIO-9"));
        assert_eq!(
            bead.value("description").as_deref(),
            None,
            "an object is no one value"
        );
    }

    /// An empty text is no value to draw, whether bdi holds a field for it
    /// or not.
    #[test]
    fn an_empty_text_held_in_a_field_is_no_value() {
        let rows = r#"[
            {"id":"a","title":"","status":"open","issue_type":"",
             "description":"","notes":"","assignee":"","created_by":""}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        for absent in [
            "title",
            "issue_type",
            "description",
            "notes",
            "assignee",
            "created_by",
        ] {
            assert_eq!(
                bead.value(absent).as_deref(),
                None,
                "{absent} is no value to draw"
            );
        }
    }

    /// A value is what a badge draws, so a row carries the three kinds that
    /// are one. A null is the field unset and reads as the field being absent,
    /// which is what a badge on an unset field rests on: it would otherwise
    /// draw the four letters `null` on every bead of a tracker nothing syncs.
    /// An array and an object are not one value at all.
    #[test]
    fn a_row_carries_every_value_a_badge_could_draw_and_nothing_that_is_not_one() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open","priority":1,"pinned":true,
             "external_ref":null,"parent":"",
             "dependencies":[{"depends_on_id":"b","type":"blocks"}],
             "metadata":{"jira":"ARKHAM-19"}}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        assert_eq!(bead.value("priority").as_deref(), Some("1"));
        assert_eq!(bead.value("pinned").as_deref(), Some("true"));
        for absent in ["external_ref", "parent", "dependencies", "metadata"] {
            assert_eq!(
                bead.value(absent).as_deref(),
                None,
                "{absent} is no value to draw"
            );
        }
    }

    /// A member of a field's object is judged by what it is, exactly as the
    /// field itself is. The metadata a bead carries is arbitrary JSON, so a
    /// member that is a list or an object of its own is the case this meets,
    /// and rendering one would put its braces on a row beside a title.
    #[test]
    fn a_member_of_an_object_is_one_value_on_the_same_terms_as_a_field() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open",
             "metadata":{"attempts":3,"waiting":false,"phase":"vacuum-soak",
                         "cleared":null,"note":"",
                         "seats":["ada","grace"],"budget":{"hours":4}}}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        assert_eq!(bead.value("metadata.attempts").as_deref(), Some("3"));
        assert_eq!(bead.value("metadata.waiting").as_deref(), Some("false"));
        assert_eq!(bead.value("metadata.phase").as_deref(), Some("vacuum-soak"));
        for absent in [
            "metadata.cleared",
            "metadata.note",
            "metadata.seats",
            "metadata.budget",
        ] {
            assert_eq!(
                bead.value(absent).as_deref(),
                None,
                "{absent} is no value to draw"
            );
        }
    }

    /// A list is no one value to draw, but a badge's condition can still ask
    /// whether any of its members is the one it wants, so a list of values
    /// is kept a member at a time, a field's and an object member's alike.
    #[test]
    fn a_list_is_read_a_member_at_a_time() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open","labels":["human","rigging"],
             "dependencies":[{"depends_on_id":"b","type":"blocks"}],
             "metadata":{"seats":["ada",3,null,"",{"x":1}],"none":[]}}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        assert_eq!(bead.members("labels"), vec!["human", "rigging"]);
        assert_eq!(bead.members("metadata.seats"), vec!["ada", "3"]);
        assert_eq!(bead.members("title"), vec!["t"]);
        for nothing in ["dependencies", "metadata.none", "assignee"] {
            assert_eq!(bead.members(nothing), Vec::<&str>::new(), "{nothing}");
        }
        assert_eq!(
            bead.value("labels").as_deref(),
            None,
            "a list is still no one value"
        );
    }

    /// A row's free text is held apart from the rest of it, and what a
    /// consumer is sent of the row is every field all the same.
    #[test]
    fn a_row_prints_whole_with_every_field() {
        let row = serde_json::json!({
            "id": "a", "title": "t", "status": "open", "zenith": 7,
            "description": "what it is", "notes": "what was noted",
            "design": "how", "metadata": {"seats": ["ada", 3]},
        });
        let serde_json::Value::Object(fields) = row.clone() else {
            unreachable!("a row is an object")
        };

        let bead = bead_of(fields).expect("the row reads");

        assert_eq!(serde_json::to_value(&bead.row).expect("it prints"), row);
    }

    /// A field spelling an object is read a member at a time, and a name with
    /// a dot of its own is found whichever side of the join the dot is on.
    #[test]
    fn a_member_of_any_fields_object_is_read_by_the_field_and_its_name() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open",
             "lease":{"held.by":"ada","hours":4},"spelled":"{\"ticket\":\"HELIO-9\"}",
             "a":{"b.c":"shallow","b.d":4,"b.e":["x"]},"a.b":{"c":"deep","d":null,"e":[]},
             "metadata.stage":"soak","metadata.seats":["ada"],
             "metadata.audit":{"owner":"grace","by":["ada","3"]},
             "metadata":{"phase":"trial","spelled":"{\"x\":1}"},"design":"{\"stage\":\"rough\"}"}
        ]"#;

        let bead = &parse_beads(rows).expect("the row parses")[0];

        for (key, text) in [
            ("lease.held.by", Some("ada")),
            ("lease.hours", Some("4")),
            ("spelled.ticket", Some("HELIO-9")),
            ("a.b.c", Some("deep")),
            ("a.b.d", Some("4")),
            ("design.stage", Some("rough")),
            ("metadata.stage", Some("soak")),
            ("metadata.phase", Some("trial")),
            ("metadata.audit.owner", Some("grace")),
            ("metadata.spelled", Some("{\"x\":1}")),
            ("metadata.audit", None),
            ("metadata.seats", None),
            ("spelled", None),
            ("lease", None),
            ("lease.absent", None),
        ] {
            assert_eq!(bead.value(key).as_deref(), text, "{key}");
        }
        assert_eq!(bead.members("metadata.seats"), ["ada"]);
        assert_eq!(bead.members("metadata.audit.by"), ["ada", "3"]);
        assert_eq!(bead.members("a.b.e"), ["x"]);
    }

    #[test]
    fn only_a_row_marked_ephemeral_is_a_wisp() {
        let beads = parse_beads(
            r#"[{"id":"a","title":"t","status":"open","ephemeral":true},
                {"id":"b","title":"t","status":"open","ephemeral":"true"},
                {"id":"c","title":"t","status":"open","ephemeral":"false"},
                {"id":"d","title":"t","status":"open","ephemeral":null},
                {"id":"e","title":"t","status":"open"}]"#,
        )
        .expect("the rows parse");

        assert_eq!(
            beads.iter().map(Bead::is_wisp).collect::<Vec<_>>(),
            [true, true, false, false, false]
        );
    }

    /// The room a list of whole beads was in is many times what a list of
    /// shared ones needs, and a read's list lasts as long as the read does.
    #[test]
    fn a_shared_list_keeps_no_room_it_does_not_use() {
        let rows: Vec<String> = (0..64)
            .map(|n| format!(r#"{{"id":"a-{n}","title":"t","status":"open"}}"#))
            .collect();
        let beads = parse_beads(&format!("[{}]", rows.join(","))).expect("the rows parse");

        assert_eq!(shared(beads).capacity(), 64);
    }

    /// A tracker's metadata is arbitrary JSON, and bdi draws it as text. A
    /// value that is not a string is read as the text it prints as, because
    /// a tracker is read whole and refusing one value loses every bead in it.
    ///
    /// Measured on a real tracker, 2026-08-31: two beads of 1886 carried
    /// `blocks_backstop_removal: true`, and the whole project failed to read.
    #[test]
    fn a_metadata_value_that_is_not_a_string_is_read_as_its_text() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open",
             "metadata":{"blocks_backstop_removal":true}},
            {"id":"b","title":"t","status":"open",
             "metadata":{"attempts":3,"working_topic":"x"}}
        ]"#;

        let beads = parse_beads(rows).expect("one non-string value does not lose a tracker");

        assert_eq!(
            beads[0].metadata.get("blocks_backstop_removal"),
            Some(&"true".to_string())
        );
        assert_eq!(beads[1].metadata.get("attempts"), Some(&"3".to_string()));
        assert_eq!(
            beads[1].metadata.get("working_topic"),
            Some(&"x".to_string()),
            "a string keeps its own text, without the quotes JSON writes it in"
        );
        assert_eq!(
            beads[1].metadata_not_strings,
            BTreeSet::from(["attempts".to_string()]),
            "the bead says which values were not strings"
        );
    }

    /// bd wrote a bead's whole metadata object as a string spelling one until
    /// April 2026, and a tracker old enough to straddle that holds rows of
    /// both shapes.
    #[test]
    fn a_metadata_written_as_a_string_is_read_as_the_object_it_spells() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open","metadata":"{}"},
            {"id":"b","title":"t","status":"open",
             "metadata":"{\"phase\":\"vacuum-soak\",\"attempts\":3}"}
        ]"#;

        let beads = parse_beads(rows).expect("a metadata written as a string still parses");

        assert!(beads[0].metadata.is_empty());
        assert_eq!(
            beads[1].metadata.get("phase"),
            Some(&"vacuum-soak".to_string())
        );
        assert_eq!(
            beads[1].metadata.get("attempts"),
            Some(&"3".to_string()),
            "a value inside the string is read the way one inside an object is"
        );
    }

    /// The other things that string could hold, and the other types the field
    /// could be written as, read as no metadata rather than being refused: a
    /// badge nobody can draw costs one bead, and a refusal costs the project.
    #[test]
    fn a_metadata_that_spells_no_object_is_read_as_none() {
        let rows = r#"[
            {"id":"a","title":"t","status":"open","metadata":"the sails"},
            {"id":"b","title":"t","status":"open","metadata":7}
        ]"#;

        let beads = parse_beads(rows).expect("neither costs the tracker it is in");

        assert!(beads[0].metadata.is_empty());
        assert!(beads[1].metadata.is_empty());
    }

    /// bd omits a field it has nothing for, and `#[serde(default)]` covers
    /// that. It does not extend to an explicit null, which is the same
    /// nothing written the other way.
    #[test]
    fn a_field_written_null_reads_as_the_field_bd_left_out() {
        let rows = r#"[{"id":"a","title":null,"status":"open",
                        "priority":null,"issue_type":null,"metadata":null,
                        "owner":null,"updated_at":null}]"#;

        let beads = parse_beads(rows).expect("a null field does not lose a tracker");

        assert_eq!(beads[0].title, "");
        assert_eq!(beads[0].priority, 0);
        assert_eq!(beads[0].issue_type, "");
        assert!(beads[0].metadata.is_empty());
    }

    /// A null status is not a status bd wrote, so bdi does not put one on the
    /// bead. It reads as a status outside bd's set, which the screen says it
    /// does not recognise — where reading it as `open` would have the bead
    /// claim a status nothing wrote.
    #[test]
    fn a_null_status_is_a_status_bdi_does_not_recognise() {
        let rows = r#"[{"id":"a","title":"t","status":null}]"#;

        let beads = parse_beads(rows).expect("a null status does not lose a tracker");

        assert_eq!(beads[0].status, Status::Other(String::new()));
    }

    /// Leniency about null is not leniency about absence. bd writes a title
    /// and a status on every row, so a listing with neither is a shape bdi
    /// does not understand rather than a row with nothing in those fields.
    #[test]
    fn a_row_that_names_no_title_or_no_status_is_still_an_error() {
        assert!(parse_beads(r#"[{"id":"a","status":"open"}]"#).is_err());
        assert!(parse_beads(r#"[{"id":"a","title":"t"}]"#).is_err());
    }

    #[test]
    fn the_timestamps_the_age_rules_need_follow_the_row() {
        let closed = row("bdi-2bb.9");
        assert!(closed.started_at.is_some());
        assert!(closed.closed_at.is_some());

        let open = row("bdi-2bb");
        assert_eq!(open.started_at, None);
        assert_eq!(open.closed_at, None);
        assert!(open.updated_at.is_some());
    }

    #[test]
    fn an_unclaimed_bead_has_no_assignee() {
        assert_eq!(row("bdi-2bb.9").assignee.as_deref(), Some("Graeme Foster"));
        assert_eq!(row("bdi-2bb").assignee, None);
    }

    #[test]
    fn issue_type_distinguishes_the_root_epic_from_its_tasks() {
        assert_eq!(row("bdi-2bb").issue_type, "epic");
        assert_eq!(row("bdi-2bb.9").issue_type, "task");
    }

    #[test]
    fn a_wrongly_typed_field_is_an_error_not_a_default() {
        let bad = r#"[{"id":"x","title":"t","status":"open","priority":"high"}]"#;
        assert!(parse_beads(bad).is_err());
    }

    use crate::collect::environment::CREDENTIAL_VAR;
    use crate::collect::run::testing::{
        a_dropped_connection, a_failed_dial, a_server_at_its_cap, FakeRunner,
    };
    use crate::collect::run::FailureKind;
    use crate::collect::tracker::Trackers;
    use crate::config::{Command, Project};
    use std::path::PathBuf;

    /// A project's directory, named so that nothing is ever there, for the
    /// reason `collect::environment`'s own says: an environment is detected
    /// from what the directory holds, so a path that exists would make these
    /// answer differently on a machine with direnv.
    fn project_dir() -> PathBuf {
        PathBuf::from("/nowhere/a-project")
    }

    /// A bd call as the runner spells it: the tracker named outright, and
    /// writes refused. Every call carries both, so the tests name the
    /// subcommand and this holds the invocation round it.
    fn spelled(subcommand: &str) -> String {
        format!("bd -C {} --readonly {subcommand}", project_dir().display())
    }

    fn credentialled() -> Env {
        Env::from([(CREDENTIAL_VAR.to_string(), "hunter2".to_string())])
    }

    /// The tracker under `project_dir()`, opened on its credential.
    fn opened(runner: &FakeRunner) -> Reader<'_> {
        Reader {
            runner,
            name: "arkham".to_string(),
            path: project_dir(),
            env: credentialled(),
            refusing_sql: Box::leak(Box::default()),
            slots: Box::leak(Box::default()),
            patience: Patience::default(),
            opened: Instant::now(),
            probed: Mutex::default(),
        }
    }

    /// A project entry as the config takes it by default: a path and nothing
    /// else, read in `bdi`'s own environment.
    fn ambient_project() -> Project {
        Project {
            name: "arkham".to_string(),
            path: project_dir(),
            database: None,
            user: None,
            server: None,
            on_dolt_server: false,
            address: None,
            environment_command: None,
            credential_command: None,
            prefix: None,
            poll: Default::default(),
            badges: Vec::new(),
            repo: None,
            worktrees: Vec::new(),
        }
    }

    /// bd's CLI as `bdi` holds it when launched from a shell holding
    /// `ambient`, or from one holding no credential.
    fn launched_with<'a>(runner: &'a FakeRunner, ambient: Option<&str>) -> Cli<'a> {
        Cli {
            runner,
            ambient: ambient.map(str::to_string),
            refusing_sql: Mutex::default(),
            slots: Arc::default(),
            patience: Patience::default(),
            cache: None,
        }
    }

    /// The wrapper a direnv setup names, written relative because the command
    /// runs in the project's own directory.
    const DIRENV: &str = "direnv exec .";

    /// The call that reproduces entering `project_dir()`: the configured
    /// wrapper with `bdi`'s own probe appended, through `sh`.
    fn entering_the_directory() -> String {
        format!("{DIRENV} env -0")
    }

    /// Long enough for a call nothing holds back to have started, so one
    /// that has not is waiting.
    const LONG_ENOUGH_TO_START: std::time::Duration = std::time::Duration::from_millis(50);

    /// Long enough for what is coming to have come, and short enough that
    /// what is not is a failure rather than a hang.
    const GIVING_UP: std::time::Duration = std::time::Duration::from_secs(10);

    #[test]
    fn a_call_past_the_bound_waits_until_a_slot_comes_free() {
        let slots = Slots::default();
        let (inside, entered) = (Mutex::new(0), Condvar::new());
        let (free_one, freed) = std::sync::mpsc::channel::<()>();
        let freed = Mutex::new(freed);
        let past_the_bound = Mutex::new(false);
        let until = |what: &Mutex<usize>, holds: &dyn Fn(usize) -> bool| {
            let (now, waited) = entered
                .wait_timeout_while(what.lock().unwrap(), GIVING_UP, |now| !holds(*now))
                .unwrap();
            drop(now);
            assert!(!waited.timed_out(), "never came");
        };

        std::thread::scope(|calls| {
            // Moved in, so a failed assertion drops it and frees every slot
            // rather than leaving the scope waiting on them.
            let free_one = free_one;
            for _ in 0..MOST_AT_ONCE {
                calls.spawn(|| {
                    slots.run(|| {
                        *inside.lock().unwrap() += 1;
                        entered.notify_all();
                        freed.lock().unwrap().recv().ok();
                    })
                });
            }
            until(&inside, &|now| now == MOST_AT_ONCE);
            calls.spawn(|| {
                slots.run(|| {
                    *past_the_bound.lock().unwrap() = true;
                    *inside.lock().unwrap() += 1;
                    entered.notify_all();
                })
            });
            std::thread::sleep(LONG_ENOUGH_TO_START);
            assert!(
                !*past_the_bound.lock().unwrap(),
                "ran with every slot taken"
            );

            free_one.send(()).unwrap();
            until(&inside, &|now| now == MOST_AT_ONCE + 1);
            for _ in 1..MOST_AT_ONCE {
                free_one.send(()).unwrap();
            }
        });
    }

    /// The tracker under `project_dir()`, opened on its credential and
    /// waiting for each call as `patience` says.
    fn opened_waiting<'r>(runner: &'r FakeRunner, patience: Patience) -> Reader<'r> {
        Reader {
            patience,
            ..opened(runner)
        }
    }

    /// Patience short enough for a test to run out of, with retries close
    /// enough together that several fit inside the deadline.
    const IMPATIENT: Patience = Patience {
        deadline: std::time::Duration::from_millis(150),
        first_retry: std::time::Duration::from_millis(5),
        retrying_for: GIVING_UP,
    };

    /// A deadline nothing in a test reaches, with retries that cost nothing.
    const UNHURRIED: Patience = Patience {
        deadline: GIVING_UP,
        first_retry: std::time::Duration::from_millis(1),
        retrying_for: GIVING_UP,
    };

    /// A server at its cap refuses a few connections in each heavy read and
    /// takes the next. A dial that failed is tried again, and the tracker is
    /// read.
    #[test]
    fn a_dial_that_fails_is_tried_again_inside_the_deadline_and_its_answer_is_read() {
        let listed = spelled("list --json");
        let runner = FakeRunner::default().in_turn(
            &listed,
            vec![
                Err(a_failed_dial(&listed)),
                Err(a_failed_dial(&listed)),
                Ok("[]".to_string()),
            ],
        );

        let out = opened_waiting(&runner, UNHURRIED).asked(&["list", "--json"]);

        assert_eq!(out, Ok("[]".to_string()));
        assert_eq!(runner.calls().len(), 3, "{:?}", runner.calls());
    }

    /// A server at its cap also drops a connection it has just taken, and the
    /// driver bd reaches it through says so in words of its own. That too is
    /// a dial that failed, and is tried again.
    #[test]
    fn a_connection_the_server_drops_at_its_cap_is_tried_again() {
        let listed = spelled("list --json");
        let runner = FakeRunner::default().in_turn(
            &listed,
            vec![Err(a_dropped_connection(&listed)), Ok("[]".to_string())],
        );

        let out = opened_waiting(&runner, UNHURRIED).asked(&["list", "--json"]);

        assert_eq!(out, Ok("[]".to_string()));
        assert_eq!(runner.calls().len(), 2, "{:?}", runner.calls());
    }

    /// A dial that never succeeds is tried again only while the deadline has
    /// room for the wait before the next try, and then reads as the tracker
    /// not answering, in bd's own words.
    #[test]
    fn a_dial_that_keeps_failing_reads_as_not_answering_once_the_deadline_has_no_room_left() {
        let listed = spelled("list --json");
        let runner = FakeRunner::default().failing(&listed, a_failed_dial(&listed));
        let started = std::time::Instant::now();

        let failure = opened_waiting(&runner, IMPATIENT)
            .asked(&["list", "--json"])
            .expect_err("the dial never succeeds");

        assert_eq!(failure, a_failed_dial(&listed));
        assert!(
            runner.calls().len() > 1,
            "the dial was not tried again: {:?}",
            runner.calls()
        );
        assert!(
            started.elapsed() < IMPATIENT.deadline + LONG_ENOUGH_TO_START,
            "the call lasted {:?}, past its deadline of {:?}",
            started.elapsed(),
            IMPATIENT.deadline
        );
    }

    /// A read is several calls in turn, each with a deadline of its own, and
    /// a server refusing every dial would have each retry for as long as its
    /// deadline allows. The calls share one budget for trying again, so the
    /// read answers once that is spent, however many calls it makes.
    #[test]
    fn a_read_of_a_server_refusing_every_dial_answers_once_its_retries_are_spent() {
        let asked = ["list --json", "ready --json", "blocked --json"].map(spelled);
        let runner = asked.iter().fold(FakeRunner::default(), |runner, argv| {
            runner.failing(argv, a_failed_dial(argv))
        });
        let patience = Patience {
            deadline: GIVING_UP,
            first_retry: std::time::Duration::from_millis(5),
            retrying_for: std::time::Duration::from_millis(150),
        };
        let reader = opened_waiting(&runner, patience);

        for subcommand in ["list", "ready", "blocked"] {
            let failure = reader
                .asked(&[subcommand, "--json"])
                .expect_err("the server refuses every dial");
            assert!(dial_failed(&failure), "{failure:?}");
        }

        let lasted = reader.opened.elapsed();
        assert!(
            lasted < patience.retrying_for + LONG_ENOUGH_TO_START,
            "the read lasted {lasted:?}, past its retries' {:?}",
            patience.retrying_for
        );
        assert!(
            runner.calls().len() > asked.len(),
            "no dial was tried again: {:?}",
            runner.calls()
        );
    }

    /// Only a failed dial says the next try may be answered. A refused
    /// credential, or a failure nothing places, answers the same again.
    #[test]
    fn a_failure_that_is_not_a_failed_dial_is_not_tried_again() {
        let listed = spelled("list --json");
        let refused = RunFailure::from_exit(
            "bd",
            Some(1),
            "Error 1045 (28000): Access denied for user 'arkham'",
        );
        let runner = FakeRunner::default().failing(&listed, refused.clone());

        let failure = opened_waiting(&runner, UNHURRIED)
            .asked(&["list", "--json"])
            .expect_err("the credential is refused");

        assert_eq!(failure, refused);
        assert_eq!(runner.calls().len(), 1, "{:?}", runner.calls());
    }

    /// A server that says it is at its cap has not answered, and is not
    /// tried again, because a pooling proxy says so only once its own
    /// queue has waited.
    #[test]
    fn a_server_that_says_it_is_at_its_cap_is_not_tried_again() {
        let listed = spelled("list --json");
        let runner = FakeRunner::default().failing(&listed, a_server_at_its_cap(&listed));

        let failure = opened_waiting(&runner, UNHURRIED)
            .asked(&["list", "--json"])
            .expect_err("the server is at its cap");

        assert_eq!(failure, a_server_at_its_cap(&listed));
        assert!(failure.ran.is_some_and(|ran| ran.unanswered));
        assert_eq!(runner.calls().len(), 1, "{:?}", runner.calls());
    }

    /// A read waiting to try a failed dial again runs no bd, so it holds no
    /// slot while it waits, and a read of another tracker runs meanwhile.
    #[test]
    fn a_read_waiting_to_try_again_leaves_its_slot_to_another_read() {
        let listed = spelled("list --json");
        let blocked = spelled("blocked --json");
        let runner: &'static FakeRunner = Box::leak(Box::new(
            FakeRunner::default()
                .failing(&listed, a_failed_dial(&listed))
                .with(&blocked, "[]"),
        ));
        let slots: &'static Slots = Box::leak(Box::default());
        let waiting_long = Patience {
            deadline: GIVING_UP * 4,
            first_retry: GIVING_UP * 2,
            retrying_for: GIVING_UP * 4,
        };
        for _ in 0..MOST_AT_ONCE {
            std::thread::spawn(move || {
                let reader = Reader {
                    slots,
                    ..opened_waiting(runner, waiting_long)
                };
                let _ = reader.asked(&["list", "--json"]);
            });
        }
        let started = std::time::Instant::now();
        while runner.calls().len() < MOST_AT_ONCE {
            assert!(started.elapsed() < GIVING_UP, "the reads never dialled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }

        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = Reader {
                slots,
                ..opened_waiting(runner, UNHURRIED)
            };
            let _ = answered.send(reader.asked(&["blocked", "--json"]));
        });

        assert_eq!(
            answer.recv_timeout(GIVING_UP).ok(),
            Some(Ok("[]".to_string())),
            "the reads waiting to try again held every slot"
        );
    }

    /// A read waiting for a slot to try a failed dial again is still held
    /// to its deadline, and answers with the dial that failed once the
    /// deadline passes, rather than running bd with no time left.
    #[test]
    fn a_read_waiting_for_a_slot_to_try_again_gives_up_at_its_deadline() {
        let listed = spelled("list --json");
        let blocked = spelled("blocked --json");
        let runner: &'static FakeRunner = Box::leak(Box::new(
            FakeRunner::default()
                .failing(&listed, a_failed_dial(&listed))
                .stalling(&blocked),
        ));
        let slots: &'static Slots = Box::leak(Box::default());
        let patience = Patience {
            deadline: std::time::Duration::from_secs(1),
            first_retry: std::time::Duration::from_millis(500),
            retrying_for: GIVING_UP,
        };
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = Reader {
                slots,
                ..opened_waiting(runner, patience)
            };
            let _ = answered.send(reader.asked(&["list", "--json"]));
        });
        let started = std::time::Instant::now();
        while runner.calls().is_empty() {
            assert!(started.elapsed() < GIVING_UP, "the read never dialled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for _ in 0..MOST_AT_ONCE {
            std::thread::spawn(move || {
                let reader = Reader {
                    slots,
                    ..opened_waiting(runner, UNHURRIED)
                };
                let _ = reader.asked(&["blocked", "--json"]);
            });
        }

        let answered = answer.recv_timeout(GIVING_UP).ok();
        let lasted = started.elapsed();
        assert_eq!(answered, Some(Err(a_failed_dial(&listed))));
        assert!(
            lasted < patience.deadline * 3,
            "the read waited {lasted:?} for a slot, past its deadline of {:?}",
            patience.deadline
        );
        let dialled = runner
            .calls()
            .iter()
            .filter(|call| call.argv == listed)
            .count();
        assert_eq!(dialled, 1, "the read ran bd again with no time left");
    }

    /// A read waiting for a slot to try a failed dial again is held to its
    /// read's time for retries as well as to its deadline, so a retry does
    /// not start once the read has stopped trying again.
    #[test]
    fn a_read_waiting_for_a_slot_to_try_again_gives_up_once_its_retries_are_spent() {
        let listed = spelled("list --json");
        let blocked = spelled("blocked --json");
        let runner: &'static FakeRunner = Box::leak(Box::new(
            FakeRunner::default()
                .failing(&listed, a_failed_dial(&listed))
                .stalling(&blocked),
        ));
        let slots: &'static Slots = Box::leak(Box::default());
        let patience = Patience {
            deadline: GIVING_UP,
            first_retry: std::time::Duration::from_millis(200),
            retrying_for: std::time::Duration::from_millis(500),
        };
        let (answered, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = Reader {
                slots,
                ..opened_waiting(runner, patience)
            };
            let _ = answered.send(reader.asked(&["list", "--json"]));
        });
        let started = std::time::Instant::now();
        while runner.calls().is_empty() {
            assert!(started.elapsed() < GIVING_UP, "the read never dialled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        for _ in 0..MOST_AT_ONCE {
            std::thread::spawn(move || {
                let reader = Reader {
                    slots,
                    ..opened_waiting(runner, UNHURRIED)
                };
                let _ = reader.asked(&["blocked", "--json"]);
            });
        }

        let answered = answer.recv_timeout(GIVING_UP).ok();
        let lasted = started.elapsed();
        assert_eq!(answered, Some(Err(a_failed_dial(&listed))));
        assert!(
            lasted < patience.retrying_for * 3,
            "the read waited {lasted:?} for a slot, past its retries' {:?}",
            patience.retrying_for
        );
        let dialled = runner
            .calls()
            .iter()
            .filter(|call| call.argv == listed)
            .count();
        assert_eq!(
            dialled, 1,
            "the read tried again once its retries were spent"
        );
    }

    /// A bd call that never returns would hold its slot for good, and
    /// [`MOST_AT_ONCE`] of them would stall every read. Stopped at its
    /// deadline, each gives its slot back, so a call past the bound runs.
    #[test]
    fn a_call_stopped_at_its_deadline_gives_its_slot_back() {
        let listed = spelled("list --json");
        let runner: &'static FakeRunner =
            Box::leak(Box::new(FakeRunner::default().stalling(&listed)));
        let slots: &'static Slots = Box::leak(Box::default());
        let (answered, answers) = std::sync::mpsc::channel();

        for _ in 0..=MOST_AT_ONCE {
            let answered = answered.clone();
            std::thread::spawn(move || {
                let reader = Reader {
                    slots,
                    ..opened_waiting(runner, IMPATIENT)
                };
                let _ = answered.send(reader.asked(&["list", "--json"]));
            });
        }

        for call in 0..=MOST_AT_ONCE {
            let failure = answers
                .recv_timeout(GIVING_UP)
                .unwrap_or_else(|_| panic!("call {call} of {} never finished", MOST_AT_ONCE + 1))
                .expect_err("the call stalls");
            assert!(failure.ran.is_some_and(|ran| ran.unanswered));
        }
        assert_eq!(
            runner.calls().len(),
            MOST_AT_ONCE + 1,
            "a call stopped at its deadline was tried again"
        );
    }

    /// A CLI told a deadline reads every tracker it opens by that deadline,
    /// rather than by the one a CLI is born with.
    #[test]
    fn a_tracker_is_waited_for_no_longer_than_the_deadline_its_cli_was_given() {
        let runner = FakeRunner::default()
            .stalling(&spelled("ready --brief --limit 0 --json"))
            .with(&spelled("ready --type gate --brief --limit 0 --json"), "[]");
        let cli = launched_with(&runner, Some("hunter2")).waiting_at_most(IMPATIENT.deadline);
        let tracker = cli
            .of(&ambient_project())
            .expect("nothing is run to open an ambient project");
        let started = std::time::Instant::now();

        tracker.ready().expect_err("the tracker never answers");

        assert!(
            started.elapsed() < IMPATIENT.deadline + LONG_ENOUGH_TO_START,
            "the call lasted {:?}, past the deadline of {:?} it was given",
            started.elapsed(),
            IMPATIENT.deadline
        );
    }

    /// The seam's promise: a tracker opened for a project is read in the
    /// environment that project's config asks for, so nothing above the
    /// adapter threads an environment through its calls.
    #[test]
    fn a_tracker_opened_for_a_project_is_read_in_the_environment_its_config_asks_for() {
        let runner = FakeRunner::default()
            .with(
                &entering_the_directory(),
                "BEADS_DOLT_PASSWORD=the-projects-own-password",
            )
            .with(
                "direnv status --json",
                r#"{"state": {"foundRC": {"allowed": 0}}}"#,
            )
            .with(&spelled(TRACKER_CALL), FIXTURE)
            .with(&spelled(WISP_CALL), "[]");
        let project = Project {
            environment_command: Some(Command::Line(DIRENV.to_string())),
            ..ambient_project()
        };

        let cli = launched_with(&runner, Some("the-launching-shells-password"));
        let tracker = cli.of(&project).expect("the directory can be entered");
        tracker.all().expect("the tracker answers");

        let call = runner.call(&spelled(TRACKER_CALL));
        assert_eq!(call.cwd.as_deref(), Some(project_dir().as_path()));
        assert_eq!(
            call.env,
            Env::from([(
                CREDENTIAL_VAR.to_string(),
                "the-projects-own-password".to_string()
            )]),
            "the credential entering the directory produced is the one bd was given"
        );
    }

    /// A project that configures nothing is read on the credential the shell
    /// `bdi` was launched from holds, which the adapter captured once.
    #[test]
    fn a_project_configuring_nothing_is_read_on_the_ambient_credential() {
        let runner = FakeRunner::default()
            .with(&spelled("ready --brief --limit 0 --json"), "[]")
            .with(&spelled("ready --type gate --brief --limit 0 --json"), "[]");

        let cli = launched_with(&runner, Some("hunter2"));
        let tracker = cli
            .of(&ambient_project())
            .expect("nothing is run to open an ambient project");
        tracker.ready().expect("the tracker answers");

        assert_eq!(
            runner.call(&spelled("ready --brief --limit 0 --json")).env,
            credentialled()
        );
    }

    /// Opening is where the environment capture fails, and a project whose
    /// directory cannot be entered is that project's failure before bd is
    /// asked anything — the fake would panic on a bd call nobody staged.
    #[test]
    fn a_project_whose_directory_cannot_be_entered_fails_before_bd_is_asked_anything() {
        let runner = FakeRunner::default().failing(
            &entering_the_directory(),
            RunFailure::unstartable("direnv", "No such file or directory"),
        );
        let project = Project {
            environment_command: Some(Command::Line(DIRENV.to_string())),
            ..ambient_project()
        };

        let failure = launched_with(&runner, None)
            .of(&project)
            .err()
            .expect("the project cannot be opened");

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
        assert!(
            runner
                .calls()
                .iter()
                .all(|call| !call.argv.starts_with("bd ")),
            "bd was asked something for a project that could not be opened"
        );
    }

    /// The one call a project's whole forest is drawn from, spelled as bd
    /// takes it. `--all` is what makes it the whole tracker rather than its
    /// open beads.
    const TRACKER_CALL: &str = "list --all --include-gates --limit 0 --json";

    /// The second call the same forest needs, because `bd list` answers
    /// about the permanent table only.
    const WISP_CALL: &str = "query ephemeral=true --all --limit 0 --json";

    const WISPS: &str = include_str!("../../tests/fixtures/bd_wisps.json");

    /// The whole invocation the probe makes, spelled out rather than built
    /// from the constant it asserts about: this is one of the three statements
    /// `bdi` writes, and a change to it should have to be made twice.
    const PROBE_CALL: &str =
        "sql --json SELECT table_name AS name, dolt_hashof_table(table_name) AS h, \
         dolt_hashof('HEAD') AS head \
         FROM information_schema.tables WHERE table_schema = database() \
         AND table_type = 'BASE TABLE' AND table_name NOT IN ('leases', 'config') \
         UNION ALL SELECT CONCAT('config ', MD5(`key`)), MD5(value), dolt_hashof('HEAD') \
         FROM config WHERE `key` NOT LIKE 'kv.%' ORDER BY name";

    /// An answer to the probe from a tracker holding `count` tables, with
    /// the one at `moved` hashing differently from the rest.
    fn tables_hashed(count: usize, moved: Option<usize>) -> String {
        let rows: Vec<String> = (0..count)
            .map(|at| {
                let h = if Some(at) == moved { "b" } else { "a" }.repeat(32);
                format!(r#"{{"name":"table_{at:02}","h":"{h}","head":"c1"}}"#)
            })
            .collect();
        format!("[{}]", rows.join(","))
    }

    /// The fingerprint of a tracker that answers the probe with `answer`.
    fn fingerprint_of(answer: &str) -> String {
        let runner = FakeRunner::default().with(&spelled(PROBE_CALL), answer);
        opened(&runner)
            .fingerprint()
            .expect("bd has a probe")
            .expect("the tracker answered its table hashes")
    }

    #[test]
    fn the_fingerprint_is_every_tables_hash_out_of_one_statement() {
        let runner = FakeRunner::default().with(&spelled(PROBE_CALL), &tables_hashed(2, None));

        let answered = opened(&runner)
            .fingerprint()
            .expect("bd has a probe")
            .expect("the tracker answered its table hashes");

        assert_eq!(
            answered,
            fingerprint_of(&tables_hashed(2, None)),
            "a tracker that has not moved answers the same fingerprint"
        );
        assert_eq!(
            runner.call(&spelled(PROBE_CALL)).env,
            credentialled(),
            "the probe reaches the tracker on the project's own credential"
        );
    }

    /// Dolt cuts a `GROUP_CONCAT` at `group_concat_max_len`, 1024 bytes by
    /// default, and ignores a `SET_VAR` hint raising it, so the hashes come
    /// back a row each and are folded here. Forty tables is past where that
    /// cut would fall, and the last of them still moves the fingerprint.
    #[test]
    fn a_move_in_any_one_table_moves_the_fingerprint_however_many_there_are() {
        let unmoved = fingerprint_of(&tables_hashed(40, None));

        for moved in [0, 20, 39] {
            assert_ne!(
                fingerprint_of(&tables_hashed(40, Some(moved))),
                unmoved,
                "table {moved} of 40 moved and the fingerprint did not"
            );
        }
    }

    /// bd's refusal of the probe on a store that cannot run it, as the runner
    /// classifies it.
    fn cannot_run_the_probe() -> RunFailure {
        RunFailure {
            kind: FailureKind::Unsupported,
            program: "bd".to_string(),
            detail: "bd cannot run that against this tracker".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    /// A Dolt server that did not answer the probe, as the runner classifies
    /// it.
    fn did_not_answer_the_probe() -> RunFailure {
        RunFailure {
            kind: FailureKind::Unavailable,
            program: "bd".to_string(),
            detail: "bd could not reach the tracker".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    /// How many times the probe was run against `project_dir()`.
    fn probes(runner: &FakeRunner) -> usize {
        runner
            .calls()
            .iter()
            .filter(|call| call.argv == spelled(PROBE_CALL))
            .count()
    }

    /// bd's default store is its embedded Dolt, which refuses `bd sql`, and
    /// the refusal is the same on every refresh. So a tracker found to have
    /// no probe is read in full from then on without the probe being paid
    /// for again: one failing bd process per project per run, not per
    /// refresh.
    #[test]
    fn a_tracker_found_to_have_no_probe_is_not_probed_again_that_run() {
        let runner = FakeRunner::default().failing(&spelled(PROBE_CALL), cannot_run_the_probe());
        let cli = launched_with(&runner, None);
        let project = ambient_project();

        let first = cli.of(&project).expect("opened").fingerprint();
        let second = cli.of(&project).expect("opened").fingerprint();

        assert!(
            first.is_none(),
            "the refusal is a tracker with no probe: {first:?}"
        );
        assert!(second.is_none(), "and stays one: {second:?}");
        assert_eq!(probes(&runner), 1, "the probe was paid for once");
    }

    /// A Dolt server that is down answers the probe with nothing, and comes
    /// back. That is a probe worth asking again, and it is not remembered:
    /// a run that took an outage for "no probe" would never take the fast
    /// path again once the server was up.
    #[test]
    fn a_server_that_did_not_answer_the_probe_is_probed_again_on_the_next_refresh() {
        let runner =
            FakeRunner::default().failing(&spelled(PROBE_CALL), did_not_answer_the_probe());
        let cli = launched_with(&runner, None);
        let project = ambient_project();

        for refresh in 1..=2 {
            let failure = cli
                .of(&project)
                .expect("opened")
                .fingerprint()
                .expect("a server has a probe")
                .expect_err("the server did not answer");
            assert_eq!(failure.kind, FailureKind::Unavailable);
            assert_eq!(probes(&runner), refresh, "one probe per refresh");
        }
    }

    /// What is remembered is which tracker has no probe, not that the run
    /// has stopped probing: a second project on a Dolt server is probed as
    /// ever alongside one that refused.
    #[test]
    fn no_probe_is_remembered_for_the_tracker_that_refused_and_not_its_neighbours() {
        let harbour = Project {
            name: "harbour".to_string(),
            path: PathBuf::from("/tmp/harbour"),
            repo: None,
            ..ambient_project()
        };
        let harbours_probe = format!("bd -C {} --readonly {PROBE_CALL}", harbour.path.display());
        let runner = FakeRunner::default()
            .failing(&spelled(PROBE_CALL), cannot_run_the_probe())
            .with(&harbours_probe, &tables_hashed(2, None));
        let cli = launched_with(&runner, None);

        assert!(cli
            .of(&ambient_project())
            .expect("opened")
            .fingerprint()
            .is_none());
        let root = cli
            .of(&harbour)
            .expect("opened")
            .fingerprint()
            .expect("harbour's server has a probe")
            .expect("and answered it");

        assert_eq!(root, fingerprint_of(&tables_hashed(2, None)));
    }

    /// An answer with no row is a tracker that cannot be compared against,
    /// not a tracker that has not moved — so it fails rather than answering
    /// something a caller would gate on.
    #[test]
    fn a_probe_that_answers_no_row_is_a_failure_rather_than_a_hash() {
        let runner = FakeRunner::default().with(&spelled(PROBE_CALL), "[]");

        let failure = opened(&runner)
            .fingerprint()
            .expect("bd has a probe")
            .expect_err("no row is no answer");

        assert_eq!(failure.kind, FailureKind::Parse);
    }

    /// A tracker with no `dolt_hashof_table` — a SQLite-backed one — answers
    /// with something this cannot read, and that is a failure the caller has
    /// to see rather than a hash it would compare against.
    #[test]
    fn a_probe_answering_something_else_is_a_failure_rather_than_a_hash() {
        let runner = FakeRunner::default().with(&spelled(PROBE_CALL), "no such function");

        let failure = opened(&runner)
            .fingerprint()
            .expect("bd has a probe")
            .expect_err("an answer that is not the row is no answer");

        assert_eq!(failure.kind, FailureKind::Parse);
    }

    #[test]
    fn the_tracker_is_read_in_the_projects_directory_with_its_credential() {
        let runner = FakeRunner::default()
            .with(&spelled(TRACKER_CALL), FIXTURE)
            .with(&spelled(WISP_CALL), "[]");

        let beads = opened(&runner).all().unwrap();

        assert_eq!(beads.len(), 7);
        for subcommand in [TRACKER_CALL, WISP_CALL] {
            let call = runner.call(&spelled(subcommand));
            assert_eq!(call.cwd.as_deref(), Some(project_dir().as_path()));
            assert_eq!(call.env, credentialled());
        }
    }

    /// A reader hands each bead over with its row exactly as bd printed it,
    /// so a field `bdi` holds nothing of reaches whoever reads the row.
    #[test]
    fn a_reader_hands_each_bead_over_with_the_row_bd_printed() {
        let runner = FakeRunner::default()
            .with(&spelled(TRACKER_CALL), FIXTURE)
            .with(&spelled(WISP_CALL), WISPS);
        let printed: Vec<serde_json::Value> = [FIXTURE, WISPS]
            .iter()
            .flat_map(|out| serde_json::from_str::<Vec<_>>(out).expect("the capture parses"))
            .collect();

        let beads = opened(&runner).all().unwrap();

        let rows: Vec<_> = beads
            .iter()
            .map(|bead| serde_json::to_value(&bead.row).expect("it prints"))
            .collect();
        assert_eq!(rows, printed);
    }

    /// The listing and the wisps are two round trips that need nothing from
    /// each other, so a read pays for the slower of them rather than both.
    #[test]
    fn the_listing_and_the_wisps_are_asked_for_together() {
        let runner = FakeRunner::default()
            .with(&spelled(TRACKER_CALL), FIXTURE)
            .with(&spelled(WISP_CALL), WISPS)
            .meeting(&[&spelled(TRACKER_CALL), &spelled(WISP_CALL)]);

        opened(&runner).all().unwrap();

        assert_eq!(runner.waited_alone(), Vec::<String>::new());
    }

    /// bd omits a field it has nothing for rather than writing it as null:
    /// measured across the 73 ephemeral rows of a tracker on 2026-08-31,
    /// eleven keys are universal and every other one is absent when empty.
    /// So this row is not a shape bd writes today. It is covered because
    /// `#[serde(default)]` does not extend to an explicit null, and a
    /// tracker is read whole — a single row bd wrote differently would cost
    /// every bead in that project rather than its own edges.
    #[test]
    fn a_row_naming_its_dependencies_as_null_still_parses() {
        let json = r#"[{"id":"nix-wisp-gvi","title":"t","status":"open",
                        "issue_type":"molecule","parent":null,"dependencies":null}]"#;

        let bead = &parse_beads(json).expect("the row parses")[0];

        assert_eq!(bead.dependencies, vec![]);
    }

    /// A wisp bd writes under a parent is a child like any other: a dotted id
    /// and a real parent-child edge. One written without a parent has neither,
    /// so nothing but root discovery can place it.
    #[test]
    fn a_wisp_carries_the_edge_that_hangs_it_under_a_bead_where_it_has_one() {
        let wisps = parse_beads(WISPS).expect("the captured wisps parse");
        let by_id = |id: &str| {
            wisps
                .iter()
                .find(|wisp| wisp.id == id)
                .unwrap_or_else(|| panic!("{id} is in the fixture"))
                .clone()
        };

        assert_eq!(
            by_id("bdi-7ao.17.2").dependencies,
            vec![Dependency {
                on: "bdi-7ao.17".to_string(),
                edge: Edge::ParentChild,
                project: None,
            }]
        );
        assert_eq!(by_id("bdi-wisp-w3m").dependencies, vec![]);
    }

    /// One completed molecule and its sixteen steps, from a real wisp run on
    /// another project's tracker. It is here as evidence of what bd writes,
    /// which a constant somebody typed cannot be: the author of a constant
    /// supplies the keys they remember, so a key absent from a capture is a
    /// measurement and a key absent from a constant is authorship.
    ///
    /// Its two-row neighbour is not replaced by it. That one carries a
    /// free-standing wisp under no parent, which a molecule run has none of.
    ///
    /// Every `title` in it is invented, and says so in its own value. The
    /// capture arrived without the key: the redaction dropped `title`,
    /// `description`, `notes`, `owner`, `created_by`, `assignee`,
    /// `close_reason` and `dependencies[].created_by` whole, because one
    /// close reason named a person. `Bead::title` is required, so the file
    /// could not be parsed without one. Nothing else was touched — key order
    /// is the capture's and no value it carried was rewritten. Assert on a
    /// title and you are asserting on something we made up.
    const MOLECULE: &str = include_str!("../../tests/fixtures/bd_wisp_molecule.json");

    /// A row bd writes carries keys bdi does not read, and the ones bd will
    /// write next are not knowable. `await_type`, on the gate step of this
    /// run, is one nothing else in the tree has — which is the point of
    /// keeping a capture rather than a constant, because a constant carries
    /// only the keys its author already knew about.
    ///
    /// That `Bead` ignores such a key rather than rejecting the row is held
    /// by most of this module already. What is held here is the evidence:
    /// tidying the capture down to the fields bdi reads is what this refuses,
    /// because the untidy keys are the measurement.
    ///
    /// The counts go with it so a file shortened by accident is noticed. They
    /// are not evidence of anything — a run of any length can be typed.
    #[test]
    fn the_capture_keeps_a_field_bdi_does_not_read() {
        let run = parse_beads(MOLECULE).expect("the captured molecule parses");

        assert!(
            MOLECULE.contains(r#""await_type""#),
            "the capture still carries the key this is about"
        );
        assert_eq!(run.len(), 17, "the molecule and its steps");
        assert_eq!(
            run.iter()
                .map(|bead| bead.dependencies.len())
                .sum::<usize>(),
            37,
            "the edges bd wrote between them"
        );
        assert_eq!(
            run.iter()
                .filter(|bead| bead.issue_type == "molecule")
                .count(),
            1
        );
    }

    /// bd omits a field it has nothing for rather than writing it as null,
    /// which is what lets every field bdi reads carry `#[serde(default)]`.
    /// That is a claim about a program we do not own, so this holds the
    /// evidence for it: seventeen rows and their thirty-seven edges as bd
    /// wrote them, with no null anywhere — including on the molecule, which
    /// omits `parent` and `dependencies` rather than nulling them.
    ///
    /// It goes red if a later bd starts writing nulls, which is the day
    /// `none_is_empty` stops being enough.
    #[test]
    fn bd_omits_what_it_has_nothing_for_rather_than_writing_null() {
        let rows: serde_json::Value = serde_json::from_str(MOLECULE).expect("the capture is json");

        fn nulls(value: &serde_json::Value, at: &str, found: &mut Vec<String>) {
            match value {
                serde_json::Value::Null => found.push(at.to_string()),
                serde_json::Value::Object(fields) => {
                    for (key, field) in fields {
                        nulls(field, &format!("{at}.{key}"), found);
                    }
                }
                serde_json::Value::Array(items) => {
                    for (i, item) in items.iter().enumerate() {
                        nulls(item, &format!("{at}[{i}]"), found);
                    }
                }
                _ => {}
            }
        }

        let mut found = Vec::new();
        nulls(&rows, "", &mut found);

        assert_eq!(found, Vec::<String>::new(), "nulls bd wrote");
    }

    /// The diff from the commit a read stood at, spelled out rather than
    /// built from the function it asserts about, as `PROBE_CALL` is.
    const DIFF_CALL: &str = "sql --json \
         SELECT COALESCE(to_id, from_id) AS id FROM dolt_diff('c1', 'WORKING', 'issues') \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM dolt_diff('c1', 'WORKING', 'labels') \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM dolt_diff('c1', 'WORKING', 'comments') \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM dolt_diff('c1', 'WORKING', 'dependencies') \
         UNION SELECT COALESCE(to_depends_on_issue_id, from_depends_on_issue_id) FROM dolt_diff('c1', 'WORKING', 'dependencies') \
         UNION SELECT COALESCE(to_issue_id, from_issue_id) FROM dolt_diff('c1', 'WORKING', 'leases')";

    /// A probe's answer from a tracker at commit `c1` whose tables hash as
    /// `tables` say.
    fn probed(tables: &[(&str, &str)]) -> String {
        let rows: Vec<String> = tables
            .iter()
            .map(|(name, h)| format!(r#"{{"name":"{name}","h":"{h}","head":"c1"}}"#))
            .collect();
        format!("[{}]", rows.join(","))
    }

    #[test]
    fn the_probe_says_the_commit_the_tracker_stood_at() {
        let runner = FakeRunner::default().with(&spelled(PROBE_CALL), &probed(&[("issues", "a")]));
        let tracker = opened(&runner);

        assert_eq!(tracker.commit(), None, "nothing has been probed yet");
        tracker.fingerprint();

        assert_eq!(tracker.commit().as_deref(), Some("c1"));
    }

    /// The diff names a bead at each end of a dependency, and a dependency on
    /// something outside the tracker names nothing at its far end.
    #[test]
    fn what_changed_is_every_bead_the_diff_names() {
        let runner = FakeRunner::default()
            .with(
                &spelled(PROBE_CALL),
                &probed(&[("issues", "b"), ("labels", "b")]),
            )
            .with(
                &spelled(DIFF_CALL),
                r#"[{"id":"p-1"},{"id":"p-2"},{"id":null}]"#,
            );
        let tracker = opened(&runner);
        tracker.fingerprint();

        let changed = tracker.changed_since("c1", "issues=a,labels=a");

        assert_eq!(
            changed,
            Ok(Some(BTreeSet::from(["p-1".to_string(), "p-2".to_string()])))
        );
    }

    /// A setting is compared with what the standing read saw. One never
    /// committed differs from every commit, and holding still it has moved
    /// nothing.
    #[test]
    fn a_setting_that_holds_still_leaves_the_diff_to_say_what_changed() {
        let runner = FakeRunner::default()
            .with(
                &spelled(PROBE_CALL),
                &probed(&[("config k", "a"), ("issues", "b")]),
            )
            .with(&spelled(DIFF_CALL), r#"[{"id":"p-1"}]"#);
        let tracker = opened(&runner);
        tracker.fingerprint();

        assert_eq!(
            tracker.changed_since("c1", "config k=a,issues=a"),
            Ok(Some(BTreeSet::from(["p-1".to_string()])))
        );
    }

    /// What differs from the commit is the diff from the commit the probe
    /// stood at, whatever moved since.
    #[test]
    fn what_is_uncommitted_is_every_bead_the_diff_from_the_probed_commit_names() {
        let runner = FakeRunner::default()
            .with(
                &spelled(PROBE_CALL),
                &probed(&[("config", "b"), ("issues", "b")]),
            )
            .with(&spelled(DIFF_CALL), r#"[{"id":"p-1"}]"#);
        let tracker = opened(&runner);
        assert_eq!(tracker.uncommitted(), Ok(None), "nothing has been probed");
        tracker.fingerprint();

        assert_eq!(
            tracker.uncommitted(),
            Ok(Some(BTreeSet::from(["p-1".to_string()])))
        );
    }

    /// bd writes `local_metadata` beside a bead it creates or closes, to keep
    /// two writers apart, and nothing in it is drawn on a row. Measured with
    /// bd 1.3.4: a create, a close and a wisp each moved it.
    #[test]
    fn a_create_or_close_is_still_read_as_what_changed() {
        let runner = FakeRunner::default()
            .with(
                &spelled(PROBE_CALL),
                &probed(&[("issues", "b"), ("local_metadata", "b")]),
            )
            .with(&spelled(DIFF_CALL), r#"[{"id":"p-1"}]"#);
        let tracker = opened(&runner);
        tracker.fingerprint();

        assert_eq!(
            tracker.changed_since("c1", "issues=a,local_metadata=a"),
            Ok(Some(BTreeSet::from(["p-1".to_string()])))
        );
    }

    /// bd 1.4.0 keeps each bead's past versions, and the store's epoch, in
    /// tables of their own once `versioned-history.enabled` is set, and
    /// nothing in them is drawn on a row. Measured with bd 1.4.0: a create
    /// moved `issue_versions` and `store_epoch` beside `issues`, and a close,
    /// a claim and a dependency each moved `issue_versions` beside `issues`.
    #[test]
    fn a_write_that_records_a_version_is_still_read_as_what_changed() {
        let runner = FakeRunner::default()
            .with(
                &spelled(PROBE_CALL),
                &probed(&[
                    ("issue_versions", "b"),
                    ("issues", "b"),
                    ("store_epoch", "b"),
                ]),
            )
            .with(&spelled(DIFF_CALL), r#"[{"id":"p-1"}]"#);
        let tracker = opened(&runner);
        tracker.fingerprint();

        assert_eq!(
            tracker.changed_since("c1", "issue_versions=a,issues=a,store_epoch=a"),
            Ok(Some(BTreeSet::from(["p-1".to_string()])))
        );
    }

    /// Each of these leaves the tracker to be read in full rather than the
    /// diff to be asked.
    #[test]
    fn a_tracker_the_diff_cannot_speak_for_says_nothing_changed_by_it() {
        let runner = FakeRunner::default().with(
            &spelled(PROBE_CALL),
            &probed(&[("config k", "b"), ("issues", "b")]),
        );
        let tracker = opened(&runner);
        assert_eq!(
            tracker.changed_since("c1", "config k=b,issues=a"),
            Ok(None),
            "nothing has been probed"
        );
        tracker.fingerprint();

        assert_eq!(
            tracker.changed_since("c1", "config k=a,issues=a"),
            Ok(None),
            "a setting moved, which can change how every row reads"
        );
        assert_eq!(
            tracker.changed_since("c1' OR 'x", "config k=b,issues=a"),
            Ok(None),
            "a commit that is not a hash is never composed into SQL"
        );
        assert!(
            runner
                .calls()
                .iter()
                .all(|call| !call.argv.contains("dolt_diff")),
            "the diff was asked"
        );
    }

    /// A commit `bd compact` or `bd flatten` has rewritten is one the tracker
    /// cannot say anything since, however often it is asked. A server that
    /// does not answer has said nothing of what it holds.
    #[test]
    fn a_diff_from_a_commit_that_is_gone_is_told_from_one_that_was_not_answered() {
        let diffing = |failure: RunFailure| {
            let runner = FakeRunner::default()
                .with(&spelled(PROBE_CALL), &probed(&[("issues", "b")]))
                .failing(&spelled(DIFF_CALL), failure);
            let tracker = opened(&runner);
            tracker.fingerprint();
            [
                tracker.changed_since("c1", "issues=a"),
                tracker.uncommitted(),
            ]
        };
        let gone = RunFailure::from_exit(
            "bd",
            Some(1),
            "Error: query error: Error 1105 (HY000): target commit not found",
        );

        assert_eq!(diffing(gone), [Ok(None), Ok(None)]);
        let unanswered = did_not_answer_the_probe();
        assert_eq!(
            diffing(unanswered.clone()),
            [Err(unanswered.clone()), Err(unanswered)]
        );
    }

    /// A store without what the probe asks for has no probe to offer.
    #[test]
    fn a_store_without_the_probes_function_offers_no_fingerprint() {
        let runner = FakeRunner::default().failing(
            &spelled(PROBE_CALL),
            RunFailure::from_exit(
                "bd",
                Some(1),
                "Error: query error: Error 1105 (HY000): function: 'dolt_hashof_table' not found",
            ),
        );

        assert_eq!(opened(&runner).fingerprint(), None);
    }

    /// A bulk write's beads are listed an argument's worth at a time, even
    /// where each id is the longest bd keeps.
    #[test]
    fn more_changed_beads_than_one_listing_takes_are_listed_in_several() {
        let ids: Vec<String> = (0..=LISTED_AT_ONCE)
            .map(|n| format!("p-{}{n:03}", "🦀".repeat(250)))
            .collect();
        let listing = |ids: &[String]| {
            spelled(&format!(
                "list --id {} --all --include-gates --limit 0 --json",
                ids.join(",")
            ))
        };
        let (first, last) = ids.split_at(LISTED_AT_ONCE);
        assert_eq!(
            first[0].chars().count(),
            255,
            "bd's schema keeps an id this long"
        );
        assert!(
            first.join(",").len() < 128 * 1024,
            "Linux takes no argument this long"
        );
        let runner = FakeRunner::default()
            .with(
                &listing(first),
                r#"[{"id":"p-00000","title":"a","status":"open"}]"#,
            )
            .with(
                &listing(last),
                r#"[{"id":"p-01000","title":"b","status":"open"}]"#,
            )
            .with(&spelled(WISP_CALL), "[]");

        let beads = opened(&runner)
            .among(&ids.iter().cloned().collect())
            .expect("the tracker answered");

        assert_eq!(
            beads
                .iter()
                .map(|bead| bead.id.as_str())
                .collect::<Vec<_>>(),
            ["p-00000", "p-01000"]
        );
    }

    /// The changed beads are asked for with the whole listing's flags, so a
    /// bead the whole listing leaves out is left out here too.
    #[test]
    fn the_changed_beads_are_listed_as_the_whole_tracker_is_beside_every_wisp() {
        let runner = FakeRunner::default()
            .with(
                &spelled("list --id p-1,p-2 --all --include-gates --limit 0 --json"),
                r#"[{"id":"p-1","title":"a","status":"open"}]"#,
            )
            .with(&spelled(WISP_CALL), WISPS);

        let beads = opened(&runner)
            .among(&BTreeSet::from(["p-1".to_string(), "p-2".to_string()]))
            .expect("the tracker answered");

        assert_eq!(beads[0].id, "p-1");
        assert_eq!(beads.len(), 1 + rows(WISPS, "query").unwrap().len());
    }

    #[test]
    fn nothing_changed_lists_the_wisps_alone() {
        let runner = FakeRunner::default().with(&spelled(WISP_CALL), WISPS);

        opened(&runner)
            .among(&BTreeSet::new())
            .expect("the tracker answered");

        assert_eq!(runner.calls().len(), 1, "{:?}", runner.calls());
    }

    /// Only the ids are read from `bd ready`, so a bd that knows `--brief`
    /// leaves the text out, and one that does not is asked for whole rows.
    #[test]
    fn a_bd_without_a_brief_ready_is_asked_for_whole_rows() {
        let unknown_flag = || RunFailure {
            kind: FailureKind::UnknownFlag,
            program: "bd".to_string(),
            detail: "bd does not know a flag bdi uses".to_string(),
            unreadable: None,
            ran: None,
        };
        let runner = FakeRunner::default()
            .failing(&spelled("ready --brief --limit 0 --json"), unknown_flag())
            .failing(
                &spelled("ready --type gate --brief --limit 0 --json"),
                unknown_flag(),
            )
            .with(
                &spelled("ready --limit 0 --json"),
                r#"[{"id":"p-1.1","title":"a","status":"open"}]"#,
            )
            .with(&spelled("ready --type gate --limit 0 --json"), "[]");

        let ready = opened(&runner)
            .ready()
            .expect("bd answered without the flag");

        assert_eq!(ready, BTreeSet::from(["p-1.1".to_string()]));
    }

    #[test]
    fn ready_ids_returns_the_set_bd_considers_startable() {
        let out = r#"[{"id":"p-1.1","title":"a","status":"open"},
                      {"id":"p-1.3","title":"b","status":"open"}]"#;
        let runner = FakeRunner::default()
            .with(&spelled("ready --brief --limit 0 --json"), out)
            .with(&spelled("ready --type gate --brief --limit 0 --json"), "[]");

        let got = opened(&runner).ready().unwrap();

        assert!(got.contains("p-1.1"));
        assert!(got.contains("p-1.3"));
        assert!(
            !got.contains("p-1.4"),
            "a bead bd did not list is not ready"
        );
    }

    /// A bare `bd ready` leaves gates out as work nobody claims, and lists
    /// them when asked for by type, by the same rule as any other bead.
    #[test]
    fn a_gate_bd_lists_when_asked_for_gates_is_ready() {
        let runner = FakeRunner::default()
            .with(
                &spelled("ready --brief --limit 0 --json"),
                r#"[{"id":"p-1.1","title":"a","status":"open"}]"#,
            )
            .with(
                &spelled("ready --type gate --brief --limit 0 --json"),
                r#"[{"id":"p-wg1","title":"Gate: gh:pr","status":"open","issue_type":"gate"}]"#,
            );

        let got = opened(&runner).ready().unwrap();

        assert_eq!(got, BTreeSet::from(["p-1.1".into(), "p-wg1".into()]));
    }

    /// The shape a real tracker produces: a bead blocked by two beads, whose
    /// dep-tree row names only one of them.
    #[test]
    fn blocked_by_carries_every_blocker_not_only_the_one_the_tree_shows() {
        let out = r#"[{"id":"p-1.9","title":"a","status":"blocked","blocked_by_count":2,
                       "blocked_by":["p-1.2","p-1.5"]},
                      {"id":"p-1.11","title":"b","status":"open","blocked_by_count":1,
                       "blocked_by":["p-1.10"]}]"#;
        let runner = FakeRunner::default().with(&spelled("blocked --json"), out);

        let got = opened(&runner).blocked().unwrap();

        assert_eq!(
            got.get("p-1.9").map(Vec::as_slice),
            Some(["p-1.2".to_string(), "p-1.5".to_string()].as_slice())
        );
        assert_eq!(got.len(), 2);
        assert_eq!(got.get("p-1.1"), None);
    }

    /// A tracker is read whole, so a `blocked_by` in a shape bdi does not
    /// expect would otherwise cost every row of the listing. The row keeps
    /// the ids it can read, and every other row is untouched.
    #[test]
    fn a_blocked_by_in_an_unexpected_shape_keeps_the_rows_it_can_read() {
        let out = r#"[{"id":"p-1.2","blocked_by":null},
                      {"id":"p-1.3","blocked_by":"p-1.1"},
                      {"id":"p-1.4","blocked_by":{"id":"p-1.1"}},
                      {"id":"p-1.5","blocked_by":["p-1.1",7,null,"p-1.9"]},
                      {"id":"p-1.9","blocked_by":["p-1.10"]}]"#;
        let runner = FakeRunner::default().with(&spelled("blocked --json"), out);

        let got = opened(&runner)
            .blocked()
            .expect("an unexpected blocked_by does not lose the listing");

        let none: &[String] = &[];
        assert_eq!(got.get("p-1.2").map(Vec::as_slice), Some(none));
        assert_eq!(got.get("p-1.3").map(Vec::as_slice), Some(none));
        assert_eq!(got.get("p-1.4").map(Vec::as_slice), Some(none));
        assert_eq!(
            got.get("p-1.5").map(Vec::as_slice),
            Some(["p-1.1".to_string(), "p-1.9".to_string()].as_slice())
        );
        assert_eq!(
            got.get("p-1.9").map(Vec::as_slice),
            Some(["p-1.10".to_string()].as_slice())
        );
    }

    #[test]
    fn a_tracker_that_refuses_the_credential_reaches_the_caller_classified() {
        let runner = FakeRunner::default()
            .failing(
                &spelled(TRACKER_CALL),
                RunFailure {
                    kind: FailureKind::Auth,
                    program: "bd".to_string(),
                    detail: "bd was refused the tracker's credential".to_string(),
                    unreadable: None,
                    ran: None,
                },
            )
            .with(&spelled(WISP_CALL), "[]");

        let failure = opened(&runner).all().unwrap_err();

        assert_eq!(failure.kind, FailureKind::Auth);
    }

    /// Which read broke and where in its answer, because that is the whole
    /// of what a reader can do about one: run that read themselves and go to
    /// the row the parser stopped at. The kind alone sends them to a tracker
    /// with five reads in it and no way to tell which.
    #[test]
    fn a_listing_that_will_not_parse_names_the_read_and_where_it_broke() {
        let row = r#"[{"id":"ark-1","title":42,"status":"open"}]"#;
        let runner = FakeRunner::default()
            .with(&spelled(TRACKER_CALL), row)
            .with(&spelled(WISP_CALL), "[]");

        let unreadable = opened(&runner)
            .all()
            .unwrap_err()
            .unreadable
            .expect("a parse failure knows what would not parse");

        assert_eq!(unreadable.read, "list");
        assert_eq!(
            unreadable.cause,
            "invalid type: integer `42`, expected a string at line 1 column 25"
        );
    }

    /// The wisps are a second read of the same rows, and a reader sent to
    /// `bd list` for a row `bd query` answered with looks at an answer that
    /// holds no such row.
    #[test]
    fn a_wisp_that_will_not_parse_names_the_read_that_carried_it() {
        let row = r#"[{"id":"ark-2","title":42,"status":"open"}]"#;
        let runner = FakeRunner::default()
            .with(&spelled(TRACKER_CALL), "[]")
            .with(&spelled(WISP_CALL), row);

        let unreadable = opened(&runner)
            .all()
            .unwrap_err()
            .unreadable
            .expect("a parse failure knows what would not parse");

        assert_eq!(unreadable.read, "query");
    }

    /// Bytes that are not UTF-8 refuse before any row is looked at, so the
    /// read is named by the call that composed the command line rather than
    /// by the parser.
    #[test]
    fn an_answer_that_is_not_text_names_the_read_it_came_from() {
        let runner = FakeRunner::default().failing(
            &spelled("blocked --json"),
            RunFailure::parse("bd", "invalid utf-8 sequence of 1 bytes from index 3"),
        );

        let unreadable = opened(&runner)
            .blocked()
            .unwrap_err()
            .unreadable
            .expect("a parse failure knows what would not parse");

        assert_eq!(unreadable.read, "blocked");
    }

    #[test]
    fn output_bd_could_not_have_written_is_a_parse_failure_not_an_unreachable_tracker() {
        let runner = FakeRunner::default().with(&spelled("blocked --json"), "not json at all");

        let failure = opened(&runner).blocked().unwrap_err();

        assert_eq!(failure.kind, FailureKind::Parse);
    }

    /// A captured row carries the bead's own parent, which is the one the
    /// walk to a root needs: a dep-tree row's `parent_id` is the traversal's.
    #[test]
    fn a_captured_row_carries_the_bead_it_hangs_under() {
        assert_eq!(row("bdi-2bb.4").parent.as_deref(), Some("bdi-2bb"));
        assert_eq!(row("bdi-2bb").parent.as_deref(), Some("bdi-7ao"));
    }

    /// bd writes a root's absent parent as `null`; the dep tree writes the
    /// same absence as `""`, and an older bd omitted the field. All three
    /// mean the same thing.
    #[test]
    fn a_root_has_no_parent_however_bd_spells_the_absence() {
        for spelling in [r#","parent":null"#, r#","parent":"""#, ""] {
            let out = format!(r#"[{{"id":"p-1","title":"a","status":"open"{spelling}}}]"#);

            assert_eq!(
                parse_beads(&out).expect("the row parses")[0].parent,
                None,
                "on {spelling:?}"
            );
        }
    }
}
