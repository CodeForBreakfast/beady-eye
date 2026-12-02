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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::Deserialize;

use chrono::{DateTime, Utc};
use serde::Deserializer;
use serde_json::Value;

use crate::collect::environment;
use crate::collect::gates::{BeadGate, OpenGates, PrGate, TimerGate, Wait};
use crate::collect::run::{together, Env, FailureKind, RunFailure, Runner};
use crate::collect::tracker::{OpenFailure, Tracker, Trackers};
use crate::collect::upstream::UpstreamGate;
use crate::collect::watched::{self, AsAProducer};
use crate::config::Project;
use crate::model::gate;
use crate::model::types::{Bead, Dependency, Edge, Printed, Status};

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
    let written: Option<Vec<Fields>> = serde_json::from_str(s).context(SHAPE)?;
    let written = written.unwrap_or_default();
    match written.into_iter().map(bead_of).collect() {
        Ok(beads) => Ok(beads),
        // A row read out of its map has lost where in the answer it was, so
        // the answer is read again as rows to say where it broke.
        Err(unplaced) => Err(serde_json::from_str::<Vec<Row>>(s)
            .err()
            .unwrap_or(unplaced))
        .context(SHAPE),
    }
}

/// One row's fields, as the map they were read into.
pub(crate) type Fields = serde_json::Map<String, serde_json::Value>;

/// One row as a bead, its typed fields moved out of the map it was read into,
/// and holding the row as its text.
pub(crate) fn bead_of(written: Fields) -> serde_json::Result<Bead> {
    let values = values_of(&written);
    let printed = Printed::of(&written)?;
    Ok(Row::deserialize(serde_json::Value::Object(written))?.into_bead(values, printed))
}

/// Every value this row holds that no text field of `Bead` holds, under the
/// key that names it: a field by its own name, and a member of a field's
/// object by the two joined with a dot. Beside them, every list of values it
/// holds under a key named the same way.
///
/// A badge reads these through `Bead::value` and `Bead::members`, so what a
/// row holds is what a badge can draw or test. A field bd grows is drawable
/// the day bd writes it, and an object-valued one is drawable a member at a
/// time, without `bdi` learning a thing about either.
///
/// `text_of` decides what is one value, and it decides it the same way for a
/// field, for a member and for a member of a list. The rule is about kinds of
/// value rather than names of fields, so nothing here moves when bd's schema
/// does.
fn values_of(row: &Fields) -> Values {
    let mut values = Values::default();
    for (field, value) in row {
        match object_written_either_way(value) {
            Some(members) => {
                for (key, member) in members.iter() {
                    values.read(format!("{field}.{key}"), member);
                }
            }
            None if Bead::TEXT_FIELDS.contains(&field.as_str()) => {}
            None => values.read(field.clone(), value),
        }
    }
    values
}

/// What `values_of` read out of one row: the values, and the lists of them.
#[derive(Default)]
struct Values {
    single: BTreeMap<String, String>,
    lists: BTreeMap<String, Vec<String>>,
}

impl Values {
    /// `value` under `key`, wherever it is one value or a list of some.
    fn read(&mut self, key: String, value: &serde_json::Value) {
        if let serde_json::Value::Array(members) = value {
            let list: Vec<String> = members.iter().filter_map(text_of).collect();
            if !list.is_empty() {
                self.lists.insert(key, list);
            }
        } else if let Some(text) = text_of(value) {
            self.single.insert(key, text);
        }
    }
}

/// One value as the text it prints as, or nothing where it is not one value.
///
/// A string, a number and a boolean are each one value. A null and an empty
/// string are both how bd spells something nothing was written to — it writes
/// the top of a chain as an empty parent — and an array is not one value at
/// all. Those are no key, which is where a name no row carries already lands.
/// So is an object, which is what keeps a key naming a whole one from drawing
/// the blob onto a row.
fn text_of(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) if !text.is_empty() => Some(text.clone()),
        serde_json::Value::Number(_) | serde_json::Value::Bool(_) => Some(value.to_string()),
        _ => None,
    }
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
    #[serde(default, deserialize_with = "text_of_each_value")]
    metadata: BTreeMap<String, String>,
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
    /// This row as a bead, beside every value a badge could name in it.
    fn into_bead(self, values: Values, printed: Printed) -> Bead {
        let row = self;
        Bead {
            values: values.single,
            lists: values.lists,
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
            metadata: row.metadata,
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
fn text_of_each_value<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    Ok(Option::<serde_json::Value>::deserialize(d)?
        .as_ref()
        .and_then(object_written_either_way)
        .map(|fields| text_of_each(fields.into_owned()))
        .unwrap_or_default())
}

/// The object a value holds, for a value that is one — either written as an
/// object, or written as a string spelling one, which is how bd wrote a bead's
/// metadata until April 2026.
fn object_written_either_way(
    value: &serde_json::Value,
) -> Option<std::borrow::Cow<'_, serde_json::Map<String, serde_json::Value>>> {
    match value {
        serde_json::Value::Object(fields) => Some(std::borrow::Cow::Borrowed(fields)),
        serde_json::Value::String(spelled) => match serde_json::from_str(spelled) {
            Ok(serde_json::Value::Object(fields)) => Some(std::borrow::Cow::Owned(fields)),
            _ => None,
        },
        _ => None,
    }
}

fn text_of_each(fields: serde_json::Map<String, serde_json::Value>) -> BTreeMap<String, String> {
    fields
        .into_iter()
        .map(|(key, value)| match value {
            serde_json::Value::String(text) => (key, text),
            written => (key, written.to_string()),
        })
        .collect()
}

/// One row of `bd blocked --json`, which carries a blocker set no dep-tree
/// row has.
#[derive(Deserialize)]
struct BlockedRow {
    id: String,
    #[serde(default, deserialize_with = "each_id_written")]
    blocked_by: Vec<String>,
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
/// a watcher of twenty projects starting on a loaded machine ran nearly sixty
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
    /// again, shared by every call its read makes. A watcher's client waits
    /// 60s for its first answer, and this with the slowest call measured
    /// still fits inside that.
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

/// Which failures of a bd call are tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retrying {
    /// A failed dial, for a read, which is the same read however often it
    /// is made.
    FailedDials,
    /// None, for a write.
    Never,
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
    /// The slots every bd process this CLI runs takes one of.
    slots: Slots,
    /// How long each of those processes is waited for.
    patience: Patience,
    /// Whether a project claiming an events journal has it read. Only a
    /// watcher asks, because only a watcher passes the records on.
    reading_journals: bool,
    /// Whether a finished bead is read without its free text, for a run that
    /// shows unfinished work alone.
    unfinished_work: bool,
    /// The environments captured on earlier runs, which a project is read
    /// with while direnv says entering its directory would produce the same.
    cache: Option<environment::EnvironmentCache>,
    /// Each project's password as its credential command last said it, for
    /// as long as its tracker takes it.
    credentials: environment::Credentials,
    /// The running watcher a project's gates are read from where it answers
    /// for the project.
    watcher: Option<&'r AsAProducer>,
}

impl<'r> Cli<'r> {
    pub fn new(runner: &'r dyn Runner) -> Self {
        Self {
            runner,
            ambient: environment::ambient_credential(),
            refusing_sql: Mutex::default(),
            slots: Slots::default(),
            patience: Patience::default(),
            reading_journals: false,
            unfinished_work: false,
            cache: None,
            credentials: environment::Credentials::default(),
            watcher: None,
        }
    }

    /// The same CLI, reading a project's gates from what `watcher` holds of
    /// it wherever it answers for the project.
    pub fn reading_gates_through(self, watcher: &'r AsAProducer) -> Self {
        Self {
            watcher: Some(watcher),
            ..self
        }
    }

    /// The same CLI, reading the events journal of each project whose config
    /// claims one.
    pub fn reading_journals(self) -> Self {
        Self {
            reading_journals: true,
            ..self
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

    /// The same CLI, reading every bead but a finished bead's free text, for
    /// a run that never shows that text. Every bead is still read, so every
    /// tree is placed as before.
    pub fn for_unfinished_work(self) -> Self {
        Self {
            unfinished_work: true,
            ..self
        }
    }
}

impl Cli<'_> {
    /// `project`'s tracker, opened in the environment its config asks for.
    fn reader(&self, project: &Project) -> Result<Reader<'_>, OpenFailure> {
        let entered = environment::entered(
            self.runner,
            project,
            self.ambient.as_deref(),
            self.cache.as_ref(),
        )?;
        let (env, password) = match self.credentials.recalled(project, &entered) {
            Some(env) => (env, Password::Kept),
            None => {
                let by = Instant::now() + self.patience.deadline;
                let env = environment::credentialled_by(self.runner, project, entered, Some(by))?;
                self.credentials.keep(project, &env);
                (env, Password::Given)
            }
        };
        Ok(Reader {
            runner: self.runner,
            name: project.name.clone(),
            path: project.path.clone(),
            env: Mutex::new(env),
            recredentialling: Some(Recredentialling {
                cli: self,
                project: project.clone(),
                password: Mutex::new(password),
            }),
            refusing_sql: &self.refusing_sql,
            slots: &self.slots,
            patience: self.patience,
            opened: Instant::now(),
            journal: self.reading_journals && project.events_journal,
            unfinished_work: self.unfinished_work,
            probed: Mutex::default(),
        })
    }

    /// Every open gate `project`'s tracker holds that `bdi gates` settles and
    /// whose repo is `wanted`, from what the watcher holds of it, or nothing
    /// where the watcher does not answer for the project with its beads. The
    /// watcher's read can fail on a call this one never makes, so a failure
    /// it met is no answer. A timer gate and a bead gate name no repo.
    pub fn gates_held(
        &self,
        project: &Project,
        wanted: impl Fn(Option<&str>) -> bool,
    ) -> Option<Result<OpenGates, OpenFailure>> {
        let held = self.held_by_the_watcher(project)?;
        let listed = open_gates_among(&held);
        let held_back = held_back_among(&held);
        Some(
            open_gates(
                &listed,
                |gate| Ok(held_back.get(gate).cloned().unwrap_or_default()),
                wanted,
            )
            .map_err(OpenFailure::from),
        )
    }

    /// As [`Self::gates_held`], from one listing of them by bd, whatever the
    /// watcher holds.
    pub fn gates_listed(
        &self,
        project: &Project,
        wanted: impl Fn(Option<&str>) -> bool,
    ) -> Result<OpenGates, OpenFailure> {
        let reader = self.reader(project)?;
        let open = || {
            let listed = reader.listed_gates()?;
            let listed: Vec<&Bead> = listed.iter().collect();
            open_gates(&listed, |gate| reader.held_back(gate), wanted)
        };
        open().map_err(|failure| reader.diagnosed(failure))
    }

    /// Each of `ids` that `project`'s tracker holds, of any status and any
    /// kind bd hides from a listing by default: gates, infrastructure beads,
    /// wisps and templates. An id it does not hold is left out. Where the
    /// watcher answers for the project, each it holds open comes from there,
    /// and the rest from bd. A bead the watcher holds closed may have
    /// reopened since it read it, and a closed bead is what closes a gate.
    pub fn awaited(&self, project: &Project, ids: &[String]) -> Result<Vec<Bead>, OpenFailure> {
        let Some(held) = self.held_by_the_watcher(project) else {
            return self.awaited_listed(project, ids);
        };
        let mut found: Vec<Bead> = held
            .iter()
            .filter(|bead| ids.contains(&bead.id) && bead.status != Status::Closed)
            .map(|bead| Bead::clone(bead))
            .collect();
        let unheld: Vec<String> = ids
            .iter()
            .filter(|id| !found.iter().any(|bead| bead.id == **id))
            .cloned()
            .collect();
        if !unheld.is_empty() {
            found.extend(self.awaited_listed(project, &unheld)?);
        }
        Ok(found)
    }

    /// The beads the watcher holds of `project`, where it answers for the
    /// project with them rather than with a failure.
    fn held_by_the_watcher(&self, project: &Project) -> Option<Vec<Arc<Bead>>> {
        self.watcher?.holds(project, self.patience.deadline)?.ok()
    }

    /// As [`Self::awaited`], from one listing by bd whatever the watcher
    /// holds, as a poll wants.
    ///
    /// `--include-infra` is what reads the wisps' table: on a throwaway bd
    /// 1.3.0 tracker, `bd list --id` with these flags answered a closed wisp,
    /// and answered `[]` for it without `--include-infra`.
    pub fn awaited_listed(
        &self,
        project: &Project,
        ids: &[String],
    ) -> Result<Vec<Bead>, OpenFailure> {
        let reader = self.reader(project)?;
        let listed = reader
            .asked(&[
                "list",
                "--id",
                &ids.join(","),
                "--all",
                "--include-gates",
                "--include-infra",
                "--include-templates",
                "--limit",
                "0",
                "--json",
            ])
            .map_err(|failure| reader.diagnosed(failure))?;
        Ok(rows(&listed, "list")?)
    }

    /// `project`'s tracker, opened once to settle the gates waiting on one
    /// thing.
    pub fn settling(&self, project: &Project) -> Result<Settling<'_>, OpenFailure> {
        Ok(Settling(self.reader(project)?))
    }
}

/// Every open gate among `beads`, as `bd gate list` lists them.
fn open_gates_among(beads: &[Arc<Bead>]) -> Vec<&Bead> {
    beads
        .iter()
        .map(AsRef::as_ref)
        .filter(|bead| bead.issue_type == "gate" && bead.status != Status::Closed)
        .collect()
}

/// The id of each of `beads` that each bead holds back, by the bead holding
/// it back, as `bd dep list --direction=up --type blocks` answers for each.
fn held_back_among(beads: &[Arc<Bead>]) -> BTreeMap<&str, Vec<String>> {
    let mut held_back: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for bead in beads {
        let mut holding: BTreeSet<&str> = BTreeSet::new();
        for dependency in &bead.dependencies {
            if dependency.edge == Edge::Blocks && dependency.project.is_none() {
                holding.insert(&dependency.on);
            }
        }
        for on in holding {
            held_back.entry(on).or_default().push(bead.id.clone());
        }
    }
    held_back
}

/// The gates among `listed` that `bdi gates` settles and whose repo is
/// `wanted`, each gh:pr gate with the beads `held_back` says it holds back.
fn open_gates(
    listed: &[&Bead],
    held_back: impl Fn(&str) -> Result<Vec<String>, RunFailure>,
    wanted: impl Fn(Option<&str>) -> bool,
) -> Result<OpenGates, RunFailure> {
    Ok(OpenGates {
        pull_requests: pr_gates_of(listed, held_back, |gate| wanted(gate.repo.as_deref()))?,
        upstream: listed
            .iter()
            .filter_map(|gate| UpstreamGate::of(gate))
            .filter(|gate| wanted(gate.repo.as_deref()))
            .collect(),
        timers: if wanted(None) {
            listed
                .iter()
                .filter_map(|gate| TimerGate::of(gate))
                .collect()
        } else {
            Vec::new()
        },
        beads: if wanted(None) {
            listed
                .iter()
                .filter_map(|gate| BeadGate::of(gate))
                .collect()
        } else {
            Vec::new()
        },
    })
}

/// The gh:pr gates among `listed` that `wanted` holds of, each with the beads
/// `held_back` says it holds back, which is asked only of a gate that is
/// wanted.
fn pr_gates_of(
    listed: &[&Bead],
    held_back: impl Fn(&str) -> Result<Vec<String>, RunFailure>,
    wanted: impl Fn(&PrGate) -> bool,
) -> Result<Vec<PrGate>, RunFailure> {
    listed
        .iter()
        .filter(|gate| gate::awaits_a_pull_request(gate))
        .map(|gate| PrGate::of(gate, Vec::new()))
        .filter(|gate| wanted(gate))
        .map(|mut gate| {
            gate.blocks = held_back(&gate.id)?;
            Ok(gate)
        })
        .collect()
}

/// One project's tracker opened to settle its gates.
///
/// Settling a gate is the one way `bdi` writes to a tracker beside the writes
/// `bdi bd` passes through. `resolve` and `comment` are those writes, and
/// everything else here is a read.
pub struct Settling<'r>(Reader<'r>);

impl Settling<'_> {
    /// Every open gh:pr gate the tracker holds whose wait is `wanted`, from a
    /// listing of them by bd. A gate can have moved to another pull request
    /// since the watcher last read it, so what it holds is not taken here.
    pub fn pr_gates_waiting(
        &self,
        wanted: impl Fn(&Wait) -> bool,
    ) -> Result<Vec<PrGate>, OpenFailure> {
        self.diagnosed(|| {
            let listed = self.0.listed_gates()?;
            let listed: Vec<&Bead> = listed.iter().collect();
            pr_gates_of(
                &listed,
                |gate| self.0.held_back(gate),
                |gate: &PrGate| gate.awaits.as_ref().is_ok_and(&wanted),
            )
        })
    }

    /// Every open gate, as a listing of them by bd holds it. What the
    /// watcher holds of a gate can be older than bd's record.
    pub fn open_gates(&self) -> Result<Vec<Bead>, OpenFailure> {
        self.diagnosed(|| self.0.listed_gates())
    }

    /// The text of every comment on `bead`, oldest first.
    pub fn comments(&self, bead: &str) -> Result<Vec<String>, OpenFailure> {
        self.diagnosed(|| {
            let out = self.0.asked(&["comments", bead, "--json"])?;
            let comments: Vec<Comment> = serde_json::from_str(&out)
                .map_err(|e| RunFailure::parse("bd", e).reading("comments"))?;
            Ok(comments.into_iter().map(|comment| comment.text).collect())
        })
    }

    /// Close `gate`. `gate resolve` refuses a bead that is not a gate, so a
    /// wrong id cannot close the work itself.
    pub fn resolve(&self, gate: &str, reason: &str) -> Result<(), OpenFailure> {
        self.diagnosed(|| {
            self.0
                .written(&["gate", "resolve", gate, "--reason", reason])
                .map(drop)
        })
    }

    /// Add `text` to `bead` as a comment.
    pub fn comment(&self, bead: &str, text: &str) -> Result<(), OpenFailure> {
        self.diagnosed(|| self.0.written(&["comments", "add", bead, text]).map(drop))
    }

    /// What `call` answers, with a failure said as the tracker diagnoses it.
    fn diagnosed<T>(&self, call: impl FnOnce() -> Result<T, RunFailure>) -> Result<T, OpenFailure> {
        call().map_err(|failure| self.0.diagnosed(failure))
    }
}

/// One comment as `bd comments --json` writes it, holding only its text.
#[derive(Deserialize)]
struct Comment {
    text: String,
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
    env: Mutex<Env>,
    /// How a password the tracker refuses is asked for again, where the
    /// reader was opened by a CLI that keeps them.
    recredentialling: Option<Recredentialling<'r>>,
    /// The run's memory of which projects' trackers refused `bd sql`,
    /// shared with every reader the run opens.
    refusing_sql: &'r Mutex<BTreeSet<String>>,
    /// The CLI's slots, shared with every reader it opens.
    slots: &'r Slots,
    /// How long each call is waited for.
    patience: Patience,
    /// When the tracker was opened, which its retries are counted from.
    opened: Instant,
    /// Whether this tracker's events journal is read.
    journal: bool,
    unfinished_work: bool,
    /// What the probe last answered, for `changed_since` to compare with.
    probed: Mutex<Option<Probed>>,
}

/// What a reader opened by a CLI holds to ask for its password again.
struct Recredentialling<'r> {
    cli: &'r Cli<'r>,
    project: Project,
    password: Mutex<Password>,
}

/// Where the password a reader holds came from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Password {
    /// The CLI kept it from an earlier read, and the credential command has
    /// not been asked since. A refusal of it may only mean it changed.
    Kept,
    /// The credential command gave it for this reader.
    Given,
    /// The credential command was asked again for this reader and failed.
    Withheld,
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
    /// tracker alone, because bd writes to one on its own account. The pinned bd
    /// 1.3.0 leaves two lock files behind even on a read it answers. A bd older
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
    /// there instead is that `bdi` writes three statements and no others:
    /// `TABLE_HASHES` and `JOURNAL_HEAD`, both constants, and
    /// `changed_since`, which composes in a commit hash and refuses anything
    /// but letters and digits.
    fn asked(&self, subcommand: &[&str]) -> Result<String, RunFailure> {
        self.run(&["--readonly"], subcommand, Retrying::FailedDials)
            .map_err(|failure| failure.reading(subcommand[0]))
    }

    /// One write to the tracker, which only `Settling` makes. It is `asked`
    /// without `--readonly`, so bd's veto on mutating subcommands is lifted
    /// for this call alone. It is never tried again, because a write whose
    /// reply was lost may have landed.
    fn written(&self, subcommand: &[&str]) -> Result<String, RunFailure> {
        self.run(&[], subcommand, Retrying::Never)
    }

    /// `subcommand` run against this tracker and no other, under `flags`.
    fn run(
        &self,
        flags: &[&str],
        subcommand: &[&str],
        retrying: Retrying,
    ) -> Result<String, RunFailure> {
        let named = self.path.to_string_lossy();
        let mut argv = vec!["-C", named.as_ref()];
        argv.extend_from_slice(flags);
        argv.extend_from_slice(subcommand);
        let (env, sent_with) = self.lent();
        let (answered, by) = self.answered_in_time(&argv, retrying, &env);
        match answered {
            Err(failure) if failure.kind == FailureKind::Auth && retrying == Retrying::Never => {
                self.forget_the_password(&env);
                Err(failure)
            }
            Err(failure) if failure.kind == FailureKind::Auth => {
                let again = sent_with
                    .and_then(|sent_with| self.credentialled_again(&env, sent_with, by))
                    .and_then(|env| Some((self.answered_again(&argv, retrying, &env, by)?, env)));
                match again {
                    Some((again, env)) => {
                        if again.as_ref().is_err_and(|f| f.kind == FailureKind::Auth) {
                            self.forget_the_password(&env);
                        }
                        again
                    }
                    None => Err(failure),
                }
            }
            answered => answered,
        }
    }

    /// The environment a call is sent in, and where its password came from
    /// as it was sent, for a reader that can ask for it again.
    fn lent(&self) -> (Env, Option<Password>) {
        let env = self.env.lock().unwrap();
        let password = self
            .recredentialling
            .as_ref()
            .map(|recredentialling| *recredentialling.password.lock().unwrap());
        (env.clone(), password)
    }

    /// Have the next read ask the credential command again, rather than offer
    /// the password in `refused`.
    fn forget_the_password(&self, refused: &Env) {
        if let Some(recredentialling) = &self.recredentialling {
            recredentialling
                .cli
                .credentials
                .forget(&recredentialling.project, refused);
        }
    }

    /// The environment to try a call again in, now that the tracker has
    /// refused the password in `refused`, sent while it was `sent_with`, or
    /// none where trying again would be refused the same. The credential
    /// command is stopped at `by`, the deadline of the call refused.
    ///
    /// A password the CLI kept from an earlier read is asked for again once,
    /// in the environment the reader was opened in, and only the password
    /// changes, so the call reaches the tracker it was first sent to.
    /// Whichever of the reader's calls was refused first does the asking
    /// while the rest wait for it, and each is tried again with what the
    /// command gave, even where that is the same password. A password that
    /// was refused is forgotten either way, so the next read asks afresh.
    /// A write is never tried again, because bd reports a refusal it met
    /// after a write landed the same way as one before it.
    fn credentialled_again(&self, refused: &Env, sent_with: Password, by: Instant) -> Option<Env> {
        let recredentialling = self.recredentialling.as_ref()?;
        let cli = recredentialling.cli;
        let project = &recredentialling.project;
        let mut env = self.env.lock().unwrap();
        let mut password = recredentialling.password.lock().unwrap();
        if sent_with == Password::Kept && *password == Password::Given {
            return Some(env.clone());
        }
        cli.credentials.forget(project, refused);
        if *password != Password::Kept {
            return None;
        }
        match environment::credentialled_by(cli.runner, project, env.clone(), Some(by)) {
            Ok(given) => {
                *password = Password::Given;
                *env = given;
                cli.credentials.keep(project, &env);
                Some(env.clone())
            }
            Err(_) => {
                *password = Password::Withheld;
                None
            }
        }
    }

    /// bd run with `argv` and waited for no longer than the deadline, which
    /// runs from the first try, and that deadline. Where `retrying` allows, a
    /// failed dial is tried again while both the deadline and the read's time
    /// for retries have room for the wait before the next try. Each try takes
    /// a slot and gives it back before the wait, so a read waiting to try
    /// again holds up no other read, and a try that gets no slot while both
    /// still have room is not made.
    fn answered_in_time(
        &self,
        argv: &[&str],
        retrying: Retrying,
        env: &Env,
    ) -> (Result<String, RunFailure>, Instant) {
        let (ran, by) = self.slots.run(|| {
            let by = Instant::now() + self.patience.deadline;
            (self.tried(argv, by, env), by)
        });
        (
            self.tried_while_dials_fail(argv, retrying, env, ran, by),
            by,
        )
    }

    /// As [`Self::answered_in_time`], for a call made again in `env` by
    /// `by`, its deadline, or nothing where it gets no slot in time.
    fn answered_again(
        &self,
        argv: &[&str],
        retrying: Retrying,
        env: &Env,
        by: Instant,
    ) -> Option<Result<String, RunFailure>> {
        let ran = self.slots.run_by(by, || self.tried(argv, by, env))?;
        Some(self.tried_while_dials_fail(argv, retrying, env, ran, by))
    }

    /// What `ran` answered, or the call tried again by `by` while its dial
    /// fails, as [`Self::answered_in_time`] says.
    fn tried_while_dials_fail(
        &self,
        argv: &[&str],
        retrying: Retrying,
        env: &Env,
        mut ran: Result<String, RunFailure>,
        by: Instant,
    ) -> Result<String, RunFailure> {
        let retrying_by = by.min(self.opened + self.patience.retrying_for);
        let mut wait = self.patience.first_retry;
        loop {
            match ran {
                Err(failure)
                    if retrying == Retrying::FailedDials
                        && dial_failed(&failure)
                        && Instant::now() + wait < retrying_by =>
                {
                    std::thread::sleep(wait);
                    wait *= 2;
                    ran = self
                        .slots
                        .run_by(retrying_by, || self.tried(argv, by, env))
                        .unwrap_or(Err(failure));
                }
                ran => return ran,
            }
        }
    }

    /// bd run once with `argv`, and stopped at `by`.
    fn tried(&self, argv: &[&str], by: Instant, env: &Env) -> Result<String, RunFailure> {
        let left = by.saturating_duration_since(Instant::now());
        self.runner
            .run_within("bd", argv, Some(&self.path), env, left)
    }

    /// Every table's hash in the Dolt working set bar `leases`, folded into
    /// one string: it moves when anything `bdi` reads is written, committed
    /// or not.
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

    /// Where the journal ends, from the whole of it: the last record's `seq`,
    /// or the head bd's refusal names where bd has pruned the start.
    fn head_of_the_whole_journal(&self) -> Result<u64, RunFailure> {
        match self.asked(&["events", "tail", "--since", "0"]) {
            Ok(out) => Ok(records(&out)?
                .last()
                .and_then(|record| record["seq"].as_u64())
                .unwrap_or(0)),
            Err(failure) => match failure.kind {
                FailureKind::Pruned(retained) => Ok(retained.head),
                _ => Err(failure),
            },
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

    /// Every bead the tracker holds, wisps among them, with a finished bead's
    /// free text left out: its description, its notes, and the rest of what
    /// `bd list --brief` drops.
    ///
    /// The unfinished beads come whole from bd's default listing, and the
    /// rest from a brief listing asked for at the same time.
    ///
    /// bd's default listing leaves out a status bd counts as done, and
    /// `Status::is_finished` does not count it. A tracker holding a bead in
    /// such a status is read whole instead, so that the bead keeps its text.
    /// So is a tracker whose bd predates `--brief`, which bd 1.2.0 added.
    fn every_bead_with_unfinished_text(&self) -> Result<Vec<Bead>, RunFailure> {
        let ((unfinished, briefly), wisps) = together(
            || {
                together(
                    || self.asked(&["list", "--include-gates", "--limit", "0", "--json"]),
                    || {
                        self.asked(&[
                            "list",
                            "--all",
                            "--include-gates",
                            "--brief",
                            "--limit",
                            "0",
                            "--json",
                        ])
                    },
                )
            },
            || self.wisps(),
        );
        let briefly = match briefly {
            Err(refused) if refused.kind == FailureKind::UnknownFlag => return self.every_bead(),
            briefly => briefly?,
        };
        let mut beads = rows(&unfinished?, "list")?;
        let whole: BTreeSet<String> = beads.iter().map(|bead| bead.id.clone()).collect();
        let briefly: Vec<Bead> = rows(&briefly, "list")?
            .into_iter()
            .filter(|bead| !whole.contains(&bead.id))
            .collect();
        if briefly.iter().any(|bead| !bead.status.is_finished()) {
            return self.every_bead();
        }
        beads.extend(briefly);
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
    /// `None` where the diff fails.
    fn named_by_diff(&self, commit: &str) -> Option<BTreeSet<String>> {
        let out = self
            .asked(&["sql", "--json", &changed_since(commit)?])
            .ok()?;
        let rows: Vec<ChangedId> = serde_json::from_str(&out).ok()?;
        Some(rows.into_iter().filter_map(|row| row.id).collect())
    }

    /// Every open gate the tracker holds, whatever it waits on.
    fn listed_gates(&self) -> Result<Vec<Bead>, RunFailure> {
        let listed = self.asked(&["gate", "list", "--limit", "0", "--json"])?;
        rows(&listed, "gate")
    }

    /// The beads `gate` holds back.
    ///
    /// `bd list` leaves gates out, and neither `bd gate list` nor `bd show`
    /// carries the beads a gate holds back. `bd dep list` takes several ids
    /// but answers one flat array that does not say which bead hangs on which
    /// id, so it is asked once per gate.
    fn held_back(&self, gate: &str) -> Result<Vec<String>, RunFailure> {
        let held = self.asked(&[
            "dep",
            "list",
            gate,
            "--direction=up",
            "--type",
            "blocks",
            "--json",
        ])?;
        Ok(rows(&held, "dep")?
            .into_iter()
            .map(|bead| bead.id)
            .collect())
    }
}

impl Tracker for Reader<'_> {
    /// bd over a Dolt server has a probe. bd over its embedded Dolt refuses
    /// it, and that refusal is what tells a tracker with no probe from a
    /// server that did not answer: the second is asked again next refresh,
    /// the first is remembered and never asked again this run.
    fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
        let out = self.sql("--json", TABLE_HASHES)?;
        Some(out.and_then(|out| self.tables_hashed(&out)))
    }

    fn commit(&self) -> Option<String> {
        Some(self.probed.lock().unwrap().as_ref()?.head.clone())
    }

    fn diagnosed(&self, failure: RunFailure) -> OpenFailure {
        let withheld = self
            .recredentialling
            .as_ref()
            .is_some_and(|recredentialling| {
                *recredentialling.password.lock().unwrap() == Password::Withheld
            });
        if withheld && failure.kind == FailureKind::Auth {
            OpenFailure::NoCredential
        } else {
            failure.into()
        }
    }

    /// The beads Dolt's diff names between `commit` and the working set,
    /// where every table that moved since `fingerprint` is one the diff
    /// accounts for. Any other table moving, or the diff failing, is a
    /// tracker read in full: degrade, never disappear.
    fn changed_since(&self, commit: &str, fingerprint: &str) -> Option<BTreeSet<String>> {
        let probed = self.probed.lock().unwrap().as_ref()?.fingerprint.clone();
        let (then, now) = (tables_of(fingerprint), tables_of(&probed));
        let moved = now
            .keys()
            .chain(then.keys())
            .filter(|table| now.get(*table) != then.get(*table));
        if !moved.into_iter().all(|table| ACCOUNTED_FOR.contains(table)) {
            return None;
        }
        self.named_by_diff(commit)
    }

    fn uncommitted(&self) -> Option<BTreeSet<String>> {
        self.named_by_diff(&self.commit()?)
    }

    /// One listing of `ids` asked as the whole tracker's listing is, so the
    /// rows are the ones it would have answered with, beside every wisp.
    fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>().join(",");
        let (listed, wisps) = together(
            || {
                if ids.is_empty() {
                    return Ok(Vec::new());
                }
                let listed = self.asked(&[
                    "list",
                    "--id",
                    &ids,
                    "--all",
                    "--include-gates",
                    "--limit",
                    "0",
                    "--json",
                ])?;
                rows(&listed, "list")
            },
            || self.wisps(),
        );
        let mut beads = listed?;
        beads.extend(rows(&wisps?, "query")?);
        Ok(beads.into_iter().map(Arc::new).collect())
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
        let beads = if self.unfinished_work {
            self.every_bead_with_unfinished_text()
        } else {
            self.every_bead()
        };
        beads.map(|beads| beads.into_iter().map(Arc::new).collect())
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
            ready.extend(rows(&out, "ready")?.into_iter().map(|bead| bead.id));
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

    /// `bd events tail` prints its records as JSON lines whether or not it
    /// is given `--json`, and is not given it so that a failure reaches
    /// stderr, where a failure is classified, rather than stdout.
    fn events(&self, since: u64) -> Option<Result<Vec<Value>, RunFailure>> {
        self.journal.then(|| {
            let since = since.to_string();
            let out = self.asked(&["events", "tail", "--since", &since])?;
            records(&out)
        })
    }

    /// Read from the counter bd itself reads for the head its refusal of a
    /// pruned read reports. bd writes the counter's row with the first record
    /// it journals, and reads a missing row as a head of 0.
    ///
    /// `--csv` rather than `--json`, because under `--json` bd prints a
    /// failed query's error on stdout and nothing on stderr, where a failure
    /// is classified.
    ///
    /// A tracker that refuses `bd sql` has its whole journal read instead.
    /// No other failure is, because one such as a missing counter says bd has
    /// changed what a journal is, which a read that still answered would hide.
    fn events_head(&self) -> Option<Result<u64, RunFailure>> {
        self.journal.then(|| match self.sql("--csv", JOURNAL_HEAD) {
            Some(out) => head_of(&out?),
            None => self.head_of_the_whole_journal(),
        })
    }
}

/// The one column `JOURNAL_HEAD` answers with, and the row it holds where
/// bd has journalled anything.
fn head_of(out: &str) -> Result<u64, RunFailure> {
    let unreadable = |cause: &str| RunFailure::parse("bd", cause).reading("sql");
    let mut lines = out.lines();
    if lines.next() != Some("head") {
        return Err(unreadable("an answer without its head column"));
    }
    let head = match lines.next() {
        None => 0,
        Some(seq) => seq
            .parse()
            .map_err(|e| RunFailure::parse("bd", e).reading("sql"))?,
    };
    if lines.next().is_some() {
        return Err(unreadable("a head of more than one row"));
    }
    Ok(head)
}

/// Each line of `bd events tail`, which must carry the `seq` it is read
/// after and the `issue_id` it is routed by.
fn records(out: &str) -> Result<Vec<Value>, RunFailure> {
    out.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let record: Value = serde_json::from_str(line)
                .map_err(|e| RunFailure::parse("bd", e).reading("events"))?;
            if record["seq"].as_u64().is_none() || record["issue_id"].as_str().is_none() {
                return Err(
                    RunFailure::parse("bd", "a record without its seq or issue_id")
                        .reading("events"),
                );
            }
            Ok(record)
        })
        .collect()
}

/// The probe, and with `changed_since` the whole of the SQL `bdi` writes.
///
/// `database()` is the one bd is already connected to. Views are left out
/// because they hold nothing of their own: bd's `ready_issues` and
/// `blocked_issues` are drawn from tables this already hashes.
const TABLE_HASHES: &str = "SELECT table_name AS name, dolt_hashof_table(table_name) AS h, \
     dolt_hashof('HEAD') AS head \
     FROM information_schema.tables WHERE table_schema = database() \
     AND table_type = 'BASE TABLE' AND table_name <> 'leases' ORDER BY table_name";

/// Where the events journal ends, as bd reads it.
const JOURNAL_HEAD: &str = "SELECT next_seq AS head FROM bd_events_seq WHERE id = 0";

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
/// nothing a row prints. A table outside this, such as `config` or
/// `custom_statuses`, can change how every row reads, so its move is a read
/// in full.
const ACCOUNTED_FOR: [&str; 18] = [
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
    "events",
    "bd_events_journal",
    "bd_events_seq",
    "interactions",
    "provenance_events",
    "issue_counter",
    "child_counters",
    "local_metadata",
];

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

/// A bd command `bdi bd` passes through, and the flags it is passed with.
struct Passed {
    command: &'static [&'static str],
    /// Each takes the word after it as its value, whatever the word looks
    /// like. A value of one of `METADATA_FLAGS` names only the surface key.
    flags: &'static [&'static str],
    /// Whether the command is refused unless one of its flags is given.
    flag_required: bool,
}

/// The bd commands `bdi bd` passes through. `Settling` is the only other way
/// `bdi` writes.
const PASSED_THROUGH: [Passed; 8] = [
    Passed {
        command: &["human", "respond"],
        flags: &["-r", "--response"],
        flag_required: false,
    },
    Passed {
        command: &["defer"],
        flags: &["--until"],
        flag_required: false,
    },
    Passed {
        command: &["comments", "add"],
        flags: &[],
        flag_required: false,
    },
    Passed {
        command: &["close"],
        flags: &["-r", "--reason"],
        flag_required: false,
    },
    Passed {
        command: &["reopen"],
        flags: &[],
        flag_required: false,
    },
    Passed {
        command: &["human", "dismiss"],
        flags: &[],
        flag_required: false,
    },
    // bd's compare-and-swap on the holder is what refuses a claim taken since
    // the caller looked, so an unclaim without it is never passed.
    Passed {
        command: &["unclaim"],
        flags: &["--if-assignee"],
        flag_required: true,
    },
    Passed {
        command: &["update"],
        flags: &["-p", "--priority", SET_METADATA, UNSET_METADATA],
        flag_required: true,
    },
];

/// bd's flag setting one metadata key, given as `<key>=<value>`.
const SET_METADATA: &str = "--set-metadata";

/// bd's flag clearing one metadata key, given as the key.
const UNSET_METADATA: &str = "--unset-metadata";

/// The metadata key a write of `value` to `flag` names, where `flag` writes
/// metadata.
fn metadata_key_named<'a>(flag: &str, value: &'a str) -> Option<&'a str> {
    match flag {
        SET_METADATA => Some(value.split_once('=').map_or(value, |(key, _)| key)),
        UNSET_METADATA => Some(value),
        _ => None,
    }
}

/// Refuse a metadata write naming any key but `surface_key`, the one the
/// config names under `[a2ui]`, and every metadata write where it names none.
fn only_the_surface_key(flag: &str, value: &str, surface_key: Option<&str>) -> anyhow::Result<()> {
    let Some(named) = metadata_key_named(flag, value) else {
        return Ok(());
    };
    match surface_key {
        Some(surface_key) if named == surface_key => {
            if flag == SET_METADATA && !value.contains('=') {
                anyhow::bail!("{flag} takes `{surface_key}=<value>`, so it refuses `{value}`");
            }
            Ok(())
        }
        Some(surface_key) => anyhow::bail!(
            "bdi bd sets or clears only `{surface_key}`, the metadata key [a2ui] surface_key \
             names, so it refuses {flag} for `{named}`"
        ),
        None => anyhow::bail!(
            "bdi bd sets or clears a metadata key only where the config names it under \
             [a2ui] surface_key, and it names none, so it refuses {flag} for `{named}`"
        ),
    }
}

/// Every command `bdi bd` passes through, as a refusal names them.
fn every_command_passed() -> String {
    let named: Vec<String> = PASSED_THROUGH
        .iter()
        .map(|passed| format!("`{}`", passed.command.join(" ")))
        .collect();
    match named.split_last() {
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The value joined onto `flag` in `word`, as `x` in `--until=x` or `-rx`.
fn joined<'a>(word: &'a str, flag: &str) -> Option<&'a str> {
    let rest = word.strip_prefix(flag)?;
    if flag.starts_with("--") {
        rest.strip_prefix('=')
    } else {
        (!rest.is_empty()).then_some(rest)
    }
}

/// bd's argv for `asked`, run against the tracker in `path` and no other.
///
/// A permission rule can limit a seat to `bdi bd <project> …`, and that holds
/// only if nothing later on the line can pick another tracker. bd reads its
/// flags wherever they stand before a `--`, so `-C`, `--db`, `--database` or
/// `--global` anywhere there would outrank the `-C` this puts first. Every
/// flag but the command's own is refused, so one bd adds later is refused
/// too.
///
/// `surface_key` is the one metadata key the write may set or clear, where
/// the caller allows one.
pub fn passed_through(
    path: &Path,
    asked: &[String],
    surface_key: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let Some(passed) = PASSED_THROUGH.iter().find(|passed| {
        asked
            .iter()
            .map(String::as_str)
            .take(passed.command.len())
            .eq(passed.command.iter().copied())
    }) else {
        anyhow::bail!(
            "bdi bd passes only {} through to a tracker, and was asked for `{}`",
            every_command_passed(),
            asked.join(" ")
        );
    };
    let mut flag_given = false;
    let mut bead_named = false;
    let mut words = asked[passed.command.len()..].iter().map(String::as_str);
    while let Some(word) = words.next() {
        let given = passed.flags.iter().find_map(|&flag| {
            if word == flag {
                Some((flag, None))
            } else {
                joined(word, flag).map(|value| (flag, Some(value)))
            }
        });
        if let Some((flag, value)) = given {
            flag_given = true;
            let value = value.or_else(|| words.next()).unwrap_or_default();
            only_the_surface_key(flag, value, surface_key)?;
            continue;
        }
        match word {
            "--" => {
                bead_named |= words.any(|word| !word.is_empty());
                break;
            }
            flag if flag.starts_with('-') && flag != "-" => anyhow::bail!(
                "bdi bd passes `{}` {}, so it refuses {flag}; a word that starts with a dash \
                 goes after --",
                passed.command.join(" "),
                match passed.flags {
                    [] => "no flag".to_string(),
                    flags => format!("no flag but {}", flags.join(" and ")),
                }
            ),
            word => bead_named |= !word.is_empty(),
        }
    }
    if !bead_named {
        anyhow::bail!(
            "bdi bd passes `{}` only naming a bead",
            passed.command.join(" ")
        );
    }
    if passed.flag_required && !flag_given {
        anyhow::bail!(
            "bdi bd passes `{}` only with {}",
            passed.command.join(" "),
            passed.flags.join(" or ")
        );
    }
    let named = path.to_string_lossy();
    Ok(["-C", named.as_ref()]
        .into_iter()
        .map(String::from)
        .chain(asked.iter().cloned())
        .collect())
}

/// Make the write `asked` to `project`'s tracker, and once bd has taken it
/// tell the watcher at `watcher` that the project changed. `bdi bd`, the
/// terminal and a writable `bdi web` all write through here, so a write
/// reaches bd one way whichever made it, and whatever reads through the
/// watcher reads it next.
///
/// `run` runs bd with the argv and environment it is handed, as the caller
/// needs bd run, and `took` says whether what it came to is bd taking the
/// write. A write that was not taken tells the watcher nothing.
///
/// The write is recorded under `actor` where one is given. bd takes the flag
/// ahead of any actor the environment names, and the environment is whatever
/// entering the project gives. Where none is given, bd records the actor the
/// environment names.
///
/// `surface_key` is the one metadata key the write may set or clear. Only
/// `bdi bd` names one.
#[allow(clippy::too_many_arguments)]
pub fn make<T>(
    runner: &dyn Runner,
    project: &Project,
    asked: &[String],
    surface_key: Option<&str>,
    actor: Option<&str>,
    watcher: Option<&Path>,
    run: impl FnOnce(&[&str], &Env) -> anyhow::Result<T>,
    took: impl FnOnce(&T) -> bool,
) -> anyhow::Result<T> {
    let (argv, env) = writing(runner, project, asked, surface_key, actor)?;
    let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
    let made = run(&argv, &env)?;
    if took(&made) {
        watched::tell_of_a_change(watcher, &project.name);
    }
    Ok(made)
}

/// bd's argv for `asked` against `project`'s tracker, and the environment
/// that tracker is written in.
fn writing(
    runner: &dyn Runner,
    project: &Project,
    asked: &[String],
    surface_key: Option<&str>,
    actor: Option<&str>,
) -> anyhow::Result<(Vec<String>, Env)> {
    let argv = actor
        .map(|actor| format!("--actor={actor}"))
        .into_iter()
        .chain(passed_through(&project.path, asked, surface_key)?)
        .collect();
    let env = environment::tracker_env(
        runner,
        project,
        environment::ambient_credential().as_deref(),
        environment::EnvironmentCache::here().as_ref(),
    )
    .map_err(|failure| match failure {
        OpenFailure::NoEnvironment { error: None } => {
            anyhow::anyhow!("could not set up {}'s environment", project.name)
        }
        OpenFailure::NoEnvironment { error: Some(error) } => {
            anyhow::anyhow!("could not set up {}'s environment: {error}", project.name)
        }
        OpenFailure::NoCredential => {
            anyhow::anyhow!("{}'s credential command failed", project.name)
        }
        OpenFailure::Refused(failure) => failure.into(),
    })?;
    Ok((argv, env))
}

/// The label bd gives a bead that needs a human: the beads `bd human list`
/// lists, and `bd human respond` and `bd human dismiss` close.
pub const NEEDS_A_HUMAN: &str = "human";

/// One of the light-touch writes a person makes to a bead from the terminal,
/// each spelled as `bdi bd` is asked for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    Comment,
    /// Close, with the reason typed, or with none where nothing was.
    Close,
    Reopen,
    /// Respond to a human-needed bead.
    Respond,
    /// Dismiss a human-needed bead.
    Dismiss,
    /// Defer until the date typed.
    Defer,
    /// Release the claim of a seat that is gone, naming its holder.
    Release,
    /// Set the priority typed.
    Priority,
}

impl Write {
    /// Whether the write is given words the person types: a comment, a close
    /// reason, a response, a date or a priority.
    pub fn is_typed(self) -> bool {
        !matches!(self, Write::Reopen | Write::Dismiss | Write::Release)
    }

    /// Whether the write is made only with words typed: every typed write but
    /// a close, whose reason is the one bd does without.
    pub fn needs_words(self) -> bool {
        self.is_typed() && self != Write::Close
    }

    /// What `bdi bd` is asked for to make this write to `id`. `given` is what
    /// the person typed, or the holder of the claim a release lets go.
    ///
    /// Each value is joined onto its flag and the bead comes after `--`, so
    /// words typed that start with a dash are never read as a flag.
    pub fn asked(self, id: &str, given: &str) -> Vec<String> {
        let (command, value): (&[&str], Option<String>) = match self {
            Write::Comment => (&["comments", "add"], None),
            Write::Close => (
                &["close"],
                (!given.is_empty()).then(|| format!("--reason={given}")),
            ),
            Write::Reopen => (&["reopen"], None),
            Write::Respond => (&["human", "respond"], Some(format!("--response={given}"))),
            Write::Dismiss => (&["human", "dismiss"], None),
            Write::Defer => (&["defer"], Some(format!("--until={given}"))),
            Write::Release => (&["unclaim"], Some(format!("--if-assignee={given}"))),
            Write::Priority => (&["update"], Some(format!("--priority={given}"))),
        };
        let text = (self == Write::Comment && !given.is_empty()).then(|| given.to_string());
        command
            .iter()
            .map(|word| word.to_string())
            .chain(value)
            .chain(["--".to_string(), id.to_string()])
            .chain(text)
            .collect()
    }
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

    /// ark-4mm, a gh:pr gate, holding back ark-esf, as `bd list --all
    /// --include-gates` lists them.
    fn listing_a_gate() -> Vec<Arc<Bead>> {
        parse_beads(include_str!(
            "../../tests/fixtures/bd_1.3.4_list_all_gh_pr_gate.json"
        ))
        .expect("the captured rows parse")
        .into_iter()
        .map(Arc::new)
        .collect()
    }

    /// `bead` as another bead with the one dependency `on`.
    fn depending(bead: &Bead, id: &str, on: Dependency) -> Arc<Bead> {
        Arc::new(Bead {
            id: id.to_string(),
            dependencies: vec![on],
            ..bead.clone()
        })
    }

    #[test]
    fn the_open_gates_among_the_watchers_beads_are_its_beads_of_type_gate_not_closed() {
        let mut beads = listing_a_gate();
        let gate = beads
            .iter()
            .find(|bead| bead.id == "ark-4mm")
            .expect("ark-4mm is in the capture");
        beads.push(Arc::new(Bead {
            id: "ark-shut".to_string(),
            status: Status::Closed,
            ..(**gate).clone()
        }));

        let ids: Vec<&str> = open_gates_among(&beads)
            .iter()
            .map(|bead| bead.id.as_str())
            .collect();

        assert_eq!(ids, ["ark-4mm"]);
    }

    /// Only a `blocks` edge in the gate's own tracker holds a bead back.
    #[test]
    fn the_beads_a_gate_holds_back_are_those_with_a_blocks_edge_on_it_in_its_tracker() {
        let mut beads = listing_a_gate();
        let held = beads
            .iter()
            .find(|bead| bead.id == "ark-esf")
            .expect("ark-esf is in the capture")
            .as_ref()
            .clone();
        let edge = |on: &str, edge: Edge, project: Option<&str>| Dependency {
            on: on.to_string(),
            edge,
            project: project.map(str::to_string),
        };
        beads.push(depending(
            &held,
            "ark-kid",
            edge("ark-4mm", Edge::ParentChild, None),
        ));
        beads.push(depending(
            &held,
            "ark-far",
            edge("ark-4mm", Edge::Blocks, Some("dunwich")),
        ));
        beads.push(depending(
            &held,
            "ark-elsewhere",
            edge("ark-0i5", Edge::Blocks, None),
        ));

        assert_eq!(held_back_among(&beads)["ark-4mm"], ["ark-esf"]);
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
    /// for it, and is held once: a large tracker's descriptions and notes are
    /// most of what its beads weigh.
    #[test]
    fn a_text_held_in_a_field_is_drawable_and_held_once() {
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
            assert_eq!(bead.values.get(key), None, "{key} is held once");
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
        a_dropped_connection, a_failed_dial, a_server_at_its_cap, Call, FakeRunner,
    };
    use crate::collect::run::{FailureKind, Retained};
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
            env: Mutex::new(credentialled()),
            recredentialling: None,
            refusing_sql: Box::leak(Box::default()),
            slots: Box::leak(Box::default()),
            patience: Patience::default(),
            opened: Instant::now(),
            journal: false,
            unfinished_work: false,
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
            environment_command: None,
            credential_command: None,
            prefix: None,
            poll: Default::default(),
            events_journal: false,
            serve: None,
            badges: Vec::new(),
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
            slots: Slots::default(),
            patience: Patience::default(),
            reading_journals: false,
            unfinished_work: false,
            cache: None,
            credentials: environment::Credentials::default(),
            watcher: None,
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

    /// A write whose reply timed out may have landed, and a second try would
    /// make it twice, so a write is tried once whatever bd said.
    #[test]
    fn a_write_whose_dial_failed_is_not_tried_again() {
        let added = format!(
            "bd -C {} comments add ark-1 merged",
            project_dir().display()
        );
        let runner = FakeRunner::default().failing(&added, a_failed_dial(&added));

        let failure = Settling(opened_waiting(&runner, UNHURRIED))
            .comment("ark-1", "merged")
            .expect_err("the dial fails");

        assert_eq!(failure, a_failed_dial(&added).into());
        assert_eq!(runner.calls().len(), 1, "{:?}", runner.calls());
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

    /// A project whose password comes from a credential command, read with
    /// `ready`, which is one bd call.
    fn credentialled_by_a_command() -> Project {
        Project {
            credential_command: Some("op read the/password".to_string()),
            ..ambient_project()
        }
    }

    const ASKED_FOR_THE_PASSWORD: &str = "sh -c op read the/password";
    const READY_CALL: &str = "ready --brief --limit 0 --json";
    const GATES_READY_CALL: &str = "ready --type gate --brief --limit 0 --json";

    fn refused() -> RunFailure {
        RunFailure {
            kind: FailureKind::Auth,
            program: "bd".to_string(),
            detail: "bd was refused the tracker's credential".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    fn asked_for_the_password(runner: &FakeRunner) -> usize {
        runner
            .calls()
            .iter()
            .filter(|call| call.argv == ASKED_FOR_THE_PASSWORD)
            .count()
    }

    /// A process that reads its trackers over and over, as `bdi watch` does,
    /// would otherwise run every project's credential command before every
    /// read, for a password that has not changed.
    #[test]
    fn a_password_the_tracker_takes_is_asked_for_once() {
        let runner = FakeRunner::default()
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .with(&spelled(READY_CALL), "[]")
            .with(&spelled("ready --type gate --brief --limit 0 --json"), "[]");
        let cli = launched_with(&runner, None);

        for _ in 0..2 {
            cli.of(&credentialled_by_a_command())
                .unwrap()
                .ready()
                .unwrap();
        }

        assert_eq!(asked_for_the_password(&runner), 1);
        assert!(runner
            .calls()
            .iter()
            .filter(|call| call.argv == spelled(READY_CALL))
            .all(|call| call.env == credentialled()));
    }

    /// A kept password the tracker refuses may only have changed since, so
    /// the credential command is asked again and the call tried once more
    /// with what it says now. Calls made side by side are refused together,
    /// and each is tried again with the one password asked for.
    #[test]
    fn a_kept_password_the_tracker_refuses_is_asked_for_again() {
        let refused_once = || vec![Err(refused()), Ok("[]".to_string())];
        let runner = FakeRunner::default()
            .in_turn(
                ASKED_FOR_THE_PASSWORD,
                vec![Ok("the-old-one\n".to_string()), Ok("hunter2\n".to_string())],
            )
            .with(&spelled("blocked --json"), "[]")
            .in_turn(&spelled(READY_CALL), refused_once())
            .in_turn(&spelled(GATES_READY_CALL), refused_once())
            .meeting(&[&spelled(READY_CALL), &spelled(GATES_READY_CALL)]);
        let cli = launched_with(&runner, None);
        cli.of(&credentialled_by_a_command())
            .unwrap()
            .blocked()
            .unwrap();

        cli.of(&credentialled_by_a_command())
            .unwrap()
            .ready()
            .expect("the read was not tried again with the new password");

        assert_eq!(runner.waited_alone(), Vec::<String>::new());
        assert_eq!(asked_for_the_password(&runner), 2);
        for argv in [READY_CALL, GATES_READY_CALL] {
            let last = runner
                .calls()
                .into_iter()
                .rfind(|call| call.argv == spelled(argv))
                .unwrap();
            assert_eq!(last.env, credentialled(), "{argv}");
        }
    }

    /// A tracker can refuse a password it takes moments later. Calls made
    /// side by side are refused together, and each is tried again once the
    /// command is asked again, even where it gives the same password.
    #[test]
    fn calls_refused_together_are_each_tried_again_with_the_same_password() {
        let refused_once = || vec![Err(refused()), Ok("[]".to_string())];
        let runner = FakeRunner::default()
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .with(&spelled(BLOCKED_CALL), "[]")
            .in_turn(&spelled(READY_CALL), refused_once())
            .in_turn(&spelled(GATES_READY_CALL), refused_once())
            .meeting(&[&spelled(READY_CALL), &spelled(GATES_READY_CALL)]);
        let cli = launched_with(&runner, None);
        cli.of(&credentialled_by_a_command())
            .unwrap()
            .blocked()
            .unwrap();

        cli.of(&credentialled_by_a_command())
            .unwrap()
            .ready()
            .expect("a call refused before the password was asked again was not tried again");

        assert_eq!(runner.waited_alone(), Vec::<String>::new());
        assert_eq!(asked_for_the_password(&runner), 2);
    }

    /// Long enough between the first tries of a call for the time they
    /// take to show against its deadline.
    const DIALLING_SLOWLY: Patience = Patience {
        deadline: std::time::Duration::from_millis(300),
        first_retry: std::time::Duration::from_millis(50),
        retrying_for: GIVING_UP,
    };

    /// A ready call whose dial fails twice before its kept password is
    /// refused, which takes most of a deadline of `DIALLING_SLOWLY`.
    fn refused_late() -> FakeRunner {
        let dial = || Err(a_failed_dial(&spelled(READY_CALL)));
        FakeRunner::default()
            .in_turn(&spelled(READY_CALL), vec![dial(), dial(), Err(refused())])
            .failing(&spelled(READY_CALL), refused())
            .with(&spelled(GATES_READY_CALL), "[]")
            .with(&spelled(BLOCKED_CALL), "[]")
    }

    /// A refusal can come late in a call, and asking for the password again
    /// and trying the call again is still the one call, waited for no
    /// longer than its deadline.
    #[test]
    fn a_call_tried_again_with_a_password_asked_for_again_keeps_its_deadline() {
        let runner = refused_late()
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .stalling_after(&spelled(READY_CALL), 3);
        let cli = Cli {
            patience: DIALLING_SLOWLY,
            ..launched_with(&runner, None)
        };
        cli.of(&credentialled_by_a_command())
            .unwrap()
            .blocked()
            .unwrap();
        let tracker = cli.of(&credentialled_by_a_command()).unwrap();
        let started = std::time::Instant::now();

        tracker
            .ready()
            .expect_err("the call tried again never answers");

        assert!(
            started.elapsed() < DIALLING_SLOWLY.deadline + LONG_ENOUGH_TO_START,
            "the call lasted {:?}, past its deadline of {:?}",
            started.elapsed(),
            DIALLING_SLOWLY.deadline
        );
    }

    /// A credential command asked again partway through a call has what is
    /// left of the call's deadline, and one that does not answer in it gave
    /// no password.
    #[test]
    fn a_credential_command_asked_again_is_stopped_at_the_calls_deadline() {
        let runner = refused_late()
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .stalling_after(ASKED_FOR_THE_PASSWORD, 1);
        let cli = Cli {
            patience: DIALLING_SLOWLY,
            ..launched_with(&runner, None)
        };
        cli.of(&credentialled_by_a_command())
            .unwrap()
            .blocked()
            .unwrap();
        let tracker = cli.of(&credentialled_by_a_command()).unwrap();
        let started = std::time::Instant::now();

        let failure = tracker.ready().unwrap_err();

        assert!(
            started.elapsed() < DIALLING_SLOWLY.deadline + LONG_ENOUGH_TO_START,
            "the call lasted {:?}, past its deadline of {:?}",
            started.elapsed(),
            DIALLING_SLOWLY.deadline
        );
        assert_eq!(tracker.diagnosed(failure), OpenFailure::NoCredential);
    }

    /// A credential command that fails when asked again for a kept password
    /// the tracker refused is why the read failed, and the reader is told
    /// that rather than that the tracker refused the password.
    #[test]
    fn a_kept_password_the_command_will_not_give_again_is_a_missing_credential() {
        let runner = FakeRunner::default()
            .in_turn(
                ASKED_FOR_THE_PASSWORD,
                vec![
                    Ok("the-old-one\n".to_string()),
                    Err(RunFailure {
                        kind: FailureKind::Unavailable,
                        program: "sh".to_string(),
                        detail: "the vault is locked".to_string(),
                        unreadable: None,
                        ran: None,
                    }),
                ],
            )
            .with(&spelled(BLOCKED_CALL), "[]")
            .failing(&spelled(READY_CALL), refused())
            .failing(&spelled(GATES_READY_CALL), refused());
        let cli = launched_with(&runner, None);
        cli.of(&credentialled_by_a_command())
            .unwrap()
            .blocked()
            .unwrap();
        let tracker = cli.of(&credentialled_by_a_command()).unwrap();

        let failure = tracker.ready().unwrap_err();

        assert_eq!(tracker.diagnosed(failure), OpenFailure::NoCredential);
    }

    /// A gate poll whose kept password is refused, and whose credential
    /// command then fails, says the command failed, as a read does.
    #[test]
    fn a_gate_call_the_command_will_not_give_a_password_again_says_so() {
        type Poll = fn(&Cli) -> Result<(), OpenFailure>;
        let polls: [Poll; 3] = [
            |cli| {
                cli.gates_listed(&credentialled_by_a_command(), |_| true)
                    .map(drop)
            },
            |cli| {
                cli.awaited_listed(&credentialled_by_a_command(), &["arkham-1".to_string()])
                    .map(drop)
            },
            |cli| {
                cli.settling(&credentialled_by_a_command())?
                    .open_gates()
                    .map(drop)
            },
        ];
        for (which, poll) in polls.into_iter().enumerate() {
            let runner = FakeRunner::default()
                .in_turn(
                    ASKED_FOR_THE_PASSWORD,
                    vec![
                        Ok("the-old-one\n".to_string()),
                        Err(RunFailure {
                            kind: FailureKind::Unavailable,
                            program: "sh".to_string(),
                            detail: "the vault is locked".to_string(),
                            unreadable: None,
                            ran: None,
                        }),
                    ],
                )
                .with(&spelled(BLOCKED_CALL), "[]")
                .failing(&spelled("gate list --limit 0 --json"), refused())
                .failing(
                    &spelled(
                        "list --id arkham-1 --all --include-gates --include-infra \
                         --include-templates --limit 0 --json",
                    ),
                    refused(),
                );
            let cli = launched_with(&runner, None);
            cli.of(&credentialled_by_a_command())
                .unwrap()
                .blocked()
                .unwrap();

            let polled = poll(&cli);

            assert_eq!(polled, Err(OpenFailure::NoCredential), "poll {which}");
            assert_eq!(asked_for_the_password(&runner), 2, "poll {which}");
        }
    }

    /// bd reports a refusal it met after a write landed the same way as one
    /// before it, so a refused write is sent once. Its password is forgotten,
    /// so the next tracker opened asks for one afresh.
    #[test]
    fn a_write_refused_its_kept_password_is_sent_once() {
        let resolve = format!(
            "bd -C {} gate resolve arkham-1 --reason merged",
            project_dir().display()
        );
        let runner = FakeRunner::default()
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .with(&spelled(BLOCKED_CALL), "[]")
            .failing(&resolve, refused());
        let cli = launched_with(&runner, None);
        cli.of(&credentialled_by_a_command())
            .unwrap()
            .blocked()
            .unwrap();

        let resolved = cli
            .settling(&credentialled_by_a_command())
            .unwrap()
            .resolve("arkham-1", "merged");

        assert_eq!(resolved, Err(OpenFailure::Refused(refused())));
        let sent = runner
            .calls()
            .iter()
            .filter(|call| call.argv == resolve)
            .count();
        assert_eq!(sent, 1, "the refused write was sent again");
        assert_eq!(asked_for_the_password(&runner), 1);
        cli.of(&credentialled_by_a_command()).unwrap();
        assert_eq!(
            asked_for_the_password(&runner),
            2,
            "the refused password was kept"
        );
    }

    /// A credential command that does not answer is given as long as a bd
    /// call is, and then gave no password, so a project whose command stalls
    /// is reported rather than holding up every later refresh.
    #[test]
    fn a_credential_command_is_stopped_at_the_deadline_a_call_has() {
        let runner = FakeRunner::default()
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .stalling(ASKED_FOR_THE_PASSWORD);
        let cli = launched_with(&runner, None).waiting_at_most(IMPATIENT.deadline);
        let started = std::time::Instant::now();

        let opened = cli.of(&credentialled_by_a_command());

        assert!(matches!(opened, Err(OpenFailure::NoCredential)));
        assert!(
            started.elapsed() < IMPATIENT.deadline + LONG_ENOUGH_TO_START,
            "the command ran for {:?}, past the deadline of {:?}",
            started.elapsed(),
            IMPATIENT.deadline
        );
    }

    /// A call tried again that gets no slot before its deadline is not made,
    /// so nothing it would have said is taken from it.
    #[test]
    fn a_call_to_be_tried_again_that_gets_no_slot_in_time_is_not_made() {
        let runner = FakeRunner::default().with(&spelled(READY_CALL), "[]");
        let reader = opened(&runner);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let (taken, all_taken) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            for _ in 0..MOST_AT_ONCE {
                let taken = taken.clone();
                let (slots, held) = (reader.slots, &held);
                scope.spawn(move || {
                    slots.run(|| {
                        taken.send(()).unwrap();
                        let _ = held.lock().unwrap().recv();
                    })
                });
            }
            for _ in 0..MOST_AT_ONCE {
                all_taken.recv_timeout(GIVING_UP).expect("a slot was taken");
            }
            let argv = ["-C", "x", "--readonly", "ready"];
            let by = Instant::now() + LONG_ENOUGH_TO_START;

            let again = reader.answered_again(&argv, Retrying::FailedDials, &credentialled(), by);

            drop(release);
            assert!(again.is_none(), "{again:?}");
        });
        assert!(runner.calls().is_empty());
    }

    /// A password the tracker refuses where the command gave one is the
    /// tracker's refusal, whoever gave it.
    #[test]
    fn a_refused_password_the_command_gave_is_the_trackers_refusal() {
        let runner = FakeRunner::default()
            .with(ASKED_FOR_THE_PASSWORD, "wrong\n")
            .failing(&spelled(READY_CALL), refused())
            .failing(&spelled(GATES_READY_CALL), refused());
        let cli = launched_with(&runner, None);
        let tracker = cli.of(&credentialled_by_a_command()).unwrap();

        let failure = tracker.ready().unwrap_err();

        assert_eq!(tracker.diagnosed(failure), OpenFailure::Refused(refused()));
    }

    /// A project entered by a wrapper `bdi` keeps nothing of, so each read
    /// enters it afresh, and whose password comes from a credential command.
    fn entered_and_credentialled() -> Project {
        Project {
            environment_command: Some(Command::Line(NIX.to_string())),
            ..credentialled_by_a_command()
        }
    }

    const NIX: &str = "nix develop -c";
    const BLOCKED_CALL: &str = "blocked --json";

    fn entered_by_nix() -> String {
        format!("{NIX} env -0")
    }

    fn last_call(runner: &FakeRunner, argv: &str) -> Call {
        runner
            .calls()
            .into_iter()
            .rfind(|call| call.argv == argv)
            .unwrap()
    }

    /// Only the password changes when a refused one is asked for again, so
    /// the call goes again to the tracker it was first sent to, whatever
    /// entering the directory would say by now. The fake has two entries
    /// staged and panics on a third.
    #[test]
    fn a_refused_password_is_asked_for_again_where_the_read_was_opened() {
        let runner = FakeRunner::default()
            .in_turn(
                &entered_by_nix(),
                vec![
                    Ok("TRACKER=here".to_string()),
                    Ok("TRACKER=here".to_string()),
                ],
            )
            .in_turn(
                ASKED_FOR_THE_PASSWORD,
                vec![Ok("the-old-one\n".to_string()), Ok("hunter2\n".to_string())],
            )
            .in_turn(
                &spelled(BLOCKED_CALL),
                vec![Ok("[]".to_string()), Err(refused()), Ok("[]".to_string())],
            );
        let cli = launched_with(&runner, None);
        cli.of(&entered_and_credentialled())
            .unwrap()
            .blocked()
            .unwrap();

        cli.of(&entered_and_credentialled())
            .unwrap()
            .blocked()
            .unwrap();

        let retried = last_call(&runner, &spelled(BLOCKED_CALL));
        assert_eq!(retried.env.get("TRACKER").map(String::as_str), Some("here"));
        assert_eq!(
            retried.env.get(CREDENTIAL_VAR).map(String::as_str),
            Some("hunter2")
        );
    }

    /// Entering a nix-direnv directory records the files direnv watches,
    /// and that record changes whenever anything loads the directory. A
    /// password asked for again on each such change would be asked for on
    /// most reads of a busy project. One that no longer fits is refused, and
    /// asked for again then.
    #[test]
    fn a_password_is_kept_while_what_entering_the_directory_records_changes() {
        let runner = FakeRunner::default()
            .in_turn(
                &entered_by_nix(),
                vec![
                    Ok("DIRENV_WATCHES=one".to_string()),
                    Ok("DIRENV_WATCHES=two".to_string()),
                ],
            )
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .with(&spelled(BLOCKED_CALL), "[]");
        let cli = launched_with(&runner, None);

        for _ in 0..2 {
            cli.of(&entered_and_credentialled())
                .unwrap()
                .blocked()
                .unwrap();
        }

        assert_eq!(asked_for_the_password(&runner), 1);
    }

    /// A password kept for one environment is never sent from another, where
    /// it could reach another server or another account. Entering the
    /// directory that now says something else asks the command afresh.
    #[test]
    fn a_password_is_asked_for_afresh_where_the_directory_now_says_something_else() {
        let runner = FakeRunner::default()
            .in_turn(
                &entered_by_nix(),
                vec![
                    Ok("BEADS_DIR=/one/.beads".to_string()),
                    Ok("BEADS_DIR=/other/.beads".to_string()),
                ],
            )
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .with(&spelled(BLOCKED_CALL), "[]");
        let cli = launched_with(&runner, None);

        for _ in 0..2 {
            cli.of(&entered_and_credentialled())
                .unwrap()
                .blocked()
                .unwrap();
        }

        assert_eq!(asked_for_the_password(&runner), 2);
    }

    /// direnv names the `.envrc` it loaded, and a credential command may pick
    /// its secret by it, so a read that loaded another asks afresh.
    #[test]
    fn a_password_is_asked_for_afresh_where_direnv_loaded_another_envrc() {
        let runner = FakeRunner::default()
            .in_turn(
                &entered_by_nix(),
                vec![
                    Ok("DIRENV_FILE=/one/.envrc".to_string()),
                    Ok("DIRENV_FILE=/one/closer/.envrc".to_string()),
                ],
            )
            .with(ASKED_FOR_THE_PASSWORD, "hunter2\n")
            .with(&spelled(BLOCKED_CALL), "[]");
        let cli = launched_with(&runner, None);

        for _ in 0..2 {
            cli.of(&entered_and_credentialled())
                .unwrap()
                .blocked()
                .unwrap();
        }

        assert_eq!(asked_for_the_password(&runner), 2);
    }

    /// A password the command gave again that the tracker refuses as well is
    /// not offered on the next read, which asks the command afresh.
    #[test]
    fn a_password_refused_when_asked_for_again_is_not_kept() {
        let runner = FakeRunner::default()
            .in_turn(
                ASKED_FOR_THE_PASSWORD,
                vec![
                    Ok("the-old-one\n".to_string()),
                    Ok("still-wrong\n".to_string()),
                    Ok("hunter2\n".to_string()),
                ],
            )
            .in_turn(
                &spelled(BLOCKED_CALL),
                vec![
                    Ok("[]".to_string()),
                    Err(refused()),
                    Err(refused()),
                    Ok("[]".to_string()),
                ],
            );
        let cli = launched_with(&runner, None);
        let read = || cli.of(&credentialled_by_a_command()).unwrap().blocked();
        read().unwrap();
        read().unwrap_err();

        read().unwrap();

        assert_eq!(asked_for_the_password(&runner), 3);
        assert_eq!(
            last_call(&runner, &spelled(BLOCKED_CALL)).env,
            credentialled()
        );
    }

    /// A password the credential command has only just given is the one it
    /// gives, so a refusal of it is the reader's to see, and the command is
    /// not asked again for the same read. It is not kept either, so the next
    /// read asks afresh.
    #[test]
    fn a_fresh_password_the_tracker_refuses_is_the_failure_and_is_not_kept() {
        let runner = FakeRunner::default()
            .with(ASKED_FOR_THE_PASSWORD, "wrong\n")
            .failing(&spelled(READY_CALL), refused())
            .failing(
                &spelled("ready --type gate --brief --limit 0 --json"),
                refused(),
            );
        let cli = launched_with(&runner, None);

        let failure = cli
            .of(&credentialled_by_a_command())
            .unwrap()
            .ready()
            .unwrap_err();

        assert_eq!(failure.kind, FailureKind::Auth);
        assert_eq!(asked_for_the_password(&runner), 1);
        let _ = cli.of(&credentialled_by_a_command()).unwrap().ready();
        assert_eq!(asked_for_the_password(&runner), 2);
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
         AND table_type = 'BASE TABLE' AND table_name <> 'leases' ORDER BY table_name";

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
        let printed: Vec<serde_json::Map<String, serde_json::Value>> = [FIXTURE, WISPS]
            .iter()
            .flat_map(|out| serde_json::from_str::<Vec<_>>(out).expect("the capture parses"))
            .collect();

        let beads = opened(&runner).all().unwrap();

        let rows: Vec<_> = beads.iter().map(|bead| bead.row.fields()).collect();
        assert_eq!(rows, printed);
    }

    /// A comment, a dependency added, the update bd writes for the bead that
    /// dependency blocks, and a close, from a throwaway bd 1.3.0 tracker.
    const JOURNAL: &str = include_str!("../../tests/fixtures/bd_1.3.0_events_tail.jsonl");

    #[test]
    fn a_journal_is_read_after_the_seq_given_and_each_record_kept_as_bd_printed_it() {
        let runner = FakeRunner::default().with(&spelled("events tail --since 2"), JOURNAL);
        let printed: Vec<Value> = JOURNAL
            .lines()
            .map(|line| serde_json::from_str(line).expect("the capture parses"))
            .collect();

        let records = Reader {
            journal: true,
            ..opened(&runner)
        }
        .events(2)
        .expect("the journal is read")
        .expect("bd answers");

        assert_eq!(records, printed);
        assert_eq!(
            records.iter().map(|r| r["op"].as_str()).collect::<Vec<_>>(),
            [
                Some("comment"),
                Some("dep_add"),
                Some("update"),
                Some("close")
            ]
        );
    }

    /// The fake runner panics on any call nobody staged.
    #[test]
    fn a_tracker_opened_without_its_journal_asks_bd_nothing_of_it() {
        assert_eq!(opened(&FakeRunner::default()).events(0), None);
        assert_eq!(opened(&FakeRunner::default()).events_head(), None);
    }

    /// The whole invocation the head read makes, spelled out for the reason
    /// `PROBE_CALL` gives.
    const HEAD_CALL: &str = "sql --csv SELECT next_seq AS head FROM bd_events_seq WHERE id = 0";

    fn journalling(runner: &FakeRunner) -> Reader<'_> {
        Reader {
            journal: true,
            ..opened(runner)
        }
    }

    #[test]
    fn a_journals_head_is_the_seq_bds_counter_last_handed_out() {
        let runner = FakeRunner::default().with(&spelled(HEAD_CALL), "head\n9120\n");

        assert_eq!(journalling(&runner).events_head(), Some(Ok(9120)));
    }

    /// bd writes the counter's row with the first record it journals, and
    /// reads a missing row as a head of 0 itself.
    #[test]
    fn a_journal_bd_has_written_nothing_to_ends_at_0() {
        let runner = FakeRunner::default().with(&spelled(HEAD_CALL), "head\n");

        assert_eq!(journalling(&runner).events_head(), Some(Ok(0)));
    }

    /// A bd that keeps no counter has changed what a journal is, so the
    /// failure is passed on. The fake runner panics on any call nobody
    /// staged, so the journal is not read in full instead.
    #[test]
    fn a_tracker_without_bds_counter_cannot_say_where_its_journal_ends() {
        let missing = RunFailure::from_exit(
            "bd",
            Some(1),
            "Error: query error: Error 1146 (HY000): table not found: bd_events_seq",
        );
        let runner = FakeRunner::default().failing(&spelled(HEAD_CALL), missing.clone());

        let failure = journalling(&runner)
            .events_head()
            .expect("the journal is read")
            .expect_err("bd refused");

        assert_eq!(failure, missing.reading("sql"));
    }

    /// bd's embedded Dolt refuses `bd sql`, so the journal's end is what its
    /// whole journal ends with, and the refusal is not paid for again.
    #[test]
    fn a_store_that_cannot_run_sql_has_its_journals_end_read_from_the_journal() {
        let runner = FakeRunner::default()
            .failing(&spelled(HEAD_CALL), cannot_run_the_probe())
            .with(&spelled("events tail --since 0"), JOURNAL);
        let reader = journalling(&runner);

        let head = reader.events_head();
        let again = reader.events_head();

        assert_eq!(head, Some(Ok(6)));
        assert_eq!(again, Some(Ok(6)));
        runner.call(&spelled(HEAD_CALL));
    }

    /// bd refuses a read from the start of a journal it has pruned, and its
    /// refusal names the journal's head.
    #[test]
    fn a_pruned_journal_on_a_store_that_cannot_run_sql_ends_where_bds_refusal_says() {
        let runner = FakeRunner::default()
            .failing(&spelled(HEAD_CALL), cannot_run_the_probe())
            .failing(
                &spelled("events tail --since 0"),
                RunFailure::pruned(Retained { floor: 5, head: 6 }),
            );

        assert_eq!(journalling(&runner).events_head(), Some(Ok(6)));
    }

    /// A tracker that refused the probe refuses every statement, so the
    /// journal's end is not asked of `bd sql` at all.
    #[test]
    fn a_tracker_that_refused_the_probe_is_not_asked_its_journals_end_by_sql() {
        let runner = FakeRunner::default()
            .failing(&spelled(PROBE_CALL), cannot_run_the_probe())
            .with(&spelled("events tail --since 0"), "");
        let reader = journalling(&runner);

        assert_eq!(reader.fingerprint(), None);
        assert_eq!(reader.events_head(), Some(Ok(0)));
    }

    #[test]
    fn a_head_bdi_cannot_read_is_a_journal_bdi_cannot_read() {
        for answer in ["", "seq\n4\n", "head\nfour\n", "head\n4\n5\n"] {
            let runner = FakeRunner::default().with(&spelled(HEAD_CALL), answer);

            let failure = journalling(&runner)
                .events_head()
                .expect("the journal is read")
                .expect_err("an answer that names no one head");

            assert_eq!(failure.kind, FailureKind::Parse, "{answer:?}");
            assert_eq!(
                failure.unreadable.expect("a parse failure").read,
                "sql",
                "{answer:?}"
            );
        }
    }

    #[test]
    fn only_a_project_claiming_a_journal_has_it_read() {
        let runner = FakeRunner::default().with(&spelled("events tail --since 0"), JOURNAL);
        let claiming = Project {
            events_journal: true,
            serve: None,
            ..ambient_project()
        };
        let reading = launched_with(&runner, Some("hunter2")).reading_journals();
        let not_reading = launched_with(&runner, Some("hunter2"));

        let events =
            |cli: &Cli, project: &Project| cli.of(project).expect("the tracker opens").events(0);

        assert!(matches!(events(&reading, &claiming), Some(Ok(_))));
        assert_eq!(events(&reading, &ambient_project()), None);
        assert_eq!(events(&not_reading, &claiming), None);
    }

    #[test]
    fn a_record_without_its_seq_is_a_journal_bdi_cannot_read() {
        let runner = FakeRunner::default().with(
            &spelled("events tail --since 0"),
            r#"{"op":"close","issue_id":"dun-1"}"#,
        );

        let failure = Reader {
            journal: true,
            ..opened(&runner)
        }
        .events(0)
        .expect("the journal is read")
        .expect_err("a record without its seq cannot be read after");

        assert_eq!(failure.kind, FailureKind::Parse);
        assert_eq!(failure.unreadable.expect("a parse failure").read, "events");
    }

    /// What a reader for unfinished work asks for in place of the whole
    /// listing: the unfinished beads whole, and every bead without its free
    /// text.
    const UNFINISHED_CALL: &str = "list --include-gates --limit 0 --json";
    const BRIEF_CALL: &str = "list --all --include-gates --brief --limit 0 --json";

    fn reading_unfinished_work(runner: &FakeRunner) -> Reader<'_> {
        Reader {
            unfinished_work: true,
            ..opened(runner)
        }
    }

    /// ark-1.1 is the one unfinished bead, under a closed epic.
    const ARK_UNFINISHED: &str = r#"[{"id":"ark-1.1","title":"chart the reef","status":"open",
        "priority":2,"issue_type":"task","description":"from the lighthouse to the point",
        "parent":"ark-1","dependencies":[{"depends_on_id":"ark-1","type":"parent-child"}]}]"#;

    /// Every bead in the same tracker as a brief listing writes it, with no
    /// description on any of them.
    const ARK_BRIEFLY: &str = r#"[
        {"id":"ark-1","title":"survey the harbour","status":"closed","priority":1,"issue_type":"epic"},
        {"id":"ark-1.1","title":"chart the reef","status":"open","priority":2,"issue_type":"task",
         "parent":"ark-1","dependencies":[{"depends_on_id":"ark-1","type":"parent-child"}]}
    ]"#;

    #[test]
    fn a_read_for_unfinished_work_takes_unfinished_beads_whole_and_the_rest_briefly() {
        let runner = FakeRunner::default()
            .with(&spelled(UNFINISHED_CALL), ARK_UNFINISHED)
            .with(&spelled(BRIEF_CALL), ARK_BRIEFLY)
            .with(&spelled(WISP_CALL), WISPS);

        let beads = reading_unfinished_work(&runner).all().unwrap();

        let described: Vec<(&str, Option<String>)> = beads
            .iter()
            .map(|bead| (bead.id.as_str(), bead.row.text("description")))
            .filter(|(id, _)| id.starts_with("ark-"))
            .collect();
        assert_eq!(
            described,
            [
                (
                    "ark-1.1",
                    Some("from the lighthouse to the point".to_string())
                ),
                ("ark-1", None)
            ]
        );
        assert_eq!(beads.len(), 4, "the two beads once each, and both wisps");
    }

    #[test]
    fn a_read_for_unfinished_work_asks_for_all_three_listings_together() {
        let runner = FakeRunner::default()
            .with(&spelled(UNFINISHED_CALL), ARK_UNFINISHED)
            .with(&spelled(BRIEF_CALL), ARK_BRIEFLY)
            .with(&spelled(WISP_CALL), "[]")
            .meeting(&[
                &spelled(UNFINISHED_CALL),
                &spelled(BRIEF_CALL),
                &spelled(WISP_CALL),
            ]);

        reading_unfinished_work(&runner).all().unwrap();

        assert_eq!(runner.waited_alone(), Vec::<String>::new());
    }

    /// bd's default listing leaves out a status bd counts as done, which
    /// `bdi` draws as unfinished, so that bead would be shown without its
    /// text. The tracker is read whole instead.
    #[test]
    fn a_tracker_holding_a_status_bd_counts_as_done_is_read_whole() {
        let shelved = r#"[{"id":"ark-3","title":"paint the hull","status":"shelved",
            "priority":2,"issue_type":"task"}]"#;
        let runner = FakeRunner::default()
            .with(&spelled(UNFINISHED_CALL), "[]")
            .with(&spelled(BRIEF_CALL), shelved)
            .with(&spelled(WISP_CALL), "[]")
            .with(&spelled(TRACKER_CALL), FIXTURE);

        let beads = reading_unfinished_work(&runner).all().unwrap();

        assert_eq!(beads.len(), fixture().len());
    }

    /// A project can pin a bd older than `--brief`, which bd 1.2.0 added.
    #[test]
    fn a_tracker_whose_bd_has_no_brief_listing_is_read_whole() {
        let runner = FakeRunner::default()
            .with(&spelled(UNFINISHED_CALL), "[]")
            .failing(
                &spelled(BRIEF_CALL),
                RunFailure {
                    kind: FailureKind::UnknownFlag,
                    program: "bd".to_string(),
                    detail: "bd does not know a flag bdi uses".to_string(),
                    unreadable: None,
                    ran: None,
                },
            )
            .with(&spelled(WISP_CALL), "[]")
            .with(&spelled(TRACKER_CALL), FIXTURE);

        let beads = reading_unfinished_work(&runner).all().unwrap();

        assert_eq!(beads.len(), fixture().len());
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
            Some(BTreeSet::from(["p-1".to_string(), "p-2".to_string()]))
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
        assert_eq!(tracker.uncommitted(), None, "nothing has been probed");
        tracker.fingerprint();

        assert_eq!(
            tracker.uncommitted(),
            Some(BTreeSet::from(["p-1".to_string()]))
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
            Some(BTreeSet::from(["p-1".to_string()]))
        );
    }

    /// Each of these leaves the tracker to be read in full rather than the
    /// diff to be asked.
    #[test]
    fn a_tracker_the_diff_cannot_speak_for_says_nothing_changed_by_it() {
        let runner = FakeRunner::default().with(
            &spelled(PROBE_CALL),
            &probed(&[("config", "b"), ("issues", "b")]),
        );
        let tracker = opened(&runner);
        assert_eq!(
            tracker.changed_since("c1", "config=b,issues=a"),
            None,
            "nothing has been probed"
        );
        tracker.fingerprint();

        assert_eq!(
            tracker.changed_since("c1", "config=a,issues=a"),
            None,
            "config moved, which can change how every row reads"
        );
        assert_eq!(
            tracker.changed_since("c1' OR 'x", "config=b,issues=a"),
            None,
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

    #[test]
    fn a_diff_that_fails_says_nothing_changed_by_it() {
        let runner = FakeRunner::default()
            .with(&spelled(PROBE_CALL), &probed(&[("issues", "b")]))
            .failing(&spelled(DIFF_CALL), did_not_answer_the_probe());
        let tracker = opened(&runner);
        tracker.fingerprint();

        assert_eq!(tracker.changed_since("c1", "issues=a"), None);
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

    /// bd answers `null` rather than `[]` for a tracker with no open gates.
    #[test]
    fn a_tracker_with_no_open_gates_lists_none() {
        let runner = FakeRunner::default().with(
            &spelled("gate list --limit 0 --json"),
            include_str!("../../tests/fixtures/bd_1.3.0_gate_list_none.json"),
        );

        let got = opened(&runner).listed_gates().unwrap();

        assert!(got.is_empty());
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

    // ---- the one command line passed through --------------------------------

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    fn passed(line: &str) -> anyhow::Result<String> {
        passed_naming(line, None)
    }

    /// `line` passed through where the config names `surface_key` under
    /// `[a2ui]`.
    fn passed_naming(line: &str, surface_key: Option<&str>) -> anyhow::Result<String> {
        passed_through(&project_dir(), &words(line), surface_key).map(|argv| argv.join(" "))
    }

    /// The tracker is named outright and first, and nothing refuses the
    /// write: `--readonly` is what every read carries, and it would veto this.
    #[test]
    fn a_response_is_passed_to_the_projects_tracker_as_written() {
        assert_eq!(
            passed("human respond dun-7 -r yes").expect("a response is passed through"),
            format!("-C {} human respond dun-7 -r yes", project_dir().display())
        );
    }

    #[test]
    fn every_way_bd_takes_a_response_by_flag_or_word_is_passed_through() {
        for line in [
            "human respond dun-7 use OAuth2",
            "human respond dun-7 --response yes",
            "human respond dun-7 --response=yes",
            "human respond dun-7 -ryes",
            "human respond dun-7 -- -C is not a flag here",
        ] {
            assert!(passed(line).is_ok(), "{line:?} was refused");
        }
    }

    #[test]
    fn any_other_bd_command_is_refused() {
        for line in [
            "done dun-7",
            "human",
            "human list",
            "respond dun-7",
            "undefer dun-7",
            "deferred dun-7",
            "comments dun-7",
            "comments list dun-7",
            "comments",
            "claim dun-7",
            "reclaim dun-7",
            "show dun-7",
        ] {
            let refused = passed(line).expect_err(line);

            assert!(
                refused.to_string().contains(
                    "`human respond`, `defer`, `comments add`, `close`, `reopen`, \
                     `human dismiss`, `unclaim` and `update`"
                ),
                "{line:?} got: {refused}"
            );
        }
    }

    /// Every spelling cobra reads a tracker's flag by, including a shorthand
    /// bundled behind another.
    #[test]
    fn a_flag_that_would_pick_another_tracker_is_refused_wherever_it_stands() {
        for line in [
            "human respond dun-7 -C /srv/work/ferry yes",
            "human respond dun-7 yes --db /srv/work/ferry/.beads",
            "human respond dun-7 --db=ferry yes",
            "human respond dun-7 --database ferry yes",
            "human respond dun-7 --directory=/srv/work/ferry yes",
            "human respond dun-7 --global yes",
            "human respond dun-7 -qC /srv/work/ferry yes",
            "human respond dun-7 -r yes --db ferry",
            "human respond dun-7 -r -- --db ferry",
            "--db ferry human respond dun-7 yes",
        ] {
            assert!(passed(line).is_err(), "{line:?} was passed through");
        }
    }

    #[test]
    fn a_flag_that_is_not_the_response_is_refused_and_named() {
        for flag in ["--json", "--stdin", "--file", "-q", "--actor"] {
            let line = format!("human respond dun-7 {flag} x");
            let refused = passed(&line).expect_err(&line);

            assert!(refused.to_string().contains(flag), "got: {refused}");
        }
    }

    /// The value after `-r` is the response whatever it looks like, which is
    /// how cobra reads it too.
    #[test]
    fn a_response_that_looks_like_a_flag_is_still_a_response() {
        assert!(passed("human respond dun-7 -r --global").is_ok());
        assert!(passed("human respond dun-7 --response -C").is_ok());
    }

    #[test]
    fn a_defer_until_a_date_is_passed_to_the_projects_tracker_as_written() {
        assert_eq!(
            passed("defer dun-7 --until 2026-03-20").expect("a defer is passed through"),
            format!(
                "-C {} defer dun-7 --until 2026-03-20",
                project_dir().display()
            )
        );
        assert!(passed("defer dun-7 --until=tomorrow").is_ok());
    }

    #[test]
    fn a_defer_refuses_every_flag_but_the_date_and_names_it() {
        for flag in ["--reason", "--json", "-q", "-u"] {
            let line = format!("defer dun-7 --until tomorrow {flag} x");
            let refused = passed(&line).expect_err(&line);

            assert!(refused.to_string().contains(flag), "got: {refused}");
        }
    }

    #[test]
    fn a_defer_refuses_a_flag_that_would_pick_another_tracker() {
        for line in [
            "defer dun-7 --until tomorrow -C /srv/work/ferry",
            "defer dun-7 --until tomorrow --db=ferry",
            "defer dun-7 --global --until tomorrow",
            "defer -C /srv/work/ferry dun-7",
        ] {
            assert!(passed(line).is_err(), "{line:?} was passed through");
        }
    }

    /// The flag a response is taken by is `human respond`'s alone.
    #[test]
    fn a_defer_refuses_the_response_flag() {
        assert!(passed("defer dun-7 -r yes").is_err());
        assert!(passed("human respond dun-7 --until tomorrow").is_err());
    }

    #[test]
    fn a_comment_is_passed_to_the_projects_tracker_as_written() {
        assert_eq!(
            passed("comments add dun-7 -- thanks, one more thing")
                .expect("a comment is passed through"),
            format!(
                "-C {} comments add dun-7 -- thanks, one more thing",
                project_dir().display()
            )
        );
        assert!(passed("comments add dun-7 thanks").is_ok());
        assert!(passed("comments add dun-7 -- -C is not a flag here").is_ok());
    }

    #[test]
    fn a_comment_takes_no_flag_and_the_refusal_names_it() {
        for flag in ["--file", "-f", "--author", "--json", "-q", "--actor"] {
            let line = format!("comments add dun-7 {flag} x");
            let refused = passed(&line).expect_err(&line);

            assert!(refused.to_string().contains(flag), "got: {refused}");
            assert!(refused.to_string().contains("no flag"), "got: {refused}");
        }
    }

    #[test]
    fn a_comment_refuses_a_flag_that_would_pick_another_tracker() {
        for line in [
            "comments add dun-7 yes -C /srv/work/ferry",
            "comments add dun-7 --db=ferry yes",
            "comments add dun-7 --global yes",
            "comments add -C /srv/work/ferry dun-7 yes",
        ] {
            assert!(passed(line).is_err(), "{line:?} was passed through");
        }
    }

    /// bd's `close` and `update` write to the bead it last touched where none
    /// is named, which need not be the one the caller meant.
    #[test]
    fn a_write_naming_no_bead_is_refused() {
        for asked in [
            &["close"][..],
            &["close", "-r", "done"],
            &["close", ""],
            &["update", "--priority", "1"],
            &["update", "-p1", "--"],
            &["reopen"],
            &["human", "dismiss"],
            &["unclaim", "--if-assignee", "nyarlathotep"],
            &["defer", "--until", "tomorrow"],
            &["human", "respond", "-r", "yes"],
            &["comments", "add", "--", ""],
        ] {
            let asked: Vec<String> = asked.iter().copied().map(String::from).collect();
            let refused = passed_through(&project_dir(), &asked, None).expect_err(&asked.join(" "));

            assert!(
                refused.to_string().contains("naming a bead"),
                "{asked:?} got: {refused}"
            );
        }
    }

    #[test]
    fn a_close_with_a_reason_is_passed_to_the_projects_tracker_as_written() {
        assert_eq!(
            passed("close dun-7 -r done").expect("a close is passed through"),
            format!("-C {} close dun-7 -r done", project_dir().display())
        );
        for line in [
            "close dun-7",
            "close dun-7 --reason done",
            "close dun-7 --reason=done",
            "close dun-7 -rdone",
        ] {
            assert!(passed(line).is_ok(), "{line:?} was refused");
        }
    }

    /// `--force` would close past an open gate or a pinned bead, and the rest
    /// reach beyond the bead being closed.
    #[test]
    fn a_close_refuses_every_flag_but_the_reason_and_names_it() {
        for flag in [
            "--force",
            "-f",
            "--claim-next",
            "--continue",
            "--reason-file",
        ] {
            let line = format!("close dun-7 -r done {flag} x");
            let refused = passed(&line).expect_err(&line);

            assert!(refused.to_string().contains(flag), "got: {refused}");
        }
    }

    #[test]
    fn a_reopen_is_passed_to_the_projects_tracker_and_takes_no_flag() {
        assert_eq!(
            passed("reopen dun-7").expect("a reopen is passed through"),
            format!("-C {} reopen dun-7", project_dir().display())
        );
        let refused = passed("reopen dun-7 -r again").expect_err("a reopen takes no reason");
        assert!(refused.to_string().contains("no flag"), "got: {refused}");
    }

    /// bd takes a dismissal's reason as the words after the bead.
    #[test]
    fn a_dismissal_is_passed_to_the_projects_tracker_and_takes_no_flag() {
        assert_eq!(
            passed("human dismiss dun-7 not needed now").expect("a dismissal is passed through"),
            format!(
                "-C {} human dismiss dun-7 not needed now",
                project_dir().display()
            )
        );
        assert!(passed("human dismiss dun-7 --reason x").is_err());
    }

    #[test]
    fn an_unclaim_naming_the_holder_is_passed_to_the_projects_tracker_as_written() {
        assert_eq!(
            passed("unclaim dun-7 --if-assignee nyarlathotep")
                .expect("an unclaim naming the holder is passed through"),
            format!(
                "-C {} unclaim dun-7 --if-assignee nyarlathotep",
                project_dir().display()
            )
        );
        assert!(passed("unclaim dun-7 --if-assignee=nyarlathotep").is_ok());
    }

    /// Without the holder, bd releases whatever claim the bead holds now,
    /// which may be one taken since the caller looked.
    #[test]
    fn an_unclaim_that_names_no_holder_is_refused() {
        for line in [
            "unclaim dun-7",
            "unclaim dun-7 -- --if-assignee nyarlathotep",
        ] {
            let refused = passed(line).expect_err(line);

            assert!(
                refused.to_string().contains("--if-assignee"),
                "got: {refused}"
            );
        }
    }

    #[test]
    fn an_unclaim_refuses_the_flags_that_release_any_claim() {
        for flag in ["--force", "-r", "--reason"] {
            let line = format!("unclaim dun-7 --if-assignee nyarlathotep {flag} x");
            let refused = passed(&line).expect_err(&line);

            assert!(refused.to_string().contains(flag), "got: {refused}");
        }
    }

    #[test]
    fn a_priority_is_passed_to_the_projects_tracker_as_written() {
        assert_eq!(
            passed("update dun-7 --priority 1").expect("a priority is passed through"),
            format!("-C {} update dun-7 --priority 1", project_dir().display())
        );
        for line in [
            "update dun-7 -p P0",
            "update dun-7 --priority=4",
            "update dun-7 -p2",
        ] {
            assert!(passed(line).is_ok(), "{line:?} was refused");
        }
    }

    #[test]
    fn an_update_without_a_priority_is_refused() {
        let refused = passed("update dun-7").expect_err("an update names a priority");
        assert!(refused.to_string().contains("--priority"), "got: {refused}");
    }

    #[test]
    fn an_update_refuses_every_flag_but_the_priority_and_names_it() {
        for flag in [
            "--title",
            "--status",
            "-s",
            "--assignee",
            "--claim",
            "--add-label",
            "-d",
        ] {
            let line = format!("update dun-7 -p 1 {flag} x");
            let refused = passed(&line).expect_err(&line);

            assert!(refused.to_string().contains(flag), "got: {refused}");
        }
    }

    #[test]
    fn a_close_reopen_dismissal_unclaim_or_priority_refuses_a_flag_picking_another_tracker() {
        for line in [
            "close dun-7 -r done -C /srv/work/ferry",
            "reopen dun-7 --db=ferry",
            "human dismiss dun-7 --global",
            "unclaim dun-7 --if-assignee x --database ferry",
            "update -C /srv/work/ferry dun-7 -p 1",
        ] {
            assert!(passed(line).is_err(), "{line:?} was passed through");
        }
    }

    // ---- the surface-key write ------------------------------------------------

    const SURFACE_KEY: Option<&str> = Some("layout");

    #[test]
    fn the_surface_key_the_config_names_is_set_and_cleared_as_written() {
        for line in [
            r#"update dun-7 --set-metadata layout={"version":"1.0"}"#,
            "update dun-7 --set-metadata=layout=-1",
            "update dun-7 --set-metadata layout=",
            "update dun-7 --unset-metadata layout",
            "update --unset-metadata=layout -- dun-7",
            "update dun-7 -p 1 --set-metadata layout=x",
        ] {
            assert_eq!(
                passed_naming(line, SURFACE_KEY).expect(line),
                format!("-C {} {line}", project_dir().display())
            );
        }
    }

    #[test]
    fn a_metadata_write_to_any_other_key_is_refused_and_names_the_surface_key() {
        for (line, key) in [
            ("update dun-7 --set-metadata agent_pane=w:p1", "agent_pane"),
            ("update dun-7 --set-metadata=layouts=x", "layouts"),
            ("update dun-7 --set-metadata lay=out=x", "`lay`"),
            ("update dun-7 --set-metadata =layout", "``"),
            (
                "update dun-7 --unset-metadata agent_session",
                "agent_session",
            ),
            ("update dun-7 --unset-metadata=layout=x", "layout=x"),
            (
                "update dun-7 --set-metadata layout=x --unset-metadata stage",
                "stage",
            ),
            ("update --unset-metadata -- dun-7", "`--`"),
        ] {
            let refused = passed_naming(line, SURFACE_KEY).expect_err(line);

            assert!(
                refused.to_string().contains(key) && refused.to_string().contains("`layout`"),
                "{line:?} got: {refused}"
            );
        }
    }

    /// bd sets a key only from `key=value`, so a set with no `=` never
    /// reaches it, while `layout=` sets an empty value and does.
    #[test]
    fn a_set_of_the_surface_key_with_no_value_is_refused_as_bd_would() {
        for line in [
            "update dun-7 --set-metadata layout",
            "update dun-7 --set-metadata=layout",
        ] {
            let refused = passed_naming(line, SURFACE_KEY).expect_err(line);

            assert!(
                refused.to_string().contains("`layout=<value>`"),
                "{line:?} got: {refused}"
            );
        }
        assert!(passed_naming("update dun-7 --set-metadata layout=", SURFACE_KEY).is_ok());
    }

    #[test]
    fn with_no_surface_key_configured_every_metadata_write_is_refused_saying_why() {
        for line in [
            "update dun-7 --set-metadata layout=x",
            "update dun-7 --unset-metadata layout",
        ] {
            let refused = passed(line).expect_err(line);

            assert!(
                refused.to_string().contains("[a2ui] surface_key"),
                "{line:?} got: {refused}"
            );
        }
    }

    /// bd's `--metadata` replaces every key at once.
    #[test]
    fn metadata_written_whole_is_refused_whatever_key_is_configured() {
        let refused = passed_naming(r#"update dun-7 --metadata {"layout":"x"}"#, SURFACE_KEY)
            .expect_err("--metadata is refused");

        assert!(refused.to_string().contains("--metadata"), "got: {refused}");
    }

    // ---- the writes the terminal spells --------------------------------------

    const EVERY_WRITE: [Write; 8] = [
        Write::Comment,
        Write::Close,
        Write::Reopen,
        Write::Respond,
        Write::Dismiss,
        Write::Defer,
        Write::Release,
        Write::Priority,
    ];

    /// The terminal goes through `bdi bd`'s own check, so a write it spells
    /// that the check refused would be a key that never writes.
    #[test]
    fn every_write_the_terminal_spells_is_passed_through() {
        for write in EVERY_WRITE {
            let asked = write.asked("dun-7", "nyarlathotep");

            assert!(
                passed_through(&project_dir(), &asked, None).is_ok(),
                "{write:?} spelled {asked:?}"
            );
        }
    }

    /// Words a person typed that start with a dash are still their words,
    /// and never a flag that could pick another tracker.
    #[test]
    fn words_typed_with_a_dash_stay_the_words_of_the_write() {
        assert_eq!(
            Write::Comment.asked("dun-7", "-C /srv/work/ferry"),
            ["comments", "add", "--", "dun-7", "-C /srv/work/ferry"]
        );
        assert_eq!(
            Write::Close.asked("dun-7", "--db ferry"),
            ["close", "--reason=--db ferry", "--", "dun-7"]
        );
        for write in EVERY_WRITE {
            let asked = write.asked("dun-7", "--global");
            let passed = passed_through(&project_dir(), &asked, None).expect("passed through");
            let flags = passed.split(|word| word == "--").next().unwrap_or_default();

            assert!(!flags.contains(&"--global".to_string()), "{passed:?}");
        }
    }

    #[test]
    fn each_write_is_spelled_as_the_bd_command_it_is() {
        for (write, given, spelled) in [
            (
                Write::Respond,
                "use OAuth2",
                "human respond --response=use OAuth2 -- dun-7",
            ),
            (Write::Dismiss, "", "human dismiss -- dun-7"),
            (Write::Defer, "tomorrow", "defer --until=tomorrow -- dun-7"),
            (
                Write::Release,
                "nyarlathotep",
                "unclaim --if-assignee=nyarlathotep -- dun-7",
            ),
            (Write::Priority, "1", "update --priority=1 -- dun-7"),
            (Write::Reopen, "", "reopen -- dun-7"),
        ] {
            assert_eq!(write.asked("dun-7", given).join(" "), spelled);
        }
    }

    /// A close is the one write whose words may be left out: with none typed
    /// it closes with no reason, rather than with an empty one.
    #[test]
    fn a_close_with_nothing_typed_names_no_reason() {
        assert_eq!(Write::Close.asked("dun-7", ""), ["close", "--", "dun-7"]);
    }

    fn arkham() -> Project {
        toml::from_str(&format!(
            "name = \"arkham\"\npath = \"{}\"",
            project_dir().display()
        ))
        .expect("a project")
    }

    fn commenting() -> Vec<String> {
        Write::Comment.asked("ark-1", "one more thing")
    }

    #[test]
    fn a_write_bd_takes_is_told_to_the_watcher_by_its_project() {
        let (watcher, heard) = crate::collect::changes::testing::a_watcher_hearing("write-told");

        let ran = make(
            &FakeRunner::default(),
            &arkham(),
            &commenting(),
            None,
            None,
            Some(&watcher),
            |argv, _| Ok(argv.join(" ")),
            |_| true,
        )
        .expect("the write is made");

        assert_eq!(heard.try_recv(), Ok("written arkham".to_string()));
        assert!(
            ran.ends_with("comments add -- ark-1 one more thing"),
            "{ran}"
        );
    }

    /// bd answering with a failure and bd never answering at all are both a
    /// write that was not made.
    #[test]
    fn a_write_bd_refuses_tells_the_watcher_nothing() {
        let (watcher, heard) = crate::collect::changes::testing::a_watcher_hearing("write-refused");

        let exited = make(
            &FakeRunner::default(),
            &arkham(),
            &commenting(),
            None,
            None,
            Some(&watcher),
            |_, _| Ok(1),
            |exited| *exited == 0,
        );
        let unrun = make(
            &FakeRunner::default(),
            &arkham(),
            &commenting(),
            None,
            None,
            Some(&watcher),
            |_, _| -> anyhow::Result<()> { anyhow::bail!("bd is not on the path") },
            |_| true,
        );

        assert_eq!(exited.ok(), Some(1));
        assert!(unrun.is_err());
        assert_eq!(heard.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty));
    }

    #[test]
    fn a_write_with_no_watcher_answering_is_made_as_ever() {
        let nobody = crate::collect::changes::testing::socket_temp_dir()
            .join(format!("bdi-write-unwatched-{}.sock", std::process::id()));

        for watcher in [Some(nobody.as_path()), None] {
            let made = make(
                &FakeRunner::default(),
                &arkham(),
                &commenting(),
                None,
                None,
                watcher,
                |_, _| Ok("✓"),
                |_| true,
            );

            assert_eq!(made.ok(), Some("✓"), "{watcher:?}");
        }
    }

    /// A watcher that has wedged holds a write up for no longer than it
    /// holds up a run asking whether it is there, and not for as long as a
    /// view waits before calling it wedged.
    #[test]
    fn a_write_told_to_a_wedged_watcher_is_made_within_seconds() {
        let (wedged, _held) = crate::collect::changes::testing::a_watcher_wedged("write-wedged");
        let started = std::time::Instant::now();

        let made = make(
            &FakeRunner::default(),
            &arkham(),
            &commenting(),
            None,
            None,
            Some(&wedged),
            |_, _| Ok("✓"),
            |_| true,
        );

        assert_eq!(made.ok(), Some("✓"));
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }
}
