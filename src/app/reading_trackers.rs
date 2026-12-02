//! The first change source: one that reads trackers for a watcher.
//!
//! It polls, waits out the window, and takes producers' lines as a view's
//! loop does, but reads each project as soon as its own read is due, beside
//! whatever other projects' reads are still out, rather than one read at a
//! time. A project heard from is never held behind a slow tracker that is
//! not its own. What a read finds goes to the watcher rather than to a
//! screen. [`Refreshing`] is the one-read-at-a-time schedule `bdi web`
//! drives.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use crate::collect::agents::Agents;
use crate::collect::changes::Heard;
use crate::collect::tracker::Trackers;
use crate::config::Config;
use crate::model::join::OutOfReach;
use crate::model::snapshot::{AgentProvider, FailedProject};
use crate::model::types::Pane;

use super::collection::{Answered, Panes};
use super::watcher::{Answer, ChangeSource, Said};
use super::{reads_under, Arming, Asked, Collection, Outstanding, Reading, Wanted, Watched};

/// When `bdi web` reads its trackers, one read at a time: which read is due
/// next, which projects have lapsed, and how long to wait for either. Whoever
/// drives it makes each read it names and hands back what the read found.
pub struct Refreshing {
    heard: Receiver<Heard>,
    /// What was heard while waiting, and not yet taken.
    waited_for: Option<Heard>,
    outstanding: Outstanding,
    reading: Reading,
    /// Where `outstanding` sends a read when its turn comes, and where
    /// [`Self::due`] takes it from. One thread does both, so a read in
    /// flight is a read being made.
    asking: (Sender<Asked>, Receiver<Asked>),
}

impl Refreshing {
    /// Reads of every project `reading` names, told of changes on `heard`,
    /// and asking at once for everything.
    pub fn new(heard: Receiver<Heard>, mut outstanding: Outstanding, reading: Reading) -> Self {
        outstanding.ask(Wanted::Everything, Utc::now());
        Self {
            heard,
            waited_for: None,
            outstanding,
            reading,
            asking: mpsc::channel(),
        }
    }

    /// Take everything heard so far, as of `now`, and hand back each project
    /// a producer said it covers.
    pub fn take_heard(&mut self, now: DateTime<Utc>) -> Vec<String> {
        let heard: Vec<Heard> = self
            .waited_for
            .take()
            .into_iter()
            .chain(self.heard.try_iter())
            .collect();
        heard
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Changed(project) | Heard::Written(project) => {
                    self.outstanding.ask(Wanted::Project(project), now);
                    None
                }
                Heard::Covered(project) => {
                    self.reading.covered(&project, now);
                    Some(project)
                }
            })
            .collect()
    }

    /// The projects nothing has vouched for lately, as `now` finds them.
    pub fn lapsed(&self, now: DateTime<Utc>) -> Vec<String> {
        self.reading.lapsed(now)
    }

    /// The read whose turn has come by `now`, where one has. What it finds
    /// goes to [`Self::came_back`] before the next is asked for.
    pub fn due(&mut self, now: DateTime<Utc>) -> Option<Wanted> {
        for wanted in self.reading.due(now) {
            self.outstanding.ask(wanted, now);
        }
        self.outstanding.sends(&self.asking.0, now);
        match self.asking.1.try_recv() {
            Ok(Asked::Read(wanted)) => Some(wanted),
            _ => None,
        }
    }

    /// The read [`Self::due`] last named has come back at `now`, having read
    /// `projects`, each dated by `vouched_elsewhere` where it was answered
    /// from what another process read.
    pub fn came_back(
        &mut self,
        projects: &[String],
        speaks_until: &BTreeMap<String, DateTime<Utc>>,
        vouched_elsewhere: &BTreeMap<String, DateTime<Utc>>,
        failed: &[FailedProject],
        now: DateTime<Utc>,
    ) {
        self.reading.came_back(
            self.outstanding.came_back(),
            projects,
            speaks_until,
            vouched_elsewhere,
            failed,
            now,
        );
    }

    /// Read as `written` says from here on, each project armed by `arms`,
    /// and read everything again under it as of `now`.
    pub fn reads_under(&mut self, written: &Config, arms: &Arming, now: DateTime<Utc>) {
        reads_under(written, arms, &mut self.reading, &mut self.outstanding);
        self.outstanding.ask(Wanted::Everything, now);
    }

    /// Wait until something is heard or something falls due, counting from
    /// `now`, the instant the caller last looked for lapses, and no longer
    /// than `at_most` where the caller has a deadline of its own. False once
    /// nothing can be heard any longer, and nothing is going to fall due.
    pub fn wait(&mut self, now: DateTime<Utc>, at_most: Option<Duration>) -> bool {
        let wakes_in = [
            self.outstanding.sends_in(now),
            self.reading.next_due_in(now),
            at_most,
        ]
        .into_iter()
        .flatten()
        .min();
        let heard = match wakes_in {
            Some(wait) => match self.heard.recv_timeout(wait) {
                Ok(heard) => heard,
                Err(RecvTimeoutError::Timeout) => return true,
                Err(RecvTimeoutError::Disconnected) => return false,
            },
            None => match self.heard.recv() {
                Ok(heard) => heard,
                Err(_) => return false,
            },
        };
        self.waited_for = Some(heard);
        true
    }
}

/// What a watcher's reads are made through: the collection they are taken
/// into, the config it reads under, and the agents and trackers it reads.
pub struct Watching {
    collection: Collection,
    cfg: Arc<Config>,
    agents: Box<dyn Agents>,
    trackers: Arc<dyn Trackers + Send + Sync>,
    /// The panes the latest reads were made against, and what the provider
    /// said of them, which is what their answers are drawn with. Nothing
    /// until the first reads start.
    panes: Option<(Vec<Pane>, AgentProvider, OutOfReach)>,
}

impl Watching {
    /// Reads of what `cfg` names, through `agents` and `trackers`, taken
    /// into a collection that has read nothing yet.
    pub fn new(
        cfg: Config,
        agents: Box<dyn Agents>,
        trackers: Arc<dyn Trackers + Send + Sync>,
    ) -> Self {
        Self {
            collection: Collection::default(),
            cfg: Arc::new(cfg),
            agents,
            trackers,
            panes: None,
        }
    }

    /// Every project `wanted` names that the collection reads.
    fn named(&self, wanted: &Wanted) -> Vec<String> {
        self.collection
            .widened(&self.cfg)
            .read()
            .filter(|project| wanted.names(&project.name))
            .map(|project| project.name.clone())
            .collect()
    }

    /// Start a read of each of `projects` as of `now`, each on a thread of
    /// its own that hands what it read to `returned`, and hand back the
    /// projects whose reads started.
    fn start(
        &mut self,
        projects: &BTreeSet<String>,
        now: DateTime<Utc>,
        returning: &Returning,
    ) -> Vec<String> {
        let (panes, provider, out_of_reach) = self.collection.every_pane(self.agents.as_ref());
        let reading = match self.collection.widened(&self.cfg) {
            Cow::Borrowed(_) => Arc::clone(&self.cfg),
            Cow::Owned(widened) => Arc::new(widened),
        };
        let reads = self.collection.reads_of(
            &reading,
            &|project| projects.contains(project),
            &|project| self.cfg.reads(project),
            &Arc::from(panes.as_slice()),
            now,
        );
        self.panes = Some((panes, provider, out_of_reach));
        reads
            .into_iter()
            .map(|read| {
                let project = read.project().to_string();
                let (trackers, reading, returning) = (
                    Arc::clone(&self.trackers),
                    Arc::clone(&reading),
                    returning.clone(),
                );
                std::thread::spawn(move || {
                    let made = std::panic::catch_unwind(AssertUnwindSafe(|| {
                        read.made(trackers.as_ref(), &reading)
                    }));
                    // The sends fail only once the source has stopped, and
                    // then nothing is waiting for the answer.
                    let _ = returning.answers.send(made);
                    let _ = returning.wake.send(Woken::Returned);
                });
                project
            })
            .collect()
    }

    /// Take in the reads that `returned` together, telling the watcher what
    /// each project standing has new to say.
    fn took_back(&mut self, returned: Vec<Answered>, told: &mut dyn FnMut(Answer)) -> Watched {
        let Some((panes, provider, out_of_reach)) = &self.panes else {
            return self.collection.watching(&self.cfg);
        };
        self.collection.took_back(
            &self.cfg,
            self.trackers.as_ref(),
            returned,
            &Panes {
                panes,
                out_of_reach,
                provider,
            },
            told,
        );
        self.collection.watching(&self.cfg)
    }
}

/// What wakes the source: a producer's line, every producer gone, or a
/// project's read returning.
enum Woken {
    Heard(Heard),
    /// Nothing can be heard any longer.
    Deaf,
    /// A read's answer is waiting among the answers.
    Returned,
}

/// What a read hands back: its answer, or the panic it raised, which the
/// source raises again as it would had the read been made on its own
/// thread.
type Made = std::thread::Result<Answered>;

/// Where each read hands its answer back, apart from the producers' lines
/// so that no backlog of them holds an answer up, and how it wakes the
/// source.
#[derive(Clone)]
struct Returning {
    answers: Sender<Made>,
    wake: Sender<Woken>,
}

/// The projects asked to be read and not yet sent, and those whose reads
/// are out.
///
/// A project asked for waits out the window from its first ask, so a burst
/// about one project costs one read. One asked for while its read is out
/// waits for that read to return, since the change may have landed after
/// the read passed it, and then goes at once. No project waits on another
/// project's read.
struct Asks {
    window: TimeDelta,
    /// Each project asked for and not yet sent, and when it was first asked.
    asked: BTreeMap<String, DateTime<Utc>>,
    /// The projects whose reads are out.
    out: BTreeSet<String>,
}

impl Asks {
    fn new(window: TimeDelta) -> Self {
        Self {
            window,
            asked: BTreeMap::new(),
            out: BTreeSet::new(),
        }
    }

    fn ask(&mut self, project: String, now: DateTime<Utc>) {
        self.asked.entry(project).or_insert(now);
    }

    /// Take the projects whose window is out by `now` and whose reads are
    /// not, as no longer asked for.
    fn due(&mut self, now: DateTime<Utc>) -> BTreeSet<String> {
        let due: BTreeSet<String> = self
            .asked
            .iter()
            .filter(|(project, asked_at)| {
                now >= **asked_at + self.window && !self.out.contains(*project)
            })
            .map(|(project, _)| project.clone())
            .collect();
        self.asked.retain(|project, _| !due.contains(project));
        due
    }

    fn are_out(&mut self, projects: impl IntoIterator<Item = String>) {
        self.out.extend(projects);
    }

    fn returned(&mut self, project: &str) {
        self.out.remove(project);
    }

    /// How long until a project asked for, and not out, is due.
    fn due_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.asked
            .iter()
            .filter(|(project, _)| !self.out.contains(*project))
            .map(|(_, asked_at)| (*asked_at + self.window - now).to_std().unwrap_or_default())
            .min()
    }

    /// Whether a read of `project` is out.
    fn is_out(&self, project: &str) -> bool {
        self.out.contains(project)
    }

    /// Whether nothing is asked for or out.
    fn settled(&self) -> bool {
        self.asked.is_empty() && self.out.is_empty()
    }
}

/// A change source that reads every configured project's tracker, once at
/// the start and then whenever a project's poll comes round or a producer
/// reports it, each project's read beside every other's.
pub struct ReadingTrackers {
    watching: Watching,
    reading: Reading,
    asks: Asks,
    woken: Receiver<Woken>,
    answers: Receiver<Made>,
    /// What each read hands its answer back on.
    returning: Returning,
    /// Whether every producer has gone, so nothing will be heard again.
    deaf: bool,
    /// The projects the watcher has been told have lapsed, and not since
    /// told otherwise.
    lapsed: Vec<String>,
}

impl ReadingTrackers {
    /// The most wakings one wait takes, so that a producer that never lets
    /// up cannot hold back the reads that have returned or fallen due.
    const WAKINGS_AT_ONCE: usize = 64;

    /// A source reading every project `reading` names through `watching`,
    /// told of changes on `heard`, holding each read for the window a run
    /// holds one, and asking at once for everything.
    pub fn for_a_run(watching: Watching, heard: Receiver<Heard>, reading: Reading) -> Self {
        Self::new(watching, heard, super::outstanding::WINDOW, reading)
    }

    /// As [`Self::for_a_run`], holding each read for `window`.
    pub fn new(
        watching: Watching,
        heard: Receiver<Heard>,
        window: TimeDelta,
        reading: Reading,
    ) -> Self {
        let (wake, woken) = mpsc::channel();
        let (answering, answers) = mpsc::channel();
        let hearing = wake.clone();
        std::thread::spawn(move || {
            for heard in heard {
                if hearing.send(Woken::Heard(heard)).is_err() {
                    return;
                }
            }
            let _ = hearing.send(Woken::Deaf);
        });
        let mut source = Self {
            watching,
            reading,
            asks: Asks::new(window),
            woken,
            answers,
            returning: Returning {
                answers: answering,
                wake,
            },
            deaf: false,
            lapsed: Vec::new(),
        };
        source.ask(&Wanted::Everything, Utc::now());
        source
    }

    fn ask(&mut self, wanted: &Wanted, now: DateTime<Utc>) {
        for project in self.watching.named(wanted) {
            self.asks.ask(project, now);
        }
    }

    /// Tell the watcher of each project that has lapsed since it was last
    /// told.
    fn say_what_has_lapsed(&mut self, now: DateTime<Utc>, told: &mut dyn FnMut(Answer)) {
        let lapsed = self.reading.lapsed(now);
        for project in &lapsed {
            if !self.lapsed.contains(project) {
                told(Answer {
                    project: project.clone(),
                    said: Said::Lapsed,
                    journal: None,
                });
            }
        }
        self.lapsed = lapsed;
    }

    /// Start the reads that are due, each dated by when it begins, which is
    /// after every report it carries was heard.
    fn start_what_is_due(&mut self) {
        if !self.deaf {
            self.ask_what_polls_are_due();
        }
        let now = Utc::now();
        let due = self.asks.due(now);
        if due.is_empty() {
            return;
        }
        let started = self.watching.start(&due, now, &self.returning);
        self.asks.are_out(started);
    }

    /// Ask for a read of each project whose poll has come round, unless its
    /// read is out, since that read's return arms its next poll.
    fn ask_what_polls_are_due(&mut self) {
        for wanted in self.reading.due(Utc::now()) {
            for project in self.watching.named(&wanted) {
                if !self.asks.is_out(&project) {
                    self.asks.ask(project, Utc::now());
                }
            }
        }
    }

    /// Ask for a read of each project a producer reports a change in, and
    /// tell the watcher each project a producer has said it covers.
    fn heard(&mut self, heard: Heard, told: &mut dyn FnMut(Answer)) {
        let now = Utc::now();
        match heard {
            Heard::Changed(project) | Heard::Written(project) => {
                self.ask(&Wanted::Project(project), now);
            }
            Heard::Covered(project) => {
                self.reading.covered(&project, now);
                self.lapsed.retain(|lapsed| *lapsed != project);
                told(Answer {
                    project,
                    said: Said::Vouched { at: now },
                    journal: None,
                });
            }
        }
    }

    /// Take in the reads that returned together, and arm each project's
    /// next ask from them.
    fn took_back(&mut self, returned: Vec<Answered>, told: &mut dyn FnMut(Answer)) {
        let projects: Vec<String> = returned
            .iter()
            .map(|answered| answered.project().to_string())
            .collect();
        let watched = self.watching.took_back(returned, told);
        let now = Utc::now();
        for project in projects {
            self.asks.returned(&project);
            self.reading.came_back(
                Some(Wanted::Project(project)),
                &watched.projects,
                &watched.speaks_until,
                &BTreeMap::new(),
                &watched.failed_projects,
                now,
            );
        }
    }

    /// Wait until something wakes the source or something falls due,
    /// counting from `now`, and hand back what woke it, if anything did.
    fn wait(&self, now: DateTime<Utc>) -> Option<Woken> {
        let polls_in = if self.deaf {
            None
        } else {
            self.reading.next_due_in(now)
        };
        let wakes_in = [self.asks.due_in(now), polls_in]
            .into_iter()
            .flatten()
            .min();
        match wakes_in {
            Some(wait) => self.woken.recv_timeout(wait).ok(),
            None => self.woken.recv().ok(),
        }
    }

    /// Act on `woke` and on what else is queued to wake the source, up to
    /// a bound, and take in every read that has returned.
    fn take_in(&mut self, woke: Option<Woken>, told: &mut dyn FnMut(Answer)) {
        let woken: Vec<Woken> = woke
            .into_iter()
            .chain(self.woken.try_iter())
            .take(Self::WAKINGS_AT_ONCE)
            .collect();
        for woken in woken {
            match woken {
                Woken::Heard(heard) => self.heard(heard, told),
                Woken::Deaf => self.deaf = true,
                Woken::Returned => {}
            }
        }
        let returned: Vec<Answered> = self
            .answers
            .try_iter()
            .map(|made| made.unwrap_or_else(|panicked| std::panic::resume_unwind(panicked)))
            .collect();
        if !returned.is_empty() {
            self.took_back(returned, told);
        }
    }
}

impl ChangeSource for ReadingTrackers {
    fn tell(&mut self, told: &mut dyn FnMut(Answer)) {
        let mut woke = None;
        loop {
            self.take_in(woke.take(), told);
            let now = Utc::now();
            self.say_what_has_lapsed(now, told);
            self.start_what_is_due();
            if self.deaf && self.asks.settled() {
                return;
            }
            woke = self.wait(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use chrono::TimeDelta;

    use super::*;
    use crate::app::fixtures::{dunwich, two_projects, HeldBack};
    use crate::app::watcher::Held;
    use crate::app::Armed;
    use crate::collect::agents::testing::Fake as Provider;
    use crate::collect::changes::Reported;
    use crate::collect::run::FailureKind;
    use crate::collect::tracker::testing::{Asked, Fakes};
    use crate::collect::tracker::Trackers;
    use crate::config::Poll;
    use std::time::Duration;

    /// Every project `trackers` holds, read through a collection as
    /// `bdi watch` reads them, with no window and nothing polling.
    fn reading(trackers: Arc<Fakes>) -> (Telling, Sender<Heard>) {
        let (source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None),
            trackers,
        );
        (Telling::of(source), tell)
    }

    /// As [`reading`], with dunwich polling `every` after each read and ferry
    /// never polling, so whatever is said of ferry after its first read was
    /// said for a producer.
    fn dunwich_polling_every(
        every: Option<std::time::Duration>,
        trackers: Arc<Fakes>,
    ) -> (Telling, Sender<Heard>) {
        let (source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), every),
            Armed::polling("ferry".to_string(), None),
            trackers,
        );
        (Telling::of(source), tell)
    }

    /// As [`reading`], with ferry lapsing `after` nothing has vouched for it.
    fn ferry_lapsing(after: Duration) -> (Telling, Sender<Heard>) {
        let (source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None).lapsing_after(after),
            trackers(),
        );
        (Telling::of(source), tell)
    }

    fn reading_with(
        dunwich: Armed,
        ferry: Armed,
        trackers: Arc<dyn Trackers + Send + Sync>,
    ) -> (ReadingTrackers, Sender<Heard>) {
        let (tell, heard) = mpsc::channel();
        let source = ReadingTrackers::new(
            watching(trackers),
            heard,
            TimeDelta::zero(),
            Reading::of(vec![dunwich, ferry], Reported::default()),
        );
        (source, tell)
    }

    /// Reads of the two projects through `trackers`, with no agents.
    fn watching(trackers: Arc<dyn Trackers + Send + Sync>) -> Watching {
        Watching::new(
            two_projects(),
            Box::new(Provider::holding(Vec::new())),
            trackers,
        )
    }

    fn trackers() -> Arc<Fakes> {
        Arc::new(dunwich().with("ferry", crate::app::fixtures::colliding_tracker()))
    }

    /// A source telling on a thread of its own, each answer handed over only
    /// as the test takes it, so the source is never further ahead than the
    /// answer the test is waiting for.
    struct Telling(Receiver<Answer>);

    impl Telling {
        /// The longest a test waits on the source to say anything.
        const PATIENCE: Duration = Duration::from_secs(10);

        fn of(mut source: ReadingTrackers) -> Self {
            let (told, telling) = mpsc::sync_channel(0);
            std::thread::spawn(move || {
                source.tell(&mut |answer| {
                    // A test that has taken all it wanted leaves the source
                    // asleep here rather than reading on behind its back.
                    if told.send(answer).is_err() {
                        loop {
                            std::thread::park();
                        }
                    }
                });
            });
            Self(telling)
        }

        /// Whether the source says something `wanted` matches before
        /// [`Self::PATIENCE`] is out, however much else it says first.
        fn tells_within_patience(&self, wanted: impl Fn(&Said) -> bool) -> bool {
            let deadline = std::time::Instant::now() + Self::PATIENCE;
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                match self.0.recv_timeout(left) {
                    Ok(answer) if wanted(&answer.said) => return true,
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
            false
        }

        /// What the source says next, or nothing once it has stopped.
        fn next(&self) -> Option<Answer> {
            match self.0.recv_timeout(Self::PATIENCE) {
                Ok(answer) => Some(answer),
                Err(RecvTimeoutError::Disconnected) => None,
                Err(RecvTimeoutError::Timeout) => {
                    panic!("the source said nothing for {:?}", Self::PATIENCE)
                }
            }
        }
    }

    fn read_ids(answer: &Answer) -> Vec<&str> {
        match &answer.said {
            Said::Read { beads, .. } => beads.keys().map(String::as_str).collect(),
            said => panic!("{} was read, and the answer says {said:?}", answer.project),
        }
    }

    /// A project can lapse between the look for lapses and the wait. The wait
    /// counts from the instant of that look, so it ends at the lapse rather
    /// than waiting on nothing.
    #[test]
    fn a_wait_counted_from_the_look_for_lapses_ends_at_a_lapse_since_passed() {
        let (_tell, heard) = mpsc::channel();
        let ferry =
            Armed::polling("ferry".to_string(), None).lapsing_after(Duration::from_secs(30));
        let mut refreshing = Refreshing::new(
            heard,
            Outstanding::waiting(TimeDelta::seconds(30), TimeDelta::zero()),
            Reading::of(vec![ferry], Reported::default()),
        );
        assert_eq!(refreshing.due(Utc::now()), Some(Wanted::Everything));
        let looked = Utc::now() - TimeDelta::minutes(1);
        refreshing.came_back(
            &["ferry".to_string()],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &[],
            looked - TimeDelta::seconds(29),
        );
        assert!(
            refreshing.lapsed(looked).is_empty(),
            "ferry lapses a second after the look"
        );

        let (waited, ended) = mpsc::channel();
        std::thread::spawn(move || waited.send(refreshing.wait(looked, None)));
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(true));
    }

    #[test]
    fn a_source_starts_by_reading_every_project() {
        let (source, _tell) = reading(trackers());

        let mut first: Vec<Answer> = (0..2).map(|_| source.next().expect("an answer")).collect();
        first.sort_by(|a, b| a.project.cmp(&b.project));

        assert_eq!(
            first.iter().map(|a| a.project.as_str()).collect::<Vec<_>>(),
            ["dunwich", "ferry"]
        );
        assert_eq!(read_ids(&first[0]), ["dun-7", "dun-7.1", "dun-7.2"]);
    }

    #[test]
    fn a_project_a_producer_reports_is_read_again() {
        let trackers = trackers();
        let (source, tell) = reading(Arc::clone(&trackers));
        for _ in 0..2 {
            source.next();
        }
        let read_once = trackers.tracker("dunwich").asked().len();

        tell.send(Heard::Changed("dunwich".to_string())).unwrap();
        let answer = source.next().expect("an answer");

        assert!(
            trackers.tracker("dunwich").asked().len() > read_once,
            "dunwich's tracker was asked again"
        );
        assert_eq!(answer.project, "dunwich");
    }

    #[test]
    fn a_project_a_producer_covers_is_vouched_for_without_a_read() {
        let trackers = trackers();
        let (source, tell) = reading(Arc::clone(&trackers));
        for _ in 0..2 {
            source.next();
        }
        let asked = trackers.tracker("ferry").asked().len();

        tell.send(Heard::Covered("ferry".to_string())).unwrap();
        let answer = source.next().expect("an answer");

        assert_eq!(answer.project, "ferry");
        assert!(matches!(answer.said, Said::Vouched { .. }));
        assert_eq!(trackers.tracker("ferry").asked().len(), asked);
    }

    #[test]
    fn a_producers_line_is_taken_while_polls_keep_coming_due() {
        let (source, tell) = dunwich_polling_every(Some(std::time::Duration::ZERO), trackers());
        for _ in 0..2 {
            source.next();
        }

        tell.send(Heard::Covered("ferry".to_string())).unwrap();

        assert!(
            (0..10).any(|_| {
                let answer = source.next().expect("an answer");
                answer.project == "ferry" && matches!(answer.said, Said::Vouched { .. })
            }),
            "ferry's cover was never taken while polls kept coming due"
        );
    }

    #[test]
    fn a_project_nothing_vouches_for_is_said_to_have_lapsed_once_until_something_does() {
        let (source, tell) = ferry_lapsing(Duration::from_millis(50));
        for _ in 0..2 {
            source.next();
        }

        let lapsed = source.next().expect("an answer");
        tell.send(Heard::Covered("ferry".to_string())).unwrap();
        let vouched = source.next().expect("an answer");
        let lapsed_again = source.next().expect("an answer");
        drop(tell);

        assert!([&lapsed, &vouched, &lapsed_again]
            .iter()
            .all(|answer| answer.project == "ferry"));
        assert_eq!(lapsed.said, Said::Lapsed);
        assert!(matches!(vouched.said, Said::Vouched { .. }));
        assert_eq!(lapsed_again.said, Said::Lapsed);
        assert_eq!(source.next(), None, "a lapse is said once");
    }

    /// A producer's cover ends a lapse the source has told of, so the next
    /// lapse is told of too, whether or not the source looked for lapses
    /// while the cover held.
    #[test]
    fn a_cover_ends_the_lapse_the_source_told_of() {
        let (mut source, _tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None).lapsing_after(Duration::from_secs(30)),
            trackers(),
        );
        source.lapsed = vec!["ferry".to_string()];

        source.heard(Heard::Covered("ferry".to_string()), &mut |_| {});

        assert!(source.lapsed.is_empty(), "{:?} lapsed", source.lapsed);
    }

    /// A cover already queued when the source looks for lapses is taken in
    /// first, so the project it covers is never said to have lapsed.
    #[test]
    fn a_cover_queued_before_the_look_for_lapses_is_taken_in_first() {
        let (mut source, _tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None).lapsing_after(Duration::from_secs(30)),
            trackers(),
        );
        source.asks = Asks::new(TimeDelta::zero());
        source
            .reading
            .covered("ferry", Utc::now() - TimeDelta::minutes(1));
        for woken in [
            Woken::Heard(Heard::Covered("ferry".to_string())),
            Woken::Deaf,
        ] {
            source.returning.wake.send(woken).unwrap();
        }

        let mut told = Vec::new();
        source.tell(&mut |answer| told.push(answer.said));

        assert!(!told.contains(&Said::Lapsed), "the source said {told:?}");
    }

    #[test]
    fn a_source_no_producer_can_reach_any_longer_stops() {
        let (source, tell) = reading(trackers());
        for _ in 0..2 {
            source.next();
        }

        drop(tell);

        assert_eq!(source.next(), None);
    }

    /// A producer's word that nothing in a tracker has moved says nothing
    /// of a read that never reached it, so the watcher would otherwise hand
    /// out that failure until the tracker next changed.
    #[test]
    fn a_covered_project_whose_tracker_did_not_answer_is_read_again_on_its_poll() {
        let trackers = Arc::new(
            Fakes::default()
                .with(
                    "dunwich",
                    crate::app::fixtures::dunwich_tracker().failing(
                        Asked::All,
                        crate::app::fixtures::failing(FailureKind::Unavailable),
                    ),
                )
                .with("ferry", crate::app::fixtures::colliding_tracker()),
        );
        let (source, tell) = reading_with(
            Armed::as_poll_says("dunwich".to_string(), Poll::UntilCovered, Duration::ZERO),
            Armed::polling("ferry".to_string(), None),
            trackers,
        );
        let source = Telling::of(source);
        for _ in 0..2 {
            source.next();
        }

        tell.send(Heard::Covered("dunwich".to_string())).unwrap();
        assert!(
            source.tells_within_patience(|said| matches!(said, Said::Vouched { .. })),
            "the producer's cover was never taken"
        );

        // A read out when the cover was taken may return after it, so only
        // the read after that one shows a read started since.
        let unreachable = |said: &Said| matches!(said, Said::Unreachable { .. });
        assert!(
            source.tells_within_patience(unreachable) && source.tells_within_patience(unreachable),
            "dunwich was never read again once a producer covered it"
        );
    }

    /// After a restart, a tracker slow to answer holds back no other. Ferry's
    /// read is let go only once the source has told of dunwich, so a source
    /// that told nothing until every read had returned would leave ferry
    /// held until the clock let it go.
    #[test]
    fn a_source_tells_of_each_project_as_its_own_read_returns() {
        let trackers = Arc::new(HeldBack::holding(
            dunwich().with("ferry", crate::app::fixtures::colliding_tracker()),
            "ferry",
        ));
        let (mut source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None),
            Arc::clone(&trackers) as Arc<dyn Trackers + Send + Sync>,
        );
        drop(tell);
        let mut told = Vec::new();

        source.tell(&mut |answer| {
            if answer.project == "dunwich" {
                trackers.let_go();
            }
            told.push(answer.project);
        });

        assert!(
            !trackers.waited_alone(),
            "the source told of dunwich only once ferry's read had returned"
        );
        assert_eq!(told, ["dunwich", "ferry"]);
    }

    /// A project heard from while another project's read is still out is
    /// read at once, rather than behind it. Ferry's first read is let go
    /// only once dunwich has been read a second time, for the change heard
    /// after its first, so a source reading one thing at a time would leave
    /// ferry held until the clock let it go.
    #[test]
    fn a_project_heard_from_is_read_while_another_projects_read_is_out() {
        let trackers = Arc::new(HeldBack::holding(
            dunwich().with("ferry", crate::app::fixtures::colliding_tracker()),
            "ferry",
        ));
        let (mut source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None),
            Arc::clone(&trackers) as Arc<dyn Trackers + Send + Sync>,
        );
        let mut tell = Some(tell);
        let mut told = Vec::new();

        source.tell(&mut |answer| {
            if answer.project == "dunwich" {
                match tell.take() {
                    Some(tell) => tell.send(Heard::Changed("dunwich".to_string())).unwrap(),
                    None => trackers.let_go(),
                }
            }
            told.push(answer.project);
        });

        assert!(
            !trackers.waited_alone(),
            "dunwich was read again only once ferry's read had returned"
        );
        assert_eq!(told, ["dunwich", "dunwich", "ferry"]);
    }

    /// `second` seconds into the run.
    fn at(second: i64) -> DateTime<Utc> {
        use chrono::TimeZone;
        Utc.with_ymd_and_hms(2026, 9, 1, 10, 0, 0).unwrap() + TimeDelta::seconds(second)
    }

    fn named(projects: &[&str]) -> BTreeSet<String> {
        projects.iter().map(|project| project.to_string()).collect()
    }

    /// A burst of asks about one project costs one read, which leaves once
    /// the window from the first ask is out.
    #[test]
    fn a_burst_of_asks_about_a_project_is_one_read_once_the_window_is_out() {
        let mut asks = Asks::new(TimeDelta::seconds(2));
        for second in 0..3 {
            asks.ask("dunwich".to_string(), at(second));
        }

        assert_eq!(asks.due(at(1)), named(&[]));
        assert_eq!(asks.due_in(at(1)), Some(Duration::from_secs(1)));
        assert_eq!(asks.due(at(2)), named(&["dunwich"]));
        assert_eq!(asks.due(at(3)), named(&[]));
    }

    /// A change heard while its project's read is out may have landed after
    /// the read passed it, so it earns a read of its own, once that read
    /// has returned. Another project's read waits on neither.
    #[test]
    fn a_project_asked_for_while_its_read_is_out_goes_once_that_read_returns() {
        let mut asks = Asks::new(TimeDelta::zero());
        asks.ask("dunwich".to_string(), at(0));
        let due = asks.due(at(0));
        asks.are_out(due);

        asks.ask("dunwich".to_string(), at(1));
        asks.ask("ferry".to_string(), at(1));

        assert_eq!(asks.due(at(1)), named(&["ferry"]));
        asks.are_out(["ferry".to_string()]);
        assert_eq!(asks.due_in(at(2)), None, "dunwich waits on its own read");
        asks.returned("dunwich");
        assert_eq!(asks.due(at(2)), named(&["dunwich"]));
    }

    /// Nothing is settled while a read is out or asked for.
    #[test]
    fn asks_are_settled_once_every_read_asked_for_has_returned() {
        let mut asks = Asks::new(TimeDelta::zero());
        assert!(asks.settled());
        asks.ask("dunwich".to_string(), at(0));
        assert!(!asks.settled(), "a read is asked for");
        let due = asks.due(at(0));
        asks.are_out(due);
        assert!(!asks.settled(), "a read is out");
        asks.returned("dunwich");
        assert!(asks.settled());
    }

    /// A project's poll that comes due while its read is out asks for
    /// nothing, because that read's return arms the next poll.
    #[test]
    fn a_poll_coming_due_while_its_projects_read_is_out_asks_for_nothing() {
        let (mut source, _tell) = reading_with(
            Armed::polling("dunwich".to_string(), Some(Duration::ZERO)),
            Armed::polling("ferry".to_string(), None),
            trackers(),
        );
        source.reading.came_back(
            Some(Wanted::Project("dunwich".to_string())),
            &["dunwich".to_string()],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &[],
            Utc::now() - TimeDelta::seconds(1),
        );
        source.asks = Asks::new(TimeDelta::zero());
        source.asks.are_out(named(&["dunwich"]));

        source.start_what_is_due();

        assert!(
            source.asks.asked.is_empty(),
            "the poll asked for {:?}",
            source.asks.asked
        );
    }

    /// A read that has returned is taken in at the next wait, however many
    /// producers' lines were queued ahead of it.
    #[test]
    fn a_returned_read_is_taken_in_ahead_of_the_producers_lines_queued_before_it() {
        let (mut source, _tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None),
            trackers(),
        );
        source.asks = Asks::new(TimeDelta::zero());
        for _ in 0..ReadingTrackers::WAKINGS_AT_ONCE + 5 {
            source
                .returning
                .wake
                .send(Woken::Heard(Heard::Changed("ferry".to_string())))
                .unwrap();
        }
        let (answering, answers) = mpsc::channel();
        let returning = Returning {
            answers: answering,
            wake: source.returning.wake.clone(),
        };
        let started = source
            .watching
            .start(&named(&["dunwich"]), Utc::now(), &returning);
        source.asks.are_out(started);
        let made = answers
            .recv_timeout(Telling::PATIENCE)
            .expect("dunwich's read");
        source.returning.answers.send(made).unwrap();

        let mut told = Vec::new();
        source.take_in(None, &mut |answer| told.push(answer.project));

        assert_eq!(told, ["dunwich"]);
        assert!(!source.asks.is_out("dunwich"));
    }

    /// A wait takes a bounded number of wakings and leaves the rest for the
    /// next, so a producer that never lets up cannot hold the loop in it.
    #[test]
    fn a_wait_leaves_the_wakings_beyond_its_bound_for_the_next() {
        let (mut source, _tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None),
            trackers(),
        );
        source.asks = Asks::new(TimeDelta::zero());
        let beyond = 5;
        for _ in 0..ReadingTrackers::WAKINGS_AT_ONCE + beyond {
            source
                .returning
                .wake
                .send(Woken::Heard(Heard::Changed("dunwich".to_string())))
                .unwrap();
        }

        source.take_in(None, &mut |_| {});

        assert_eq!(source.woken.try_iter().count(), beyond);
    }

    /// Once every producer has gone, the source stops when the reads it has
    /// out return, however soon each project's poll comes round.
    #[test]
    fn a_source_whose_producers_have_gone_stops_once_its_reads_return() {
        let (mut source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), Some(Duration::ZERO)),
            Armed::polling("ferry".to_string(), None),
            trackers(),
        );
        drop(tell);
        let (stopped, has_stopped) = mpsc::channel();
        std::thread::spawn(move || {
            source.tell(&mut |_| {});
            stopped.send(()).unwrap();
        });

        assert_eq!(
            has_stopped.recv_timeout(Telling::PATIENCE),
            Ok(()),
            "the source kept polling with no producer left"
        );
    }

    /// The hold over the source, as `bdi watch` keeps it, after the
    /// source's first two answers.
    #[test]
    fn what_a_source_reads_is_held() {
        let (mut source, tell) = reading_with(
            Armed::polling("dunwich".to_string(), None),
            Armed::polling("ferry".to_string(), None),
            trackers(),
        );
        let hold = Mutex::new(crate::app::watcher::Hold::default());
        drop(tell);

        crate::app::watcher::hold(&mut source, &hold, &mut |_, _| {});

        let held = hold.lock().unwrap();
        let dunwich = held.of("dunwich").expect("dunwich is held");
        let beads: &BTreeMap<String, Held> = dunwich.beads.as_ref().expect("dunwich was read");
        assert!(beads["dun-7.2"].ready);
        assert!(dunwich.as_of.is_some());
    }
}
