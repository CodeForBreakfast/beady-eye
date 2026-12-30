//! What `bdi watch` says of the projects it reads, asked on its socket.
//!
//! A run that finds a watcher reads its trackers through it: it watches each
//! project it reads, takes the beads it is sent as a read of its own, and
//! hangs up when it is done. A view stays, and is told of each answer as it
//! arrives. A project the watcher does not answer for is
//! read as it would be with no watcher at all, so a watcher that is down,
//! wedged or reading other projects costs a run what it would have saved and
//! never its answer. A project a one-shot finds the watcher slow to read is
//! not read again: the run says so of it, because a second read would slow
//! the tracker's server further. `docs/design.md`'s *A view reads through
//! the watcher* has the design.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::collect::bd::{bead_of, Fields};
use crate::collect::changes::{self, Heard, Report};
use crate::collect::run::{FailureKind, Ran, RunFailure};
use crate::collect::tracker::{OpenFailure, Tracker, Trackers, Watches};
use crate::config::{Project, Reach};
use crate::model::snapshot::{TrackerFailure, TrackerState};
use crate::model::types::Bead;

/// The version of the lines the watcher sends a consumer, which every
/// freshness line carries. It moves only for a change a consumer cannot read
/// as it read the version before.
pub const PROTOCOL: u32 = 1;

/// How long a watcher may leave a project unanswered before it is taken to
/// have wedged. It sends every connection a line every 20 seconds, so a
/// minute of silence is three missed.
const WEDGED_AFTER: Duration = Duration::from_secs(60);

/// Each configured project's tracker, read through the watcher where it
/// answers and through `otherwise` where it does not.
pub struct Through<O> {
    at: Option<PathBuf>,
    watcher: Arc<Shared>,
    otherwise: O,
    catching_up: Option<CatchingUp>,
}

/// What a view is told of a project it reads through the watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromTheWatcher {
    Heard(Heard),
    /// The watcher answered again with nothing moved, as of the time it
    /// gives. It gives none where it still cannot reach the tracker.
    Vouched {
        project: String,
        as_of: Option<DateTime<Utc>>,
    },
}

/// Where a view that reads through the watcher is told what it said.
pub struct ToAView(pub Sender<FromTheWatcher>);

impl Report for ToAView {
    fn report(&self, heard: Heard) -> bool {
        self.0.send(FromTheWatcher::Heard(heard)).is_ok()
    }

    fn vouched(&self, project: String, as_of: Option<DateTime<Utc>>) -> bool {
        self.0
            .send(FromTheWatcher::Vouched { project, as_of })
            .is_ok()
    }
}

/// Where a project's journal ends, where it can be told.
type JournalHead = dyn Fn(&Project) -> Option<u64> + Send + Sync;

/// A one-shot's wait for the watcher to have read as far as each project's
/// events journal reached, so that a read made straight after a write takes
/// the write in.
struct CatchingUp {
    head: Box<JournalHead>,
    /// When the run stops waiting, and takes each project the watcher has
    /// not caught up on as it stands.
    until: Instant,
    /// The projects taken that way.
    behind: Mutex<BTreeSet<String>>,
}

/// What a run reading one project through the watcher is to make of it.
enum Reply {
    Told(Arc<Told>),
    /// The watcher answered, and had not caught up with the project's
    /// journal when the run stopped waiting.
    Behind(Arc<Told>),
    /// The watcher is there and has not answered for the project yet.
    StillReading,
    /// The watcher will not answer for the project, or has gone.
    Unanswered,
}

impl Reply {
    /// This reply where it is about the tracker `project`'s own config
    /// reaches.
    fn if_from_the_tracker_of(self, project: &Project) -> Self {
        match &self {
            Reply::Told(told) | Reply::Behind(told)
                if told.reach.as_ref() != Some(&project.reach()) =>
            {
                Reply::Unanswered
            }
            _ => self,
        }
    }

    fn told(self) -> Option<Arc<Told>> {
        match self {
            Reply::Told(told) | Reply::Behind(told) => Some(told),
            Reply::StillReading | Reply::Unanswered => None,
        }
    }
}

/// What the watcher has said, shared between whoever asks for a project and
/// the thread that hears it.
struct Shared {
    said: Mutex<Watcher>,
    /// Woken at every line taken, and when a connection comes or goes.
    moved: Condvar,
}

/// What a run that stays does with what it hears.
struct Staying {
    /// Where what the watcher moved is reported, as a producer's report is.
    report: Box<dyn Report>,
    tells: Tells,
    /// How long after losing a watcher, or failing to find one, to look
    /// for it again.
    again_every: Duration,
}

/// How long a view holds what a watcher that has gone last said of a
/// project, before it reads the project itself.
#[derive(Debug, Clone, Copy)]
struct Holding {
    at_least: Duration,
    /// How far past `at_least` the hold ends, drawn once for each view so
    /// that the views that lost one watcher together do not read their
    /// trackers together.
    staggered_by: Duration,
}

/// What a run that stays is told of what the watcher moved.
enum Tells {
    /// A view's: each project whose answer closed with something moved, or
    /// whose watches moved, as changed, since the view draws what the watcher
    /// holds. One whose answer closed with nothing moved is vouched for,
    /// unless the run reads it for itself, which has no other word of when to
    /// read it. Once the
    /// watcher goes, each project it answered for is changed too, since the
    /// view now draws it as held. Each project still unanswered when the
    /// hold is up is changed again, since the view reads it for itself from
    /// then on.
    EveryMove(Holding),
    /// `bdi gates`'s: the watcher heard as a producer covering each
    /// project, which the run's config `reaches` as it says.
    WhatAProducerWould {
        reaches: BTreeMap<String, Reach>,
        /// The change each project's answer stood at when it last vouched,
        /// with no answer since that could not. A project missing here has
        /// its next vouch told as a change.
        vouched_at: Mutex<BTreeMap<String, u64>>,
    },
}

/// What one line from the watcher moved.
enum Moved {
    /// The answer for a project closed, saying what the last did not.
    Answer(String),
    /// The answer for a project closed, and only its time is new.
    Nothing(String),
    /// Who watches the beads of a project.
    Watches(String),
}

/// What the run is told of one project.
enum Telling {
    Heard(Heard),
    /// The watcher answers for it as it did.
    Vouched {
        project: String,
        as_of: Option<DateTime<Utc>>,
    },
    /// The watcher no longer answers for it.
    Unanswered(String),
}

impl Telling {
    /// Whether anything is left to take this from `report`.
    fn to(self, report: &dyn Report) -> bool {
        match self {
            Telling::Heard(heard) => report.report(heard),
            Telling::Vouched { project, as_of } => report.vouched(project, as_of),
            Telling::Unanswered(project) => report.unanswered(project),
        }
    }
}

impl Tells {
    /// What the run is told of `moved`, as the watcher now holds `said`.
    fn of(&self, said: &Watcher, moved: &Moved) -> Option<Telling> {
        match (self, moved) {
            (Tells::EveryMove(_), Moved::Nothing(project)) if said.answers_for(project) => {
                let told = said.current.get(project)?;
                Some(Telling::Vouched {
                    project: project.clone(),
                    as_of: told.as_of.filter(|_| told.unreachable.is_none()),
                })
            }
            (
                Tells::EveryMove(_),
                Moved::Answer(project) | Moved::Nothing(project) | Moved::Watches(project),
            ) => Some(Telling::Heard(Heard::Changed(project.clone()))),
            (Tells::WhatAProducerWould { .. }, Moved::Watches(_)) => None,
            (
                Tells::WhatAProducerWould {
                    reaches,
                    vouched_at,
                },
                Moved::Answer(project) | Moved::Nothing(project),
            ) => {
                let told = said.current.get(project)?;
                let vouches = told.unreachable.is_none()
                    && !told.lapsed
                    && reaches
                        .get(project)
                        .is_some_and(|reach| told.reach.as_ref() == Some(reach));
                let mut vouched_at = vouched_at.lock().unwrap_or_else(PoisonError::into_inner);
                if !vouches {
                    return vouched_at
                        .remove(project)
                        .map(|_| Telling::Unanswered(project.clone()));
                }
                let before = vouched_at.insert(project.clone(), told.change);
                Some(Telling::Heard(if before == Some(told.change) {
                    Heard::Covered(project.clone())
                } else {
                    Heard::Changed(project.clone())
                }))
            }
        }
    }

    /// What the run is told of the watcher going, which had answered for
    /// each of `projects`.
    fn of_going(&self, projects: Vec<String>) -> Vec<Telling> {
        match self {
            Tells::EveryMove(_) => projects
                .into_iter()
                .map(|project| Telling::Heard(Heard::Changed(project)))
                .collect(),
            Tells::WhatAProducerWould { vouched_at, .. } => {
                let mut vouched_at = vouched_at.lock().unwrap_or_else(PoisonError::into_inner);
                projects
                    .into_iter()
                    .filter(|project| vouched_at.remove(project).is_some())
                    .map(Telling::Unanswered)
                    .collect()
            }
        }
    }
}

/// What the watcher says of each project, heard as a producer covering the
/// project would say it, with the beads it holds of each, by a run that
/// reads a project for itself once the watcher has gone. A watcher that is
/// not there, or goes, is looked for again every `again_every`. Dropping it
/// hangs up.
pub struct AsAProducer {
    watcher: Arc<Shared>,
}

impl AsAProducer {
    /// Watch each of `projects` on the watcher at `at`, and report to
    /// `report` an answer that brought beads as a change and one that
    /// brought none as a vouch. An answer from a tracker the project's
    /// config does not reach, one the watcher could not read, and one it
    /// holds since its own producer fell silent leave the project for the
    /// run to read for itself. The first of them after a vouch is reported
    /// as the watcher no longer answering for the project, so the run reads
    /// it, and the rest as nothing, as is who watches a bead. The first
    /// answer to vouch after them is a change. The watcher going is reported
    /// as it no longer answering for each project it vouched for, since the
    /// run reads each for itself from then on.
    pub fn heard_from(
        at: Option<&Path>,
        projects: &[Project],
        report: impl Report,
        again_every: Duration,
    ) -> Self {
        let reaches = projects
            .iter()
            .map(|project| (project.name.clone(), project.reach()))
            .collect();
        let staying = Staying {
            report: Box::new(report),
            tells: Tells::WhatAProducerWould {
                reaches,
                vouched_at: Mutex::default(),
            },
            again_every,
        };
        let names = projects.iter().map(|project| project.name.as_str());
        Self {
            watcher: listening(at, names, Finished::Whole, WEDGED_AFTER, Some(staying)),
        }
    }

    /// Every bead the watcher holds of `project`, waiting no longer than
    /// `waiting_at_most` until it has said them, or the failure it met
    /// reaching the tracker. Nothing where it does not answer for the
    /// project from the tracker the project's config reaches in that time,
    /// or holds it as lapsed, which leaves the project to be read some other
    /// way.
    pub fn holds(
        &self,
        project: &Project,
        waiting_at_most: Duration,
    ) -> Option<Result<Vec<Arc<Bead>>, OpenFailure>> {
        let told = self
            .watcher
            .answer_within(&project.name, waiting_at_most)
            .told()
            .filter(|told| !told.lapsed && told.reach.as_ref() == Some(&project.reach()))?;
        Some(match &told.unreachable {
            Some(failure) => Err(reached_as(failure)),
            None => Ok(told
                .beads
                .values()
                .map(|listed| Arc::clone(&listed.bead))
                .collect()),
        })
    }
}

impl Drop for AsAProducer {
    fn drop(&mut self) {
        self.watcher.stop();
    }
}

impl<O: Trackers> Through<O> {
    /// Watch each of `projects` on the watcher at `at`, reading through
    /// `otherwise` every project it does not answer for. A watcher that is
    /// not there leaves every project to `otherwise`.
    pub fn watcher_at<'p>(
        at: Option<&Path>,
        projects: impl IntoIterator<Item = &'p str>,
        otherwise: O,
    ) -> Self {
        Self::hearing(at, projects, Finished::Whole, otherwise, WEDGED_AFTER, None)
    }

    /// As [`Self::watcher_at`], asking the watcher for each finished bead
    /// without its free text, as `bd list --brief` prints it.
    pub fn briefly_at<'p>(
        at: Option<&Path>,
        projects: impl IntoIterator<Item = &'p str>,
        otherwise: O,
    ) -> Self {
        Self::hearing(at, projects, Finished::Brief, otherwise, WEDGED_AFTER, None)
    }

    /// Take a project's answer only once it is as new as where `head` says
    /// its journal ends, waiting up to `for_at_most` from now across the
    /// whole run. A project the watcher has not caught up on by then is taken
    /// as it stands and named by [`Trackers::behind_the_journal`], since a
    /// read through `otherwise` would add to what the watcher is slow under.
    /// One whose journal gives no head, or whose answer says no `seq`, is
    /// taken as it stands too.
    pub fn catching_up(
        mut self,
        head: impl Fn(&Project) -> Option<u64> + Send + Sync + 'static,
        for_at_most: Duration,
    ) -> Self {
        self.catching_up = Some(CatchingUp {
            head: Box::new(head),
            until: Instant::now() + for_at_most,
            behind: Mutex::default(),
        });
        self
    }

    /// As [`Self::watcher_at`], for a run that stays. Each answer the
    /// watcher closes is said on `telling`, as a producer's report is, or as
    /// a vouch where nothing in it has moved. A
    /// watcher that goes is looked for again every `again_every`, as one
    /// that was not there is. What it last said of each project stands
    /// until it has been gone as long as a run waits on a watcher to answer,
    /// and a point within `again_every` past that. Each project no watcher
    /// has answered by then is said on `telling`, and read through
    /// `otherwise` from then on.
    pub fn staying<'p>(
        at: Option<&Path>,
        projects: impl IntoIterator<Item = &'p str>,
        otherwise: O,
        telling: impl Report,
        again_every: Duration,
    ) -> Self {
        let staying = Staying {
            report: Box::new(telling),
            tells: Tells::EveryMove(Holding {
                at_least: WEDGED_AFTER,
                staggered_by: a_point_within(again_every),
            }),
            again_every,
        };
        Self::hearing(
            at,
            projects,
            Finished::Whole,
            otherwise,
            WEDGED_AFTER,
            Some(staying),
        )
    }

    fn hearing<'p>(
        at: Option<&Path>,
        projects: impl IntoIterator<Item = &'p str>,
        finished: Finished,
        otherwise: O,
        patience: Duration,
        staying: Option<Staying>,
    ) -> Self {
        Self {
            at: at.map(Path::to_path_buf),
            watcher: listening(at, projects, finished, patience, staying),
            otherwise,
            catching_up: None,
        }
    }

    /// Whether the watcher is answering this run for `project`, from the
    /// tracker its config reaches, so that it says when the project moves.
    pub fn answers_for(&self, project: &str) -> bool {
        self.watcher.said().answers_for(project)
    }

    /// Have the watcher read again every project it is watched for, as a
    /// producer's report has it read a project.
    pub fn asks_again(&self) {
        let asked = self.watcher.said().asked.clone();
        self.says(asked.into_iter().map(Heard::Changed).collect());
    }

    /// Say to the watcher what a producer said to this run, so that what
    /// it holds, which this run reads, takes it in.
    pub fn passes_on(&self, heard: Heard) {
        self.says(vec![heard]);
    }

    /// Say each of `heard` to the watcher, as a producer would. Nothing
    /// where there is no watcher to say it to.
    fn says(&self, heard: Vec<Heard>) {
        let Some(at) = self.at.clone() else {
            return;
        };
        if self.watcher.said().writing.is_none() {
            return;
        }
        // On a thread of its own, so that a watcher slow to take the
        // connection holds up nobody.
        thread::spawn(move || {
            let Some((mut to, mut from)) = connected_to(&at, WEDGED_AFTER) else {
                return;
            };
            for heard in heard {
                if writeln!(to, "{}", heard.line()).is_err() || !answered(&mut from, WEDGED_AFTER) {
                    return;
                }
            }
        });
    }
}

impl<O> Drop for Through<O> {
    fn drop(&mut self) {
        self.watcher.stop();
    }
}

/// What the watcher at `at` says of each of `projects`, heard on a thread
/// of its own from now on. A watcher that is not there leaves it saying
/// nothing.
fn listening<'p>(
    at: Option<&Path>,
    projects: impl IntoIterator<Item = &'p str>,
    finished: Finished,
    patience: Duration,
    staying: Option<Staying>,
) -> Arc<Shared> {
    let watcher = Arc::new(Shared {
        said: Mutex::new(Watcher {
            connecting: at.is_some(),
            stays: staying.is_some(),
            finished,
            patience,
            asked: projects.into_iter().map(str::to_string).collect(),
            ..Watcher::default()
        }),
        moved: Condvar::new(),
    });
    if let Some(at) = at {
        let at = at.to_path_buf();
        let hearing = Arc::clone(&watcher);
        let staying = staying.map(Arc::new);
        thread::spawn(move || hear(&at, &hearing, patience, staying.as_ref()));
    }
    watcher
}

impl<O: Trackers> Trackers for Through<O> {
    fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
        let reply = self
            .watcher
            .answer_for(&project.name)
            .if_from_the_tracker_of(project);
        let reply = match (reply, &self.catching_up) {
            (Reply::Told(told), Some(catching_up)) if told.seq.is_some() => {
                match (catching_up.head)(project) {
                    Some(head) => self
                        .watcher
                        .caught_up(&project.name, head, catching_up.until),
                    None => self.watcher.answer_for(&project.name),
                }
                .if_from_the_tracker_of(project)
            }
            (reply, _) => reply,
        };
        self.watcher
            .said()
            .answered_around(&project.name, matches!(reply, Reply::Unanswered));
        if let Some(catching_up) = &self.catching_up {
            let gives_old_rows =
                matches!(&reply, Reply::Behind(told) if told.unreachable.is_none());
            catching_up.took(&project.name, gives_old_rows);
        }
        match reply {
            Reply::Told(told) | Reply::Behind(told) => match &told.unreachable {
                Some(failure) => Err(reached_as(failure)),
                None => Ok(Box::new(Answered(told))),
            },
            Reply::StillReading => Err(OpenFailure::StillReading),
            Reply::Unanswered => self.otherwise.of(project),
        }
    }

    fn unanswered_by_the_watcher(&self) -> BTreeSet<String> {
        self.watcher.said().unanswered()
    }

    fn behind_the_journal(&self) -> BTreeSet<String> {
        self.catching_up
            .as_ref()
            .map(|catching_up| catching_up.behind().clone())
            .unwrap_or_default()
    }

    fn watches(&self, project: &str) -> Option<Watches> {
        let said = self.watcher.said();
        let told = said.current.get(project)?;
        said.answers_for(project).then(|| Watches {
            agent_sessions: said.watches.get(project).cloned().unwrap_or_default(),
            whole: told.watching,
        })
    }

    fn the_watcher_is_down(&self) -> bool {
        self.watcher.said().down
    }
}

impl CatchingUp {
    fn behind(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.behind.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Note whether the rows last taken for `project` are `old`.
    fn took(&self, project: &str, old: bool) {
        if old {
            self.behind().insert(project.to_string());
        } else {
            self.behind().remove(project);
        }
    }
}

/// What the watcher has said on the connection to it.
#[derive(Default)]
struct Watcher {
    /// Where watch lines go, for as long as there is a connection. Nothing
    /// once the watcher has gone, wedged or said something this run cannot
    /// read.
    writing: Option<UnixStream>,
    /// Whether the first connection is still being made, which an ask waits
    /// out.
    connecting: bool,
    /// Whether the watcher has sent this run a line. A connection is given
    /// up on once it has carried none for as long as the patience, so for a
    /// run that connects once, one still up that has carried any is a
    /// watcher that is alive.
    heard: bool,
    /// Whether the run has finished with the watcher.
    stopped: bool,
    /// Whether the run goes on listening once it has its answers.
    stays: bool,
    /// How the run asks to be sent a finished bead.
    finished: Finished,
    patience: Duration,
    /// The projects the run watches, each sent a watch line on every
    /// connection.
    asked: BTreeSet<String>,
    /// The projects the watcher said it does not read.
    refused: BTreeSet<String>,
    /// The projects the watcher is answering around: refused, or answered
    /// from a tracker it reaches another way, so read by this run itself.
    around: BTreeSet<String>,
    /// Each project as of the last freshness line closing an answer for it.
    current: BTreeMap<String, Arc<Told>>,
    /// The answers that have begun and not yet closed.
    arriving: BTreeMap<String, Told>,
    /// The agent sessions watching each bead, by project and then by id. A
    /// bead nobody watches is not held.
    watches: BTreeMap<String, BTreeMap<String, BTreeSet<String>>>,
    /// How many answers have changed what a project holds, over every
    /// connection, which numbers each project's beads.
    changes: u64,
    /// The projects a watcher that has gone answered for and none has
    /// answered for since, each held in `current` as it last stood, under
    /// the hold that began when a watcher lost it.
    held: BTreeMap<String, u64>,
    /// The projects whose hold is up, which this run reads for itself until
    /// a watcher answers for them again.
    given_up: BTreeSet<String>,
    /// The projects a wait ran out on, or a silent watcher was given up on
    /// before answering for. No wait is spent on one again until a watcher
    /// answers for it.
    slow_to_answer: BTreeSet<String>,
    /// The hold the watcher's going began, which nothing times yet.
    untimed: Option<u64>,
    holds: u64,
    /// Whether a watcher that answered this run has gone, with none
    /// answering since.
    down: bool,
}

/// One project as the watcher last said it stood.
#[derive(Debug, Clone, Default)]
struct Told {
    /// Shared with the answer before, and copied only by a line that
    /// changes it.
    beads: Arc<BTreeMap<String, Listed>>,
    /// The change that left the beads as they stand.
    change: u64,
    as_of: Option<DateTime<Utc>>,
    unreachable: Option<TrackerFailure>,
    /// How the watcher's config reaches the tracker, where it said.
    reach: Option<Reach>,
    /// Whether the watcher said it sent who watches the project's beads
    /// ahead of this answer.
    watching: bool,
    /// Whether the watcher said the project has lapsed since it was last
    /// vouched for.
    lapsed: bool,
    /// The `seq` of the project's journal that the beads are at least as
    /// new as, where the watcher said.
    seq: Option<u64>,
}

impl Told {
    /// Whether a view would take from this what it did from `before`, but for
    /// when it was current.
    fn says_the_same_as(&self, before: &Told) -> bool {
        let Told {
            beads: _,
            change,
            as_of: _,
            unreachable,
            reach,
            watching,
            lapsed: _,
            seq: _,
        } = self;
        *change == before.change
            && *unreachable == before.unreachable
            && *reach == before.reach
            && *watching == before.watching
    }
}

/// One bead as the watcher sent it, with the readiness bd gives it.
#[derive(Debug, Clone)]
struct Listed {
    bead: Arc<Bead>,
    bd: BeadReadiness,
}

#[derive(Debug, Clone, Deserialize)]
struct BeadReadiness {
    ready: bool,
    blocked_by: Vec<String>,
}

/// Every line the watcher sends about a watch, with the kinds this run
/// does nothing with taken as one. `line_of` reads a bead line.
#[derive(Deserialize)]
#[serde(tag = "line", rename_all = "kebab-case")]
enum Line {
    #[serde(skip)]
    Bead {
        project: String,
        bd: BeadReadiness,
        bead: Arc<Bead>,
    },
    Gone {
        project: String,
        id: String,
    },
    Freshness {
        project: String,
        as_of: Option<DateTime<Utc>>,
        tracker: TrackerState,
        protocol: Option<u32>,
        reach: Option<Box<Reach>>,
        #[serde(default)]
        watching: bool,
        #[serde(default)]
        lapsed: bool,
        #[serde(default)]
        seq: Option<u64>,
    },
    Refused {
        asked: String,
        #[serde(default)]
        reason: String,
    },
    Watching {
        project: String,
        id: String,
        agent_sessions: BTreeSet<String>,
    },
    #[serde(other)]
    Other,
}

const WATCH_ALL: &str = "watch-all";
const BEAD: &str = "bead";
const BRIEF: &str = "brief";
const MALFORMED: &str = "malformed";

/// How a finished bead is sent: whole, or without the free text
/// `bd list --brief` leaves out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Finished {
    #[default]
    Whole,
    Brief,
}

impl Finished {
    /// The line watching every bead of `project`.
    fn watch_line(self, project: &str) -> String {
        match self {
            Finished::Whole => format!("{WATCH_ALL} {project}"),
            Finished::Brief => format!("{WATCH_ALL} {project} {BRIEF}"),
        }
    }
}

impl Shared {
    fn said(&self) -> MutexGuard<'_, Watcher> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The run has finished with the watcher.
    fn stop(&self) {
        let mut said = self.said();
        said.stopped = true;
        said.hang_up();
    }

    /// What the watcher says of `project`, waiting until it has said it, or
    /// for as long as the watcher's patience.
    fn answer_for(&self, project: &str) -> Reply {
        self.answer_within(project, Duration::MAX)
    }

    /// What the watcher says of `project` once it is as new as `head` in
    /// the project's journal, or says no `seq` to tell, waiting until
    /// `until`. What it last said is behind where it has not caught up by
    /// then, and unanswered where it stops answering first.
    fn caught_up(&self, project: &str, head: u64, until: Instant) -> Reply {
        let mut said = self.said();
        loop {
            let Some(told) = said.current.get(project) else {
                return Reply::Unanswered;
            };
            if told.seq.is_none_or(|seq| seq >= head) {
                return Reply::Told(Arc::clone(told));
            }
            if said.writing.is_none() {
                return Reply::Unanswered;
            }
            let Some(left) = until
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
            else {
                return Reply::Behind(Arc::clone(told));
            };
            said = self
                .moved
                .wait_timeout(said, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// As [`Self::answer_for`], waiting no longer than `waiting_at_most`
    /// where that is less than the watcher's patience. A wait that ends
    /// before the patience runs out leaves the watcher connected. One that
    /// lasts it hangs up, unless the run reads once and the watcher is alive,
    /// which is then still reading the project. Either way, no wait is spent
    /// on the project again until a watcher answers for it.
    fn answer_within(&self, project: &str, waiting_at_most: Duration) -> Reply {
        let mut said = self.said();
        said.ask(project);
        if said.given_up.contains(project) {
            return Reply::Unanswered;
        }
        let whole_patience = waiting_at_most >= said.patience;
        let giving_up = Instant::now() + waiting_at_most.min(said.patience);
        loop {
            if let Some(told) = said.current.get(project) {
                return Reply::Told(Arc::clone(told));
            }
            let watching = said.connecting || said.writing.is_some();
            if said.refused.contains(project) || !watching {
                return Reply::Unanswered;
            }
            if said.slow_to_answer.contains(project) {
                return said.slow();
            }
            let Some(left) = giving_up
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
            else {
                said.slow_to_answer.insert(project.to_string());
                let slow = said.slow();
                // A wait shorter than the patience does not say the watcher
                // is wedged.
                if whole_patience && matches!(slow, Reply::Unanswered) {
                    said.hang_up();
                }
                return slow;
            };
            said = self
                .moved
                .wait_timeout(said, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Watcher {
    /// Count `project` among the ones the watcher answers around where it
    /// is still answering this run and left the project unanswered. A
    /// watcher that has gone answers around nothing: every project is this
    /// run's to read then.
    fn answered_around(&mut self, project: &str, unanswered: bool) {
        let answering = (self.current.contains_key(project) && !self.held.contains_key(project))
            || self.refused.contains(project);
        if unanswered && answering {
            self.around.insert(project.to_string());
        } else {
            self.around.remove(project);
        }
    }

    /// Whether a watcher connected now answers for `project`, and this run
    /// takes its answer.
    fn answers_for(&self, project: &str) -> bool {
        self.current.contains_key(project)
            && !self.around.contains(project)
            && !self.held.contains_key(project)
    }

    /// The projects a watcher that is answering leaves to this run: those
    /// it answers around, and each whose hold ran out and that it has not
    /// answered for since.
    fn unanswered(&self) -> BTreeSet<String> {
        let mut unanswered = self.around.clone();
        if !self.down {
            unanswered.extend(self.given_up.iter().cloned());
        }
        unanswered
    }

    /// The watcher has said nothing for its patience, so it is given up on.
    /// Every project it has left unanswered has had its wait, whether or not
    /// a caller's own ran out first.
    fn fell_silent(&mut self) {
        let unanswered = self
            .asked
            .iter()
            .filter(|project| !self.current.contains_key(*project));
        self.slow_to_answer.extend(unanswered.cloned());
        self.hang_up();
    }

    /// What a wait that ran out on a project says of it. A run that stays
    /// reads the project for itself, and so does one whose watcher has said
    /// nothing at all.
    fn slow(&self) -> Reply {
        if self.heard && !self.stays {
            Reply::StillReading
        } else {
            Reply::Unanswered
        }
    }

    /// Watch `project` from now on, sending its watch line once.
    fn ask(&mut self, project: &str) {
        if self.asked.insert(project.to_string()) {
            self.watch(project);
        }
    }

    /// Send the watch line for `project`, where there is a connection to
    /// send it on.
    fn watch(&mut self, project: &str) {
        let line = self.finished.watch_line(project);
        let sent = self
            .writing
            .as_mut()
            .map(|to| writeln!(to, "{line}").is_ok());
        if sent == Some(false) {
            self.hang_up();
        }
    }

    /// Take `to` as the connection to the watcher, and watch every project
    /// on it. False where the run has finished with the watcher.
    fn connected(&mut self, to: UnixStream) -> bool {
        self.connecting = false;
        if self.stopped {
            let _ = to.shutdown(Shutdown::Both);
            return false;
        }
        self.writing = Some(to);
        for project in self.asked.clone() {
            self.watch(&project);
        }
        true
    }

    /// Stop watching, so that the thread hearing the watcher finds the
    /// connection closed.
    fn hang_up(&mut self) {
        self.connecting = false;
        if let Some(to) = self.writing.take() {
            let _ = to.shutdown(Shutdown::Both);
        }
    }

    /// The watcher has gone, having taken the connection where `reached`.
    /// A view holds every answer as it stands, and any other run that stays
    /// forgets them, since it can no longer keep them current. Either is
    /// told which projects have moved.
    fn gone(&mut self, staying: Option<&Staying>, reached: bool) -> Vec<String> {
        self.hang_up();
        let Some(staying) = staying else {
            return Vec::new();
        };
        self.down |= reached && !self.current.is_empty();
        self.arriving.clear();
        self.refused.clear();
        self.watches.clear();
        let mut changed = std::mem::take(&mut self.around);
        match staying.tells {
            Tells::EveryMove(_) => {
                let lost: Vec<String> = self
                    .current
                    .keys()
                    .filter(|project| !self.held.contains_key(*project))
                    .cloned()
                    .collect();
                if !lost.is_empty() {
                    self.holds += 1;
                    self.untimed = Some(self.holds);
                }
                for project in lost {
                    self.held.insert(project.clone(), self.holds);
                    changed.insert(project);
                }
            }
            Tells::WhatAProducerWould { .. } => {
                changed.extend(std::mem::take(&mut self.current).into_keys());
            }
        }
        changed.into_iter().collect()
    }

    /// The hold to time on what the watcher's going newly held, where it
    /// held anything a hold was not already running on.
    fn hold_begins(&mut self) -> Option<u64> {
        self.untimed.take()
    }

    /// `hold` is up, so each project still held under it is this run's to
    /// read, and is named.
    fn hold_ends(&mut self, hold: u64) -> Vec<String> {
        let given_up: Vec<String> = self
            .held
            .iter()
            .filter(|(_, under)| **under == hold)
            .map(|(project, _)| project.clone())
            .collect();
        for project in &given_up {
            self.held.remove(project);
            self.current.remove(project);
            self.given_up.insert(project.clone());
        }
        given_up
    }

    /// A watcher has answered for `project`, so nothing holds it and it is
    /// no longer this run's to read.
    fn answered(&mut self, project: &str) {
        self.down = false;
        self.held.remove(project);
        self.given_up.remove(project);
        self.slow_to_answer.remove(project);
    }

    /// Take one line into what has been said, and say which project's
    /// answer it closed or whose watches it moved. Nothing where it cannot be
    /// taken, which is a watcher this run cannot read.
    fn take(&mut self, line: Line) -> Option<Option<Moved>> {
        self.heard = true;
        match line {
            Line::Bead { project, bd, bead } => {
                let listed = Listed { bead, bd };
                Arc::make_mut(&mut self.arriving(&project).beads)
                    .insert(listed.bead.id.clone(), listed);
            }
            Line::Gone { project, id } => {
                Arc::make_mut(&mut self.arriving(&project).beads).remove(&id);
            }
            Line::Freshness {
                project,
                as_of,
                tracker,
                protocol,
                reach,
                watching,
                lapsed,
                seq,
            } => {
                if protocol != Some(PROTOCOL) {
                    return None;
                }
                let standing = self.standing(&project);
                let before = standing.clone();
                let mut told = match (self.arriving.remove(&project), standing) {
                    (None, Some(standing)) => standing,
                    (arrived, _) => {
                        self.changes += 1;
                        Told {
                            change: self.changes,
                            ..arrived.unwrap_or_default()
                        }
                    }
                };
                told.as_of = as_of;
                told.reach = reach.map(|reach| *reach);
                told.watching = watching;
                told.lapsed = lapsed;
                told.seq = seq;
                told.unreachable = match tracker {
                    TrackerState::Unreachable(failure) => Some(failure),
                    _ => None,
                };
                let is_as_before = before.is_some_and(|before| told.says_the_same_as(&before));
                self.current.insert(project.clone(), Arc::new(told));
                self.answered(&project);
                return Some(Some(if is_as_before {
                    Moved::Nothing(project)
                } else {
                    Moved::Answer(project)
                }));
            }
            // A watcher from before the brief form refuses it as malformed.
            Line::Refused { reason, .. }
                if self.finished == Finished::Brief && reason == MALFORMED =>
            {
                return None;
            }
            Line::Refused { asked, .. } => {
                let project = asked.strip_prefix(WATCH_ALL)?.trim();
                let project = match self.finished {
                    Finished::Whole => project,
                    Finished::Brief => project.strip_suffix(BRIEF)?.trim_end(),
                };
                self.refused.insert(project.to_string());
            }
            Line::Watching {
                project,
                id,
                agent_sessions,
            } => {
                let watched = self.watches.entry(project.clone()).or_default();
                if agent_sessions.is_empty() {
                    watched.remove(&id);
                } else {
                    watched.insert(id, agent_sessions);
                }
                return Some(Some(Moved::Watches(project)));
            }
            Line::Other => {}
        }
        Some(None)
    }

    /// The answer for `project` that has begun, beginning it from what was
    /// last said of the project where it has not.
    fn arriving(&mut self, project: &str) -> &mut Told {
        if !self.arriving.contains_key(project) {
            let begun = self.standing(project).unwrap_or_default();
            self.arriving.insert(project.to_string(), begun);
        }
        self.arriving.get_mut(project).expect("begun above")
    }

    /// What `project`'s next answer begins from: what was last said of it on
    /// this connection. An answer a watcher that has gone gave is not one,
    /// because a watch starts from every bead the project holds.
    fn standing(&self, project: &str) -> Option<Told> {
        if self.held.contains_key(project) {
            return None;
        }
        self.current.get(project).map(|told| (**told).clone())
    }
}

/// Connect to the watcher at `at` and hear it until it goes, then look for
/// it again where the run stays.
fn hear(at: &Path, shared: &Arc<Shared>, patience: Duration, staying: Option<&Arc<Staying>>) {
    loop {
        let connection = connected_to(at, patience);
        let heard = connection.is_some_and(|(to, from)| {
            let watching = shared.said().connected(to);
            shared.moved.notify_all();
            watching && {
                watch(from, shared, patience, staying.map(Arc::as_ref));
                true
            }
        });
        let gone = shared.said().gone(staying.map(Arc::as_ref), heard);
        shared.moved.notify_all();
        let Some(staying) = staying else {
            return;
        };
        if heard {
            for telling in staying.tells.of_going(gone) {
                if !telling.to(staying.report.as_ref()) {
                    return;
                }
            }
        }
        if let Tells::EveryMove(holding) = staying.tells {
            let hold = shared.said().hold_begins();
            if let Some(hold) = hold {
                let up_in = holding.at_least + holding.staggered_by;
                let shared = Arc::clone(shared);
                let staying = Arc::clone(staying);
                thread::spawn(move || hold_until(up_in, hold, &shared, &staying));
            }
        }
        thread::sleep(staying.again_every);
        if shared.said().stopped {
            return;
        }
    }
}

/// Wait out `hold`, then tell the run of each project it still held, which
/// the run reads for itself from then on.
fn hold_until(up_in: Duration, hold: u64, shared: &Shared, staying: &Staying) {
    thread::sleep(up_in);
    let given_up = shared.said().hold_ends(hold);
    shared.moved.notify_all();
    for project in given_up {
        if !staying.report.report(Heard::Changed(project)) {
            return;
        }
    }
}

/// A point drawn at random within `over`, fresh at every draw and in every
/// process.
fn a_point_within(over: Duration) -> Duration {
    // A float has 53 bits of mantissa, so the top 53 bits of the draw divide
    // to a fraction that cannot round up to one.
    const BITS: u32 = 53;
    let drawn = RandomState::new().hash_one(()) >> (u64::BITS - BITS);
    over.mul_f64(drawn as f64 / (1u64 << BITS) as f64)
}

/// Take every line the watcher sends on `from` until it goes, wedges or
/// says something this run cannot read.
fn watch(
    mut from: BufReader<UnixStream>,
    shared: &Shared,
    patience: Duration,
    staying: Option<&Staying>,
) {
    loop {
        let heard = next(&mut from, Instant::now() + patience);
        // Told once the lock is let go, since a report can wait on its
        // reader.
        let (taken, telling) = {
            let mut said = shared.said();
            if matches!(&heard, Err(ended) if ended.kind() == ErrorKind::TimedOut) {
                said.fell_silent();
            }
            let taken = heard.ok().and_then(|line| said.take(line));
            let telling = taken.as_ref().and_then(|moved| {
                let staying = staying?;
                Some((staying, staying.tells.of(&said, moved.as_ref()?)?))
            });
            (taken, telling)
        };
        shared.moved.notify_all();
        if taken.is_none() {
            return;
        }
        if let Some((staying, telling)) = telling {
            if !telling.to(staying.report.as_ref()) {
                return;
            }
        }
    }
}

/// How long a watcher may take to answer a run asking only whether it is
/// there, which is a run waiting to open its screen, and a write waiting to
/// be told to it.
const ANSWERING_WITHIN: Duration = Duration::from_secs(2);

/// Tell the watcher at `at` that `bdi` has just written to `project`, and
/// wait for its answer, which it gives once it has taken the report. Nothing
/// where no watcher answers there in time.
pub fn tell_of_a_change(at: Option<&Path>, project: &str) {
    let Some((mut to, mut from)) = at.and_then(|at| connected_to(at, ANSWERING_WITHIN)) else {
        return;
    };
    if writeln!(to, "{}", Heard::Written(project.to_string()).line()).is_ok() {
        answered(&mut from, ANSWERING_WITHIN);
    }
}

/// Whether a watcher answers at `at`.
pub fn answers(at: Option<&Path>) -> bool {
    at.is_some_and(|at| connected_to(at, ANSWERING_WITHIN).is_some())
}

/// A connection to the watcher at `at`, giving up on it where it takes no
/// connection, or any one write, within `patience`. Nothing where the socket
/// is one another user could have put there.
fn connected_to(at: &Path, patience: Duration) -> Option<(UnixStream, BufReader<UnixStream>)> {
    if !changes::only_this_user_holds(at) {
        return None;
    }
    let (connected, connection) = mpsc::channel();
    let at = at.to_path_buf();
    // ponytail: a connection never taken leaves its thread waiting until the
    // watcher takes it or the run exits.
    thread::spawn(move || connected.send(UnixStream::connect(at)));
    let to = connection.recv_timeout(patience).ok()?.ok()?;
    bounded(to.set_write_timeout(Some(patience))).ok()?;
    let from = BufReader::new(to.try_clone().ok()?);
    Some((to, from))
}

/// Fails where a timeout could not be set on a connection. macOS refuses
/// every option on a connection closed both ways, as one is once the
/// watcher has gone, and such a connection never waits: a read takes what
/// the watcher sent before it went, and a write fails at once.
fn bounded(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(refused) if refused.kind() != ErrorKind::InvalidInput => Err(refused),
        _ => Ok(()),
    }
}

/// Whether the watcher answered the line a producer last said on `from`
/// within `patience`. It reads no line it cannot answer, so a producer that
/// goes before the answer comes can lose every line after it. Alive lines on
/// the way are passed over, and count against the patience.
fn answered(from: &mut BufReader<UnixStream>, patience: Duration) -> bool {
    let giving_up = Instant::now() + patience;
    while let Ok(line) = finished_before(from, giving_up) {
        if !line.starts_with(b"{") {
            return true;
        }
    }
    false
}

/// The next line the watcher finishes sending on `from` before
/// `giving_up`. Fails as [`finished_before`] does, and where it sent
/// something that is not a line about a watch.
fn next(from: &mut BufReader<UnixStream>, giving_up: Instant) -> io::Result<Line> {
    line_of(&finished_before(from, giving_up)?).ok_or_else(|| ErrorKind::InvalidData.into())
}

/// What one line the watcher sent says. Nothing where it is not a line
/// about a watch, or is a bead line whose row is not a bead.
///
/// A bead line is nearly every line, and is read straight into its bead.
/// Any other is read through `Line`'s tag, which copies the line first.
fn line_of(text: &[u8]) -> Option<Line> {
    #[derive(Deserialize)]
    struct Kind<'a> {
        #[serde(borrow)]
        line: Cow<'a, str>,
    }
    #[derive(Deserialize)]
    struct BeadLine {
        project: String,
        bd: BeadReadiness,
        row: Fields,
    }
    if serde_json::from_slice::<Kind>(text).ok()?.line != BEAD {
        return serde_json::from_slice(text).ok();
    }
    let BeadLine { project, bd, row } = serde_json::from_slice(text).ok()?;
    Some(Line::Bead {
        project,
        bd,
        bead: Arc::new(bead_of(row).ok()?),
    })
}

/// The next line the watcher finishes sending on `from` before
/// `giving_up`, without its newline. Fails with [`ErrorKind::TimedOut`]
/// where it finished none by then, and with another kind where the
/// connection closed or could not be read.
fn finished_before(from: &mut BufReader<UnixStream>, giving_up: Instant) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let left = giving_up
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(ErrorKind::TimedOut)?;
        bounded(from.get_ref().set_read_timeout(Some(left)))?;
        // Linux never restarts a socket read with a timeout after a signal.
        let arrived = match from.fill_buf() {
            Ok(arrived) => arrived,
            Err(failed) if failed.kind() == ErrorKind::Interrupted => continue,
            // How a socket read's own timeout running out is reported.
            Err(failed) if failed.kind() == ErrorKind::WouldBlock => {
                return Err(ErrorKind::TimedOut.into())
            }
            Err(failed) => return Err(failed),
        };
        if arrived.is_empty() {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        match arrived.iter().position(|&byte| byte == b'\n') {
            Some(end) => {
                line.extend_from_slice(&arrived[..end]);
                from.consume(end + 1);
                return Ok(line);
            }
            None => {
                let taken = arrived.len();
                line.extend_from_slice(arrived);
                from.consume(taken);
            }
        }
    }
}

/// A tracker answering from what the watcher said of it.
struct Answered(Arc<Told>);

impl Tracker for Answered {
    /// The change that left the beads as they stand. The watcher sends only
    /// the beads that changed, so an answer that sent none has moved nothing
    /// a read takes.
    fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
        Some(Ok(format!("watcher change {}", self.0.change)))
    }

    fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
        Ok(self
            .0
            .beads
            .values()
            .map(|listed| Arc::clone(&listed.bead))
            .collect())
    }

    fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
        Ok(self
            .0
            .beads
            .iter()
            .filter(|(_, listed)| listed.bd.ready)
            .map(|(id, _)| id.clone())
            .collect())
    }

    fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
        Ok(self
            .0
            .beads
            .iter()
            .filter(|(_, listed)| !listed.bd.blocked_by.is_empty())
            .map(|(id, listed)| (id.clone(), listed.bd.blocked_by.clone()))
            .collect())
    }

    fn as_of(&self) -> Option<DateTime<Utc>> {
        self.0.as_of
    }
}

/// The failure a read of its own would have met, as the watcher reported
/// it: each kind back to the one that is drawn as it.
fn reached_as(failure: &TrackerFailure) -> OpenFailure {
    let (kind, command, why) = match failure {
        TrackerFailure::NoEnvironment { error } => {
            return OpenFailure::NoEnvironment {
                error: error.clone(),
            }
        }
        TrackerFailure::NoCredential => return OpenFailure::NoCredential,
        TrackerFailure::StillReading => return OpenFailure::StillReading,
        TrackerFailure::Auth { command } => (FailureKind::Auth, command, &None),
        TrackerFailure::Unavailable { command, said, .. } => {
            (FailureKind::Unavailable, command, said)
        }
        TrackerFailure::NotInstalled { command } => (FailureKind::NotInstalled, command, &None),
        TrackerFailure::Unstartable { command, error } => {
            (FailureKind::Unstartable, command, error)
        }
        TrackerFailure::InstalledUnstartable { command, error } => {
            (FailureKind::InstalledUnstartable, command, error)
        }
        TrackerFailure::Parse(_) => (FailureKind::Parse, &None, &None),
        TrackerFailure::UnknownFlag { command } => (FailureKind::UnknownFlag, command, &None),
    };
    let unreadable = match failure {
        TrackerFailure::Parse(unreadable) => Some(Box::new(unreadable.clone())),
        _ => None,
    };
    let unanswered = matches!(
        failure,
        TrackerFailure::Unavailable {
            unanswered: true,
            ..
        }
    );
    let ran = command.as_ref().map(|command| {
        Box::new(Ran {
            command: command.clone(),
            why: why.clone(),
            unanswered,
            at_cap: false,
        })
    });
    OpenFailure::Refused(RunFailure {
        kind,
        program: "bd".to_string(),
        detail: "the watcher could not read the tracker".to_string(),
        unreadable,
        ran,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::thread;

    use serde_json::json;

    use super::*;
    use crate::collect::bd::bead_of;
    use crate::collect::changes::testing::socket_temp_dir;
    use crate::collect::tracker::testing::{Fake, Fakes};
    use crate::config::Config;
    use crate::model::types::testing::{an_unplaced, an_unstarted, A_COMMAND};

    /// Long enough that a watcher which was going to answer has, and short
    /// enough that a test waiting in vain is not a hang.
    const A_MOMENT: Duration = Duration::from_secs(5);

    fn a_socket(named: &str) -> PathBuf {
        let dir = socket_temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory to put the socket in");
        dir.join("watcher.sock")
    }

    /// A watcher that answers the first connection with `lines`, then holds
    /// it open saying nothing more until the run hangs up.
    fn a_watcher_saying(named: &str, lines: Vec<String>) -> PathBuf {
        a_watcher_at(a_socket(named), lines)
    }

    fn a_watcher_at(at: PathBuf, lines: Vec<String>) -> PathBuf {
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            for line in lines {
                writeln!(connection, "{line}").expect("the run reads");
            }
            let _ = connection.read_to_end(&mut Vec::new());
        });
        at
    }

    /// A bead bd calls `ready` and blocked by `blocked_by`, which the
    /// watcher's own trees held back on a bead in another project.
    fn bead(project: &str, id: &str, ready: bool, blocked_by: &[&str]) -> String {
        json!({
            "line": "bead",
            "project": project,
            "ready": false,
            "blocked_by": ["fer-9"],
            "bd": { "ready": ready, "blocked_by": blocked_by },
            "row": { "id": id, "title": "re-point the dish", "status": "open",
                     "priority": 2, "issue_type": "task" },
        })
        .to_string()
    }

    fn fresh(project: &str, tracker: serde_json::Value) -> String {
        fresh_reaching(
            project,
            tracker,
            json!({ "path": format!("/srv/work/{project}"), "environment_command": null }),
        )
    }

    fn fresh_reaching(
        project: &str,
        tracker: serde_json::Value,
        reach: serde_json::Value,
    ) -> String {
        json!({
            "line": "freshness",
            "project": project,
            "as_of": "2026-08-30T11:59:30Z",
            "tracker": tracker,
            "events": "off",
            "protocol": 1,
            "watching": true,
            "reach": reach,
        })
        .to_string()
    }

    fn projects() -> Config {
        Config::from_toml(
            r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"

[[projects]]
name = "ferry"
path = "/srv/work/ferry"
"#,
        )
        .expect("the config parses")
    }

    fn project<'c>(cfg: &'c Config, named: &str) -> &'c Project {
        cfg.projects
            .iter()
            .find(|project| project.name == named)
            .expect("a configured project")
    }

    /// Both projects' own trackers, which the watcher should leave unasked
    /// wherever it answers.
    fn own_trackers() -> Fakes {
        Fakes::default()
            .with("dunwich", Fake::holding(Vec::new()))
            .with("ferry", Fake::holding(Vec::new()))
    }

    fn ids(tracker: &dyn Tracker) -> Vec<String> {
        tracker
            .all()
            .expect("the tracker answers")
            .into_iter()
            .map(|bead| bead.id.clone())
            .collect()
    }

    fn through<'t>(at: &Path, own: &'t Fakes, patience: Duration) -> Through<&'t Fakes> {
        Through::hearing(
            Some(at),
            ["dunwich", "ferry"],
            Finished::Whole,
            own,
            patience,
            None,
        )
    }

    /// The readiness taken is bd's, which is what a read of this run's own
    /// would have been told. The watcher's own trees decided `bdi`'s, and
    /// this run's trees decide it again.
    #[test]
    fn a_project_the_watcher_answers_for_is_read_from_its_answer_alone() {
        let at = a_watcher_saying(
            "watched-answers",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                bead("dunwich", "dun-2", false, &["dun-1"]),
                bead("dunwich", "dun-3", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = through(&at, &own, A_MOMENT);

        let tracker = through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert_eq!(ids(tracker.as_ref()), ["dun-1", "dun-2", "dun-3"]);
        assert_eq!(
            tracker.ready(),
            Ok(BTreeSet::from(["dun-1".to_string(), "dun-3".to_string()]))
        );
        assert_eq!(
            tracker.blocked(),
            Ok(BTreeMap::from([(
                "dun-2".to_string(),
                vec!["dun-1".to_string()]
            )]))
        );
        assert_eq!(
            tracker.as_of(),
            Some("2026-08-30T11:59:30Z".parse().expect("an instant"))
        );
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    /// An answer is what stands at its freshness line, so a change that has
    /// begun arriving and not closed is not read as half of one.
    #[test]
    fn a_change_is_taken_whole_at_the_freshness_line_closing_it() {
        let mut watcher = Watcher::default();
        let first = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let midway = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-2", true, &[]),
                gone("dun-1"),
                fresh("ferry", json!("ok")),
            ],
        );

        assert_eq!(ids(&first), ["dun-1"]);
        assert_eq!(ids(&midway), ["dun-1"]);
    }

    /// A hold no test outlasts unless it waits for it.
    const A_LONG_HOLD: Holding = Holding {
        at_least: Duration::from_secs(600),
        staggered_by: Duration::ZERO,
    };

    fn staying<'t>(
        at: &Path,
        own: &'t Fakes,
        again_every: Duration,
    ) -> (Through<&'t Fakes>, mpsc::Receiver<Heard>) {
        holding(at, own, again_every, A_LONG_HOLD)
    }

    fn holding<'t>(
        at: &Path,
        own: &'t Fakes,
        again_every: Duration,
        holding: Holding,
    ) -> (Through<&'t Fakes>, mpsc::Receiver<Heard>) {
        let (telling, told) = mpsc::channel();
        let through = Through::hearing(
            Some(at),
            ["dunwich", "ferry"],
            Finished::Whole,
            own,
            A_MOMENT,
            Some(Staying {
                report: Box::new(telling),
                tells: Tells::EveryMove(holding),
                again_every,
            }),
        );
        (through, told)
    }

    /// Each of `projects` heard changed, in any order, within a moment each.
    fn heard_changed(told: &mpsc::Receiver<Heard>, projects: &[&str]) -> BTreeSet<String> {
        (0..projects.len())
            .filter_map(|_| match told.recv_timeout(A_MOMENT) {
                Ok(Heard::Changed(project)) => Some(project),
                _ => None,
            })
            .collect()
    }

    fn named(projects: &[&str]) -> BTreeSet<String> {
        projects.iter().map(|project| project.to_string()).collect()
    }

    fn changed(project: &str) -> Heard {
        Heard::Changed(project.to_string())
    }

    #[test]
    fn a_run_that_stays_is_told_of_each_answer_as_it_closes() {
        let at = a_watcher_saying(
            "watched-staying",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
                fresh("ferry", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = staying(&at, &own, A_MOMENT);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("ferry")));
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));
        assert_eq!(read, Ok(vec!["dun-1".to_string()]));
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    // ---- an answer with nothing moved -----------------------------------

    /// A watcher that says a line of each batch at a time, the next batch
    /// once the test has sent for it.
    fn a_watcher_on_cue(named: &str, batches: Vec<Vec<String>>) -> (PathBuf, mpsc::Sender<()>) {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (cue, cued) = mpsc::channel();
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            for batch in batches {
                if cued.recv().is_err() {
                    return;
                }
                for line in batch {
                    writeln!(connection, "{line}").expect("the run reads");
                }
            }
            let _ = cued.recv();
        });
        (at, cue)
    }

    /// `line` with each of `fields` written over.
    fn saying(line: &str, fields: serde_json::Value) -> String {
        let mut line: serde_json::Value = serde_json::from_str(line).expect("JSON");
        for (field, value) in fields.as_object().expect("the fields") {
            line[field] = value.clone();
        }
        line.to_string()
    }

    fn a_view_of<'t>(
        at: &Path,
        own: &'t Fakes,
    ) -> (Through<&'t Fakes>, mpsc::Receiver<FromTheWatcher>) {
        let (telling, told) = mpsc::channel();
        let names = ["dunwich", "ferry"];
        let through = Through::staying(Some(at), names, own, ToAView(telling), A_MOMENT);
        (through, told)
    }

    fn news(project: &str) -> Result<FromTheWatcher, mpsc::RecvTimeoutError> {
        Ok(FromTheWatcher::Heard(changed(project)))
    }

    fn vouched(as_of: Option<&str>) -> Result<FromTheWatcher, mpsc::RecvTimeoutError> {
        Ok(FromTheWatcher::Vouched {
            project: "dunwich".to_string(),
            as_of: as_of.map(|as_of| as_of.parse().expect("an instant")),
        })
    }

    fn unreachable() -> serde_json::Value {
        json!({ "unreachable": { "reason": "auth", "command": A_COMMAND } })
    }

    /// The time is the one the line gives, whenever it comes, since a line
    /// saying that a project has lapsed is as old as the last word of it.
    #[test]
    fn a_view_is_told_of_an_answer_with_nothing_moved_as_a_vouch_as_of_its_time() {
        let first = fresh("dunwich", json!("ok"));
        let at = a_watcher_saying(
            "watched-vouch",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                first.clone(),
                saying(&first, json!({ "as_of": "2026-08-30T12:00:00Z", "seq": 9 })),
                saying(
                    &first,
                    json!({ "as_of": "2026-08-30T12:00:00Z", "lapsed": true }),
                ),
            ],
        );
        let own = own_trackers();
        let (_through, told) = a_view_of(&at, &own);

        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        assert_eq!(
            told.recv_timeout(A_MOMENT),
            vouched(Some("2026-08-30T12:00:00Z"))
        );
        assert_eq!(
            told.recv_timeout(A_MOMENT),
            vouched(Some("2026-08-30T12:00:00Z")),
            "a lapse is as old as the last word"
        );
    }

    /// Everything a read takes from an answer is news where it moves, and
    /// none where it stays as it moved to.
    #[test]
    fn a_view_is_told_of_whatever_an_answer_moves_as_a_change() {
        let first = fresh("dunwich", json!("ok"));
        let elsewhere = json!({ "path": "/srv/old/dunwich", "environment_command": null });
        for (what, begun_with, moved) in [
            (
                "a bead",
                vec![bead("dunwich", "dun-1", false, &[])],
                first.clone(),
            ),
            ("a bead gone", vec![gone("dun-1")], first.clone()),
            (
                "the tracker out of reach",
                Vec::new(),
                saying(&first, json!({ "tracker": unreachable() })),
            ),
            (
                "how it is reached",
                Vec::new(),
                saying(&first, json!({ "reach": elsewhere })),
            ),
            (
                "whether it says who watches a bead",
                Vec::new(),
                saying(&first, json!({ "watching": false })),
            ),
        ] {
            let begins = [bead("dunwich", "dun-1", true, &[]), first.clone()];
            let lines = begins
                .into_iter()
                .chain(begun_with)
                .chain([moved.clone(), moved, first.clone()])
                .collect();
            let at = a_watcher_saying("watched-moves", lines);
            let own = own_trackers();
            let (_through, told) = a_view_of(&at, &own);

            assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"), "{what}");
            assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"), "{what}");
            assert!(
                matches!(
                    told.recv_timeout(A_MOMENT),
                    Ok(FromTheWatcher::Vouched { .. })
                ),
                "{what} said again"
            );
            let back = told.recv_timeout(A_MOMENT);
            match what {
                "a bead" | "a bead gone" => {
                    assert!(matches!(back, Ok(FromTheWatcher::Vouched { .. })), "{what}");
                }
                _ => assert_eq!(back, news("dunwich"), "{what} moved back"),
            }
        }
    }

    /// A tracker still out of reach has no time to be current as of, so the
    /// failure is dated by the word of it.
    #[test]
    fn a_view_is_told_no_time_of_a_tracker_still_out_of_reach() {
        let failed = saying(
            &fresh("dunwich", json!("ok")),
            json!({ "tracker": unreachable() }),
        );
        let at = a_watcher_saying("watched-still-out", vec![failed.clone(), failed]);
        let own = own_trackers();
        let (_through, told) = a_view_of(&at, &own);

        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        assert_eq!(told.recv_timeout(A_MOMENT), vouched(None));
    }

    /// A project the view reads for itself, from another tracker than the
    /// watcher does, is read at each answer, since the watcher's saying that
    /// nothing moved says nothing of the view's own.
    #[test]
    fn a_view_is_told_of_every_answer_about_a_project_it_reads_for_itself() {
        let elsewhere = fresh_reaching(
            "dunwich",
            json!("ok"),
            json!({ "path": "/srv/old/dunwich", "environment_command": null }),
        );
        let (at, cue) = a_watcher_on_cue(
            "watched-own",
            vec![vec![elsewhere.clone()], vec![elsewhere.clone(), elsewhere]],
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = a_view_of(&at, &own);
        cue.send(()).expect("the watcher waits");
        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));
        assert_eq!(read, Ok(Vec::new()), "read for itself");

        cue.send(()).expect("the watcher waits");

        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        assert!(!through.answers_for("dunwich"));
    }

    /// The first answer of a watcher that has come back is news whatever it
    /// says, since it takes the project out of the hold.
    #[test]
    fn a_view_is_told_of_the_first_answer_of_a_watcher_come_back_as_a_change() {
        let first = fresh("dunwich", json!("ok"));
        let at = a_watcher_going_and_coming_back(
            "watched-vouch-back",
            vec![first.clone()],
            vec![first.clone(), first],
        );
        let own = own_trackers();
        let (telling, told) = mpsc::channel();
        let _through = Through::staying(
            Some(&at),
            ["dunwich"],
            &own,
            ToAView(telling),
            Duration::from_millis(20),
        );

        for what in ["its answer", "its going", "its coming back"] {
            assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"), "{what}");
        }
        assert_eq!(
            told.recv_timeout(A_MOMENT),
            vouched(Some("2026-08-30T11:59:30Z"))
        );
    }

    /// `bdi web` reads a project at each answer about it, so it is told of
    /// one with nothing moved as it is of any other.
    #[test]
    fn a_run_told_of_no_vouches_hears_every_answer_as_a_change() {
        let line = fresh("dunwich", json!("ok"));
        let at = a_watcher_saying("watched-web", vec![line.clone(), line.clone(), line]);
        let own = own_trackers();
        let (_through, told) = staying(&at, &own, A_MOMENT);

        for _ in 0..3 {
            assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        }
    }

    /// Only a watcher connected now says when a project moves.
    #[test]
    fn a_watcher_answers_for_a_project_from_its_answer_until_it_goes() {
        let (at, cue) = a_watcher_on_cue(
            "watched-answers-for",
            vec![vec![fresh("dunwich", json!("ok"))]],
        );
        let own = own_trackers();
        let (through, told) = a_view_of(&at, &own);
        assert!(!through.answers_for("dunwich"), "it has said nothing yet");

        cue.send(()).expect("the watcher waits");
        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        assert!(through.answers_for("dunwich"));
        assert!(!through.answers_for("ferry"));

        drop(cue);
        assert_eq!(told.recv_timeout(A_MOMENT), news("dunwich"));
        assert!(!through.answers_for("dunwich"), "what it said is only held");
    }

    fn watching(project: &str, id: &str, agent_sessions: &[&str]) -> String {
        json!({ "line": "watching", "project": project, "id": id, "agent_sessions": agent_sessions })
            .to_string()
    }

    fn sessions(of: &[&str]) -> BTreeSet<String> {
        of.iter().map(|session| session.to_string()).collect()
    }

    /// A watching line has a view draw the project again, as a freshness line
    /// does, though no read follows it. The last line for a bead stands, and
    /// one naming nobody leaves the bead unwatched.
    #[test]
    fn a_run_that_stays_is_told_which_agent_sessions_watch_each_bead() {
        let at = a_watcher_saying(
            "watched-watching",
            vec![
                fresh("dunwich", json!("ok")),
                watching("dunwich", "dun-1", &["4f1c-keeper", "9a2e-ferryman"]),
                watching("dunwich", "dun-2", &["4f1c-keeper"]),
                watching("dunwich", "dun-2", &[]),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = staying(&at, &own, A_MOMENT);

        for _ in 0..4 {
            assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        }
        through.of(project(&cfg, "dunwich")).expect("answered");

        assert_eq!(
            through.watches("dunwich"),
            Some(Watches {
                agent_sessions: BTreeMap::from([(
                    "dun-1".to_string(),
                    sessions(&["4f1c-keeper", "9a2e-ferryman"])
                )]),
                whole: true,
            })
        );
    }

    /// A watcher whose freshness line does not say it sent who watches ahead
    /// of the answer may still be about to send it. What it has said stands,
    /// but a bead it has not named may yet be watched.
    #[test]
    fn who_watches_is_partial_where_the_answer_does_not_say_it_came_first() {
        let mut silent = serde_json::from_str::<serde_json::Value>(&fresh("dunwich", json!("ok")))
            .expect("JSON");
        silent
            .as_object_mut()
            .expect("an object")
            .remove("watching");
        let at = a_watcher_saying(
            "watched-watching-after",
            vec![
                silent.to_string(),
                watching("dunwich", "dun-1", &["4f1c-keeper"]),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = staying(&at, &own, A_MOMENT);

        for _ in 0..2 {
            assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        }
        through.of(project(&cfg, "dunwich")).expect("answered");

        assert_eq!(
            through.watches("dunwich"),
            Some(Watches {
                agent_sessions: BTreeMap::from([("dun-1".to_string(), sessions(&["4f1c-keeper"]))]),
                whole: false,
            })
        );
    }

    /// Who watches a bead is the watcher's to say, so a project this run
    /// reads for itself has its watches unknown rather than empty.
    #[test]
    fn who_watches_a_project_the_watcher_does_not_answer_for_is_unknown() {
        let at = a_watcher_saying(
            "watched-watching-around",
            vec![
                json!({ "line": "refused", "asked": "watch-all ferry", "reason": "unknown-project" })
                    .to_string(),
                fresh_reaching(
                    "dunwich",
                    json!("ok"),
                    json!({ "path": "/srv/elsewhere/dunwich", "environment_command": null }),
                ),
                watching("dunwich", "dun-1", &["4f1c-keeper"]),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        let _ = through.of(project(&cfg, "ferry"));
        let _ = through.of(project(&cfg, "dunwich"));

        assert_eq!(through.watches("ferry"), None);
        assert_eq!(through.watches("dunwich"), None);
        let unwatched = Through::watcher_at(None, ["dunwich"], &own);
        assert_eq!(unwatched.watches("dunwich"), None);
    }

    /// A watcher that has gone answers around nothing, at once rather than at
    /// the next poll of the project it refused.
    #[test]
    fn a_run_that_stays_names_nothing_once_its_watcher_goes() {
        let at = a_socket("unanswered-goes");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (hang_up, hanging_up) = mpsc::channel::<()>();
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            let refused = json!({ "line": "refused", "asked": "watch-all ferry", "reason": "unknown-project" });
            writeln!(connection, "{refused}").expect("sent");
            writeln!(connection, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            let _ = hanging_up.recv();
        });
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = staying(&at, &own, 2 * A_MOMENT);
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        let _ = through.of(project(&cfg, "ferry"));
        assert_eq!(
            through.unanswered_by_the_watcher(),
            BTreeSet::from(["ferry".to_string()])
        );

        drop(hang_up);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(through.unanswered_by_the_watcher(), BTreeSet::new());
    }

    /// The project the watcher refused is no longer one it answers around,
    /// so the view is told at once rather than at its next poll.
    #[test]
    fn a_run_that_stays_is_told_of_a_refused_project_once_its_watcher_goes() {
        let at = a_socket("refused-goes");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (hang_up, hanging_up) = mpsc::channel::<()>();
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            let refused = json!({ "line": "refused", "asked": "watch-all ferry", "reason": "unknown-project" });
            writeln!(connection, "{refused}").expect("sent");
            writeln!(connection, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            let _ = hanging_up.recv();
        });
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = staying(&at, &own, 2 * A_MOMENT);
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        let _ = through.of(project(&cfg, "ferry"));

        drop(hang_up);

        let heard: Vec<Heard> = (0..2)
            .filter_map(|_| told.recv_timeout(A_MOMENT).ok())
            .collect();
        assert!(heard.contains(&changed("ferry")), "{heard:?}");
    }

    /// A watcher that answers the first connection with `lines` and hangs
    /// up, then answers each later one with `again` and holds it open.
    fn a_watcher_going_and_coming_back(
        named: &str,
        lines: Vec<String>,
        again: Vec<String>,
    ) -> PathBuf {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            for line in &lines {
                writeln!(connection, "{line}").expect("the run reads");
            }
            drop(connection);
            for connection in watcher.incoming() {
                let Ok(mut connection) = connection else {
                    return;
                };
                let again = again.clone();
                thread::spawn(move || {
                    for line in again {
                        let _ = writeln!(connection, "{line}");
                    }
                    let _ = connection.read_to_end(&mut Vec::new());
                });
            }
        });
        at
    }

    /// Every view on a host would otherwise read every tracker at the
    /// moment its watcher went. It draws what the watcher last said, aged as
    /// the watcher dated it, and reads for itself only once the hold is up.
    #[test]
    fn a_run_that_stays_draws_what_its_watcher_last_said_until_the_hold_is_up() {
        let hold = Duration::from_millis(700);
        let at = a_watcher_going_and_coming_back(
            "watched-staying-holds",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
                fresh("ferry", json!("ok")),
            ],
            Vec::new(),
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = holding(
            &at,
            &own,
            Duration::from_millis(20),
            Holding {
                at_least: hold,
                staggered_by: Duration::ZERO,
            },
        );
        assert_eq!(
            heard_changed(&told, &["dunwich", "ferry"]),
            named(&["dunwich", "ferry"])
        );
        let went = Instant::now();
        assert_eq!(
            heard_changed(&told, &["dunwich", "ferry"]),
            named(&["dunwich", "ferry"])
        );

        let held = through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("held"));
        assert_eq!(ids(held.as_ref()), ["dun-1"]);
        assert_eq!(
            held.as_of(),
            Some("2026-08-30T11:59:30Z".parse().expect("an instant"))
        );
        assert!(through.the_watcher_is_down());
        assert!(own.tracker("dunwich").asked().is_empty());

        assert_eq!(
            heard_changed(&told, &["dunwich", "ferry"]),
            named(&["dunwich", "ferry"])
        );
        let given_up_after = went.elapsed();
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));

        assert!(
            given_up_after >= hold - Duration::from_millis(100),
            "held for {given_up_after:?}"
        );
        assert_eq!(read, Ok(Vec::new()));
        assert!(!own.tracker("dunwich").asked().is_empty());
        assert!(through.the_watcher_is_down());
    }

    /// A watcher back within the hold answers for what it answers, and the
    /// run reads for itself only the projects it has not answered.
    #[test]
    fn a_watcher_back_within_the_hold_leaves_only_what_it_has_not_answered() {
        let at = a_watcher_going_and_coming_back(
            "watched-staying-back",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
                fresh("ferry", json!("ok")),
            ],
            vec![
                bead("dunwich", "dun-2", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = holding(
            &at,
            &own,
            Duration::from_millis(20),
            Holding {
                at_least: Duration::from_millis(700),
                staggered_by: Duration::ZERO,
            },
        );
        let heard: Vec<Heard> = (0..6)
            .filter_map(|_| told.recv_timeout(A_MOMENT).ok())
            .collect();

        let dunwich = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));
        let ferry = through
            .of(project(&cfg, "ferry"))
            .map(|tracker| ids(tracker.as_ref()));

        assert_eq!(heard.last(), Some(&changed("ferry")), "{heard:?}");
        assert_eq!(
            dunwich,
            Ok(vec!["dun-2".to_string()]),
            "dun-1 went while it was away"
        );
        assert_eq!(ferry, Ok(Vec::new()));
        assert!(own.tracker("dunwich").asked().is_empty());
        assert!(!own.tracker("ferry").asked().is_empty());
        assert!(!through.the_watcher_is_down());
    }

    /// A watcher that keeps taking the connection and answering nothing does
    /// not keep the run waiting: the hold runs from the watcher going.
    #[test]
    fn a_watcher_that_comes_back_answering_nothing_does_not_lengthen_the_hold() {
        let at = a_watcher_going_and_coming_back(
            "watched-staying-flaps",
            vec![fresh("dunwich", json!("ok"))],
            Vec::new(),
        );
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = holding(
            &at,
            &own,
            Duration::from_millis(20),
            Holding {
                at_least: Duration::from_millis(300),
                staggered_by: Duration::ZERO,
            },
        );
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));
        assert_eq!(read, Ok(Vec::new()));
    }

    /// A view's hold runs past its least by its stagger.
    #[test]
    fn a_hold_runs_into_its_stagger() {
        let at = a_watcher_going_and_coming_back(
            "watched-staying-staggers",
            vec![fresh("dunwich", json!("ok"))],
            Vec::new(),
        );
        let own = own_trackers();
        let (_through, told) = holding(
            &at,
            &own,
            Duration::from_millis(20),
            Holding {
                at_least: Duration::ZERO,
                staggered_by: Duration::from_secs(1),
            },
        );
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));

        assert_eq!(
            told.recv_timeout(Duration::from_millis(300)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
    }

    /// Who watches a held project's beads went with the watcher.
    #[test]
    fn who_watches_a_held_project_is_unknown() {
        let at = a_watcher_going_and_coming_back(
            "watched-staying-held-watches",
            vec![
                watching("dunwich", "dun-1", &["sess-a"]),
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
            Vec::new(),
        );
        let own = own_trackers();
        let (through, told) = holding(&at, &own, Duration::from_millis(20), A_LONG_HOLD);
        for _ in 0..3 {
            told.recv_timeout(A_MOMENT).expect("heard");
        }

        assert_eq!(through.watches("dunwich"), None);
    }

    /// A view that never found a watcher has none to say is down.
    #[test]
    fn a_watcher_never_found_is_not_down() {
        let at = a_socket("watched-staying-never");
        let own = own_trackers();
        let (through, _told) = staying(&at, &own, Duration::from_millis(20));
        thread::sleep(Duration::from_millis(100));

        assert!(!through.the_watcher_is_down());
    }

    #[test]
    fn a_hold_ends_at_a_point_within_its_stagger() {
        let over = Duration::from_secs(30);
        let points: BTreeSet<Duration> = (0..50).map(|_| a_point_within(over)).collect();

        assert!(points.iter().all(|point| *point < over), "{points:?}");
        assert!(points.len() > 1, "every view would end its hold together");
        assert_eq!(a_point_within(Duration::ZERO), Duration::ZERO);
    }

    /// Nothing moving is not a watcher gone: the alive line it sends every
    /// connection keeps a watch open for as long as it is sent.
    ///
    /// Under a full test run, macOS can wake a sleeping thread over 100ms
    /// late, so the patience leaves the alive line room for that.
    #[test]
    fn a_run_that_stays_keeps_a_quiet_watcher_that_is_alive() {
        let patience = Duration::from_secs(1);
        let at = a_socket("watched-staying-quiet");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            writeln!(connection, "{}", bead("dunwich", "dun-1", true, &[])).expect("sent");
            writeln!(connection, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            while writeln!(connection, r#"{{"line":"alive"}}"#).is_ok() {
                thread::sleep(patience / 10);
            }
        });
        let own = own_trackers();
        let cfg = projects();
        let (telling, told) = mpsc::channel();
        let staying = Staying {
            report: Box::new(telling),
            tells: Tells::EveryMove(A_LONG_HOLD),
            again_every: A_MOMENT,
        };
        let through = Through::hearing(
            Some(&at),
            ["dunwich"],
            Finished::Whole,
            &own,
            patience,
            Some(staying),
        );

        let answered = told.recv_timeout(A_MOMENT);
        thread::sleep(2 * patience);
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));

        assert_eq!(answered, Ok(changed("dunwich")));
        assert_eq!(told.try_recv().ok(), None, "nothing went");
        assert_eq!(read, Ok(vec!["dun-1".to_string()]));
    }

    #[test]
    fn a_run_that_stays_finds_a_watcher_started_after_it() {
        let at = a_socket("watched-staying-late");
        let own = own_trackers();
        let cfg = projects();
        let (through, told) = staying(&at, &own, Duration::from_millis(20));
        let before = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));

        a_watcher_at(
            at.clone(),
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );

        assert_eq!(before, Ok(Vec::new()));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        let after = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));
        assert_eq!(after, Ok(vec!["dun-1".to_string()]));
    }

    /// A watcher that answers dunwich on the connection watching it, and
    /// takes a producer's lines on the next connection as the watcher
    /// does: it answers each line before it reads the next, and stops at
    /// the first answer it cannot send. What it took comes back.
    ///
    /// It takes its time over the first line, so a producer that has gone
    /// by then is one whose lines it never answers.
    fn a_watcher_hearing_a_producer(named: &str) -> (PathBuf, mpsc::Receiver<Vec<String>>) {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (hearing, heard) = mpsc::channel();
        thread::spawn(move || {
            let (watching, _) = watcher.accept().expect("the run watches");
            let mut answering = watching.try_clone().expect("ours to write");
            writeln!(answering, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            let (producer, _) = watcher.accept().expect("the run speaks as a producer");
            let mut answering = producer.try_clone().expect("ours to write");
            thread::sleep(A_MOMENT / 50);
            let mut took = Vec::new();
            for line in BufReader::new(producer).lines().map_while(Result::ok) {
                let answered = writeln!(answering, "ok {line}");
                took.push(line);
                if answered.is_err() {
                    break;
                }
            }
            let _ = hearing.send(took);
            drop(watching);
        });
        (at, heard)
    }

    #[test]
    fn asking_again_names_each_project_to_the_watcher_as_a_producer_does() {
        let (at, heard) = a_watcher_hearing_a_producer("watched-asks-again");
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);
        through.of(project(&cfg, "dunwich")).expect("answered");

        through.asks_again();

        assert_eq!(
            heard.recv_timeout(A_MOMENT),
            Ok(vec!["dunwich".to_string(), "ferry".to_string()])
        );
    }

    #[test]
    fn a_report_passed_on_is_said_to_the_watcher_as_its_producer_said_it() {
        let (at, heard) = a_watcher_hearing_a_producer("watched-passes-on");
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);
        through.of(project(&cfg, "dunwich")).expect("answered");

        through.passes_on(Heard::Covered("ferry".to_string()));

        assert_eq!(
            heard.recv_timeout(A_MOMENT),
            Ok(vec!["covered ferry".to_string()])
        );
    }

    /// A watcher started on another config, or on this one before it
    /// changed, can read another tracker under the same name.
    #[test]
    fn a_project_the_watcher_reaches_another_way_is_read_for_itself() {
        let at = a_watcher_saying(
            "watched-elsewhere",
            vec![
                bead("ferry", "fer-1", true, &[]),
                fresh_reaching(
                    "ferry",
                    json!("ok"),
                    json!({ "path": "/srv/work/ferry", "environment_command": ["direnv", "exec", "."] }),
                ),
                fresh_reaching(
                    "dunwich",
                    json!("ok"),
                    json!({ "path": "/srv/old/dunwich", "environment_command": null }),
                ),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        for named in ["ferry", "dunwich"] {
            let read = through
                .of(project(&cfg, named))
                .map(|tracker| ids(tracker.as_ref()));
            assert_eq!(read, Ok(Vec::new()), "{named} is read for itself");
            assert!(!own.tracker(named).asked().is_empty());
        }
    }

    // ---- catching up to the journal's head -------------------------------

    /// Dunwich's answer as of its journal's `seq`, or with no `seq` at all.
    fn fresh_as_of_seq(seq: Option<u64>) -> String {
        let mut line: serde_json::Value =
            serde_json::from_str(&fresh("dunwich", json!("ok"))).expect("JSON");
        line["events"] = json!("ok");
        if let Some(seq) = seq {
            line["seq"] = json!(seq);
        }
        line.to_string()
    }

    /// A watcher that answers the first connection with `first`, and with
    /// `then` once `after` has passed.
    fn a_watcher_catching_up(
        named: &str,
        first: Vec<String>,
        after: Duration,
        then: Vec<String>,
    ) -> PathBuf {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            for line in first {
                writeln!(connection, "{line}").expect("the run reads");
            }
            thread::sleep(after);
            for line in then {
                let _ = writeln!(connection, "{line}");
            }
            let _ = connection.read_to_end(&mut Vec::new());
        });
        at
    }

    /// How many one-shots a test runs beside one slow watcher.
    const ONE_SHOTS_AT_ONCE: usize = 5;

    /// A wait a slow watcher outlasts, with room for its alive lines to be
    /// heard on a busy machine.
    const A_SLOW_READS_WAIT: Duration = Duration::from_millis(500);

    /// A watcher that is alive and gets no further than `said`, on every
    /// connection it takes.
    fn a_watcher_slow_to_read(named: &str, said: Vec<String>) -> PathBuf {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            for mut connection in watcher.incoming().map_while(Result::ok) {
                let said = said.clone();
                thread::spawn(move || {
                    let mut lines = said.into_iter();
                    while writeln!(
                        connection,
                        "{}",
                        lines
                            .next()
                            .unwrap_or_else(|| json!({ "line": "alive" }).to_string())
                    )
                    .is_ok()
                    {
                        thread::sleep(A_SLOW_READS_WAIT / 20);
                    }
                });
            }
        });
        at
    }

    /// A one-shot reading dunwich and ferry through the watcher at `at`,
    /// whose journals both end at `head`, waiting `for_at_most` for the
    /// watcher to reach it.
    fn catching_up_to<'t>(
        at: &Path,
        own: &'t Fakes,
        head: u64,
        for_at_most: Duration,
    ) -> Through<&'t Fakes> {
        through(at, own, A_MOMENT).catching_up(move |_: &Project| Some(head), for_at_most)
    }

    /// So a read straight after a write takes the write in.
    #[test]
    fn a_one_shot_waits_for_an_answer_as_new_as_the_journals_head() {
        let at = a_watcher_catching_up(
            "watched-catching-up",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh_as_of_seq(Some(2)),
            ],
            Duration::from_millis(200),
            vec![
                bead("dunwich", "dun-2", true, &[]),
                fresh_as_of_seq(Some(3)),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = catching_up_to(&at, &own, 3, A_MOMENT);
        let tracker = through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert_eq!(ids(tracker.as_ref()), ["dun-1", "dun-2"]);
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    /// The watcher is still reading, so a read of this run's own would only
    /// add to what the tracker's server is slow under.
    #[test]
    fn one_shots_take_an_answer_not_caught_up_in_time_and_say_it_is_behind() {
        let at = a_watcher_slow_to_read(
            "watched-behind",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh_as_of_seq(Some(2)),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        let read = thread::scope(|runs| {
            let running: Vec<_> = (0..ONE_SHOTS_AT_ONCE)
                .map(|_| {
                    runs.spawn(|| {
                        let through = catching_up_to(&at, &own, 3, SHORT_PATIENCE);
                        let read = through
                            .of(project(&cfg, "dunwich"))
                            .map(|tracker| ids(tracker.as_ref()));
                        (
                            read,
                            through.behind_the_journal(),
                            through.unanswered_by_the_watcher(),
                        )
                    })
                })
                .collect();
            running
                .into_iter()
                .map(|run| run.join().expect("the run ends"))
                .collect::<Vec<_>>()
        });

        for run in read {
            assert_eq!(
                run,
                (
                    Ok(vec!["dun-1".to_string()]),
                    named(&["dunwich"]),
                    BTreeSet::new()
                )
            );
        }
        assert_eq!(own.tracker("dunwich").asked(), []);
    }

    #[test]
    fn a_project_the_watcher_catches_up_on_is_not_said_to_be_behind() {
        let at = a_watcher_saying("watched-level", vec![fresh_as_of_seq(Some(3))]);
        let own = own_trackers();
        let cfg = projects();

        let through = catching_up_to(&at, &own, 3, A_MOMENT);
        through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert_eq!(through.behind_the_journal(), BTreeSet::new());
    }

    /// A project that gives no rows is not one whose rows are old.
    #[test]
    fn a_project_behind_that_the_watcher_cannot_reach_fails_and_is_not_said_to_be_behind() {
        let mut unreachable: serde_json::Value =
            serde_json::from_str(&fresh_as_of_seq(Some(2))).expect("JSON");
        unreachable["tracker"] = json!({ "unreachable": { "reason": "auth" } });
        let at = a_watcher_saying("watched-behind-unreachable", vec![unreachable.to_string()]);
        let own = own_trackers();
        let cfg = projects();

        let through = catching_up_to(&at, &own, 3, SHORT_PATIENCE);
        let failed = through.of(project(&cfg, "dunwich")).err();

        assert_eq!(
            failed,
            Some(reached_as(&TrackerFailure::Auth { command: None }))
        );
        assert_eq!(through.behind_the_journal(), BTreeSet::new());
        assert_eq!(own.tracker("dunwich").asked(), []);
    }

    /// Nothing is left to catch up once the watcher has gone.
    #[test]
    fn a_project_behind_is_read_for_itself_once_the_watcher_goes() {
        let at = a_socket("watched-behind-then-gone");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            let _ = writeln!(connection, "{}", fresh_as_of_seq(Some(2)));
            thread::sleep(SHORT_PATIENCE);
        });
        let own = own_trackers();
        let cfg = projects();

        let through = catching_up_to(&at, &own, 3, A_MOMENT);
        through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
        assert_eq!(through.behind_the_journal(), BTreeSet::new());
    }

    /// A project read once the wait is up, such as one holding a blocker
    /// found late, still has its head asked for, so it is said to be behind
    /// where the watcher is.
    #[test]
    fn a_project_asked_for_after_the_wait_is_up_is_said_to_be_behind_if_the_watcher_is() {
        let at = a_watcher_saying(
            "watched-behind-late",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh_as_of_seq(Some(2)),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = catching_up_to(&at, &own, 3, Duration::ZERO);
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));

        assert_eq!(read, Ok(vec!["dun-1".to_string()]));
        assert_eq!(through.behind_the_journal(), named(&["dunwich"]));
        assert_eq!(own.tracker("dunwich").asked(), []);
    }

    /// The wait is the run's, not each project's, so two projects behind
    /// together cost it one wait.
    #[test]
    fn a_one_shot_waits_once_however_many_projects_are_behind() {
        let mut ferry: serde_json::Value =
            serde_json::from_str(&fresh_as_of_seq(Some(2))).expect("JSON");
        ferry["project"] = json!("ferry");
        ferry["reach"] = json!({ "path": "/srv/work/ferry", "environment_command": null });
        let at = a_watcher_saying(
            "watched-both-behind",
            vec![fresh_as_of_seq(Some(2)), ferry.to_string()],
        );
        let own = own_trackers();
        let cfg = projects();
        let wait = Duration::from_millis(300);

        let through = catching_up_to(&at, &own, 3, wait);
        let asked = Instant::now();
        for named in ["dunwich", "ferry"] {
            through
                .of(project(&cfg, named))
                .map(|tracker| ids(tracker.as_ref()))
                .expect("the watcher answers");
        }

        let waited = asked.elapsed();
        assert!(waited < wait * 2, "waited {waited:?}");
    }

    /// A watcher from before the `seq`, or a project it reads no journal
    /// for, cannot say whether it has caught up, and waiting on it would
    /// cost every run the whole wait.
    #[test]
    fn an_answer_that_says_no_seq_is_taken_as_it_stands() {
        let at = a_watcher_saying(
            "watched-no-seq",
            vec![bead("dunwich", "dun-1", true, &[]), fresh_as_of_seq(None)],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = catching_up_to(&at, &own, 3, A_MOMENT);
        let asked = Instant::now();
        let tracker = through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert_eq!(ids(tracker.as_ref()), ["dun-1"]);
        assert!(
            asked.elapsed() < A_MOMENT / 2,
            "waited {:?}",
            asked.elapsed()
        );
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    /// Nothing the head says could change which answer is taken.
    #[test]
    fn an_answer_that_says_no_seq_has_its_journals_head_left_unasked() {
        let at = a_watcher_saying(
            "watched-no-seq-unasked",
            vec![bead("dunwich", "dun-1", true, &[]), fresh_as_of_seq(None)],
        );
        let own = own_trackers();
        let cfg = projects();
        let asked_for_the_head = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let asking = Arc::clone(&asked_for_the_head);

        let through = through(&at, &own, A_MOMENT).catching_up(
            move |_: &Project| {
                asking.store(true, std::sync::atomic::Ordering::SeqCst);
                Some(3)
            },
            A_MOMENT,
        );
        through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert!(!asked_for_the_head.load(std::sync::atomic::Ordering::SeqCst));
    }

    /// Asking for the head takes time, and the watcher may answer again
    /// meanwhile.
    #[test]
    fn a_project_whose_journal_gives_no_head_is_taken_as_the_watcher_last_answered() {
        let at = a_watcher_catching_up(
            "watched-no-head-newer",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh_as_of_seq(Some(2)),
            ],
            Duration::from_millis(100),
            vec![
                bead("dunwich", "dun-2", true, &[]),
                fresh_as_of_seq(Some(3)),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = through(&at, &own, A_MOMENT).catching_up(
            |_: &Project| {
                thread::sleep(Duration::from_millis(500));
                None
            },
            A_MOMENT,
        );
        let tracker = through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert_eq!(ids(tracker.as_ref()), ["dun-1", "dun-2"]);
    }

    #[test]
    fn a_project_whose_journal_has_no_head_to_give_is_taken_as_it_stands() {
        let at = a_watcher_saying(
            "watched-no-head",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh_as_of_seq(Some(2)),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = through(&at, &own, A_MOMENT).catching_up(|_: &Project| None, A_MOMENT);
        let tracker = through
            .of(project(&cfg, "dunwich"))
            .unwrap_or_else(|_| panic!("the watcher answers"));

        assert_eq!(ids(tracker.as_ref()), ["dun-1"]);
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    #[test]
    fn a_watcher_that_does_not_say_how_it_reaches_a_tracker_is_read_around() {
        let at = a_watcher_saying(
            "watched-unsaid",
            vec![json!({
                "line": "freshness", "project": "dunwich", "as_of": null,
                "tracker": "ok", "events": "off", "protocol": 1,
            })
            .to_string()],
        );
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    /// Another user could have bound the name, and answered with whatever
    /// beads they liked.
    #[test]
    fn a_watcher_at_a_name_another_user_may_take_is_left_unasked() {
        let around = a_socket("watched-shared")
            .parent()
            .expect("the socket is in a directory")
            .to_path_buf();
        std::fs::set_permissions(&around, std::fs::Permissions::from_mode(0o700))
            .expect("nobody else may enter it");
        let shared = around.join("shared");
        std::fs::create_dir(&shared).expect("a directory to open up");
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777))
            .expect("the directory is ours to open up");
        let at = a_watcher_at(
            shared.join("watcher.sock"),
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));

        assert_eq!(read, Ok(Vec::new()), "read for itself");
        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    #[test]
    fn a_project_the_watcher_does_not_read_is_read_for_itself() {
        let at = a_watcher_saying(
            "watched-refuses",
            vec![
                json!({ "line": "refused", "asked": "watch-all ferry", "reason": "unknown-project" })
                    .to_string(),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);
        let asked = Instant::now();

        through
            .of(project(&cfg, "ferry"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");
        let left_at = asked.elapsed();
        through.of(project(&cfg, "dunwich")).expect("answered");

        assert!(left_at < A_MOMENT, "left on the refusal, not the patience");
        assert!(!own.tracker("ferry").asked().is_empty());
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    /// Each project is watched once, however often a collection opens it.
    #[test]
    fn each_project_is_watched_once() {
        let at = a_socket("watched-watched-once");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (hearing, heard) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let (connection, _) = watcher.accept().expect("the run connects");
            let mut answering = connection.try_clone().expect("ours to write");
            for project in ["dunwich", "ferry"] {
                writeln!(answering, "{}", fresh(project, json!("ok"))).expect("sent");
            }
            let _ = hearing.send(
                BufReader::new(connection)
                    .lines()
                    .map_while(Result::ok)
                    .collect::<Vec<String>>(),
            );
        });
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        for named in ["dunwich", "ferry", "dunwich"] {
            through.of(project(&cfg, named)).expect("answered");
        }
        drop(through);

        assert_eq!(
            heard.recv_timeout(A_MOMENT),
            Ok(vec![
                "watch-all dunwich".to_string(),
                "watch-all ferry".to_string()
            ])
        );
    }

    #[test]
    fn a_run_reading_briefly_asks_for_each_project_briefly() {
        let (at, saying, _send) =
            a_watcher_hearing("watched-briefly", vec![fresh("dunwich", json!("ok"))]);
        let own = own_trackers();
        let cfg = projects();
        let through = Through::briefly_at(Some(&at), ["dunwich"], &own);

        through.of(project(&cfg, "dunwich")).expect("answered");

        assert_eq!(
            saying.recv_timeout(A_MOMENT),
            Ok("watch-all dunwich brief".to_string())
        );
    }

    /// A watcher from before the brief form refuses it as malformed, and
    /// may mean something else by the lines it sends after.
    #[test]
    fn a_watcher_refusing_the_brief_form_is_left_behind() {
        let at = a_watcher_saying(
            "watched-brief-refused",
            vec![
                json!({ "line": "refused", "asked": "watch-all dunwich brief", "reason": "malformed" })
                    .to_string(),
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        Through::briefly_at(Some(&at), ["dunwich"], &own)
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    #[test]
    fn a_project_a_brief_watch_is_refused_is_read_for_itself() {
        let at = a_watcher_saying(
            "watched-brief-unknown",
            vec![
                json!({ "line": "refused", "asked": "watch-all ferry brief", "reason": "unknown-project" })
                    .to_string(),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();
        let through = Through::briefly_at(Some(&at), ["dunwich", "ferry"], &own);

        for named in ["dunwich", "ferry"] {
            through
                .of(project(&cfg, named))
                .map(|tracker| ids(tracker.as_ref()))
                .expect("read");
        }

        assert!(own.tracker("dunwich").asked().is_empty());
        assert!(!own.tracker("ferry").asked().is_empty());
    }

    /// A watcher that cannot reach a tracker says why, and the project is
    /// read as having failed that way rather than read again here.
    #[test]
    fn a_tracker_the_watcher_cannot_reach_fails_as_it_failed_there() {
        let at = a_watcher_saying(
            "watched-unreachable",
            vec![fresh(
                "dunwich",
                json!({ "unreachable": { "reason": "auth" } }),
            )],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = through(&at, &own, A_MOMENT);

        let failed = through.of(project(&cfg, "dunwich")).map(|_| ());

        assert!(
            matches!(&failed, Err(OpenFailure::Refused(failure)) if failure.kind == FailureKind::Auth),
            "{failed:?}"
        );
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    /// What a run says of a tracker the watcher could not reach is what the
    /// watcher said, whichever way it failed.
    #[test]
    fn every_failure_the_watcher_reports_is_the_failure_the_run_reports() {
        let every = [
            TrackerFailure::NoEnvironment { error: None },
            TrackerFailure::NoEnvironment {
                error: Some("Too many open files (os error 24)".to_string()),
            },
            TrackerFailure::NoCredential,
            TrackerFailure::StillReading,
            TrackerFailure::Auth { command: None },
            TrackerFailure::Auth {
                command: Some(A_COMMAND.to_string()),
            },
            TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            },
            TrackerFailure::Unavailable {
                command: Some(A_COMMAND.to_string()),
                said: None,
                unanswered: false,
            },
            an_unplaced(),
            TrackerFailure::NotInstalled { command: None },
            TrackerFailure::NotInstalled {
                command: Some(A_COMMAND.to_string()),
            },
            TrackerFailure::Unstartable {
                command: None,
                error: None,
            },
            TrackerFailure::Unstartable {
                command: Some(A_COMMAND.to_string()),
                error: Some("Permission denied (os error 13)".to_string()),
            },
            TrackerFailure::InstalledUnstartable {
                command: None,
                error: None,
            },
            an_unstarted(),
            TrackerFailure::Parse(crate::model::types::Unreadable {
                read: "list".to_string(),
                cause: "invalid type: null, expected a string at line 1 column 25".to_string(),
            }),
            TrackerFailure::UnknownFlag { command: None },
        ];
        let cfg = Config::from_toml(
            r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
"#,
        )
        .expect("the config parses");
        let own = own_trackers();

        for failure in every {
            let at = a_watcher_saying(
                "watched-every-failure",
                vec![fresh(
                    "dunwich",
                    json!({ "unreachable": serde_json::to_value(&failure).expect("serialises") }),
                )],
            );
            let snapshot = crate::app::run(
                &cfg,
                &crate::collect::agents::Unasked,
                &Through::watcher_at(Some(&at), ["dunwich"], &own),
                crate::model::snapshot::Filter::All,
                "2026-08-30T12:00:00Z".parse().expect("an instant"),
            );

            let reported: Vec<&TrackerFailure> = snapshot
                .failed_projects
                .iter()
                .map(|failed| &failed.tracker)
                .collect();
            assert_eq!(reported, [&failure]);
        }
        assert!(own.tracker("dunwich").asked().is_empty());
    }

    /// The watcher reads every project, so its `ready` already counts a
    /// blocker in a project a narrower run leaves out. The narrower run
    /// counts it too, from the project it did not read.
    #[test]
    fn a_run_narrower_than_the_watcher_says_what_its_own_read_says() {
        let row = |id: &str, status: &str, blocks_on: &[&str]| {
            let dependencies: Vec<_> = blocks_on
                .iter()
                .map(|on| json!({ "depends_on_id": on, "type": "blocks" }))
                .collect();
            json!({ "id": id, "title": "re-point the dish", "status": status,
                    "priority": 2, "issue_type": "task", "dependencies": dependencies })
        };
        let held = |row: &serde_json::Value| {
            bead_of(row.as_object().expect("a row is an object").clone()).expect("the row reads")
        };
        let cfg = projects()
            .scoped_to(&["dunwich".to_string()])
            .expect("dunwich is configured");
        let readiness_of = |trackers: &dyn Trackers| {
            let snapshot = crate::app::run(
                &cfg,
                &crate::collect::agents::Unasked,
                trackers,
                crate::model::snapshot::Filter::All,
                "2026-08-30T12:00:00Z".parse().expect("an instant"),
            );
            snapshot
                .collected
                .iter()
                .flat_map(|tree| &tree.beads)
                .find(|node| node.id == "dun-1")
                .map(|node| (node.ready, node.blocked_by.clone()))
        };
        let waiting = row("dun-1", "open", &["fer-1"]);

        for status in ["open", "closed"] {
            let blocker = row("fer-1", status, &[]);
            let unfinished = status == "open";
            let own = Fakes::default()
                .with(
                    "dunwich",
                    Fake::holding(vec![held(&waiting)]).ready(["dun-1"]),
                )
                .with("ferry", Fake::holding(vec![held(&blocker)]));
            let watched_blocked_by: &[&str] = if unfinished { &["fer-1"] } else { &[] };
            let at = a_watcher_saying(
                &format!("watched-narrower-{status}"),
                vec![
                    json!({ "line": "bead", "project": "dunwich", "ready": !unfinished,
                            "blocked_by": watched_blocked_by,
                            "bd": { "ready": true, "blocked_by": [] }, "row": waiting })
                    .to_string(),
                    fresh("dunwich", json!("ok")),
                    json!({ "line": "bead", "project": "ferry", "ready": unfinished,
                            "blocked_by": [], "bd": { "ready": unfinished, "blocked_by": [] },
                            "row": blocker })
                    .to_string(),
                    fresh("ferry", json!("ok")),
                ],
            );
            let unasked = own_trackers();

            assert_eq!(
                readiness_of(&own),
                Some((false, Vec::new())),
                "a blocker in a project the run did not read may be unfinished, \
                 and is not read rather than open"
            );
            assert_eq!(
                readiness_of(&Through::watcher_at(Some(&at), ["dunwich"], &unasked)),
                readiness_of(&own),
                "a blocker that is {status}"
            );
            assert!(unasked.tracker("dunwich").asked().is_empty());
        }
    }

    /// A run answered from two reads of different ages is as old as the
    /// older of them.
    #[test]
    fn a_run_is_dated_to_the_oldest_read_it_was_drawn_from() {
        let mut later: serde_json::Value =
            serde_json::from_str(&fresh("ferry", json!("ok"))).expect("JSON");
        later["as_of"] = json!("2026-08-30T11:59:50Z");
        let at = a_watcher_saying(
            "watched-dated",
            vec![later.to_string(), fresh("dunwich", json!("ok"))],
        );
        let own = own_trackers();

        let snapshot = crate::app::run(
            &projects(),
            &crate::collect::agents::Unasked,
            &through(&at, &own, A_MOMENT),
            crate::model::snapshot::Filter::All,
            "2026-08-30T12:00:00Z".parse().expect("an instant"),
        );

        assert_eq!(
            snapshot.generated_at,
            "2026-08-30T11:59:30Z"
                .parse::<DateTime<Utc>>()
                .expect("an instant")
        );
    }

    /// The watcher went with one project answered and the other not: the
    /// answered one stands, and the other is read here in full.
    #[test]
    fn a_watcher_that_goes_part_way_leaves_the_rest_to_be_read_for_itself() {
        let at = a_socket("watched-goes");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            let mut asked = BufReader::new(connection.try_clone().expect("ours to read"));
            for _ in ["dunwich", "ferry"] {
                asked
                    .read_line(&mut String::new())
                    .expect("the run watches");
            }
            writeln!(connection, "{}", bead("dunwich", "dun-1", true, &[])).expect("sent");
            writeln!(connection, "{}", fresh("dunwich", json!("ok"))).expect("sent");
        });
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        let dunwich = through.of(project(&cfg, "dunwich")).expect("answered");
        let asked = Instant::now();
        through
            .of(project(&cfg, "ferry"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");
        let left_at = asked.elapsed();

        assert_eq!(ids(dunwich.as_ref()), ["dun-1"]);
        assert!(own.tracker("dunwich").asked().is_empty());
        assert!(!own.tracker("ferry").asked().is_empty());
        assert!(left_at < A_MOMENT, "left on the hang-up, not the patience");
    }

    #[test]
    fn a_watcher_that_says_nothing_for_its_patience_is_left_behind() {
        let at = a_watcher_saying("watched-wedged", Vec::new());
        let own = own_trackers();
        let cfg = projects();

        through(&at, &own, Duration::from_millis(100))
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    /// The watcher is reading the tracker already, so a read of this run's
    /// own would only add to what its server is slow under.
    #[test]
    fn one_shots_say_the_watcher_is_still_reading_a_project_it_is_slow_to_answer_for() {
        let at = a_watcher_slow_to_read("watched-still-reading", Vec::new());
        let own = own_trackers();
        let cfg = projects();

        let read = thread::scope(|runs| {
            let running: Vec<_> = (0..ONE_SHOTS_AT_ONCE)
                .map(|_| {
                    runs.spawn(|| {
                        let through = through(&at, &own, A_SLOW_READS_WAIT);
                        let failed = through.of(project(&cfg, "dunwich")).err();
                        (failed, through.unanswered_by_the_watcher())
                    })
                })
                .collect();
            running
                .into_iter()
                .map(|run| run.join().expect("the run ends"))
                .collect::<Vec<_>>()
        });

        for run in read {
            assert_eq!(run, (Some(OpenFailure::StillReading), BTreeSet::new()));
        }
        assert_eq!(own.tracker("dunwich").asked(), []);
    }

    #[test]
    fn a_run_that_stays_reads_for_itself_a_project_the_watcher_is_slow_to_answer_for() {
        let at = a_watcher_slow_to_read("watched-slow-staying", Vec::new());
        let own = own_trackers();
        let cfg = projects();
        let (telling, _told) = mpsc::channel();
        let staying = Staying {
            report: Box::new(telling),
            tells: Tells::EveryMove(A_LONG_HOLD),
            again_every: A_MOMENT,
        };

        let through = Through::hearing(
            Some(&at),
            ["dunwich", "ferry"],
            Finished::Whole,
            &own,
            A_SLOW_READS_WAIT,
            Some(staying),
        );
        let read = through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()));

        assert_eq!(read, Ok(Vec::new()), "read for itself");
        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    #[test]
    fn a_project_the_watcher_is_still_reading_is_not_waited_on_twice() {
        let at = a_watcher_slow_to_read("watched-still-reading-twice", Vec::new());
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_SLOW_READS_WAIT);
        assert!(through.of(project(&cfg, "dunwich")).is_err());

        let asked = Instant::now();
        let again = through.of(project(&cfg, "dunwich")).err();

        let waited = asked.elapsed();
        assert_eq!(again, Some(OpenFailure::StillReading));
        assert!(waited < A_SLOW_READS_WAIT / 2, "waited {waited:?}");
    }

    #[test]
    fn a_project_the_watcher_is_still_reading_leaves_it_answering_for_the_rest() {
        let ferry = fresh("ferry", json!("ok"));
        let at = a_watcher_slow_to_read(
            "watched-one-still-reading",
            vec![bead("ferry", "fer-1", true, &[]), ferry],
        );
        let own = own_trackers();
        let cfg = projects();

        let through = through(&at, &own, A_SLOW_READS_WAIT);
        let dunwich = through.of(project(&cfg, "dunwich")).err();
        let ferry = through
            .of(project(&cfg, "ferry"))
            .map(|tracker| ids(tracker.as_ref()));

        assert_eq!(dunwich, Some(OpenFailure::StillReading));
        assert_eq!(ferry, Ok(vec!["fer-1".to_string()]));
        assert!(through.watcher.said().writing.is_some(), "hung up");
    }

    /// A patience short enough for a test to wait it out.
    const SHORT_PATIENCE: Duration = Duration::from_millis(100);

    /// A watcher that answers the run's first connection with nothing, and
    /// each later one as `answering` says, given how many later ones came before it,
    /// sending word of each connection it takes. Word of a later one waits
    /// for the run to watch on it.
    fn a_watcher_answering_after_the_first(
        named: &str,
        answering: fn(usize, UnixStream),
    ) -> (PathBuf, mpsc::Receiver<()>) {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (connected, connections) = mpsc::channel();
        thread::spawn(move || {
            let mut connections = watcher.incoming().map_while(Result::ok);
            let Some(_silent) = connections.next() else {
                return;
            };
            if connected.send(()).is_err() {
                return;
            }
            for (before, connection) in connections.enumerate() {
                let mut watching = BufReader::new(&connection);
                let _ = watching.read_line(&mut String::new());
                if connected.send(()).is_err() {
                    return;
                }
                answering(before, connection);
            }
        });
        (at, connections)
    }

    /// A patience no test waits out, so that a wait lasting it never ends.
    const ENDLESS_PATIENCE: Duration = Duration::from_secs(60 * 60);

    /// What a run that stays, as `bdi gates` does, hears from the watcher
    /// at `at`, hanging up once it has said nothing for `patience`.
    fn staying_at(at: &Path, patience: Duration) -> Arc<Shared> {
        let (telling, _told) = mpsc::channel::<Heard>();
        let staying = Staying {
            report: Box::new(telling),
            tells: Tells::WhatAProducerWould {
                reaches: BTreeMap::new(),
                vouched_at: Mutex::default(),
            },
            again_every: Duration::from_millis(10),
        };
        listening(
            Some(at),
            ["dunwich"],
            Finished::Whole,
            patience,
            Some(staying),
        )
    }

    /// Have each wait on `shared` last `patience`, whatever the patience the
    /// watcher is heard with, so that a test says which of the two runs out.
    fn wait_for(shared: &Shared, patience: Duration) {
        shared.said().patience = patience;
    }

    /// Whether `shared` leaves dunwich unanswered without waiting, where a
    /// wait would be endless.
    fn is_not_waited_on(shared: &Arc<Shared>) -> bool {
        wait_for(shared, ENDLESS_PATIENCE);
        let (answering, answer) = mpsc::channel();
        let asked = Arc::clone(shared);
        thread::spawn(move || {
            answering.send(
                asked
                    .answer_within("dunwich", ENDLESS_PATIENCE)
                    .told()
                    .is_none(),
            )
        });
        answer.recv_timeout(A_MOMENT) == Ok(true)
    }

    fn silent_until_hung_up_on(mut connection: UnixStream) {
        let _ = connection.read_to_end(&mut Vec::new());
    }

    /// A run that stays connects again once it has hung up, and `bdi gates`
    /// waits on one loop, so waiting again would stall it on every pass.
    #[test]
    fn a_project_a_wait_ran_out_on_is_not_waited_on_again() {
        let (at, connections) = a_watcher_answering_after_the_first("watched-slow", |_, silent| {
            silent_until_hung_up_on(silent);
        });
        let shared = staying_at(&at, ENDLESS_PATIENCE);
        wait_for(&shared, SHORT_PATIENCE);
        assert_eq!(connections.recv_timeout(A_MOMENT), Ok(()));
        assert!(shared
            .answer_within("dunwich", SHORT_PATIENCE)
            .told()
            .is_none());
        assert_eq!(
            connections.recv_timeout(A_MOMENT),
            Ok(()),
            "connected again"
        );

        assert!(is_not_waited_on(&shared), "waited again");
        shared.stop();
    }

    #[test]
    fn a_project_a_watcher_was_hung_up_on_before_answering_for_is_not_waited_on_again() {
        let (at, connections) =
            a_watcher_answering_after_the_first("watched-slow-hung-up-on", |_, mut alive| {
                while writeln!(alive, r#"{{"line":"alive"}}"#).is_ok() {
                    thread::sleep(SHORT_PATIENCE / 100);
                }
            });
        let shared = staying_at(&at, SHORT_PATIENCE);
        wait_for(&shared, ENDLESS_PATIENCE);
        assert_eq!(connections.recv_timeout(A_MOMENT), Ok(()));
        assert!(shared
            .answer_within("dunwich", ENDLESS_PATIENCE)
            .told()
            .is_none());
        assert_eq!(
            connections.recv_timeout(A_MOMENT),
            Ok(()),
            "connected again"
        );

        assert!(is_not_waited_on(&shared), "waited again");
        shared.stop();
    }

    /// A watcher that has gone quiet is not one still reading, from the
    /// moment it is given up on.
    #[test]
    fn a_one_shot_reads_for_itself_as_soon_as_a_watcher_once_heard_is_given_up_on() {
        let (run, mut watcher) = UnixStream::pair().expect("a pair of sockets");
        let from = BufReader::new(run.try_clone().expect("a second handle"));
        let shared = listening(None, ["dunwich"], Finished::Whole, ENDLESS_PATIENCE, None);
        assert!(shared.said().connected(run));
        writeln!(watcher, r#"{{"line":"alive"}}"#).expect("the run reads");

        watch(from, &shared, SHORT_PATIENCE, None);

        assert!(matches!(
            shared.answer_within("dunwich", ENDLESS_PATIENCE),
            Reply::Unanswered
        ));
    }

    #[test]
    fn a_project_a_wait_shorter_than_the_patience_ran_out_on_is_not_waited_on_again() {
        let (at, connections) =
            a_watcher_answering_after_the_first("watched-slow-short", |_, _| {});
        let shared = staying_at(&at, ENDLESS_PATIENCE);
        assert_eq!(connections.recv_timeout(A_MOMENT), Ok(()));
        assert!(shared
            .answer_within("dunwich", SHORT_PATIENCE)
            .told()
            .is_none());

        assert!(is_not_waited_on(&shared), "waited again");
        shared.stop();
    }

    /// A watcher started again has not been slow, so the run waits for it.
    #[test]
    fn a_project_whose_watcher_went_before_answering_is_waited_on_again() {
        let at = a_socket("watched-went-unanswered");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (connected, connections) = mpsc::channel();
        thread::spawn(move || {
            let (went, _) = watcher.accept().expect("the run connects");
            drop(went);
            let (mut back, _) = watcher.accept().expect("the run connects again");
            BufReader::new(&back)
                .read_line(&mut String::new())
                .expect("the run watches again");
            connected.send(()).expect("the test is waiting");
            thread::sleep(SHORT_PATIENCE / 5);
            writeln!(back, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            silent_until_hung_up_on(back);
        });
        let shared = staying_at(&at, ENDLESS_PATIENCE);
        assert_eq!(connections.recv_timeout(A_MOMENT), Ok(()));

        assert!(shared.answer_within("dunwich", A_MOMENT).told().is_some());
        shared.stop();
    }

    #[test]
    fn a_project_a_wait_ran_out_on_is_waited_on_again_once_a_watcher_has_answered_for_it() {
        let (at, connections) =
            a_watcher_answering_after_the_first("watched-slow-then-answering", |before, mut to| {
                if before > 0 {
                    thread::sleep(SHORT_PATIENCE / 5);
                }
                let _ = writeln!(to, "{}", fresh("dunwich", json!("ok")));
                if before > 0 {
                    thread::sleep(A_MOMENT);
                }
            });
        let shared = staying_at(&at, ENDLESS_PATIENCE);
        wait_for(&shared, SHORT_PATIENCE);
        assert_eq!(connections.recv_timeout(A_MOMENT), Ok(()));
        assert!(shared
            .answer_within("dunwich", SHORT_PATIENCE)
            .told()
            .is_none());
        assert_eq!(
            connections.recv_timeout(A_MOMENT),
            Ok(()),
            "answered, then gone"
        );
        assert_eq!(
            connections.recv_timeout(A_MOMENT),
            Ok(()),
            "connected again"
        );

        wait_for(&shared, ENDLESS_PATIENCE);
        assert!(shared
            .answer_within("dunwich", ENDLESS_PATIENCE)
            .told()
            .is_some());
        shared.stop();
    }

    #[test]
    fn a_watcher_that_takes_no_connection_for_its_patience_is_left_behind() {
        use std::os::fd::AsRawFd;

        let at = a_socket("watched-not-accepting");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        // SAFETY: `watcher` is a listening socket this test owns, and
        // calling `listen` again only shortens its queue to one connection.
        assert_eq!(unsafe { libc::listen(watcher.as_raw_fd(), 0) }, 0);
        let _queued = UnixStream::connect(&at).expect("the queue holds one");
        let (done, finished) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let own = own_trackers();
            let cfg = projects();
            let read = through(&at, &own, Duration::from_millis(100))
                .of(project(&cfg, "dunwich"))
                .map(|tracker| ids(tracker.as_ref()))
                .is_ok();
            let _ = done.send(read && !own.tracker("dunwich").asked().is_empty());
        });

        assert_eq!(finished.recv_timeout(A_MOMENT), Ok(true));
        drop(watcher);
    }

    #[test]
    fn a_watcher_that_never_finishes_a_line_is_left_behind() {
        let at = a_socket("watched-dribbling");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            while connection.write_all(b" ").is_ok() {
                thread::sleep(Duration::from_millis(20));
            }
        });
        let (done, finished) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let own = own_trackers();
            let cfg = projects();
            let read = through(&at, &own, Duration::from_millis(100))
                .of(project(&cfg, "dunwich"))
                .map(|tracker| ids(tracker.as_ref()))
                .is_ok();
            let _ = done.send(read && !own.tracker("dunwich").asked().is_empty());
        });

        assert_eq!(finished.recv_timeout(A_MOMENT), Ok(true));
    }

    /// A signal that interrupts the run's wait on the watcher says nothing
    /// of the watcher.
    #[test]
    fn a_wait_a_signal_interrupts_goes_on_waiting_for_the_line() {
        use std::os::unix::thread::JoinHandleExt;
        use std::sync::atomic::{AtomicBool, Ordering};

        use signal_hook::consts::SIGUSR1;

        let handled = Arc::new(AtomicBool::new(false));
        signal_hook::flag::register(SIGUSR1, Arc::clone(&handled)).expect("SIGUSR1 is ours");
        let (mut watcher, run) = UnixStream::pair().expect("a connected pair");
        let reading =
            thread::spawn(move || next(&mut BufReader::new(run), Instant::now() + A_MOMENT));
        let signalling_until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < signalling_until && !reading.is_finished() {
            // The thread is not yet joined, so its id still names it.
            unsafe { libc::pthread_kill(reading.as_pthread_t(), SIGUSR1) };
            thread::sleep(Duration::from_millis(1));
        }
        let _ = writeln!(watcher, "{}", fresh("dunwich", json!("ok")));

        let line = reading.join().expect("the read ends");
        assert!(handled.load(Ordering::Relaxed), "a signal arrived");
        assert!(matches!(line, Ok(Line::Freshness { .. })));
    }

    #[test]
    fn a_watcher_that_takes_nothing_for_its_patience_is_left_behind() {
        let at = a_socket("watched-not-reading");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (_connection, _) = watcher.accept().expect("the run connects");
            thread::sleep(2 * A_MOMENT);
        });
        let more_than_the_socket_holds = "dunwich".repeat(1 << 20);
        let (done, finished) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let own = own_trackers();
            let cfg = projects();
            let read = Through::hearing(
                Some(&at),
                [more_than_the_socket_holds.as_str(), "dunwich"],
                Finished::Whole,
                &own,
                Duration::from_millis(100),
                None,
            )
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .is_ok();
            let _ = done.send(read && !own.tracker("dunwich").asked().is_empty());
        });

        assert_eq!(finished.recv_timeout(A_MOMENT), Ok(true));
    }

    /// A bead whose row this run cannot read is a watcher it cannot read,
    /// and nothing more is taken from it.
    #[test]
    fn a_line_that_will_not_read_leaves_the_watcher_behind() {
        let at = a_watcher_saying(
            "watched-unreadable",
            vec![
                json!({ "line": "bead", "project": "dunwich", "ready": true,
                        "blocked_by": [], "row": { "id": "dun-1" } })
                .to_string(),
                fresh("dunwich", json!("ok")),
            ],
        );
        let own = own_trackers();
        let cfg = projects();

        through(&at, &own, A_MOMENT)
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    /// A watcher older or newer than this run may mean something else by
    /// the same lines, so one that does not say it speaks this run's
    /// protocol is not believed.
    #[test]
    fn a_watcher_speaking_another_protocol_is_left_behind() {
        for (named, protocol) in [
            ("watched-no-protocol", None),
            ("watched-next-protocol", Some(2)),
        ] {
            let mut freshness: serde_json::Value =
                serde_json::from_str(&fresh("dunwich", json!("ok"))).expect("JSON");
            match protocol {
                Some(protocol) => freshness["protocol"] = json!(protocol),
                None => {
                    freshness
                        .as_object_mut()
                        .expect("an object")
                        .remove("protocol");
                }
            }
            let at = a_watcher_saying(
                named,
                vec![bead("dunwich", "dun-1", true, &[]), freshness.to_string()],
            );
            let own = own_trackers();
            let cfg = projects();

            through(&at, &own, A_MOMENT)
                .of(project(&cfg, "dunwich"))
                .map(|tracker| ids(tracker.as_ref()))
                .expect("read for itself");

            assert!(!own.tracker("dunwich").asked().is_empty(), "{named}");
        }
    }

    #[test]
    fn with_no_watcher_every_project_is_read_for_itself() {
        let own = own_trackers();
        let cfg = projects();
        let through = Through::watcher_at(None, ["dunwich"], &own);

        through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
        assert_eq!(
            through.unanswered_by_the_watcher(),
            BTreeSet::new(),
            "no watcher answers, so none leaves a project to this run"
        );
    }

    /// Configured and not running is the ordinary state of a machine whose
    /// watcher is being restarted.
    #[test]
    fn a_watcher_configured_and_not_running_leaves_the_project_to_be_read_for_itself() {
        let at = a_socket("watched-not-running");
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        through
            .of(project(&cfg, "dunwich"))
            .map(|tracker| ids(tracker.as_ref()))
            .expect("read for itself");

        assert!(!own.tracker("dunwich").asked().is_empty());
    }

    /// A watcher reading the project another way, one refusing it, and one
    /// not saying how it reads it each leave it to this run to read itself.
    #[test]
    fn a_project_a_watcher_answers_around_is_named() {
        for (named, lines, around) in [
            (
                "unanswered-elsewhere",
                vec![
                    fresh("dunwich", json!("ok")),
                    fresh_reaching(
                        "ferry",
                        json!("ok"),
                        json!({ "path": "/srv/old/ferry", "environment_command": null }),
                    ),
                ],
                "ferry",
            ),
            (
                "unanswered-refused",
                vec![
                    json!({ "line": "refused", "asked": "watch-all ferry", "reason": "unknown-project" })
                        .to_string(),
                    fresh("dunwich", json!("ok")),
                ],
                "ferry",
            ),
            (
                "unanswered-unsaid",
                vec![
                    json!({
                        "line": "freshness", "project": "dunwich", "as_of": null,
                        "tracker": "ok", "events": "off", "protocol": 1,
                    })
                    .to_string(),
                    fresh("ferry", json!("ok")),
                ],
                "dunwich",
            ),
        ] {
            let at = a_watcher_saying(named, lines);
            let own = own_trackers();
            let cfg = projects();
            let through = through(&at, &own, A_MOMENT);

            for project_named in ["dunwich", "ferry"] {
                let _ = through.of(project(&cfg, project_named));
            }

            assert_eq!(
                through.unanswered_by_the_watcher(),
                BTreeSet::from([around.to_string()]),
                "{named}"
            );
        }
    }

    /// The same project answered once the watcher reaches it as this run
    /// does is no longer named.
    #[test]
    fn a_project_the_watcher_comes_to_answer_is_no_longer_named() {
        let at = a_socket("unanswered-then-answered");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (told, telling) = mpsc::channel::<String>();
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            for line in telling {
                writeln!(connection, "{line}").expect("the run reads");
            }
            let _ = connection.read_to_end(&mut Vec::new());
        });
        let own = own_trackers();
        let cfg = projects();
        let through = through(&at, &own, A_MOMENT);

        told.send(fresh_reaching(
            "dunwich",
            json!("ok"),
            json!({ "path": "/srv/old/dunwich", "environment_command": null }),
        ))
        .expect("the watcher is listening");
        let _ = through.of(project(&cfg, "dunwich"));
        assert_eq!(
            through.unanswered_by_the_watcher(),
            BTreeSet::from(["dunwich".to_string()])
        );

        told.send(fresh("dunwich", json!("ok")))
            .expect("the watcher is listening");
        let deadline = Instant::now() + A_MOMENT;
        while through.watcher.said().current["dunwich"].reach.as_ref()
            != Some(&project(&cfg, "dunwich").reach())
        {
            assert!(
                Instant::now() < deadline,
                "the watcher's second line arrives"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let _ = through.of(project(&cfg, "dunwich"));

        assert_eq!(through.unanswered_by_the_watcher(), BTreeSet::new());
    }

    /// What `watcher` holds of dunwich once it has taken each of `lines`, as
    /// a read of it would find it.
    fn taking(watcher: &mut Watcher, lines: &[String]) -> Answered {
        for line in lines {
            let line = line_of(line.as_bytes()).expect("a line about a watch");
            watcher.take(line).expect("a line this run reads");
        }
        Answered(Arc::clone(&watcher.current["dunwich"]))
    }

    fn fingerprint(answered: &Answered) -> String {
        answered
            .fingerprint()
            .expect("an answer offers a fingerprint")
            .expect("and gives it")
    }

    fn gone(id: &str) -> String {
        json!({ "line": "gone", "project": "dunwich", "id": id }).to_string()
    }

    /// The watcher sends a bead only where it changed, so an answer of a
    /// freshness line alone is one in which nothing a read takes has moved.
    #[test]
    fn an_answer_bringing_no_bead_has_the_fingerprint_of_the_one_before() {
        let mut watcher = Watcher::default();
        let first = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );

        let then = taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);

        assert_eq!(fingerprint(&then), fingerprint(&first));
    }

    #[test]
    fn a_bead_said_to_have_gone_is_gone_from_the_answer() {
        let mut watcher = Watcher::default();
        let first = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );

        let then = taking(
            &mut watcher,
            &[gone("dun-1"), fresh("dunwich", json!("ok"))],
        );

        assert!(first.0.beads.contains_key("dun-1"));
        assert!(then.0.beads.is_empty());
    }

    #[test]
    fn an_answer_bringing_a_bead_or_its_going_moves_the_fingerprint() {
        let mut watcher = Watcher::default();
        let first = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let changed = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-1", false, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let went = taking(
            &mut watcher,
            &[gone("dun-1"), fresh("dunwich", json!("ok"))],
        );

        assert_ne!(fingerprint(&changed), fingerprint(&first));
        assert_ne!(fingerprint(&went), fingerprint(&changed));
    }

    /// A watcher found again tells each project from nothing, so its first
    /// answer may hold less than the last one before it went.
    #[test]
    fn a_watcher_found_again_answers_under_a_fingerprint_never_used_before() {
        let mut watcher = Watcher::default();
        let before = taking(
            &mut watcher,
            &[
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let (telling, _told) = mpsc::channel();
        let staying = Staying {
            report: Box::new(telling),
            tells: Tells::EveryMove(A_LONG_HOLD),
            again_every: A_MOMENT,
        };
        watcher.gone(Some(&staying), true);

        let again = taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);

        assert_ne!(fingerprint(&again), fingerprint(&before));
    }

    fn a_view_staying() -> Staying {
        let (telling, _told) = mpsc::channel();
        Staying {
            report: Box::new(telling),
            tells: Tells::EveryMove(A_LONG_HOLD),
            again_every: A_MOMENT,
        }
    }

    /// A project a watcher back within the hold answers for, and loses again
    /// when that watcher goes, is held a whole hold from its going, while
    /// one it never answered keeps the hold it had.
    #[test]
    fn a_project_lost_again_is_held_from_the_watcher_losing_it() {
        let staying = a_view_staying();
        let mut watcher = Watcher::default();
        taking(
            &mut watcher,
            &[fresh("dunwich", json!("ok")), fresh("ferry", json!("ok"))],
        );
        watcher.gone(Some(&staying), true);
        let first = watcher.hold_begins().expect("a hold on both");
        taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);
        watcher.gone(Some(&staying), true);
        let second = watcher.hold_begins();

        let first_up = watcher.hold_ends(first);
        let second_up = second.map(|second| watcher.hold_ends(second));

        assert_eq!(first_up, ["ferry"]);
        assert_eq!(second_up, Some(vec!["dunwich".to_string()]));
    }

    /// A project whose hold ran out is one a watcher that has come back
    /// leaves to the run until it answers for it, read since or not.
    #[test]
    fn a_project_given_up_on_is_left_to_the_run_by_a_watcher_back() {
        let staying = a_view_staying();
        let mut watcher = Watcher::default();
        taking(
            &mut watcher,
            &[fresh("dunwich", json!("ok")), fresh("ferry", json!("ok"))],
        );
        watcher.gone(Some(&staying), true);
        let hold = watcher.hold_begins().expect("a hold");
        watcher.hold_ends(hold);

        taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);

        assert_eq!(watcher.unanswered(), BTreeSet::from(["ferry".to_string()]));
    }

    /// With no watcher back, a project whose hold ran out is the run's to
    /// read and no watcher's to leave to it.
    #[test]
    fn a_project_given_up_on_is_left_to_the_run_by_no_watcher_while_none_is_back() {
        let staying = a_view_staying();
        let mut watcher = Watcher::default();
        taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);
        watcher.gone(Some(&staying), true);
        let hold = watcher.hold_begins().expect("a hold");
        watcher.hold_ends(hold);

        assert_eq!(watcher.unanswered(), BTreeSet::new());
    }

    /// A watcher that goes having answered nothing leaves the run nothing to
    /// hold, so it reads for itself at once and is not waiting on the hold.
    #[test]
    fn a_watcher_gone_before_answering_is_not_down() {
        let staying = a_view_staying();
        let mut watcher = Watcher::default();

        watcher.gone(Some(&staying), true);

        assert!(!watcher.down);
    }

    /// A watcher that takes the connection and goes again without answering
    /// moves nothing the run already holds.
    #[test]
    fn a_watcher_going_again_unanswered_moves_nothing_held() {
        let staying = a_view_staying();
        let mut watcher = Watcher::default();
        taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);
        let first = watcher.gone(Some(&staying), true);
        let timed = watcher.hold_begins();

        let again = watcher.gone(Some(&staying), true);

        assert_eq!(first, ["dunwich"]);
        assert!(timed.is_some());
        assert_eq!(again, Vec::<String>::new());
        assert_eq!(watcher.hold_begins(), None);
    }

    /// A watcher that has gone answers around nothing, even for a project
    /// whose answer it reached another way than the run does and the run
    /// still holds.
    #[test]
    fn a_held_answer_reached_another_way_is_not_answered_around() {
        let staying = a_view_staying();
        let mut watcher = Watcher::default();
        taking(&mut watcher, &[fresh("dunwich", json!("ok"))]);
        watcher.gone(Some(&staying), true);

        watcher.answered_around("dunwich", true);

        assert_eq!(watcher.around, BTreeSet::new());
    }

    /// A watcher that says it is alive and never answers holds a write's
    /// notice up no longer than one that says nothing.
    #[test]
    fn a_change_told_to_a_watcher_only_ever_alive_is_given_up_on_in_time() {
        let at = a_socket("told-alive");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            while writeln!(connection, r#"{{"line":"alive"}}"#).is_ok() {
                thread::sleep(Duration::from_millis(200));
            }
        });
        let started = Instant::now();

        tell_of_a_change(Some(&at), "arkham");

        assert!(started.elapsed() < A_MOMENT, "{:?}", started.elapsed());
    }

    fn as_a_producer(at: &Path, cfg: &Config) -> (AsAProducer, mpsc::Receiver<Heard>) {
        let (telling, told) = mpsc::channel();
        let heard = AsAProducer::heard_from(Some(at), &cfg.projects, telling, A_MOMENT);
        (heard, told)
    }

    /// A run's report, keeping a project the watcher no longer answers for
    /// apart from what it hears.
    struct Apart {
        heard: mpsc::Sender<Heard>,
        unanswered: mpsc::Sender<String>,
    }

    impl Report for Apart {
        fn report(&self, heard: Heard) -> bool {
            self.heard.send(heard).is_ok()
        }

        fn unanswered(&self, project: String) -> bool {
            self.unanswered.send(project).is_ok()
        }
    }

    /// As [`as_a_producer`], with each project the watcher no longer
    /// answers for told apart.
    fn as_a_producer_apart(
        at: &Path,
        cfg: &Config,
    ) -> (AsAProducer, mpsc::Receiver<Heard>, mpsc::Receiver<String>) {
        let (heard, told) = mpsc::channel();
        let (unanswered, unanswering) = mpsc::channel();
        let producer = AsAProducer::heard_from(
            Some(at),
            &cfg.projects,
            Apart { heard, unanswered },
            A_MOMENT,
        );
        (producer, told, unanswering)
    }

    fn covered(project: &str) -> Heard {
        Heard::Covered(project.to_string())
    }

    fn lapsed(project: &str) -> String {
        let mut line: serde_json::Value =
            serde_json::from_str(&fresh(project, json!("ok"))).expect("a freshness line");
        line["lapsed"] = json!(true);
        line.to_string()
    }

    /// The watcher sends the beads of a project only where they moved, so an
    /// answer of a freshness line alone is the watcher vouching that nothing
    /// did.
    #[test]
    fn heard_as_a_producer_an_answer_bringing_beads_is_a_change_and_one_alone_a_vouch() {
        let at = a_watcher_saying(
            "producer-answers",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
                fresh("dunwich", json!("ok")),
                gone("dun-1"),
                fresh("dunwich", json!("ok")),
            ],
        );
        let cfg = projects();

        let (_heard, told) = as_a_producer(&at, &cfg);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(covered("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
    }

    #[test]
    fn heard_as_a_producer_the_beads_sent_are_held() {
        let at = a_watcher_saying(
            "producer-holds",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let cfg = projects();

        let (heard, told) = as_a_producer(&at, &cfg);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        let held = heard
            .holds(project(&cfg, "dunwich"), A_MOMENT)
            .expect("the watcher answers for dunwich")
            .expect("and reaches it");
        let ids: Vec<&str> = held.iter().map(|bead| bead.id.as_str()).collect();
        assert_eq!(ids, ["dun-1"]);
    }

    /// Nothing has vouched for a project the watcher holds as lapsed, so
    /// the run reads it itself when it is due.
    #[test]
    fn heard_as_a_producer_a_project_the_watcher_holds_as_lapsed_is_not_held() {
        let at = a_watcher_saying(
            "producer-lapsed",
            vec![bead("dunwich", "dun-1", true, &[]), lapsed("dunwich")],
        );
        let cfg = projects();

        let (heard, _told) = as_a_producer(&at, &cfg);

        assert!(heard.holds(project(&cfg, "dunwich"), A_MOMENT).is_none());
    }

    /// A watcher that holds `lines` of dunwich, connected to a run that
    /// says what is sent on `saying`, line by line, then waits for the
    /// test to say what to send next on `sending`.
    fn a_watcher_hearing(
        named: &str,
        lines: Vec<String>,
    ) -> (PathBuf, mpsc::Receiver<String>, mpsc::Sender<String>) {
        let at = a_socket(named);
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (said, saying) = mpsc::channel();
        let (send, sending) = mpsc::channel::<String>();
        thread::spawn(move || {
            let (mut watching, _) = watcher.accept().expect("the run connects");
            let reading = BufReader::new(watching.try_clone().expect("a second handle"));
            thread::spawn(move || {
                for line in reading.lines() {
                    let Ok(line) = line else { return };
                    if said.send(line).is_err() {
                        return;
                    }
                }
            });
            for line in lines {
                writeln!(watching, "{line}").expect("the run reads");
            }
            for line in sending {
                writeln!(watching, "{line}").expect("the run reads");
            }
        });
        (at, saying, send)
    }

    /// A watcher reading another tracker under the project's name has no
    /// read to give the run, so the run reads the project for itself.
    #[test]
    fn heard_as_a_producer_a_project_the_watcher_reaches_another_way_is_not_held() {
        let (at, _saying, _send) = a_watcher_hearing(
            "producer-elsewhere",
            vec![
                bead("dunwich", "dun-1", true, &[]),
                fresh_reaching(
                    "dunwich",
                    json!("ok"),
                    json!({ "path": "/srv/old/dunwich", "environment_command": null }),
                ),
            ],
        );
        let cfg = projects();
        let (heard, _told) = as_a_producer(&at, &cfg);

        assert!(heard.holds(project(&cfg, "dunwich"), A_MOMENT).is_none());
    }

    /// A tracker the watcher stops reaching is the run's to read for itself
    /// from then on, so the run is told the watcher no longer answers for it,
    /// which it reads.
    #[test]
    fn heard_as_a_producer_a_tracker_the_watcher_stops_reaching_is_no_longer_answered_for() {
        let at = a_watcher_saying(
            "producer-stops-reaching",
            vec![
                fresh("dunwich", json!("ok")),
                fresh("dunwich", json!({ "unreachable": { "reason": "auth" } })),
            ],
        );
        let cfg = projects();

        let (_heard, told, unanswered) = as_a_producer_apart(&at, &cfg);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(unanswered.recv_timeout(A_MOMENT), Ok("dunwich".to_string()));
        assert_eq!(
            told.recv_timeout(A_MOMENT),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
    }

    /// A run that waits on a call to its tracker for less than the watcher's
    /// patience waits on the watcher no longer, and reads the tracker itself
    /// instead. The watcher has said nothing yet, and its patience has not
    /// run out, so it is not hung up on.
    #[test]
    fn a_wait_shorter_than_the_watchers_patience_ends_at_it_and_leaves_the_watcher_connected() {
        let (at, _saying, _send) = a_watcher_hearing("short-wait", vec![]);
        let watcher = listening(Some(&at), ["dunwich"], Finished::Whole, 4 * A_MOMENT, None);
        let asked = Instant::now();

        assert!(watcher
            .answer_within("dunwich", A_MOMENT / 10)
            .told()
            .is_none());
        assert!(asked.elapsed() < A_MOMENT, "waited {:?}", asked.elapsed());
        let said = watcher.said();
        assert!(said.connecting || said.writing.is_some());
    }

    /// Dropping what hears the watcher is the run being done with it.
    #[test]
    fn heard_as_a_producer_dropping_it_hangs_up() {
        let at = a_socket("producer-hangs-up");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (hung_up, hanging_up) = mpsc::channel();
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            writeln!(connection, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            let mut asked = String::new();
            let _ = connection.read_to_string(&mut asked);
            hung_up.send(()).expect("the test waits");
        });
        let cfg = projects();
        let (heard, told) = as_a_producer(&at, &cfg);
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));

        drop(heard);

        assert_eq!(hanging_up.recv_timeout(A_MOMENT), Ok(()));
    }

    /// None of these says the tracker is as the run last read it, nor that it
    /// moved: an answer the watcher could not read, one it holds since a
    /// producer fell silent, one from a tracker the run's config does not
    /// reach, and who watches a bead.
    #[test]
    fn heard_as_a_producer_an_answer_that_vouches_for_nothing_this_run_reads_says_nothing() {
        let at = a_watcher_saying(
            "producer-silent",
            vec![
                fresh("ferry", json!({ "unreachable": { "reason": "auth" } })),
                lapsed("ferry"),
                fresh_reaching(
                    "ferry",
                    json!("ok"),
                    json!({ "path": "/srv/elsewhere/ferry", "environment_command": null }),
                ),
                watching("ferry", "fer-1", &["7f3c"]),
                fresh("dunwich", json!("ok")),
            ],
        );
        let cfg = projects();

        let (_heard, told) = as_a_producer(&at, &cfg);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
    }

    /// An answer the run could not take as a vouch may have held beads the
    /// run has not read, so the next answer it can take is a change though
    /// it brings none.
    #[test]
    fn heard_as_a_producer_an_answer_after_one_that_vouched_for_nothing_is_a_change() {
        let at = a_watcher_saying(
            "producer-owed",
            vec![
                fresh("dunwich", json!("ok")),
                bead("dunwich", "dun-1", true, &[]),
                lapsed("dunwich"),
                fresh("dunwich", json!("ok")),
                fresh("dunwich", json!("ok")),
            ],
        );
        let cfg = projects();

        let (_heard, told) = as_a_producer(&at, &cfg);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(
            told.recv_timeout(A_MOMENT),
            Ok(changed("dunwich")),
            "the lapse"
        );
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(covered("dunwich")));
    }

    /// A watcher whose own producer fell silent may have missed a change,
    /// so the answer that ends the silence is a change though no beads
    /// came between.
    #[test]
    fn heard_as_a_producer_the_answer_ending_a_lapse_is_a_change() {
        let at = a_watcher_saying(
            "producer-lapse-ends",
            vec![
                fresh("dunwich", json!("ok")),
                lapsed("dunwich"),
                fresh("dunwich", json!("ok")),
                fresh("dunwich", json!("ok")),
            ],
        );
        let cfg = projects();

        let (_heard, told) = as_a_producer(&at, &cfg);

        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(
            told.recv_timeout(A_MOMENT),
            Ok(changed("dunwich")),
            "the lapse"
        );
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(covered("dunwich")));
    }

    /// The run holds what the watcher said of each project it vouched for,
    /// and reads each for itself once the watcher has gone, so it is told
    /// once of each that the watcher no longer answers for it.
    #[test]
    fn heard_as_a_producer_a_watcher_that_goes_no_longer_answers_for_each_project_it_vouched_for() {
        let at = a_socket("producer-goes");
        let watcher = UnixListener::bind(&at).expect("the socket is ours");
        let (hang_up, hanging_up) = mpsc::channel::<()>();
        thread::spawn(move || {
            let (mut connection, _) = watcher.accept().expect("the run connects");
            writeln!(connection, "{}", fresh("dunwich", json!("ok"))).expect("sent");
            let _ = hanging_up.recv();
        });
        let cfg = projects();
        let (_heard, told, unanswered) = as_a_producer_apart(&at, &cfg);
        assert_eq!(told.recv_timeout(A_MOMENT), Ok(changed("dunwich")));

        drop(hang_up);

        assert_eq!(unanswered.recv_timeout(A_MOMENT), Ok("dunwich".to_string()));
        assert_eq!(
            unanswered.recv_timeout(Duration::from_secs(1)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        assert_eq!(told.try_recv(), Err(mpsc::TryRecvError::Empty));
    }
}
