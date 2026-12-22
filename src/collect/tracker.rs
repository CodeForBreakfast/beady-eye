//! What a project's tracker answers, whichever program answers it.
//!
//! `app/` asks these four questions of every project and nothing else, in
//! the model's own types. How a question reaches a tracker — bd's CLI today,
//! a database file or a socket some day — is an adapter's business, and this
//! is the line it stays behind.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::collect::run::RunFailure;
use crate::config::Project;
use crate::model::types::Bead;

/// One project's tracker, opened for one read.
pub trait Tracker: Sync {
    /// One value that moves when anything the tracker holds does, and stays
    /// put when a read costs nothing — or `None` from a tracker that has no
    /// such thing to offer, which is read in full every time.
    ///
    /// An error is a tracker that could not be compared against, never one
    /// that has not moved.
    fn fingerprint(&self) -> Option<Result<String, RunFailure>>;

    /// Every bead the tracker holds, finished or not, each carrying the beads
    /// it depends on and the bead it hangs under. A tracker opened for a run
    /// that shows unfinished work alone may leave out a finished bead's free
    /// text.
    fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure>;

    /// The ids the tracker itself considers ready to start.
    fn ready(&self) -> Result<BTreeSet<String>, RunFailure>;

    /// Every blocker of every blocked bead.
    fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure>;

    /// The commit the tracker stood at when it answered `fingerprint`, or
    /// `None` from a tracker that keeps no commits or has not been asked.
    fn commit(&self) -> Option<String> {
        None
    }

    /// Every bead that may differ from what the tracker held when it stood at
    /// `commit` with `fingerprint`, wisps aside. `None` where the tracker
    /// cannot say, which is then read in full. An error is a tracker that did
    /// not answer, which says nothing about whether it could.
    fn changed_since(
        &self,
        _commit: &str,
        _fingerprint: &str,
    ) -> Result<Option<BTreeSet<String>>, RunFailure> {
        Ok(None)
    }

    /// Every bead whose rows in the working set differ from those of the
    /// commit `commit` answers with, wisps aside. `None` and an error are as
    /// `changed_since` gives them.
    fn uncommitted(&self) -> Result<Option<BTreeSet<String>>, RunFailure> {
        Ok(None)
    }

    /// Of the beads `all` answers with, each of `ids` the tracker holds, and
    /// every wisp.
    fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
        Ok(self
            .all()?
            .into_iter()
            .filter(|bead| ids.contains(&bead.id) || bead.is_wisp())
            .collect())
    }

    /// The instant these answers were last vouched for, where that is not
    /// the instant they are asked: a tracker answering from what another
    /// process read. `None` from one that is read as it is asked.
    fn as_of(&self) -> Option<DateTime<Utc>> {
        None
    }

    /// bd's event records with a `seq` above `since`, oldest first, each as
    /// bd printed it. `None` from a tracker opened without its journal.
    fn events(&self, _since: u64) -> Option<Result<Vec<Value>, RunFailure>> {
        None
    }

    /// The `seq` of the last record bd has written to the journal, whether
    /// or not bd has pruned it since, and 0 where bd has written none.
    /// `None` from a tracker opened without its journal.
    fn events_head(&self) -> Option<Result<u64, RunFailure>> {
        None
    }
}

/// Why a project drew nothing: its tracker could not be opened, or bd would
/// not answer once it was.
///
/// The first two are the halves of what opening does — settle the
/// environment, then produce the credential — and neither reaches bd, so
/// neither carries a kind. A reader does something different about each and
/// the screen has to be able to say which, but in both cases what they do is
/// about the config they wrote rather than about a program bd's failures
/// classify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenFailure {
    /// The project asked to be read in a captured environment — by the command
    /// its config names, or by the `.envrc` in its own directory — and the
    /// capture did not happen.
    ///
    /// Nothing is opened and no bd is run for that project, which is the whole
    /// of why this is a failure rather than a fallback. The bd on `bdi`'s own
    /// `PATH` is not the bd the project asked to be read with, and a bd older
    /// than 1.3.0 rewrites `.beads/.local_version` and runs its schema
    /// auto-migration on finding itself newer than the bd that last opened a
    /// tracker — before the subcommand, whatever the subcommand is, and
    /// `--readonly` stops neither. From 1.3.0 `--readonly` stops both.
    /// `docs/design.md`'s *Reading a tracker is not leaving it alone* has the
    /// measurement and the decision this rests on.
    ///
    /// `error` is the error the operating system refused to start the
    /// environment command with, where it refused.
    NoEnvironment { error: Option<String> },
    /// The project's own `credential_command` would not run, so nothing was
    /// opened and no bd ran for it either.
    ///
    /// Whichever way it failed is dropped here rather than at the screen. The
    /// kinds classify the machine's `sh` and a tracker the command never spoke
    /// to; what the reader does about any of them is look at the command their
    /// config names.
    NoCredential,
    /// The watcher this run reads through is alive and has not answered for
    /// the project yet, so nothing was opened and no bd ran.
    StillReading,
    /// A program bd's own read ran would not answer, which is every failure
    /// that happens after the tracker is open.
    Refused(RunFailure),
}

/// The read's own failures, which reach the caller by `?` from `read_project`
/// once the tracker is open. Opening's two failures are named outright, so
/// this conversion is only ever the read's.
impl From<RunFailure> for OpenFailure {
    fn from(failure: RunFailure) -> Self {
        OpenFailure::Refused(failure)
    }
}

/// How each configured project's tracker is reached.
///
/// `Sync` because a collection reads its projects together, each on a thread
/// of its own, through the one instance it was given.
pub trait Trackers: Sync {
    /// The tracker `project` is read from, opened in the environment its
    /// config asks for. Opening can fail — an environment `bdi` could not
    /// produce, a credential command that does not run — and that failure is
    /// the project's, before anything was asked of the tracker.
    fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure>;

    /// The projects a running watcher answers for some other way, or not at
    /// all, so that this run reads them itself while the watcher reads the
    /// rest. Empty where no watcher is answering.
    fn unanswered_by_the_watcher(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// The projects whose rows this run took from a running watcher that had
    /// not read as far as the project's journal reached. Empty for a run
    /// that does not ask where a journal ends.
    fn behind_the_journal(&self) -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// Who watches `project`'s beads, as a running watcher says. `None`
    /// where no watcher answers for the project, so nobody can say who
    /// watches its beads.
    fn watches(&self, _project: &str) -> Option<Watches> {
        None
    }

    /// Whether a watcher this run read through has gone, with none
    /// answering since, so what it last said is drawn as it stood.
    fn the_watcher_is_down(&self) -> bool {
        false
    }
}

/// Who watches one project's beads, as a running watcher says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Watches {
    /// The agent sessions watching each bead, by the bead's id. A bead
    /// nobody watches is not held.
    pub agent_sessions: BTreeMap<String, BTreeSet<String>>,
    /// Whether the watcher said who watches ahead of its answer, so that a
    /// bead `agent_sessions` leaves out is watched by nobody.
    pub whole: bool,
}

impl<T: Trackers + ?Sized> Trackers for &T {
    fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
        (**self).of(project)
    }

    fn unanswered_by_the_watcher(&self) -> BTreeSet<String> {
        (**self).unanswered_by_the_watcher()
    }

    fn behind_the_journal(&self) -> BTreeSet<String> {
        (**self).behind_the_journal()
    }

    fn watches(&self, project: &str) -> Option<Watches> {
        (**self).watches(project)
    }

    fn the_watcher_is_down(&self) -> bool {
        (**self).the_watcher_is_down()
    }
}

impl<T: Tracker + ?Sized> Tracker for &T {
    fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
        (**self).fingerprint()
    }

    fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
        (**self).all()
    }

    fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
        (**self).ready()
    }

    fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
        (**self).blocked()
    }

    fn commit(&self) -> Option<String> {
        (**self).commit()
    }

    fn changed_since(
        &self,
        commit: &str,
        fingerprint: &str,
    ) -> Result<Option<BTreeSet<String>>, RunFailure> {
        (**self).changed_since(commit, fingerprint)
    }

    fn uncommitted(&self) -> Result<Option<BTreeSet<String>>, RunFailure> {
        (**self).uncommitted()
    }

    fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
        (**self).among(ids)
    }

    fn as_of(&self) -> Option<DateTime<Utc>> {
        (**self).as_of()
    }

    fn events(&self, since: u64) -> Option<Result<Vec<Value>, RunFailure>> {
        (**self).events(since)
    }

    fn events_head(&self) -> Option<Result<u64, RunFailure>> {
        (**self).events_head()
    }
}

/// Trackers that answer from what a test staged, in the model's own types,
/// and count what they were asked. Shared by the tests inside the crate and
/// the ones under `tests/`, which is why it sits behind the feature rather
/// than `cfg(test)`.
#[cfg(feature = "testing")]
pub mod testing {
    use std::sync::Mutex;

    use crate::collect::run::Retained;

    use super::*;

    /// One of the questions, as a fake records being asked it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Asked {
        Fingerprint,
        All,
        Ready,
        Blocked,
        /// What changed since a commit.
        Changed,
        /// What differs from the commit the tracker stands at.
        Uncommitted,
        /// Some beads and every wisp, rather than every bead.
        Among,
        /// The journal, after the `seq` given.
        Events(u64),
        /// Where the journal ends.
        EventsHead,
    }

    /// One project's tracker, answering each question from what was staged.
    ///
    /// Its fingerprint never moves unless a test moves it, so a second read
    /// of the same fake is a read of a tracker that has not changed.
    pub struct Fake {
        fingerprint: Option<Result<String, RunFailure>>,
        all: Result<Vec<Bead>, RunFailure>,
        ready: Result<BTreeSet<String>, RunFailure>,
        blocked: Result<BTreeMap<String, Vec<String>>, RunFailure>,
        /// Every record the journal holds, where the tracker was opened with
        /// one.
        journal: Mutex<Option<Result<Vec<Value>, RunFailure>>>,
        /// The last `seq` the journal was written, which pruning leaves
        /// where it was.
        head: Mutex<u64>,
        as_of: Option<DateTime<Utc>>,
        commit: Option<String>,
        /// The beads that differ since the last commit, where the tracker
        /// can say.
        changed: Result<Option<BTreeSet<String>>, RunFailure>,
        /// The beads that differ from the commit it stands at, where the
        /// tracker can say.
        uncommitted: Result<Option<BTreeSet<String>>, RunFailure>,
        /// Why the beads asked for by id are not answered with, where they
        /// are not.
        among: Option<RunFailure>,
        asked: Mutex<Vec<Asked>>,
    }

    /// The one fingerprint every fake starts with.
    const UNMOVED: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    impl Fake {
        /// A tracker holding `beads`, with nothing ready, nothing blocked and
        /// a fingerprint that has not moved.
        pub fn holding(beads: Vec<Bead>) -> Self {
            Self {
                fingerprint: Some(Ok(UNMOVED.to_string())),
                all: Ok(beads),
                ready: Ok(BTreeSet::new()),
                blocked: Ok(BTreeMap::new()),
                journal: Mutex::new(None),
                head: Mutex::new(0),
                as_of: None,
                commit: None,
                changed: Ok(None),
                uncommitted: Ok(None),
                among: None,
                asked: Mutex::new(Vec::new()),
            }
        }

        /// The same tracker, opened with a journal holding `records`.
        pub fn journalling(mut self, records: Vec<Value>) -> Self {
            self.head = Mutex::new(records.iter().filter_map(seq_of).max().unwrap_or(0));
            self.journal = Mutex::new(Some(Ok(records)));
            self
        }

        /// bd prunes the journal this tracker was opened with of every record
        /// up to `seq`, and then refuses a read starting below what it kept.
        pub fn prunes(&self, seq: u64) {
            if let Some(Ok(records)) = self.journal.lock().unwrap().as_mut() {
                records.retain(|record| record["seq"].as_u64() > Some(seq));
            }
        }

        /// A writer adds `record` to the journal this tracker was opened
        /// with.
        pub fn writes(&self, record: Value) {
            if let Some(Ok(records)) = self.journal.lock().unwrap().as_mut() {
                let mut head = self.head.lock().unwrap();
                *head = seq_of(&record).map_or(*head, |seq| seq.max(*head));
                records.push(record);
            }
        }

        /// The same tracker holding `beads` as well: a tracker answers for
        /// everything it holds in one listing, so staging a second root is
        /// adding to the one answer rather than staging another.
        pub fn also(mut self, beads: Vec<Bead>) -> Self {
            if let Ok(all) = &mut self.all {
                all.extend(beads);
            }
            self
        }

        /// The ids this tracker considers ready.
        pub fn ready<'a>(mut self, ids: impl IntoIterator<Item = &'a str>) -> Self {
            self.ready = Ok(ids.into_iter().map(str::to_string).collect());
            self
        }

        /// `id` is blocked by every one of `by`.
        pub fn blocked(mut self, id: &str, by: &[&str]) -> Self {
            if let Ok(blocked) = &mut self.blocked {
                blocked.insert(id.to_string(), by.iter().map(|b| b.to_string()).collect());
            }
            self
        }

        /// The same tracker after something in it moved.
        pub fn moved(mut self) -> Self {
            self.fingerprint = Some(Ok("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string()));
            self
        }

        /// The same tracker, standing at `commit` with nothing uncommitted.
        pub fn at_commit(mut self, commit: &str) -> Self {
            self.commit = Some(commit.to_string());
            if let Ok(uncommitted) = &mut self.uncommitted {
                uncommitted.get_or_insert_default();
            }
            self
        }

        /// The same tracker, unable to say what differs from the commit it
        /// stands at.
        pub fn without_a_diff_from_its_commit(mut self) -> Self {
            self.uncommitted = Ok(None);
            self
        }

        /// The same tracker, saying `ids` differ from the commit it stands
        /// at.
        pub fn with_uncommitted(mut self, ids: &[&str]) -> Self {
            self.uncommitted = Ok(Some(ids.iter().map(|id| id.to_string()).collect()));
            self
        }

        /// The same tracker, saying `ids` are what differ since the commit a
        /// read last stood at.
        pub fn changing(mut self, ids: &[&str]) -> Self {
            self.changed = Ok(Some(ids.iter().map(|id| id.to_string()).collect()));
            self
        }

        /// The same tracker answering from what another process read, which
        /// last vouched for it at `at`.
        pub fn vouched_for(mut self, at: DateTime<Utc>) -> Self {
            self.as_of = Some(at);
            self
        }

        /// A tracker with nothing to fingerprint by, which is read in full
        /// every time.
        pub fn without_a_fingerprint(mut self) -> Self {
            self.fingerprint = None;
            self
        }

        /// The tracker fails `question` with `failure` rather than answering
        /// it.
        pub fn failing(mut self, question: Asked, failure: RunFailure) -> Self {
            match question {
                Asked::Fingerprint => self.fingerprint = Some(Err(failure)),
                Asked::All => self.all = Err(failure),
                Asked::Ready => self.ready = Err(failure),
                Asked::Blocked => self.blocked = Err(failure),
                Asked::Events(_) | Asked::EventsHead => {
                    self.journal = Mutex::new(Some(Err(failure)))
                }
                Asked::Changed => self.changed = Err(failure),
                Asked::Uncommitted => self.uncommitted = Err(failure),
                Asked::Among => self.among = Some(failure),
            }
            self
        }

        /// Every question this tracker has been asked, in order.
        pub fn asked(&self) -> Vec<Asked> {
            self.asked.lock().unwrap().clone()
        }

        fn note(&self, question: Asked) {
            self.asked.lock().unwrap().push(question);
        }
    }

    impl Tracker for Fake {
        fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
            self.note(Asked::Fingerprint);
            self.fingerprint.clone()
        }

        fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
            self.note(Asked::All);
            self.all
                .clone()
                .map(|beads| beads.into_iter().map(Arc::new).collect())
        }

        fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
            self.note(Asked::Ready);
            self.ready.clone()
        }

        fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
            self.note(Asked::Blocked);
            self.blocked.clone()
        }

        fn commit(&self) -> Option<String> {
            self.commit.clone()
        }

        fn changed_since(
            &self,
            _commit: &str,
            _fingerprint: &str,
        ) -> Result<Option<BTreeSet<String>>, RunFailure> {
            self.note(Asked::Changed);
            self.changed.clone()
        }

        fn uncommitted(&self) -> Result<Option<BTreeSet<String>>, RunFailure> {
            self.note(Asked::Uncommitted);
            self.uncommitted.clone()
        }

        fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
            self.note(Asked::Among);
            if let Some(failure) = &self.among {
                return Err(failure.clone());
            }
            Ok(self
                .all
                .clone()?
                .into_iter()
                .filter(|bead| ids.contains(&bead.id) || bead.is_wisp())
                .map(Arc::new)
                .collect())
        }

        fn as_of(&self) -> Option<DateTime<Utc>> {
            self.as_of
        }

        fn events(&self, since: u64) -> Option<Result<Vec<Value>, RunFailure>> {
            let journal = self.journal.lock().unwrap().clone()?;
            self.note(Asked::Events(since));
            Some(journal.and_then(|records| {
                let seq = |record: Option<&Value>| record.and_then(|record| record["seq"].as_u64());
                match (seq(records.first()), seq(records.last())) {
                    (Some(floor), Some(head)) if floor > since + 1 => {
                        Err(RunFailure::pruned(Retained { floor, head }))
                    }
                    _ => Ok(records
                        .into_iter()
                        .filter(|record| record["seq"].as_u64() > Some(since))
                        .collect()),
                }
            }))
        }

        fn events_head(&self) -> Option<Result<u64, RunFailure>> {
            let journal = self.journal.lock().unwrap().clone()?;
            self.note(Asked::EventsHead);
            Some(journal.map(|_| *self.head.lock().unwrap()))
        }
    }

    fn seq_of(record: &Value) -> Option<u64> {
        record["seq"].as_u64()
    }

    /// The trackers of every configured project, by project name.
    ///
    /// A project no fake was staged for panics when opened, the way a fake
    /// runner panics on a call nobody staged: a collection reaching a
    /// tracker the test did not expect is the test's finding.
    #[derive(Default)]
    pub struct Fakes {
        by_project: BTreeMap<String, Fake>,
        unopenable: BTreeMap<String, OpenFailure>,
    }

    impl Fakes {
        pub fn with(mut self, project: &str, tracker: Fake) -> Self {
            self.by_project.insert(project.to_string(), tracker);
            self
        }

        /// `project`'s tracker cannot be opened at all, because the credential
        /// command its config names would not run — so nothing was opened and
        /// no bd ran for it.
        ///
        /// It takes no kind, because there is none left to take: the way the
        /// command failed is dropped where it happens, in `tracker_env`, and
        /// `every_way_a_credential_command_can_fail_is_the_same_failure_to_the_project`
        /// is where that is held.
        pub fn without_the_credential_it_asked_for(mut self, project: &str) -> Self {
            self.unopenable
                .insert(project.to_string(), OpenFailure::NoCredential);
            self
        }

        /// `project` asked to be read in a captured environment and `bdi`
        /// could not produce one, so nothing was opened and no bd ran for it.
        pub fn without_the_environment_it_asked_for(mut self, project: &str) -> Self {
            self.unopenable.insert(
                project.to_string(),
                OpenFailure::NoEnvironment { error: None },
            );
            self
        }

        /// The fake staged for `project`, to read what it was asked.
        pub fn tracker(&self, project: &str) -> &Fake {
            self.by_project
                .get(project)
                .unwrap_or_else(|| panic!("no fake tracker was staged for {project}"))
        }
    }

    impl Trackers for Fakes {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            if let Some(failure) = self.unopenable.get(&project.name) {
                return Err(failure.clone());
            }
            Ok(Box::new(self.tracker(&project.name)))
        }
    }
}
