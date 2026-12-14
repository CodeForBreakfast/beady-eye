//! What `bdi watch` holds of every project, and the seam what it holds comes
//! across.
//!
//! A change source finds out what each tracker holds, by whatever means it
//! has, and says so one project at a time. The watcher keeps what it is told
//! and never asks which source told it, so a source can be replaced without
//! anything that watches or delivers changing.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufWriter, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::collect::changes::{self, Heard, Reported};
use crate::config::Reach;
use crate::model::snapshot::TrackerFailure;
use crate::model::types::Bead;

use super::watching::{self, Asked, Events, Interest, Refusal, Watch, ALIVE_LINE};

/// One bead as the watcher holds it: the bead its tracker's row was read
/// into, and the readiness `bdi --beads` gives it.
///
/// The readiness sits beside the row rather than in it, so nothing `bdi` adds
/// can be taken for a field of bd's or collide with one a later bd adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Held {
    /// The bead as its project's read holds it, whose row is passed on as bd
    /// printed it, so a field `bdi` never reads still reaches a consumer.
    pub bead: Arc<Bead>,
    pub ready: bool,
    /// Every bead read as unfinished that blocks this one, in its own project
    /// or another.
    pub blocked_by: Vec<String>,
    /// What bd itself says, from this one tracker. A consumer reading some
    /// projects through the watcher and the rest itself builds its trees
    /// from these, as it would from reads of its own.
    pub bd: BeadReadiness,
}

/// Whether one bead is ready, and the beads blocking it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BeadReadiness {
    pub ready: bool,
    pub blocked_by: Vec<String>,
}

/// What a change source says of one project.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub project: String,
    pub said: Said,
    /// What the source read of the project's events journal for this
    /// answer, where it read it.
    pub journal: Option<Journal>,
}

/// One read of a project's events journal.
#[derive(Debug, Clone, PartialEq)]
pub enum Journal {
    /// bd's event records since the source last read the journal, oldest
    /// first, each as bd printed it, and the `seq` the journal had reached
    /// when it was read, which the beads read after it are at least as new as.
    Read {
        records: Vec<serde_json::Value>,
        seq: u64,
    },
    /// The journal would not answer.
    Unreadable(TrackerFailure),
}

/// How current a project is, and the beads it holds where they were read.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// Every bead the tracker holds, wisps among them, keyed by id, as of
    /// `at`.
    Read {
        at: DateTime<Utc>,
        beads: BTreeMap<String, Held>,
    },
    /// A producer covering the project says nothing has moved as of `at`, so
    /// the beads held already stand.
    Vouched { at: DateTime<Utc> },
    /// A read begun at `at` found nothing had moved since the beads held were
    /// read, so they stand.
    Unmoved { at: DateTime<Utc> },
    /// The attempt to reach the tracker begun at `at` failed. The beads held
    /// already stand as the last known, and as old as when they were last
    /// vouched for.
    Unreachable {
        at: DateTime<Utc>,
        failure: TrackerFailure,
    },
    /// Nothing has vouched for the project for `[changes]
    /// covered_for_seconds`, and nothing polls it. The beads held already
    /// stand as the last known until a read or a vouch comes.
    Lapsed,
}

impl Said {
    /// Print each finished bead read without its free text, so that it is
    /// sent briefly without a parse.
    fn print_finished_briefly(&self) {
        if let Said::Read { beads, .. } = self {
            for held in beads.values().filter(|held| held.bead.status.is_finished()) {
                held.bead.row.brief();
            }
        }
    }
}

/// Where the watcher's answers come from.
pub trait ChangeSource: Send {
    /// Hand `told` each thing the source says of a project as soon as it is
    /// said, and return once the source has stopped.
    fn tell(&mut self, told: &mut dyn FnMut(Answer));
}

/// One project as the watcher holds it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Standing {
    /// Nothing until the source has read the project, which is not the same
    /// as a project holding no beads.
    pub beads: Option<BTreeMap<String, Held>>,
    /// The instant the source last vouched for the beads, by reading them or
    /// by saying nothing had moved.
    pub as_of: Option<DateTime<Utc>>,
    /// When the source began the read that `beads` came from. A vouch does
    /// not move it, because a producer's report of a change can be vouched
    /// for before the read it asked for has finished.
    pub read_at: Option<DateTime<Utc>>,
    /// When the source began the latest read that came back, whether it
    /// replaced the beads or found nothing had moved.
    pub looked_at: Option<DateTime<Utc>>,
    /// When `bdi` last said it had written to the project. Until a read
    /// begun since then comes back, no watch is told how current the project
    /// is, so none closes its answer on the beads as they were before the
    /// write.
    pub written_at: Option<DateTime<Utc>>,
    /// Why the last attempt to reach the tracker failed, where it did.
    pub unreachable: Option<TrackerFailure>,
    /// Whether the project has lapsed since it was last vouched for.
    pub lapsed: bool,
    /// How the watcher's config reaches the tracker.
    pub reach: Reach,
    /// Whether the project's event records are sent.
    pub events: Events,
    /// The `seq` of the project's journal that `beads` are at least as new
    /// as, where the journal has been read.
    pub seq: Option<u64>,
}

impl Standing {
    /// The lines that bring `interest` up to what this project holds, ending
    /// with how current that is. None until there is something to say: a
    /// project neither read nor found unreachable has a watch wait rather
    /// than be told it is empty.
    ///
    /// Every interest is caught up whenever the beads are replaced, so one
    /// whose beads have not been replaced since has only what widened it
    /// since, and its named beads still undecided, to catch up on.
    fn told(&self, project: &str, interest: &mut Interest, replaced: bool) -> Option<Vec<String>> {
        let as_of = self.read_at.unwrap_or(DateTime::<Utc>::MIN_UTC);
        let mut lines = match &self.beads {
            Some(beads) if replaced => interest.catch_up_as_of(project, beads, as_of),
            Some(beads) => interest.catch_up_widened_as_of(project, beads, as_of),
            None if self.unreachable.is_some() => Vec::new(),
            None => return None,
        };
        if self.awaits_its_write() {
            return Some(lines);
        }
        lines.push(watching::freshness_line(
            project,
            &self.reach,
            self.as_of,
            self.unreachable.as_ref(),
            self.lapsed,
            &self.events,
            self.seq,
            interest.watches_all(),
        ));
        Some(lines)
    }

    /// Whether a write `bdi` made is newer than the latest read that came
    /// back.
    fn awaits_its_write(&self) -> bool {
        self.written_at > self.looked_at
    }
}

/// Every project's beads as last read, how current each is, and who is
/// watching them.
#[derive(Debug, Default)]
pub struct Hold {
    projects: BTreeMap<String, Standing>,
    consumers: BTreeMap<u64, Consumer>,
    next_consumer: u64,
}

/// One connection watching beads.
#[derive(Debug)]
struct Consumer {
    /// Where its lines go, a batch at a time, to be written by the
    /// connection's own thread.
    telling: Telling,
    /// The connection, to hang up on where it falls behind.
    connection: Arc<UnixStream>,
    interests: BTreeMap<String, Interest>,
    /// The agent sessions this connection's watches on single beads named, by
    /// the bead's project and id.
    agent_sessions: BTreeMap<(String, String), BTreeSet<String>>,
}

impl Consumer {
    /// Send `lines`, or hang up where the connection is too far behind to
    /// take them. False where it is gone.
    fn tells(&self, lines: Vec<String>) -> bool {
        let sent = self.telling.try_tell(lines);
        if !sent {
            let _ = self.connection.shutdown(Shutdown::Both);
        }
        sent
    }
}

/// Where a connection's batches go to be written by its own thread, and how
/// many of them wait there.
#[derive(Debug, Clone)]
pub struct Telling {
    sender: SyncSender<Vec<String>>,
    backlog: Arc<Backlog>,
}

impl Telling {
    /// Somewhere to send batches with room for `room` of them waiting, and
    /// where they are taken from.
    fn with_room_for(room: usize) -> (Self, Receiver<Vec<String>>) {
        let (sender, told) = mpsc::sync_channel(room);
        let telling = Self {
            sender,
            backlog: Arc::default(),
        };
        (telling, told)
    }

    /// Send `lines` where there is room. False where there is none, or the
    /// connection is gone.
    fn try_tell(&self, lines: Vec<String>) -> bool {
        self.backlog.adds();
        let sent = self.sender.try_send(lines).is_ok();
        if !sent {
            self.backlog.takes();
        }
        sent
    }

    /// Send `lines`, waiting for room. False where the connection is gone.
    fn tell(&self, lines: Vec<String>) -> bool {
        self.backlog.adds();
        let sent = self.sender.send(lines).is_ok();
        if !sent {
            self.backlog.takes();
        }
        sent
    }
}

/// How many batches wait to be written to one connection, so that the
/// connection's own lines can wait for room rather than overrun it.
#[derive(Debug, Default)]
struct Backlog {
    waiting: Mutex<Waiting>,
    taken: Condvar,
}

#[derive(Debug, Default)]
struct Waiting {
    batches: usize,
    gone: bool,
}

impl Backlog {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn adds(&self) {
        self.waiting().batches += 1;
    }

    fn takes(&self) {
        self.waiting().batches -= 1;
        self.taken.notify_all();
    }

    /// The connection is gone, so nothing waits for it to take a batch.
    fn goes(&self) {
        self.waiting().gone = true;
        self.taken.notify_all();
    }

    /// Wait until fewer than `room` batches wait, or the connection is gone.
    /// False where that took longer than `stopped_reading_after`.
    fn waits_below(&self, room: usize, stopped_reading_after: Duration) -> bool {
        let waiting = self.waiting();
        let (waiting, waited) = self
            .taken
            .wait_timeout_while(waiting, stopped_reading_after, |waiting| {
                !waiting.gone && waiting.batches >= room
            })
            .unwrap_or_else(PoisonError::into_inner);
        drop(waiting);
        !waited.timed_out()
    }
}

impl Hold {
    /// Holding nothing yet of each of `projects`, which are the projects a
    /// consumer may watch, each with how its tracker is reached and whether
    /// its config claims an events journal.
    pub fn reading<I: IntoIterator<Item = (String, Reach, bool)>>(projects: I) -> Self {
        Self {
            projects: projects
                .into_iter()
                .map(|(project, reach, journal)| {
                    let standing = Standing {
                        reach,
                        events: if journal { Events::Ok } else { Events::Off },
                        ..Standing::default()
                    };
                    (project, standing)
                })
                .collect(),
            ..Self::default()
        }
    }

    /// Take what a source said of one project, and tell everyone watching it.
    #[cfg(test)]
    pub fn take(&mut self, answer: Answer) {
        self.taking(answer, &mut |_, _| {});
    }

    /// As [`take`](Self::take), handing `reached` the project first where
    /// its tracker stopped answering, failed another way, or answered again,
    /// with how it now fails. `reached` is called with the hold locked, so it
    /// must not wait on anything.
    fn taking(&mut self, answer: Answer, reached: &mut dyn FnMut(&str, Option<&TrackerFailure>)) {
        let standing = self.projects.entry(answer.project.clone()).or_default();
        let was = standing.unreachable.clone();
        let replaced = matches!(answer.said, Said::Read { .. });
        match answer.said {
            Said::Read { at, beads } => {
                standing.beads = Some(beads);
                standing.as_of = standing.as_of.max(Some(at));
                standing.read_at = Some(at);
                standing.looked_at = standing.looked_at.max(Some(at));
                standing.unreachable = None;
                standing.lapsed = false;
            }
            Said::Vouched { at } => {
                standing.as_of = standing.as_of.max(Some(at));
                standing.lapsed = false;
            }
            Said::Unmoved { at } => {
                standing.as_of = standing.as_of.max(Some(at));
                standing.looked_at = standing.looked_at.max(Some(at));
                standing.lapsed = false;
            }
            Said::Unreachable { at, failure } => {
                standing.unreachable = Some(failure);
                if standing.written_at <= Some(at) {
                    standing.written_at = None;
                }
            }
            Said::Lapsed => standing.lapsed = true,
        }
        let fails_as_it_did = match (&standing.unreachable, &was) {
            (Some(failure), Some(failed)) => failure.fails_as(failed),
            (now, then) => now.is_none() && then.is_none(),
        };
        if !fails_as_it_did {
            reached(&answer.project, standing.unreachable.as_ref());
        }
        let records = match answer.journal {
            Some(Journal::Read { records, seq }) => {
                standing.events = Events::Ok;
                standing.seq = Some(seq);
                records
            }
            Some(Journal::Unreadable(failure)) => {
                standing.events = Events::Unreadable(failure);
                Vec::new()
            }
            None => Vec::new(),
        };

        let project = answer.project;
        let mut behind = Vec::new();
        for (&id, consumer) in &mut self.consumers {
            let Some(interest) = consumer.interests.get_mut(&project) else {
                continue;
            };
            let mut lines: Vec<String> = records
                .iter()
                .filter(|record| {
                    record["issue_id"]
                        .as_str()
                        .is_some_and(|id| interest.covers(id))
                })
                .map(|record| watching::event_line(&project, record))
                .collect();
            let Some(told) = standing.told(&project, interest, replaced) else {
                continue;
            };
            lines.extend(told);
            if !lines.is_empty() && !consumer.tells(lines) {
                behind.push(id);
            }
        }
        self.hang_up(behind);
    }

    /// `bdi` said at `at` that it had written to `project`, so no watch is
    /// told how current the project is until a read begun since comes back.
    pub fn written(&mut self, project: &str, at: DateTime<Utc>) {
        if let Some(standing) = self.projects.get_mut(project) {
            standing.written_at = standing.written_at.max(Some(at));
        }
    }

    /// A connection that will watch beads, sent its lines on `telling`.
    pub fn connect(&mut self, telling: Telling, connection: Arc<UnixStream>) -> u64 {
        let id = self.next_consumer;
        self.next_consumer += 1;
        let consumer = Consumer {
            telling,
            connection,
            interests: BTreeMap::new(),
            agent_sessions: BTreeMap::new(),
        };
        self.consumers.insert(id, consumer);
        id
    }

    /// Have `consumer` watch what `watch` names, and send it what it was not
    /// already sent of that.
    pub fn watch(
        &mut self,
        consumer: u64,
        watch: &Watch,
        at: DateTime<Utc>,
    ) -> Result<(), Refusal> {
        let projects: Vec<&String> = match watch {
            Watch::Everything => self.projects.keys().collect(),
            Watch::Project { project, .. } | Watch::Bead { project, .. } => {
                let (project, _) = self
                    .projects
                    .get_key_value(project)
                    .ok_or(Refusal::UnknownProject)?;
                vec![project]
            }
        };
        let projects: Vec<String> = projects.into_iter().cloned().collect();
        let newly_watching = match watch {
            Watch::Bead {
                project,
                id,
                agent_session: Some(agent_session),
            } => (!self
                .agent_sessions_watching(project, id)
                .contains(agent_session))
            .then_some((project, id, agent_session)),
            _ => None,
        };
        if let (
            Some(connection),
            Watch::Bead {
                project,
                id,
                agent_session: Some(agent_session),
            },
        ) = (self.consumers.get_mut(&consumer), watch)
        {
            let bead = (project.clone(), id.clone());
            connection
                .agent_sessions
                .entry(bead)
                .or_default()
                .insert(agent_session.clone());
        }
        let watched: Vec<(String, BTreeMap<String, BTreeSet<String>>)> = projects
            .into_iter()
            .map(|project| {
                let watched = self.agent_sessions_in(&project);
                (project, watched)
            })
            .collect();
        let Some(connection) = self.consumers.get_mut(&consumer) else {
            return Ok(());
        };

        let mut lines = Vec::new();
        for (project, watched) in watched {
            let interest = connection.interests.entry(project.clone()).or_default();
            interest.widen(watch, at);
            if interest.watches_all() {
                lines.extend(watched.iter().map(|(id, agent_sessions)| {
                    watching::watching_line(&project, id, agent_sessions)
                }));
            }
            lines.extend(
                self.projects[&project]
                    .told(&project, interest, false)
                    .into_iter()
                    .flatten(),
            );
        }
        if !lines.is_empty() && !connection.tells(lines) {
            if let Some((project, id, agent_session)) = newly_watching {
                let bead = (project.clone(), id.clone());
                if let Some(agent_sessions) = connection.agent_sessions.get_mut(&bead) {
                    agent_sessions.remove(agent_session);
                }
            }
            self.hang_up(vec![consumer]);
            return Ok(());
        }

        if let Some((project, id, _)) = newly_watching {
            let behind = self.tell_views_who_watches(project, id, Some(consumer));
            self.hang_up(behind);
        }
        Ok(())
    }

    /// Have `consumer` stop watching bead `id` of `project` by name. A
    /// whole-project watch on the connection still covers it, and a view is
    /// told where an agent session the connection named stops watching it.
    pub fn unwatch(&mut self, consumer: u64, project: &str, id: &str) -> Result<(), Refusal> {
        if !self.projects.contains_key(project) {
            return Err(Refusal::UnknownProject);
        }
        let Some(connection) = self.consumers.get_mut(&consumer) else {
            return Ok(());
        };
        if let Some(interest) = connection.interests.get_mut(project) {
            interest.narrow(id);
            if !interest.watches_anything() {
                connection.interests.remove(project);
            }
        }
        let bead = (project.to_string(), id.to_string());
        let Some(agent_sessions) = connection.agent_sessions.remove(&bead) else {
            return Ok(());
        };
        if !agent_sessions.is_subset(&self.agent_sessions_watching(project, id)) {
            let behind = self.tell_views_who_watches(project, id, None);
            self.hang_up(behind);
        }
        Ok(())
    }

    /// Stop telling a connection that has gone.
    pub fn forget(&mut self, consumer: u64) {
        self.hang_up(vec![consumer]);
    }

    /// Stop telling each of `consumers`, and tell every view of each bead
    /// that an agent session no longer watches because of it.
    fn hang_up(&mut self, mut consumers: Vec<u64>) {
        while let Some(consumer) = consumers.pop() {
            let Some(gone) = self.consumers.remove(&consumer) else {
                continue;
            };
            for ((project, id), agent_sessions) in gone.agent_sessions {
                if !agent_sessions.is_subset(&self.agent_sessions_watching(&project, &id)) {
                    consumers.extend(self.tell_views_who_watches(&project, &id, None));
                }
            }
        }
    }

    /// Every bead in `project` that an agent session is watching, with those
    /// agent sessions.
    fn agent_sessions_in(&self, project: &str) -> BTreeMap<String, BTreeSet<String>> {
        let mut watched: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for consumer in self.consumers.values() {
            for ((of, id), agent_sessions) in &consumer.agent_sessions {
                if of == project {
                    watched
                        .entry(id.clone())
                        .or_default()
                        .extend(agent_sessions.iter().cloned());
                }
            }
        }
        watched
    }

    fn agent_sessions_watching(&self, project: &str, id: &str) -> BTreeSet<String> {
        self.agent_sessions_in(project)
            .remove(id)
            .unwrap_or_default()
    }

    /// Tell every view watching all of `project` which agent sessions now watch
    /// bead `id`, but `told_already`, and hand back the connections too far
    /// behind to be told.
    fn tell_views_who_watches(
        &self,
        project: &str,
        id: &str,
        told_already: Option<u64>,
    ) -> Vec<u64> {
        let line = watching::watching_line(project, id, &self.agent_sessions_watching(project, id));
        let mut behind = Vec::new();
        let others = self
            .consumers
            .iter()
            .filter(|(consumer, _)| Some(**consumer) != told_already);
        for (&consumer, view) in others {
            let watches_all = view
                .interests
                .get(project)
                .is_some_and(Interest::watches_all);
            if watches_all && !view.tells(vec![line.clone()]) {
                behind.push(consumer);
            }
        }
        behind
    }

    /// Whether a connected line watches `project` asking for its finished
    /// beads briefly.
    fn watches_briefly(&self, project: &str) -> bool {
        self.consumers.values().any(|consumer| {
            consumer
                .interests
                .get(project)
                .is_some_and(Interest::sends_finished_briefly)
        })
    }

    /// The finished beads held of `project`.
    fn finished(&self, project: &str) -> Vec<Arc<Bead>> {
        self.projects
            .get(project)
            .and_then(|standing| standing.beads.as_ref())
            .into_iter()
            .flat_map(BTreeMap::values)
            .filter(|held| held.bead.status.is_finished())
            .map(|held| Arc::clone(&held.bead))
            .collect()
    }

    /// What the watcher holds of `project`, where a source has said anything
    /// of it.
    #[cfg(test)]
    pub fn of(&self, project: &str) -> Option<&Standing> {
        self.projects.get(project)
    }
}

/// Print without their free text the finished beads `watch` will be sent
/// briefly, before the hold is locked to send them, so that no other watch
/// waits on it.
fn print_before_watching(hold: &Mutex<Hold>, watch: &Watch) {
    if let Watch::Project {
        project,
        brief: true,
        ..
    } = watch
    {
        let finished = locked(hold).finished(project);
        for bead in finished {
            bead.row.brief();
        }
    }
}

fn locked(hold: &Mutex<Hold>) -> MutexGuard<'_, Hold> {
    hold.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Hold everything `source` says until it stops, and hand `reached` each
/// project whose tracker stops answering, fails another way, or answers
/// again, with how it now fails. `reached` runs with the hold locked, so it
/// must not wait on anything.
pub fn hold(
    source: &mut dyn ChangeSource,
    into: &Mutex<Hold>,
    reached: &mut dyn FnMut(&str, Option<&TrackerFailure>),
) {
    source.tell(&mut |answer| {
        // Printed before the hold is locked, so that no watch waits on it.
        if locked(into).watches_briefly(&answer.project) {
            answer.said.print_finished_briefly();
        }
        locked(into).taking(answer, reached);
        give_back_freed_memory();
    });
}

/// Return the memory the last read and the last consumers' lines freed.
///
/// glibc keeps freed memory for reuse rather than returning it, and a read
/// and a consumer's catch-up each free tens of megabytes among rows the
/// watcher holds for good. Without this the resident set ratchets up with
/// every consumer served, to several times what the watcher holds.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn give_back_freed_memory() {
    // SAFETY: `malloc_trim` takes no pointer and only releases memory that
    // nothing holds.
    unsafe { libc::malloc_trim(0) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn give_back_freed_memory() {}

/// Have every thread of the watcher allocate from one arena.
///
/// glibc gives each thread that allocates an arena of its own, and what a
/// thread frees stays in its arena for that thread to reuse. A read and a
/// catch-up each free tens of megabytes on threads that then sit idle, so
/// every arena keeps its own share resident and the watcher holds about
/// twice what it uses. An arena once made is kept, so this comes before the
/// watcher starts any thread.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn allocate_from_one_arena() {
    // SAFETY: `mallopt` takes no pointer, and `M_ARENA_MAX` only limits the
    // arenas made from here on.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn allocate_from_one_arena() {}

/// Raise this process's soft open-files limit as far as it may go. Every
/// connection costs the watcher a descriptor or more, and a host may start it
/// with a few hundred, as launchd does.
pub fn raise_the_open_files_limit() -> io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` writes only the struct it is handed.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    limit.rlim_cur = limit.rlim_cur.max(highest_soft_limit(limit.rlim_max));
    // SAFETY: `setrlimit` only reads the struct it is handed.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A macOS hard limit may be unlimited, which some releases refuse as a soft
/// limit. The kernel holds no process to more than `kern.maxfilesperproc`.
#[cfg(target_os = "macos")]
fn highest_soft_limit(hard: libc::rlim_t) -> libc::rlim_t {
    let mut per_process: libc::c_int = 0;
    let mut size = std::mem::size_of_val(&per_process);
    // SAFETY: the name ends in a nul, and `size` is the size of what
    // `sysctlbyname` is given to write.
    let read = unsafe {
        libc::sysctlbyname(
            c"kern.maxfilesperproc".as_ptr(),
            std::ptr::from_mut(&mut per_process).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    match libc::rlim_t::try_from(per_process) {
        Ok(per_process) if read == 0 => hard.min(per_process),
        _ => hard,
    }
}

#[cfg(not(target_os = "macos"))]
fn highest_soft_limit(hard: libc::rlim_t) -> libc::rlim_t {
    hard
}

/// How many answers a connection may fall behind by before it is hung up
/// on. A consumer that reconnects is sent the beads as they then stand, so
/// hanging up loses it nothing, where queueing for it without end would cost
/// the watcher memory for as long as it does not read.
const FALLING_BEHIND: usize = 64;

/// How many batches may wait for a connection before the watcher reads its
/// next line. A consumer reconnecting sends every watch it carries at once,
/// and each is answered, so the watcher stops reading until it has room
/// rather than fall behind on the answers. It is less than `FALLING_BEHIND`
/// to leave room for the changes sent meanwhile.
const ANSWERING_AHEAD: usize = FALLING_BEHIND / 2;

/// How often every connection is told the watcher is alive, whatever else
/// it has been sent.
pub const ALIVE_EVERY: Duration = Duration::from_secs(20);

/// How long a connection's answers may go without room before it is hung up
/// on as one that has stopped reading. A consumer that writes every line
/// before it reads any would otherwise hold the threads serving it for good.
const STOPPED_READING_AFTER: Duration = Duration::from_secs(30);

/// Serve one connection to the watcher's socket until it goes away: its
/// watch lines go to `hold`, and every other line is a producer's.
///
/// Reading, writing and hanging up share the one descriptor the connection
/// was taken on, so a watcher with a single descriptor free can serve it.
pub fn serve(
    connection: UnixStream,
    hold: &Mutex<Hold>,
    reported: &Reported,
    changed: &Sender<Heard>,
) {
    serve_until_it_stops_reading(connection, hold, reported, changed, STOPPED_READING_AFTER);
}

fn serve_until_it_stops_reading(
    connection: UnixStream,
    hold: &Mutex<Hold>,
    reported: &Reported,
    changed: &Sender<Heard>,
    stopped_reading_after: Duration,
) {
    let connection = Arc::new(connection);
    let (telling, told) = Telling::with_room_for(FALLING_BEHIND);
    let backlog = Arc::clone(&telling.backlog);
    let writing = Arc::clone(&connection);
    thread::spawn(move || tell(&writing, &told, &backlog, ALIVE_EVERY));
    let consumer = locked(hold).connect(telling.clone(), Arc::clone(&connection));

    changes::each_line(&*connection, |message| {
        if !telling
            .backlog
            .waits_below(ANSWERING_AHEAD, stopped_reading_after)
        {
            let _ = connection.shutdown(Shutdown::Both);
            return false;
        }
        let answer = match message.map(|line| (line, watching::asked(line))) {
            Some((line, Some(asked))) => asked
                .and_then(|asked| match asked {
                    Asked::Watch(watch) => {
                        print_before_watching(hold, &watch);
                        locked(hold).watch(consumer, &watch, Utc::now())
                    }
                    Asked::Unwatch { project, id } => locked(hold).unwatch(consumer, &project, &id),
                })
                .err()
                .map(|refusal| watching::refused_line(line, refusal)),
            _ => {
                let told_at = Utc::now();
                // Held while the source is told, so the read a write asks
                // for cannot come back before the write is recorded.
                let mut held = locked(hold);
                let Some(answer) = changes::answered(message, reported, changed) else {
                    return false;
                };
                if let changes::Answer::Watched(Heard::Written(project)) = &answer {
                    held.written(project, told_at);
                }
                Some(answer.to_string())
            }
        };
        answer.is_none_or(|answer| telling.tell(vec![answer]))
    });
    locked(hold).forget(consumer);
}

/// Write each batch of lines `told` hands over to `to`, and an alive line
/// every `alive_every`, until nothing is left to hand any over or `to` will
/// not take them.
fn tell(to: &UnixStream, told: &Receiver<Vec<String>>, backlog: &Backlog, alive_every: Duration) {
    write_until_gone(to, told, backlog, alive_every);
    backlog.goes();
}

fn write_until_gone(
    to: &UnixStream,
    told: &Receiver<Vec<String>>,
    backlog: &Backlog,
    alive_every: Duration,
) {
    let mut to = BufWriter::new(to);
    let mut alive_at = Instant::now() + alive_every;
    loop {
        let now = Instant::now();
        let lines = if now >= alive_at {
            alive_at += alive_every;
            vec![ALIVE_LINE.to_string()]
        } else {
            match told.recv_timeout(alive_at - now) {
                Ok(lines) => {
                    backlog.takes();
                    lines
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        let written = lines
            .iter()
            .try_for_each(|line| writeln!(to, "{line}"))
            .and_then(|()| to.flush());
        if written.is_err() {
            let _ = to.get_ref().shutdown(Shutdown::Both);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::fixtures::now;

    fn a_bead() -> Held {
        let beads = crate::collect::bd::parse_shared_beads(
            r#"[{"id":"dun-1","title":"re-point the dish","status":"open"}]"#,
        )
        .expect("the row reads");
        Held {
            bead: Arc::clone(&beads[0]),
            ready: true,
            blocked_by: Vec::new(),
            bd: BeadReadiness {
                ready: true,
                blocked_by: Vec::new(),
            },
        }
    }

    fn read(project: &str, at: DateTime<Utc>, ids: &[&str]) -> Answer {
        said(
            project,
            Said::Read {
                at,
                beads: ids.iter().map(|id| (id.to_string(), a_bead())).collect(),
            },
        )
    }

    fn said(project: &str, said: Said) -> Answer {
        Answer {
            project: project.to_string(),
            said,
            journal: None,
        }
    }

    fn later(seconds: i64) -> DateTime<Utc> {
        now() + chrono::TimeDelta::seconds(seconds)
    }

    fn ids(standing: &Standing) -> Option<Vec<&str>> {
        standing
            .beads
            .as_ref()
            .map(|beads| beads.keys().map(String::as_str).collect())
    }

    #[test]
    fn a_project_nothing_has_been_said_of_is_not_held() {
        assert_eq!(Hold::default().of("dunwich"), None);
    }

    /// A read replaces every bead, so a bead the tracker no longer holds is
    /// no longer held either.
    #[test]
    fn a_read_replaces_what_was_held() {
        let mut hold = Hold::default();
        hold.take(read("dunwich", now(), &["dun-1", "dun-2"]));

        hold.take(read("dunwich", later(30), &["dun-1"]));

        let standing = hold.of("dunwich").expect("dunwich was read");
        assert_eq!(ids(standing), Some(vec!["dun-1"]));
        assert_eq!(standing.as_of, Some(later(30)));
    }

    #[test]
    fn a_project_vouched_for_keeps_its_beads_and_is_current_as_of_then() {
        let mut hold = Hold::default();
        hold.take(read("dunwich", now(), &["dun-1"]));

        hold.take(said("dunwich", Said::Vouched { at: later(10) }));

        let standing = hold.of("dunwich").expect("dunwich was read");
        assert_eq!(ids(standing), Some(vec!["dun-1"]));
        assert_eq!(standing.as_of, Some(later(10)));
    }

    /// A read made before the last word vouching for the project, handed
    /// over again because another project was read, brings the beads up to
    /// date and leaves the project as current as that word made it.
    #[test]
    fn a_project_is_never_less_current_than_the_last_word_vouching_for_it() {
        let mut hold = Hold::default();
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.take(said("dunwich", Said::Vouched { at: later(10) }));

        hold.take(read("dunwich", now(), &["dun-1", "dun-2"]));

        let standing = hold.of("dunwich").expect("dunwich was read");
        assert_eq!(ids(standing), Some(vec!["dun-1", "dun-2"]));
        assert_eq!(standing.as_of, Some(later(10)));
    }

    /// The beads stand as the last known, and how old they are is still the
    /// age of the read that brought them.
    #[test]
    fn a_tracker_that_cannot_be_reached_leaves_the_last_known_beads_and_their_age() {
        let mut hold = Hold::default();
        hold.take(read("dunwich", now(), &["dun-1"]));

        hold.take(said(
            "dunwich",
            Said::Unreachable {
                at: later(30),
                failure: TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            },
        ));

        let standing = hold.of("dunwich").expect("dunwich was read");
        assert_eq!(ids(standing), Some(vec!["dun-1"]));
        assert_eq!(standing.as_of, Some(now()));
        assert_eq!(
            standing.unreachable,
            Some(TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            })
        );
    }

    /// A source that says each of `answers` in turn, then stops.
    struct Saying(std::vec::IntoIter<Answer>);

    impl ChangeSource for Saying {
        fn tell(&mut self, told: &mut dyn FnMut(Answer)) {
            self.0.by_ref().for_each(told);
        }
    }

    /// The watcher's log is told each time a tracker is lost, fails another
    /// way, or comes back, and not each time it fails the same way again,
    /// which a polled tracker does on every poll, from whichever read failed
    /// first and in words that can name the moment.
    #[test]
    fn a_tracker_is_said_to_be_reached_differently_only_when_it_is() {
        let unplaced = crate::model::types::testing::an_unplaced();
        let unplaced_again = TrackerFailure::Unavailable {
            command: Some("--readonly query --json".to_string()),
            said: Some("Error: the ledger is sealed at 12:00:20".to_string()),
            unanswered: false,
        };
        let unreachable = |at, failure: &TrackerFailure| {
            said(
                "dunwich",
                Said::Unreachable {
                    at,
                    failure: failure.clone(),
                },
            )
        };
        let mut source = Saying(
            vec![
                read("dunwich", now(), &["dun-1"]),
                unreachable(later(10), &unplaced),
                unreachable(later(20), &unplaced_again),
                unreachable(later(30), &TrackerFailure::Auth { command: None }),
                read("dunwich", later(40), &["dun-1"]),
                read("dunwich", later(50), &["dun-1"]),
            ]
            .into_iter(),
        );
        let mut reached = Vec::new();

        hold(
            &mut source,
            &Mutex::new(Hold::default()),
            &mut |project, failure| reached.push((project.to_string(), failure.cloned())),
        );

        let dunwich = |failure: Option<&TrackerFailure>| ("dunwich".to_string(), failure.cloned());
        assert_eq!(
            reached,
            vec![
                dunwich(Some(&unplaced)),
                dunwich(Some(&TrackerFailure::Auth { command: None })),
                dunwich(None)
            ]
        );
    }

    /// A tracker that did not answer fails the same way whatever bd said of
    /// it, and another way from a failure `bdi` cannot place.
    #[test]
    fn a_tracker_that_did_not_answer_is_said_once_whatever_bd_said() {
        let unanswered = crate::model::types::testing::an_unanswered();
        let unanswered_again = TrackerFailure::Unavailable {
            command: Some("--readonly query --json".to_string()),
            said: Some("Error: dial tcp 192.0.2.7:3306: connection refused".to_string()),
            unanswered: true,
        };
        let unplaced = crate::model::types::testing::an_unplaced();
        let mut source = Saying(
            [&unanswered, &unanswered_again, &unplaced]
                .into_iter()
                .enumerate()
                .map(|(seconds, failure)| {
                    said(
                        "dunwich",
                        Said::Unreachable {
                            at: later(10 * (seconds as i64 + 1)),
                            failure: failure.clone(),
                        },
                    )
                })
                .collect::<Vec<_>>()
                .into_iter(),
        );
        let mut reached = Vec::new();

        hold(
            &mut source,
            &Mutex::new(Hold::default()),
            &mut |_, failure| reached.push(failure.cloned()),
        );

        assert_eq!(reached, vec![Some(unanswered), Some(unplaced)]);
    }

    #[test]
    fn a_read_after_a_failure_says_the_tracker_answers_again() {
        let mut hold = Hold::default();
        hold.take(said(
            "dunwich",
            Said::Unreachable {
                at: now(),
                failure: TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            },
        ));

        hold.take(read("dunwich", later(30), &[]));

        let standing = hold.of("dunwich").expect("dunwich was read");
        assert_eq!(standing.unreachable, None);
        assert_eq!(ids(standing), Some(Vec::new()));
    }

    /// Unread is not the same as empty, so a watch can wait for the first
    /// read rather than be told there is nothing.
    #[test]
    fn a_project_only_vouched_for_has_no_beads_yet() {
        let mut hold = Hold::default();

        hold.take(said("dunwich", Said::Vouched { at: now() }));

        assert_eq!(hold.of("dunwich").and_then(ids), None);
    }

    #[test]
    fn what_is_said_of_one_project_leaves_another_alone() {
        let mut hold = Hold::default();
        hold.take(read("dunwich", now(), &["dun-1"]));

        hold.take(read("ferry", later(5), &["fer-1"]));

        let dunwich = hold.of("dunwich").expect("dunwich was read");
        assert_eq!(ids(dunwich), Some(vec!["dun-1"]));
        assert_eq!(dunwich.as_of, Some(now()));
    }

    /// Long enough for a line that is coming to have come, and short enough
    /// that one that is not is a failure rather than a hang.
    const GIVING_UP: Duration = Duration::from_secs(5);

    /// A read of dunwich at `at` holding dun-1, closed, and dun-2, open.
    fn read_with_one_finished(at: DateTime<Utc>) -> Answer {
        let beads = crate::collect::bd::parse_shared_beads(
            r#"[{"id":"dun-1","title":"retire the old mast","status":"closed",
                 "description":"the whole story"},
                {"id":"dun-2","title":"step the new mast","status":"open",
                 "description":"the rest of it"}]"#,
        )
        .expect("the rows read");
        let held = |bead: &Arc<Bead>| Held {
            bead: Arc::clone(bead),
            ready: false,
            blocked_by: Vec::new(),
            bd: BeadReadiness {
                ready: false,
                blocked_by: Vec::new(),
            },
        };
        said(
            "dunwich",
            Said::Read {
                at,
                beads: beads
                    .iter()
                    .map(|bead| (bead.id.clone(), held(bead)))
                    .collect(),
            },
        )
    }

    /// Which of dunwich's beads `hold` holds printed without their free text.
    fn printed_briefly(hold: &Mutex<Hold>) -> Vec<String> {
        let hold = locked(hold);
        let standing = hold.of("dunwich").expect("dunwich was read");
        standing
            .beads
            .iter()
            .flatten()
            .filter(|(_, held)| held.bead.row.is_printed_brief())
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn watching_dunwich_briefly() -> Watch {
        Watch::Project {
            project: "dunwich".to_string(),
            closed_too: true,
            brief: true,
        }
    }

    #[test]
    fn a_read_arriving_while_a_line_watches_its_project_briefly_has_its_finished_beads_printed_briefly(
    ) {
        let (mut held, consumer, _told, _theirs) = a_consumer(8);
        held.watch(consumer, &watching_dunwich_briefly(), now())
            .expect("dunwich is read");
        let into = Mutex::new(held);

        hold(
            &mut Saying(vec![read_with_one_finished(later(10))].into_iter()),
            &into,
            &mut |_, _| {},
        );

        assert_eq!(printed_briefly(&into), ["dun-1"]);
    }

    #[test]
    fn a_read_arriving_once_every_line_watching_briefly_has_gone_has_no_bead_printed_briefly() {
        let (mut held, consumer, _told, _theirs) = a_consumer(8);
        held.watch(consumer, &watching_dunwich_briefly(), now())
            .expect("dunwich is read");
        held.hang_up(vec![consumer]);
        let into = Mutex::new(held);

        hold(
            &mut Saying(vec![read_with_one_finished(later(10))].into_iter()),
            &into,
            &mut |_, _| {},
        );

        assert_eq!(printed_briefly(&into), Vec::<String>::new());
    }

    #[test]
    fn a_line_watching_briefly_has_the_finished_beads_it_will_be_sent_printed_briefly_first() {
        let mut held = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        held.take(read_with_one_finished(now()));
        let into = Mutex::new(held);

        print_before_watching(&into, &watching_dunwich_briefly());

        assert_eq!(printed_briefly(&into), ["dun-1"]);
    }

    #[test]
    fn a_line_watching_whole_has_no_bead_printed_briefly_first() {
        let mut held = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        held.take(read_with_one_finished(now()));
        let into = Mutex::new(held);

        print_before_watching(&into, &watching_dunwich());

        assert_eq!(printed_briefly(&into), Vec::<String>::new());
    }

    #[test]
    fn a_read_no_line_watches_briefly_has_no_bead_printed_briefly() {
        let (mut held, consumer, _told, _theirs) = a_consumer(8);
        held.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        let into = Mutex::new(held);

        hold(
            &mut Saying(vec![read_with_one_finished(later(10))].into_iter()),
            &into,
            &mut |_, _| {},
        );

        assert_eq!(printed_briefly(&into), Vec::<String>::new());
    }

    fn watching_dunwich() -> Watch {
        Watch::Project {
            project: "dunwich".to_string(),
            closed_too: false,
            brief: false,
        }
    }

    fn dunwich() -> Reach {
        Reach {
            path: "/srv/work/dunwich".into(),
            environment_command: None,
            server: None,
        }
    }

    /// A hold reading dunwich, and one connection to it, whose lines arrive
    /// on what this hands back. Room for `behind` batches before it is hung
    /// up on.
    fn a_consumer(behind: usize) -> (Hold, u64, Receiver<Vec<String>>, UnixStream) {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        let Connection {
            consumer,
            told,
            theirs,
            ..
        } = connected(&mut hold, behind);
        (hold, consumer, told, theirs)
    }

    /// One connection to `hold`, and the ends of it the test holds.
    struct Connection {
        consumer: u64,
        told: Receiver<Vec<String>>,
        theirs: UnixStream,
        /// The watcher's end, kept open beside the one the hold has as a
        /// connection's reading thread keeps it, so that only a hang-up
        /// ends the connection.
        _reading: Arc<UnixStream>,
    }

    fn connected(hold: &mut Hold, behind: usize) -> Connection {
        let (telling, told) = Telling::with_room_for(behind);
        let (ours, theirs) = UnixStream::pair().expect("a connection");
        let ours = Arc::new(ours);
        let reading = Arc::clone(&ours);
        let consumer = hold.connect(telling, ours);
        Connection {
            consumer,
            told,
            theirs,
            _reading: reading,
        }
    }

    /// The kind of each line in each batch sent so far.
    fn kinds(told: &Receiver<Vec<String>>) -> Vec<Vec<String>> {
        told.try_iter()
            .map(|batch| {
                batch
                    .iter()
                    .map(|line| {
                        let line: serde_json::Value = serde_json::from_str(line).expect("JSON");
                        line["line"].as_str().unwrap_or_default().to_string()
                    })
                    .collect()
            })
            .collect()
    }

    /// Unread is not empty: the watch is told nothing until the first read,
    /// and then the beads it starts from.
    #[test]
    fn a_watch_on_a_project_not_yet_read_waits_for_the_read() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);

        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        let before = kinds(&told);
        hold.take(read("dunwich", now(), &["dun-1"]));

        assert_eq!(before, Vec::<Vec<String>>::new());
        assert_eq!(kinds(&told), [["bead", "freshness"]]);
    }

    #[test]
    fn a_watch_is_told_how_the_watcher_reaches_the_tracker() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);
        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(read("dunwich", now(), &[]));

        let batch = told.try_recv().expect("a batch");
        let line: serde_json::Value = serde_json::from_str(&batch[0]).expect("JSON");
        assert_eq!(
            line["reach"],
            serde_json::json!({ "path": "/srv/work/dunwich", "environment_command": null })
        );
    }

    /// The one thing a consumer of a tracker that never answered can be
    /// told, and the thing it most needs telling.
    #[test]
    fn a_tracker_that_cannot_be_reached_is_said_before_anything_is_read() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);
        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(said(
            "dunwich",
            Said::Unreachable {
                at: now(),
                failure: TrackerFailure::Auth { command: None },
            },
        ));

        let batch = told.try_recv().expect("a batch");
        let line: serde_json::Value = serde_json::from_str(&batch[0]).expect("JSON");
        assert_eq!(batch.len(), 1);
        assert_eq!(line["tracker"]["unreachable"]["reason"], "auth");
    }

    #[test]
    fn a_project_the_watcher_does_not_read_is_refused() {
        let (mut hold, consumer, _told, _theirs) = a_consumer(4);

        let refused = hold.watch(
            consumer,
            &Watch::Bead {
                project: "ferry".to_string(),
                id: "fer-1".to_string(),
                agent_session: None,
            },
            now(),
        );

        assert_eq!(refused, Err(Refusal::UnknownProject));
    }

    #[test]
    fn a_project_nobody_watches_is_sent_to_nobody() {
        let (mut hold, _consumer, told, _theirs) = a_consumer(4);

        hold.take(read("dunwich", now(), &["dun-1"]));

        assert_eq!(kinds(&told), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_watch_on_a_project_already_read_is_sent_its_beads_at_once() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);
        hold.take(read("dunwich", now(), &["dun-1"]));

        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        let at_once = kinds(&told);
        hold.take(read("dunwich", later(30), &["dun-1", "dun-2"]));

        assert_eq!(at_once, [["bead", "freshness"]]);
        assert_eq!(kinds(&told), [["bead", "freshness"]], "and after");
    }

    /// dunwich read at the start, then written to by `bdi` a second later,
    /// and a consumer watching it from then on.
    fn written_to_after_its_read() -> (Hold, Receiver<Vec<String>>, UnixStream) {
        let (mut hold, consumer, told, theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.written("dunwich", later(1));
        hold.watch(consumer, &watching_dunwich(), later(2))
            .expect("dunwich is read");
        (hold, told, theirs)
    }

    /// A watch after a write is sent the beads it starts from, and is not
    /// told how current they are, which would close its answer on the beads
    /// as they were before the write. A read begun before the write, such as
    /// the one in flight when it was told, is no answer to it either.
    #[test]
    fn a_watch_after_a_write_is_told_how_current_only_by_a_read_begun_since() {
        let (mut hold, told, _theirs) = written_to_after_its_read();
        let at_once = kinds(&told);
        hold.take(read("dunwich", now(), &["dun-1"]));
        let after_an_older_read = kinds(&told);
        hold.take(read("dunwich", later(3), &["dun-1"]));

        assert_eq!(at_once, [["bead"]]);
        assert_eq!(after_an_older_read, Vec::<Vec<String>>::new());
        assert_eq!(kinds(&told), [["freshness"]]);
    }

    /// A write that changed nothing a read can see leaves the beads held
    /// standing, so a read begun since that finds nothing moved answers.
    #[test]
    fn a_read_since_a_write_that_finds_nothing_moved_answers_the_watch() {
        let (mut hold, told, _theirs) = written_to_after_its_read();
        kinds(&told);

        hold.take(said("dunwich", Said::Unmoved { at: later(3) }));

        assert_eq!(kinds(&told), [["freshness"]]);
    }

    /// A producer covering the project says nothing has moved, which a write
    /// `bdi` made has just made untrue.
    #[test]
    fn a_producer_vouching_after_a_write_does_not_answer_the_watch() {
        let (mut hold, told, _theirs) = written_to_after_its_read();
        kinds(&told);

        hold.take(said("dunwich", Said::Vouched { at: later(3) }));

        assert_eq!(kinds(&told), Vec::<Vec<String>>::new());
    }

    /// The read a write asked for failing leaves the beads as last read, and
    /// the watch is told so rather than kept waiting for a read that is not
    /// coming.
    #[test]
    fn a_tracker_unreachable_after_a_write_answers_the_watch_saying_so() {
        let (mut hold, told, _theirs) = written_to_after_its_read();
        kinds(&told);

        hold.take(said(
            "dunwich",
            Said::Unreachable {
                at: later(3),
                failure: TrackerFailure::Auth { command: None },
            },
        ));

        assert_eq!(kinds(&told), [["freshness"]]);
    }

    /// A read begun before the write, such as the one in flight when it was
    /// told, failing says nothing of the write, so the watch waits on for
    /// the read the write asked for.
    #[test]
    fn a_read_begun_before_a_write_failing_does_not_answer_the_watch() {
        let (mut hold, told, _theirs) = written_to_after_its_read();
        kinds(&told);

        hold.take(said(
            "dunwich",
            Said::Unreachable {
                at: now(),
                failure: TrackerFailure::Auth { command: None },
            },
        ));

        assert_eq!(kinds(&told), Vec::<Vec<String>>::new());
    }

    /// The write is said to the hold after the source has been told of it,
    /// so the read it asked for can come back first, and then it holds
    /// nothing up.
    #[test]
    fn a_write_said_after_the_read_it_asked_for_came_back_holds_nothing() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);
        hold.take(read("dunwich", later(2), &["dun-1"]));

        hold.written("dunwich", later(1));
        hold.watch(consumer, &watching_dunwich(), later(3))
            .expect("dunwich is read");

        assert_eq!(kinds(&told), [["bead", "freshness"]]);
    }

    /// Each line sent so far, as its kind and the project it is about.
    fn projects_told_of(told: &Receiver<Vec<String>>) -> Vec<(String, String)> {
        told.try_iter()
            .flatten()
            .map(|line| {
                let line: serde_json::Value = serde_json::from_str(&line).expect("JSON");
                (
                    line["line"].as_str().expect("a kind").to_string(),
                    line["project"].as_str().expect("a project").to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn a_watch_on_every_project_is_sent_the_beads_of_each() {
        let mut hold = Hold::reading([
            ("dunwich".to_string(), dunwich(), false),
            ("innsmouth".to_string(), dunwich(), false),
        ]);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.take(read("innsmouth", now(), &["inn-1"]));
        let consumer = connected(&mut hold, 4);

        hold.watch(consumer.consumer, &Watch::Everything, now())
            .expect("every project is read");

        let told = |kind: &str, project: &str| (kind.to_string(), project.to_string());
        assert_eq!(
            projects_told_of(&consumer.told),
            [
                told("bead", "dunwich"),
                told("freshness", "dunwich"),
                told("bead", "innsmouth"),
                told("freshness", "innsmouth"),
            ]
        );
    }

    fn watching_bead(id: &str) -> Watch {
        Watch::Bead {
            project: "dunwich".to_string(),
            id: id.to_string(),
            agent_session: None,
        }
    }

    /// A bead made just before the watch is not in a read taken before it, so
    /// that read cannot say the bead is gone.
    #[test]
    fn a_bead_named_after_the_last_read_is_not_gone_until_a_later_read_lacks_it() {
        let (mut hold, consumer, told, _theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1"]));

        hold.watch(consumer, &watching_bead("dun-2"), later(5))
            .expect("dunwich is read");
        let at_once = kinds(&told);
        hold.take(said("dunwich", Said::Vouched { at: later(3) }));
        let vouched_before = kinds(&told);
        hold.take(said("dunwich", Said::Vouched { at: later(10) }));
        let vouched_after = kinds(&told);
        hold.take(read("dunwich", later(11), &["dun-1"]));

        assert_eq!(at_once, [["freshness"]]);
        assert_eq!(vouched_before, [["freshness"]]);
        assert_eq!(vouched_after, [["freshness"]], "a vouch is not a read");
        assert_eq!(kinds(&told), [["gone", "freshness"]]);
    }

    #[test]
    fn a_bead_named_after_the_last_read_is_sent_when_a_later_read_holds_it() {
        let (mut hold, consumer, told, _theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.watch(consumer, &watching_bead("dun-2"), later(5))
            .expect("dunwich is read");
        let _ = kinds(&told);

        hold.take(read("dunwich", later(10), &["dun-1", "dun-2"]));

        assert_eq!(kinds(&told), [["bead", "freshness"]]);
    }

    #[test]
    fn a_bead_held_then_deleted_is_gone_at_the_next_read() {
        let (mut hold, consumer, told, _theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.watch(consumer, &watching_bead("dun-1"), later(5))
            .expect("dunwich is read");
        let _ = kinds(&told);

        hold.take(read("dunwich", later(10), &[]));

        assert_eq!(kinds(&told), [["gone", "freshness"]]);
    }

    #[test]
    fn each_connection_is_told_for_itself() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        let first = connected(&mut hold, 4);
        let second = connected(&mut hold, 4);
        hold.watch(first.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        hold.watch(second.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(read("dunwich", now(), &["dun-1"]));

        assert_eq!(kinds(&first.told), [["bead", "freshness"]]);
        assert_eq!(kinds(&second.told), [["bead", "freshness"]]);
    }

    #[test]
    fn a_connection_forgotten_is_told_nothing_more() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        let gone = connected(&mut hold, 4);
        hold.watch(gone.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.forget(gone.consumer);
        hold.take(read("dunwich", now(), &["dun-1"]));

        assert_eq!(kinds(&gone.told), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_connection_that_keeps_up_stays_open() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        let keeping_up = connected(&mut hold, 1);
        hold.watch(keeping_up.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(read("dunwich", now(), &["dun-1"]));

        assert!(
            hold.consumers.contains_key(&keeping_up.consumer),
            "it was hung up on"
        );
    }

    #[test]
    fn a_connection_that_falls_behind_is_hung_up_on() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        let mut behind = connected(&mut hold, 1);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.watch(behind.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(said("dunwich", Said::Vouched { at: later(10) }));
        hold.take(said("dunwich", Said::Vouched { at: later(20) }));

        behind
            .theirs
            .set_read_timeout(Some(GIVING_UP))
            .expect("a read is ours to give up on");
        let mut rest = Vec::new();
        std::io::Read::read_to_end(&mut behind.theirs, &mut rest).expect("the connection ends");
        assert!(hold.consumers.is_empty());
    }

    // ---- which agent sessions watch a bead --------------------------------

    fn from_agent_session(id: &str, agent_session: &str) -> Watch {
        Watch::Bead {
            project: "dunwich".to_string(),
            id: id.to_string(),
            agent_session: Some(agent_session.to_string()),
        }
    }

    fn watching_all_of_dunwich() -> Watch {
        Watch::Project {
            project: "dunwich".to_string(),
            closed_too: true,
            brief: false,
        }
    }

    /// Each watching line sent so far, as the bead it names and its agent
    /// sessions.
    fn who_watches(told: &Receiver<Vec<String>>) -> Vec<(String, Vec<String>)> {
        told.try_iter()
            .flatten()
            .filter_map(|line| {
                let line: serde_json::Value = serde_json::from_str(&line).expect("JSON");
                (line["line"] == "watching").then(|| {
                    let agent_sessions = serde_json::from_value(line["agent_sessions"].clone())
                        .expect("agent_sessions");
                    (
                        line["id"].as_str().expect("an id").to_string(),
                        agent_sessions,
                    )
                })
            })
            .collect()
    }

    fn agent_sessions(of: &[&str]) -> Vec<String> {
        of.iter().map(ToString::to_string).collect()
    }

    /// A hold reading dunwich, and a view already watching all of it.
    fn a_view() -> (Hold, Connection) {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1", "dun-2"]));
        let view = connected(&mut hold, 16);
        hold.watch(view.consumer, &watching_all_of_dunwich(), now())
            .expect("dunwich is read");
        let _ = kinds(&view.told);
        (hold, view)
    }

    #[test]
    fn a_view_starting_is_told_every_bead_an_agent_session_already_watches() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1", "dun-2"]));
        let named = connected(&mut hold, 4);
        hold.watch(
            named.consumer,
            &from_agent_session("dun-2", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        let view = connected(&mut hold, 4);

        hold.watch(view.consumer, &watching_all_of_dunwich(), now())
            .expect("dunwich is read");

        assert_eq!(
            who_watches(&view.told),
            [(
                "dun-2".to_string(),
                agent_sessions(&["5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"])
            )]
        );
    }

    /// A consumer takes a project's answer as whole at its freshness line, so
    /// one that read the project there and then would otherwise find every
    /// bead watched by nobody.
    #[test]
    fn a_view_starting_is_told_who_watches_before_the_answer_closes() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1", "dun-2"]));
        let named = connected(&mut hold, 4);
        hold.watch(
            named.consumer,
            &from_agent_session("dun-2", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        let view = connected(&mut hold, 4);

        hold.watch(view.consumer, &watching_all_of_dunwich(), now())
            .expect("dunwich is read");

        let told = kinds(&view.told).concat();
        let watching = told.iter().position(|kind| kind == "watching");
        let freshness = told.iter().position(|kind| kind == "freshness");
        assert!(watching.is_some() && watching < freshness, "got: {told:?}");
    }

    /// A view watching from an agent session of its own is told that session
    /// watches before the answer closes.
    #[test]
    fn a_view_is_told_its_own_watch_before_the_answer_closes() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1"]));
        let view = connected(&mut hold, 4);
        hold.watch(view.consumer, &watching_all_of_dunwich(), now())
            .expect("dunwich is read");
        let _ = view.told.try_iter().count();

        hold.watch(
            view.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");

        let answer = view.told.try_recv().expect("an answer");
        let freshness = answer
            .iter()
            .position(|line| line.contains(r#""line":"freshness""#))
            .expect("a freshness line");
        assert!(
            answer[..freshness]
                .iter()
                .any(|line| line.contains("5a1c9f30-6b28-4d17-9e04-71fb3c8ad952")),
            "got: {answer:?}"
        );
        assert_eq!(kinds(&view.told), Vec::<Vec<String>>::new());
    }

    /// A watch whose answer could not be sent never began, so no view is
    /// told it ended.
    #[test]
    fn a_watch_hung_up_on_before_its_answer_is_not_told_to_views() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1"]));
        let view = connected(&mut hold, 4);
        hold.watch(view.consumer, &watching_all_of_dunwich(), now())
            .expect("dunwich is read");
        let _ = view.told.try_iter().count();
        let behind = connected(&mut hold, 1);
        hold.watch(behind.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.watch(
            behind.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");

        assert!(!hold.consumers.contains_key(&behind.consumer));
        assert_eq!(kinds(&view.told), Vec::<Vec<String>>::new());
    }

    /// A consumer can tell this watcher from one that sends who watches after
    /// the answer, which it would otherwise take for nobody watching.
    #[test]
    fn the_answer_to_a_view_says_who_watches_came_first() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1"]));
        let project = connected(&mut hold, 4);
        hold.watch(project.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        let view = connected(&mut hold, 4);

        hold.watch(view.consumer, &watching_all_of_dunwich(), now())
            .expect("dunwich is read");

        assert_eq!(said_watching_first(&project.told), [false]);
        assert_eq!(said_watching_first(&view.told), [true]);
    }

    fn said_watching_first(told: &Receiver<Vec<String>>) -> Vec<bool> {
        told.try_iter()
            .flatten()
            .filter_map(|line| {
                let line: serde_json::Value = serde_json::from_str(&line).expect("JSON");
                (line["line"] == "freshness").then(|| line["watching"] == true)
            })
            .collect()
    }

    /// A watch on the whole project, or on every project, is not a view's,
    /// and is not told which agent sessions watch each bead.
    #[test]
    fn only_a_watch_all_is_told_which_agent_sessions_watch() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), &["dun-1"]));
        let project = connected(&mut hold, 4);
        hold.watch(project.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        let everything = connected(&mut hold, 4);
        hold.watch(everything.consumer, &Watch::Everything, now())
            .expect("dunwich is read");
        let named = connected(&mut hold, 4);

        hold.watch(
            named.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");

        assert_eq!(who_watches(&project.told), []);
        assert_eq!(who_watches(&everything.told), []);
        assert_eq!(who_watches(&named.told), []);
    }

    #[test]
    fn a_view_is_told_every_agent_session_watching_a_bead() {
        let (mut hold, view) = a_view();
        let first = connected(&mut hold, 4);
        let second = connected(&mut hold, 4);

        hold.watch(
            first.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        hold.watch(
            second.consumer,
            &from_agent_session("dun-1", "c47e02b6-9d51-4a83-b6f2-08ac5e13d740"),
            now(),
        )
        .expect("dunwich is read");
        hold.forget(first.consumer);

        assert_eq!(
            who_watches(&view.told),
            [
                (
                    "dun-1".to_string(),
                    agent_sessions(&["5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"])
                ),
                (
                    "dun-1".to_string(),
                    agent_sessions(&[
                        "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952",
                        "c47e02b6-9d51-4a83-b6f2-08ac5e13d740"
                    ])
                ),
                (
                    "dun-1".to_string(),
                    agent_sessions(&["c47e02b6-9d51-4a83-b6f2-08ac5e13d740"])
                ),
            ]
        );
    }

    /// An agent session named again, on its own connection or another, changes
    /// nothing a view is told, until the last connection naming it goes.
    #[test]
    fn a_view_is_told_only_when_the_agent_sessions_watching_change() {
        let (mut hold, view) = a_view();
        let first = connected(&mut hold, 4);
        let second = connected(&mut hold, 4);

        hold.watch(
            first.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        hold.watch(
            first.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        hold.watch(
            second.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        hold.forget(first.consumer);
        let still_watched = who_watches(&view.told);
        hold.forget(second.consumer);

        assert_eq!(
            still_watched,
            [(
                "dun-1".to_string(),
                agent_sessions(&["5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"])
            )]
        );
        assert_eq!(
            who_watches(&view.told),
            [("dun-1".to_string(), agent_sessions(&[]))]
        );
    }

    /// A connection that fell behind no longer watches, so its agent session
    /// stops watching too.
    #[test]
    fn an_agent_session_whose_connection_is_hung_up_on_stops_watching() {
        let (mut hold, view) = a_view();
        let named = connected(&mut hold, 1);
        hold.watch(
            named.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        let _ = who_watches(&view.told);

        hold.take(said("dunwich", Said::Vouched { at: later(10) }));
        hold.take(said("dunwich", Said::Vouched { at: later(20) }));

        assert_eq!(
            who_watches(&view.told),
            [("dun-1".to_string(), agent_sessions(&[]))]
        );
        assert!(!hold.consumers.contains_key(&named.consumer));
    }

    // ---- unwatching a bead ----------------------------------------------

    fn named(id: &str) -> Watch {
        Watch::Bead {
            project: "dunwich".to_string(),
            id: id.to_string(),
            agent_session: None,
        }
    }

    #[test]
    fn an_unwatch_in_a_project_the_watcher_does_not_read_is_refused() {
        let (mut hold, consumer, _told, _theirs) = a_consumer(4);

        assert_eq!(
            hold.unwatch(consumer, "ferry", "fer-1"),
            Err(Refusal::UnknownProject)
        );
    }

    #[test]
    fn a_bead_unwatched_beside_another_leaves_the_other_watched() {
        let (mut hold, consumer, told, _theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1", "dun-2"]));
        hold.watch(consumer, &named("dun-1"), now())
            .expect("dunwich is read");
        hold.watch(consumer, &named("dun-2"), now())
            .expect("dunwich is read");
        let _ = kinds(&told);

        hold.unwatch(consumer, "dunwich", "dun-1")
            .expect("dunwich is read");
        let unwatching = kinds(&told);
        hold.take(read("dunwich", later(10), &["dun-2"]));

        assert_eq!(unwatching, Vec::<Vec<String>>::new());
        assert_eq!(kinds(&told), [["freshness"]], "dun-1 is not told gone");
    }

    #[test]
    fn a_project_whose_every_bead_is_unwatched_is_sent_nothing_more() {
        let (mut hold, consumer, told, _theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.watch(consumer, &named("dun-1"), now())
            .expect("dunwich is read");
        let _ = kinds(&told);

        hold.unwatch(consumer, "dunwich", "dun-1")
            .expect("dunwich is read");
        hold.take(said("dunwich", Said::Vouched { at: later(10) }));

        assert_eq!(kinds(&told), Vec::<Vec<String>>::new());
    }

    /// dunwich read with `open` open and `closed` closed.
    fn read_with_closed(open: &[&str], closed: &[&str]) -> Answer {
        let mut answer = read("dunwich", now(), open);
        let rows: Vec<String> = closed
            .iter()
            .map(|id| {
                format!(r#"{{"id":"{id}","title":"take down the old mast","status":"closed"}}"#)
            })
            .collect();
        let shut = crate::collect::bd::parse_shared_beads(&format!("[{}]", rows.join(",")))
            .expect("the rows read");
        if let Said::Read { beads, .. } = &mut answer.said {
            for bead in shut {
                let held = Held {
                    bead: Arc::clone(&bead),
                    ..a_bead()
                };
                beads.insert(bead.id.to_string(), held);
            }
        }
        answer
    }

    /// A bead named on a connection that already watches every project is
    /// caught up alone, rather than by another pass over its whole project.
    #[test]
    fn a_bead_named_beside_a_watch_on_every_project_is_caught_up_alone() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        let ids: Vec<String> = (1..=40).map(|n| format!("dun-{n}")).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        hold.take(read("dunwich", now(), &ids));
        let session = connected(&mut hold, 64);
        hold.watch(session.consumer, &Watch::Everything, now())
            .expect("dunwich is read");
        let examined =
            |hold: &Hold| hold.consumers[&session.consumer].interests["dunwich"].examined();
        let before = examined(&hold);

        for id in ["dun-1", "dun-2", "dun-3"] {
            hold.watch(session.consumer, &named(id), now())
                .expect("dunwich is read");
        }

        assert_eq!(examined(&hold) - before, 3);
    }

    /// The watch on every project starts past a closed bead, so naming it
    /// sends it, and naming a bead already sent sends only the freshness.
    #[test]
    fn a_closed_bead_named_beside_a_watch_on_every_project_is_sent() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read_with_closed(&["dun-1"], &["dun-9"]));
        let session = connected(&mut hold, 64);
        hold.watch(session.consumer, &Watch::Everything, now())
            .expect("dunwich is read");
        assert_eq!(heard(&session.told), [["bead", "freshness"]]);

        hold.watch(session.consumer, &named("dun-9"), now())
            .expect("dunwich is read");
        hold.watch(session.consumer, &named("dun-1"), now())
            .expect("dunwich is read");

        let told: Vec<Vec<String>> = session.told.try_iter().collect();
        let ids: Vec<Vec<String>> = told
            .iter()
            .map(|batch| {
                batch
                    .iter()
                    .map(|line| {
                        let line: serde_json::Value = serde_json::from_str(line).expect("JSON");
                        let id = line["row"]["id"].as_str().unwrap_or_default();
                        format!("{} {id}", line["line"].as_str().unwrap_or_default())
                            .trim()
                            .to_string()
                    })
                    .collect()
            })
            .collect();
        assert_eq!(ids, [vec!["bead dun-9", "freshness"], vec!["freshness"]]);
    }

    #[test]
    fn a_bead_never_watched_is_unwatched_without_a_word() {
        let (mut hold, consumer, told, _theirs) = a_consumer(8);
        hold.take(read("dunwich", now(), &["dun-1"]));
        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");
        let _ = kinds(&told);

        hold.unwatch(consumer, "dunwich", "dun-1")
            .expect("dunwich is read");
        hold.take(said("dunwich", Said::Vouched { at: later(10) }));

        assert_eq!(kinds(&told), [["freshness"]], "the project watch stands");
    }

    #[test]
    fn a_view_is_told_an_agent_session_unwatched_a_bead() {
        let (mut hold, view) = a_view();
        let session = connected(&mut hold, 4);
        hold.watch(
            session.consumer,
            &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        hold.watch(
            session.consumer,
            &from_agent_session("dun-2", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            now(),
        )
        .expect("dunwich is read");
        let _ = who_watches(&view.told);

        hold.unwatch(session.consumer, "dunwich", "dun-1")
            .expect("dunwich is read");

        assert_eq!(
            who_watches(&view.told),
            [("dun-1".to_string(), agent_sessions(&[]))]
        );
        assert!(hold.consumers.contains_key(&session.consumer));
    }

    /// Another connection naming the same agent session keeps it watching.
    #[test]
    fn an_unwatch_on_one_connection_leaves_another_connections_watch() {
        let (mut hold, view) = a_view();
        let first = connected(&mut hold, 4);
        let second = connected(&mut hold, 4);
        for connection in [&first, &second] {
            hold.watch(
                connection.consumer,
                &from_agent_session("dun-1", "5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
                now(),
            )
            .expect("dunwich is read");
        }
        let _ = who_watches(&view.told);

        hold.unwatch(first.consumer, "dunwich", "dun-1")
            .expect("dunwich is read");

        assert_eq!(who_watches(&view.told), Vec::new());
    }

    // ---- bd's events -------------------------------------------------------

    fn record(seq: u64, op: &str, id: &str) -> serde_json::Value {
        serde_json::json!({ "seq": seq, "op": op, "issue_id": id })
    }

    /// A read of dunwich holding `ids`, with `records` read from its journal
    /// just before, which had then reached the last of them, or 2 where
    /// there are none.
    fn journalled(at: DateTime<Utc>, ids: &[&str], records: Vec<serde_json::Value>) -> Answer {
        let seq = records
            .last()
            .and_then(|record| record["seq"].as_u64())
            .unwrap_or(2);
        Answer {
            journal: Some(Journal::Read { records, seq }),
            ..read("dunwich", at, ids)
        }
    }

    /// A hold reading dunwich, which claims a journal, and one connection
    /// watching what `watch` names after the first read.
    fn watching_a_journal(watch: &Watch) -> (Hold, Connection) {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), true)]);
        let connection = connected(&mut hold, 8);
        hold.take(journalled(now(), &["dun-1", "dun-2"], Vec::new()));
        hold.watch(connection.consumer, watch, now())
            .expect("dunwich is read");
        connection.told.try_iter().for_each(drop);
        (hold, connection)
    }

    /// Each line of each batch sent so far, as `<kind> <op>` for an event and
    /// the kind alone for anything else.
    fn heard(told: &Receiver<Vec<String>>) -> Vec<Vec<String>> {
        told.try_iter()
            .map(|batch| {
                batch
                    .iter()
                    .map(|line| {
                        let line: serde_json::Value = serde_json::from_str(line).expect("JSON");
                        match line["event"]["op"].as_str() {
                            Some(op) => format!("event {op}"),
                            None => line["line"].as_str().unwrap_or_default().to_string(),
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// A consumer acting at the freshness line has, for every event, a bead
    /// line at least as new.
    #[test]
    fn a_watch_is_sent_each_record_ahead_of_the_beads_and_the_freshness_that_close_the_answer() {
        let (mut hold, connection) = watching_a_journal(&watching_dunwich());
        let mut closed = read("dunwich", later(30), &["dun-1", "dun-2"]);
        if let Said::Read { beads, .. } = &mut closed.said {
            beads.get_mut("dun-1").expect("held").ready = false;
        }

        hold.take(Answer {
            journal: Some(Journal::Read {
                records: vec![
                    record(3, "comment", "dun-1"),
                    record(4, "dep_add", "dun-1"),
                    record(5, "close", "dun-2"),
                ],
                seq: 5,
            }),
            ..closed
        });

        assert_eq!(
            heard(&connection.told),
            [[
                "event comment",
                "event dep_add",
                "event close",
                "bead",
                "freshness"
            ]]
        );
    }

    #[test]
    fn a_watch_on_one_bead_is_sent_only_the_records_about_it() {
        let (mut hold, connection) = watching_a_journal(&Watch::Bead {
            project: "dunwich".to_string(),
            id: "dun-2".to_string(),
            agent_session: None,
        });

        hold.take(journalled(
            later(30),
            &["dun-1", "dun-2"],
            vec![record(3, "comment", "dun-1"), record(4, "close", "dun-2")],
        ));

        assert_eq!(heard(&connection.told), [["event close", "freshness"]]);
    }

    /// The bead lines a watch starts from already hold the outcome.
    #[test]
    fn a_watch_is_not_sent_the_records_read_before_it_watched() {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), true)]);
        let connection = connected(&mut hold, 8);
        hold.take(journalled(
            now(),
            &["dun-1"],
            vec![record(3, "comment", "dun-1")],
        ));

        hold.watch(connection.consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        assert_eq!(heard(&connection.told), [["bead", "freshness"]]);
    }

    #[test]
    fn a_project_that_claims_no_journal_is_said_to_have_no_events() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);
        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(read("dunwich", now(), &["dun-1"]));

        let batch = told.try_recv().expect("a batch");
        let freshness: serde_json::Value =
            serde_json::from_str(batch.last().expect("a freshness line")).expect("JSON");
        assert_eq!(freshness["events"], "off");
    }

    /// The `seq` on each freshness line of `told`, in the order sent.
    fn seqs(told: &Receiver<Vec<String>>) -> Vec<serde_json::Value> {
        told.try_iter()
            .map(|batch| {
                let line: serde_json::Value =
                    serde_json::from_str(batch.last().expect("a line")).expect("JSON");
                line["seq"].clone()
            })
            .collect()
    }

    /// So a consumer that knows where the journal ends can tell whether the
    /// beads it was sent take in every write journalled up to there.
    #[test]
    fn a_freshness_line_says_the_seq_the_beads_sent_are_at_least_as_new_as() {
        let (mut hold, connection) = watching_a_journal(&watching_dunwich());

        hold.take(journalled(
            later(30),
            &["dun-1", "dun-2", "dun-3"],
            vec![record(3, "create", "dun-3")],
        ));
        hold.take(Answer {
            project: "dunwich".to_string(),
            said: Said::Unmoved { at: later(60) },
            journal: None,
        });
        hold.take(Answer {
            journal: Some(Journal::Unreadable(TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            })),
            ..read("dunwich", later(90), &["dun-1", "dun-2", "dun-3"])
        });

        assert_eq!(
            seqs(&connection.told),
            [
                serde_json::json!(3),
                serde_json::json!(3),
                serde_json::json!(3)
            ]
        );
    }

    #[test]
    fn a_project_that_claims_no_journal_says_no_seq() {
        let (mut hold, consumer, told, _theirs) = a_consumer(4);
        hold.watch(consumer, &watching_dunwich(), now())
            .expect("dunwich is read");

        hold.take(read("dunwich", now(), &["dun-1"]));

        assert_eq!(seqs(&told), [serde_json::Value::Null]);
    }

    #[test]
    fn a_journal_that_would_not_answer_is_said_to_be_unreadable_until_it_answers() {
        let (mut hold, connection) = watching_a_journal(&watching_dunwich());
        let events = |told: &Receiver<Vec<String>>| -> Vec<serde_json::Value> {
            told.try_iter()
                .map(|batch| {
                    let line: serde_json::Value =
                        serde_json::from_str(batch.last().expect("a line")).expect("JSON");
                    line["events"].clone()
                })
                .collect()
        };

        hold.take(Answer {
            journal: Some(Journal::Unreadable(TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            })),
            ..read("dunwich", later(30), &["dun-1", "dun-2"])
        });
        let unreadable = events(&connection.told);
        hold.take(journalled(later(60), &["dun-1", "dun-2"], Vec::new()));

        assert_eq!(
            unreadable,
            [serde_json::json!({ "unreadable": { "reason": "unavailable" } })]
        );
        assert_eq!(events(&connection.told), [serde_json::json!("ok")]);
    }

    #[test]
    fn every_connection_is_told_the_watcher_is_alive_on_the_interval() {
        let (ours, theirs) = UnixStream::pair().expect("a connection");
        let (telling, told) = Telling::with_room_for(4);
        let backlog = Arc::clone(&telling.backlog);
        let writing = thread::spawn(move || {
            tell(&ours, &told, &backlog, Duration::from_millis(50));
        });
        theirs
            .set_read_timeout(Some(GIVING_UP))
            .expect("a read is ours to give up on");
        let mut hearing = std::io::BufReader::new(theirs);
        let mut lines = Vec::new();

        assert!(telling.tell(vec!["{}".to_string()]), "the writer takes it");
        for _ in 0..3 {
            let mut line = String::new();
            std::io::BufRead::read_line(&mut hearing, &mut line).expect("a line");
            lines.push(line.trim_end().to_string());
        }
        drop(telling);
        writing
            .join()
            .expect("the writer stops when nothing is left to tell");

        assert_eq!(lines, ["{}", ALIVE_LINE, ALIVE_LINE]);
    }

    // ---- serving a connection ----------------------------------------------

    /// A hold reading dunwich, and already holding `ids` of it.
    fn dunwich_holding(ids: &[&str]) -> Arc<Mutex<Hold>> {
        let mut hold = Hold::reading([("dunwich".to_string(), dunwich(), false)]);
        hold.take(read("dunwich", now(), ids));
        Arc::new(Mutex::new(hold))
    }

    /// One connection to the watcher, served by `serve` as the watcher's
    /// socket serves one.
    struct Served {
        speaking: UnixStream,
        hearing: std::io::BufReader<UnixStream>,
        serving: thread::JoinHandle<()>,
    }

    fn served(hold: &Arc<Mutex<Hold>>) -> Served {
        served_by(
            hold,
            UnixStream::pair().expect("a connection"),
            STOPPED_READING_AFTER,
        )
    }

    /// One connection whose watcher's end can take only a little more than
    /// it has sent before the reader reads, as a slow reader's does.
    fn served_to_a_slow_reader(hold: &Arc<Mutex<Hold>>, stopped_reading_after: Duration) -> Served {
        let (ours, theirs) = UnixStream::pair().expect("a connection");
        let smallest: libc::c_int = 1;
        let set = unsafe {
            libc::setsockopt(
                std::os::fd::AsRawFd::as_raw_fd(&ours),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                std::ptr::from_ref(&smallest).cast(),
                std::mem::size_of_val(&smallest) as libc::socklen_t,
            )
        };
        assert_eq!(set, 0, "the send buffer is ours to shrink");
        served_by(hold, (ours, theirs), stopped_reading_after)
    }

    fn served_by(
        hold: &Arc<Mutex<Hold>>,
        (ours, theirs): (UnixStream, UnixStream),
        stopped_reading_after: Duration,
    ) -> Served {
        theirs
            .set_read_timeout(Some(GIVING_UP))
            .expect("a read is ours to give up on");
        let hearing = std::io::BufReader::new(theirs.try_clone().expect("ours to share"));
        let hold = Arc::clone(hold);
        let serving = thread::spawn(move || {
            let (changed, _heard) = mpsc::channel();
            let reported = Reported::watching(["dunwich".to_string()]);
            serve_until_it_stops_reading(ours, &hold, &reported, &changed, stopped_reading_after);
        });
        Served {
            speaking: theirs,
            hearing,
            serving,
        }
    }

    impl Served {
        fn sends(&mut self, line: &str) -> &mut Self {
            writeln!(self.speaking, "{line}").expect("the line is ours to send");
            self
        }

        fn hears(&mut self) -> serde_json::Value {
            let mut line = String::new();
            let read = std::io::BufRead::read_line(&mut self.hearing, &mut line)
                .expect("the watcher said something in time");
            assert_ne!(read, 0, "the watcher closed the connection");
            serde_json::from_str(&line).expect("the watcher sends JSON lines")
        }

        /// Every line up to and including the next freshness line.
        fn hears_an_answer(&mut self) -> Vec<serde_json::Value> {
            let mut answer = Vec::new();
            loop {
                let line = self.hears();
                let done = line["line"] == "freshness";
                answer.push(line);
                if done {
                    return answer;
                }
            }
        }

        /// Hang up as a consumer going away does, and wait for `serve` to
        /// finish forgetting it.
        fn hangs_up(self) {
            self.speaking
                .shutdown(Shutdown::Write)
                .expect("the connection is ours to close");
            self.serving.join().expect("serve returns");
        }
    }

    fn beads_in(answer: &[serde_json::Value]) -> Vec<&str> {
        answer
            .iter()
            .filter(|line| line["line"] == "bead")
            .map(|line| line["row"]["id"].as_str().expect("a row names its bead"))
            .collect()
    }

    #[test]
    fn a_line_the_watcher_cannot_serve_is_refused_and_the_connection_goes_on() {
        let hold = dunwich_holding(&["dun-1"]);
        let mut consumer = served(&hold);

        let unknown = consumer.sends("watch innsmouth").hears();
        let malformed = consumer.sends("watch-all").hears();
        let answer = consumer.sends("watch dunwich").hears_an_answer();

        assert_eq!(
            unknown,
            serde_json::json!({ "line": "refused", "asked": "watch innsmouth", "reason": "unknown-project" })
        );
        assert_eq!(
            malformed,
            serde_json::json!({ "line": "refused", "asked": "watch-all", "reason": "malformed" })
        );
        assert_eq!(beads_in(&answer), ["dun-1"]);
    }

    /// Only a watch on one bead that names its agent session counts as that
    /// agent session watching the bead. A view watching the whole project is
    /// told of it, and told again once the agent session's connection closes.
    #[test]
    fn a_view_is_told_which_agent_sessions_watch_each_bead_and_when_one_stops() {
        let hold = dunwich_holding(&["dun-1", "dun-2"]);
        let mut view = served(&hold);
        view.sends("watch-all dunwich").hears_an_answer();
        let mut unnamed = served(&hold);
        unnamed.sends("watch dunwich dun-2").hears_an_answer();
        let mut whole = served(&hold);
        whole.sends("watch dunwich").hears_an_answer();
        let mut named = served(&hold);
        named
            .sends("watch dunwich dun-1 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952")
            .hears_an_answer();
        let watching = view.hears();

        named.hangs_up();
        let stopped_watching = view.hears();

        assert_eq!(
            watching,
            serde_json::json!({ "line": "watching", "project": "dunwich", "id": "dun-1", "agent_sessions": ["5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"] })
        );
        assert_eq!(
            stopped_watching,
            serde_json::json!({ "line": "watching", "project": "dunwich", "id": "dun-1", "agent_sessions": [] })
        );
    }

    /// One connection can take back a watch on one bead and keep the rest.
    #[test]
    fn an_unwatch_on_the_socket_ends_that_watch_and_the_connection_goes_on() {
        let hold = dunwich_holding(&["dun-1", "dun-2"]);
        let mut view = served(&hold);
        view.sends("watch-all dunwich").hears_an_answer();
        let mut session = served(&hold);
        session
            .sends("watch dunwich dun-1 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952")
            .hears_an_answer();
        view.hears();

        let unknown = session.sends("unwatch innsmouth inn-1").hears();
        let malformed = session.sends("unwatch dunwich").hears();
        session.sends("unwatch dunwich dun-1");
        let stopped_watching = view.hears();
        let still_served = session.sends("watch dunwich dun-2").hears_an_answer();

        assert_eq!(
            unknown,
            serde_json::json!({ "line": "refused", "asked": "unwatch innsmouth inn-1", "reason": "unknown-project" })
        );
        assert_eq!(
            malformed,
            serde_json::json!({ "line": "refused", "asked": "unwatch dunwich", "reason": "malformed" })
        );
        assert_eq!(
            stopped_watching,
            serde_json::json!({ "line": "watching", "project": "dunwich", "id": "dun-1", "agent_sessions": [] })
        );
        let kinds: Vec<&serde_json::Value> =
            still_served.iter().map(|line| &line["line"]).collect();
        assert_eq!(kinds, ["bead", "freshness"]);
    }

    /// Far more watches than a connection may fall behind by, sent at once
    /// as a consumer reconnecting sends them.
    fn many_beads() -> Vec<String> {
        (0..4 * FALLING_BEHIND)
            .map(|n| format!("dun-{n}"))
            .collect()
    }

    /// A consumer sending every watch it carries at once is answered every
    /// one, however slowly it reads.
    #[test]
    fn a_burst_of_watches_to_a_slow_reader_is_answered_in_full() {
        let ids = many_beads();
        let hold = dunwich_holding(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        let mut session = served_to_a_slow_reader(&hold, STOPPED_READING_AFTER);

        let burst: String = ids
            .iter()
            .map(|id| format!("watch dunwich {id}\n"))
            .collect();
        session
            .speaking
            .write_all(burst.as_bytes())
            .expect("the burst is ours to send");
        thread::sleep(Duration::from_millis(200));
        let answers: Vec<Vec<serde_json::Value>> =
            ids.iter().map(|_| session.hears_an_answer()).collect();

        let kinds: Vec<Vec<&serde_json::Value>> = answers
            .iter()
            .map(|answer| answer.iter().map(|line| &line["line"]).collect())
            .collect();
        assert_eq!(kinds, vec![vec!["bead", "freshness"]; ids.len()]);
    }

    /// A consumer that goes while the watcher waits for it to read is
    /// forgotten, rather than left holding the thread that serves it.
    #[test]
    fn a_slow_reader_that_goes_while_its_answers_wait_is_forgotten() {
        let ids = many_beads();
        let hold = dunwich_holding(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        let session = served_to_a_slow_reader(&hold, STOPPED_READING_AFTER);
        let burst: String = ids
            .iter()
            .map(|id| format!("watch dunwich {id}\n"))
            .collect();
        (&session.speaking)
            .write_all(burst.as_bytes())
            .expect("the burst is ours to send");
        thread::sleep(Duration::from_millis(200));

        let Served {
            speaking,
            hearing,
            serving,
        } = session;
        drop((speaking, hearing));
        let (returned, returns) = mpsc::channel();
        thread::spawn(move || returned.send(serving.join().is_ok()));

        assert_eq!(returns.recv_timeout(GIVING_UP), Ok(true), "serve returns");
        assert!(locked(&hold).consumers.is_empty());
    }

    /// A consumer that writes more watches than it and the watcher can hold
    /// between them before it reads any is hung up on, rather than waited
    /// for by both ends for good.
    #[test]
    fn a_reader_that_writes_everything_before_it_reads_is_hung_up_on() {
        let ids = many_beads();
        let hold = dunwich_holding(&ids.iter().map(String::as_str).collect::<Vec<_>>());
        let session = served_to_a_slow_reader(&hold, Duration::from_millis(200));
        let burst: String = ids
            .iter()
            .cycle()
            .take(100_000)
            .map(|id| format!("watch dunwich {id}\n"))
            .collect();

        session
            .speaking
            .set_write_timeout(Some(GIVING_UP))
            .expect("a write is ours to give up on");

        let refused = (&session.speaking).write_all(burst.as_bytes());

        let hung_up = refused.map_err(|error| error.kind());
        assert!(
            matches!(
                hung_up,
                Err(io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset)
            ),
            "the watcher hangs up before taking it all: {hung_up:?}"
        );
        let (returned, returns) = mpsc::channel();
        thread::spawn(move || returned.send(session.serving.join().is_ok()));
        assert_eq!(returns.recv_timeout(GIVING_UP), Ok(true), "serve returns");
    }
}
