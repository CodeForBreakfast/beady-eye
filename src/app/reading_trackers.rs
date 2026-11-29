//! The first change source: one that reads trackers as a view reads them.
//!
//! It polls, waits out the window, reads one thing at a time and takes
//! producers' lines exactly as a view's loop does, by driving the same three
//! types through [`Refreshing`], which `bdi web` drives too. What a read finds
//! goes to the watcher rather than to a screen.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::collect::changes::Heard;
use crate::config::Config;
use crate::model::snapshot::FailedProject;

use super::watcher::{Answer, ChangeSource, Said};
use super::{reads_under, Arming, Asked, Outstanding, Reading, Wanted, Watched};

/// One read of what `Wanted` names, as of the instant handed in, telling
/// the watcher what each project with something new to say says as its
/// tracker's read returns.
pub type Reads = Box<dyn FnMut(&Wanted, DateTime<Utc>, &mut dyn FnMut(Answer)) -> Watched + Send>;

/// When a run with no screen reads its trackers: which read is due next,
/// which projects have lapsed, and how long to wait for either. Whoever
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

/// A change source that reads every configured project's tracker, once at
/// the start and then whenever a project's poll comes round or a producer
/// reports it.
pub struct ReadingTrackers {
    reads: Reads,
    refresh: Refreshing,
    /// The projects the watcher has been told have lapsed, and not since
    /// told otherwise.
    lapsed: Vec<String>,
}

impl ReadingTrackers {
    /// A source reading every project `reading` names with `reads`, told of
    /// changes on `heard`, and asking at once for everything.
    pub fn new(
        reads: Reads,
        heard: Receiver<Heard>,
        outstanding: Outstanding,
        reading: Reading,
    ) -> Self {
        Self {
            reads,
            refresh: Refreshing::new(heard, outstanding, reading),
            lapsed: Vec::new(),
        }
    }

    /// Tell the watcher of each project that has lapsed since it was last
    /// told.
    fn say_what_has_lapsed(&mut self, now: DateTime<Utc>, told: &mut dyn FnMut(Answer)) {
        let lapsed = self.refresh.lapsed(now);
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

    /// Make the read whose turn has come, where one has, dated by when it
    /// begins, which is after every report it carries was heard. The
    /// watcher is told of each project as its tracker's read returns.
    fn read_what_is_due(&mut self, told: &mut dyn FnMut(Answer)) -> bool {
        let now = Utc::now();
        let Some(wanted) = self.refresh.due(now) else {
            return false;
        };
        let watched = (self.reads)(&wanted, now, told);
        self.refresh.came_back(
            &watched.projects,
            &watched.speaks_until,
            &BTreeMap::new(),
            &watched.failed_projects,
            Utc::now(),
        );
        true
    }

    /// Tell the watcher each project a producer has said it covers.
    fn take_heard(&mut self, now: DateTime<Utc>, told: &mut dyn FnMut(Answer)) {
        for project in self.refresh.take_heard(now) {
            told(Answer {
                project,
                said: Said::Vouched { at: now },
                journal: None,
            });
        }
    }
}

impl ChangeSource for ReadingTrackers {
    fn tell(&mut self, told: &mut dyn FnMut(Answer)) {
        loop {
            let now = Utc::now();
            self.take_heard(now, told);
            self.say_what_has_lapsed(now, told);
            if self.read_what_is_due(told) {
                continue;
            }
            if !self.refresh.wait(now, None) {
                return;
            }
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
    use crate::app::{Armed, Collection};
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
        trackers: Arc<dyn Trackers + Send>,
    ) -> (ReadingTrackers, Sender<Heard>) {
        let cfg = two_projects();
        let mut collection = Collection::default();
        let reads: Reads = Box::new(move |wanted, now, told| {
            collection.watched(
                &cfg,
                &Provider::holding(Vec::new()),
                trackers.as_ref(),
                wanted,
                now,
                told,
            )
        });
        let (tell, heard) = mpsc::channel();
        let armed = vec![dunwich, ferry];
        let source = ReadingTrackers::new(
            reads,
            heard,
            Outstanding::waiting(TimeDelta::seconds(30), TimeDelta::zero()),
            Reading::of(armed, Reported::default()),
        );
        (source, tell)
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
        let cfg = two_projects();
        let mut collection = Collection::default();
        let reads: Reads = Box::new(move |wanted, now, told| {
            collection.watched(
                &cfg,
                &Provider::holding(Vec::new()),
                trackers.as_ref(),
                wanted,
                now,
                told,
            )
        });
        let (tell, heard) = mpsc::channel();
        let armed = vec![
            Armed::as_poll_says("dunwich".to_string(), Poll::UntilCovered, Duration::ZERO),
            Armed::polling("ferry".to_string(), None),
        ];
        let source = Telling::of(ReadingTrackers::new(
            reads,
            heard,
            Outstanding::waiting(TimeDelta::seconds(30), TimeDelta::zero()),
            Reading::of(armed, Reported::default()),
        ));
        for _ in 0..2 {
            source.next();
        }

        tell.send(Heard::Covered("dunwich".to_string())).unwrap();
        drop(tell);

        assert!(
            (0..10).any(|_| {
                let answer = source.next().expect("dunwich was read again");
                answer.project == "dunwich" && matches!(answer.said, Said::Unreachable { .. })
            }),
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
            Arc::clone(&trackers) as Arc<dyn Trackers + Send>,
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
