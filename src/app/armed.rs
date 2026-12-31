//! When a project asks to be read again.
//!
//! Something has to ask for a project nothing else reports changes for, and
//! this is what does. It is armed by the read that came back and disarmed by
//! the ask it makes, so a project is always one or the other — a read on its
//! way, or an ask armed to start one.

use std::time::Duration;

use chrono::{DateTime, Utc};

use super::cover::Cover;
use super::due::{due_after, instant_after};
use crate::app::Wanted;
use crate::config::{Config, Poll, Scope};

/// One disarmed `Armed` per project a config names.
///
/// Handed to the loop rather than worked out by one, because how long a
/// project waits is the command line's as much as the config's: `--poll` and
/// `--no-poll` overrule what each project's own key says, and that is
/// settled where `bdi` is run. The loop asks this again whenever the reader
/// writes a config, so the set of projects that poll is the set the file
/// names.
pub type Arming = Box<dyn Fn(&Config) -> Vec<Armed>>;

/// Armed for each project `cfg` names and does not read, for the collection
/// that reads one on demand.
pub fn armed_unread(arms: &Arming, cfg: &Config) -> Vec<Armed> {
    let every_project = Config {
        scope: Scope::Everything,
        ..cfg.clone()
    };
    arms(&every_project)
        .into_iter()
        .filter(|armed| !cfg.reads(armed.project()))
        .collect()
}

/// One project's poll: how long after a read it asks to be read again, and
/// when that next falls due.
///
/// One of these per project, rather than one of them holding a timer per
/// project. What that buys is that there is no clock left here to share: the
/// instant is derived from the read this project's own tracker answered, so
/// nothing short of two projects' reads finishing together can put them back
/// on one schedule, and a simplification that reunited them would have to
/// invent the clock rather than merely stop keeping them apart.
///
/// Three things follow from arming on the read rather than on an interval.
/// Projects stagger themselves and stay staggered. A slow project delays only
/// itself. And a project cannot queue asks behind itself, because the ask it
/// is going to make does not exist until the last one has been answered.
///
/// The mirror of that last one is the hazard, and it is deliberate: a read
/// that never comes back arms nothing, so a hung tracker goes quiet here
/// rather than piling up. What says so on the screen is the read still
/// standing unanswered in `Outstanding`, which is where a wait is measured.
/// Arming anywhere but on a completed read would paper over exactly that.
pub struct Armed {
    project: String,
    /// How long after a read comes back this project asks for another, or
    /// nothing where it does not poll at all.
    every: Option<Duration>,
    /// What a producer saying it covers this project does to that poll.
    cover: Cover,
    /// When it asks, or nothing while a read it is waiting on is still on its
    /// way — and nothing for good where neither the interval nor the last
    /// read gives an instant to ask at.
    at: Option<DateTime<Utc>>,
    /// When the last read of this project stops speaking for its tracker
    /// with nothing written, or nothing where it holds nothing back.
    speaks_until: Option<DateTime<Utc>>,
    /// How long a project that does not poll is taken to be current after
    /// something last vouched for it, or nothing where it is never said to
    /// have lapsed.
    covered_for: Option<Duration>,
    /// When something last vouched for its rows: a read of it coming back,
    /// or a word from something covering it.
    vouched_at: Option<DateTime<Utc>>,
    /// Whether the last read that came back could not reach its tracker.
    unanswered: bool,
}

impl Armed {
    /// A project that polls `every` after each read, or — where that is
    /// nothing — one that leaves being told to whatever else reports for it.
    ///
    /// Disarmed to begin with, because the run asks for every project before
    /// the loop starts: a project's first ask is already on its way when this
    /// is built, and arming here would ask a second time for what is being
    /// read.
    pub fn polling(project: String, every: Option<Duration>) -> Self {
        Self {
            project,
            every,
            cover: Cover::KeepsThePoll,
            at: None,
            speaks_until: None,
            covered_for: None,
            vouched_at: None,
            unanswered: false,
        }
    }

    /// A project kept current as `poll` says, polling `every` after each read
    /// where it polls at all.
    pub fn as_poll_says(project: String, poll: Poll, every: Duration) -> Self {
        let every = (poll != Poll::Never).then_some(every);
        Self {
            cover: Cover::of(poll),
            ..Self::polling(project, every)
        }
    }

    /// This project, said to have lapsed once `covered_for` has passed with
    /// nothing vouching for it, where it does not poll.
    pub fn lapsing_after(self, covered_for: Duration) -> Self {
        Self {
            covered_for: Some(covered_for),
            ..self
        }
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    /// This project polling as the config the reader has just written says,
    /// still due when it already was.
    ///
    /// How often it asks is the file's and takes effect at once — a reader
    /// who turns a project's `poll` off has said something about this run,
    /// not about the next one. When it next asks is not the file's: that
    /// deadline was armed by this project's last read, and an edit anywhere
    /// in the file must not push out an ask that was already due.
    ///
    /// A project the edit stopped polling keeps only the instant its last
    /// read stops speaking, which is the tracker's rather than the file's —
    /// so it asks then, and not at all where that read holds nothing back.
    ///
    /// A poll a producer has stood down stays down where the file still
    /// leaves the poll to cover, because the cover is this run's and not the
    /// file's.
    pub(super) fn still_due(self, named: Armed) -> Armed {
        let cover = match (self.cover, named.cover) {
            (Cover::HasStoodThePollDown, Cover::StandsThePollDown) => Cover::HasStoodThePollDown,
            (_, named) => named,
        };
        let named = Armed {
            cover,
            unanswered: self.unanswered,
            ..named
        };
        let at = if named.every().is_some() {
            self.at
        } else {
            self.at.and(self.speaks_until)
        };
        Armed {
            at,
            speaks_until: self.speaks_until,
            vouched_at: self.vouched_at,
            ..named
        }
    }

    /// The ask this project is now due to make, where it is due to make one.
    ///
    /// Taking it disarms: what arms this again is the read that comes back,
    /// so an ask nobody answers is an ask never repeated.
    pub(super) fn asks(&mut self, now: DateTime<Utc>) -> Option<Wanted> {
        if !self.at.is_some_and(|at| at <= now) {
            return None;
        }
        self.at = None;
        Some(Wanted::Project(self.project.clone()))
    }

    /// Put off a poll that has come round, as a read coming back does, where
    /// whatever answers for the project says when it moves. The instant its
    /// last read stops speaking is no poll, and is left to ask.
    pub(super) fn puts_off_its_poll(&mut self, now: DateTime<Utc>) {
        if self.at.is_some_and(|at| at <= now) {
            self.at = self.due_from(now);
        }
    }

    /// How long until it asks, or nothing where it is not going to ask at
    /// all: a project that does not poll, and one whose read has not come
    /// back yet.
    pub(super) fn asks_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.at
            .map(|at| (at - now).to_std().unwrap_or(Duration::ZERO))
    }

    /// A read has come back. Where it read this project, the next ask is
    /// armed at the sooner of one interval from now and `speaks_until`, the
    /// instant that read stops speaking for its tracker.
    ///
    /// Whatever asked for it: the socket, the refresh key and this project's
    /// own last ask all arm the next one the same way, which is what makes a
    /// project something keeps reporting for one that never polls — each
    /// report's read pushes the poll out past the interval before it arrives.
    ///
    /// The rows it read vouch for the project only from `as_of`, the instant
    /// they were last vouched for, which is earlier than `at` where they
    /// were answered from what another process read.
    pub fn came_back(
        &mut self,
        wanted: &Wanted,
        at: DateTime<Utc>,
        as_of: DateTime<Utc>,
        speaks_until: Option<DateTime<Utc>>,
    ) {
        if wanted.names(&self.project) {
            self.was_read(at, as_of, speaks_until);
        }
    }

    /// This project has been read, whatever was asked for.
    pub(super) fn was_read(
        &mut self,
        at: DateTime<Utc>,
        as_of: DateTime<Utc>,
        speaks_until: Option<DateTime<Utc>>,
    ) {
        self.unanswered = false;
        self.speaks_until = speaks_until;
        self.at = self.due_from(at);
        self.vouched_at = self.vouched_at.max(Some(as_of));
    }

    /// What this project's rows were answered from says that nothing has
    /// moved, and was current as of `as_of`. That does for the rows what a
    /// read finding nothing would, and leaves what the last read said of the
    /// tracker as it was.
    pub(super) fn vouched(&mut self, now: DateTime<Utc>, as_of: DateTime<Utc>) {
        self.at = self.due_from(now);
        self.vouched_at = self.vouched_at.max(Some(as_of));
    }

    /// The read that came back could not reach this project's tracker, so it
    /// keeps its poll until a read does, even where a producer has stood the
    /// poll down. A producer vouches that nothing in the tracker has moved, which
    /// says nothing of a read that never reached it, and only the next
    /// change in the tracker would otherwise ask again.
    pub(super) fn went_unanswered(&mut self, at: DateTime<Utc>) {
        self.unanswered = true;
        self.at = self.due_from(at);
    }

    /// Something outside says it covers this project and nothing in it has
    /// moved, which vouches for its rows as a read that found nothing would.
    ///
    /// A project that polls only until it is covered has its poll stood down
    /// here, for the rest of the run, and keeps only the instant its last
    /// read stops speaking, which passes with nothing written. Any other
    /// poll is the reader's and is left as it was.
    pub(super) fn covered(&mut self, at: DateTime<Utc>) {
        if self.cover.covered() && !self.unanswered {
            self.at = self.at.and(self.speaks_until);
        }
        self.vouched_at = Some(at);
    }

    /// Whether nothing has vouched for this project's rows for longer than
    /// it may go. Only a project that does not poll can lapse: a polled one
    /// is kept current by its own poll, and that is the reader's choice
    /// rather than a producer failing where nobody can see.
    pub(super) fn lapsed(&self, now: DateTime<Utc>) -> bool {
        self.lapses_at().is_some_and(|lapses| lapses <= now)
    }

    /// How long until it lapses, or nothing where it is not going to: it
    /// polls, nothing has vouched for it yet, or it has lapsed already.
    pub(super) fn lapses_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.lapses_at()
            .and_then(|lapses| (lapses - now).to_std().ok())
            .filter(|wait| !wait.is_zero())
    }

    /// The sooner of one interval after `from` and the instant the last read
    /// stops speaking. An interval too long to reach is no candidate at all,
    /// as `due_after` says.
    fn due_from(&self, from: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let polled = self.every().and_then(|every| due_after(from, every));
        polled.into_iter().chain(self.speaks_until).min()
    }

    /// How long after a read this project asks for another, now that any
    /// producer covering it has had its say.
    fn every(&self) -> Option<Duration> {
        self.every
            .filter(|_| self.cover.keeps_the_poll() || self.unanswered)
    }

    fn lapses_at(&self) -> Option<DateTime<Utc>> {
        if self.every().is_some() {
            return None;
        }
        instant_after(self.vouched_at?, self.covered_for?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::fixtures::{arkham, ferry};

    const EVERY: Duration = Duration::from_secs(30);

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).expect("an instant inside the epoch")
    }

    fn polling() -> Armed {
        Armed::polling("arkham".to_string(), Some(EVERY))
    }

    #[test]
    fn the_projects_armed_unread_are_the_ones_the_config_names_and_the_run_does_not_read() {
        let cfg = Config::from_toml(
            "[[projects]]\nname = \"arkham\"\npath = \"/srv/work/arkham\"\n\n\
             [[projects]]\nname = \"ferry\"\npath = \"/srv/work/ferry\"\n",
        )
        .expect("the config parses")
        .scoped_to_the_project_holding(std::path::Path::new("/srv/work/arkham"));
        let arms: Arming = Box::new(|cfg: &Config| {
            cfg.read()
                .map(|project| Armed::polling(project.name.clone(), Some(EVERY)))
                .collect()
        });

        let unread: Vec<String> = armed_unread(&arms, &cfg)
            .iter()
            .map(|armed| armed.project().to_string())
            .collect();

        assert_eq!(unread, ["ferry"]);
    }

    /// The largest whole number of seconds — the unit `refresh_seconds` is
    /// read in — that still lands inside the range an instant can hold, read
    /// off chrono's own last instant rather than quoted from its
    /// documentation. It shrinks as the clock advances, which is why the
    /// answer is checked where the add happens rather than bounded once at
    /// config load.
    fn seconds_to_the_end_of_time(from: DateTime<Utc>) -> u64 {
        (DateTime::<Utc>::MAX_UTC - from)
            .to_std()
            .expect("the end of time is after the epoch")
            .as_secs()
    }

    /// The gap `refresh_seconds` can be given and still be waited out. One
    /// second more is the test below, and the two of them are what pin the
    /// answer to the bound rather than to somewhere past it.
    #[test]
    fn a_project_whose_interval_reaches_the_end_of_time_still_asks() {
        let every = Duration::from_secs(seconds_to_the_end_of_time(at(100)));
        let mut armed = Armed::polling("arkham".to_string(), Some(every));

        armed.came_back(&arkham(), at(100), at(100), None);

        assert_eq!(armed.asks_in(at(100)), Some(every));
    }

    /// A `refresh_seconds` past what an instant can hold is a gap nothing
    /// waits out, rather than a panic on the first read that comes back.
    /// Nothing is what this already says for a project that does not poll,
    /// so the answer is one the caller can already meet.
    #[test]
    fn a_project_whose_interval_outruns_time_asks_no_more() {
        let every = Duration::from_secs(seconds_to_the_end_of_time(at(100)) + 1);
        let mut armed = Armed::polling("arkham".to_string(), Some(every));

        armed.came_back(&arkham(), at(100), at(100), None);

        assert_eq!(armed.asks_in(at(100)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The whole of the design: the interval is a gap after the read rather
    /// than a period the read happens inside.
    #[test]
    fn a_project_asks_again_one_interval_after_the_read_that_answered_it() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), at(100), None);

        assert_eq!(armed.asks(at(129)), None, "the interval was not out");
        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// A read that stops speaking for its tracker before the interval is out
    /// asks at the instant it stops, because that is when `bd ready` starts
    /// answering differently with nothing written to say so.
    #[test]
    fn a_read_that_stops_speaking_before_the_interval_asks_when_it_stops() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), at(100), Some(at(110)));

        assert_eq!(armed.asks_in(at(100)), Some(Duration::from_secs(10)));
        assert_eq!(armed.asks(at(109)), None, "the read still speaks");
        assert_eq!(armed.asks(at(110)), Some(arkham()));
    }

    /// And one that speaks for longer than the interval leaves the interval
    /// in charge: the poll is still what notices a producer that has died.
    #[test]
    fn a_read_that_speaks_past_the_interval_leaves_the_interval_in_charge() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), at(100), Some(at(500)));

        assert_eq!(armed.asks_in(at(100)), Some(EVERY));
        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// A read that had stopped speaking by the time it came back is due at
    /// once, and asks once: the ask disarms, as every ask does, and only the
    /// read it brings back arms again.
    #[test]
    fn a_read_that_stopped_speaking_before_it_came_back_asks_once() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), at(100), Some(at(90)));

        assert_eq!(armed.asks_in(at(100)), Some(Duration::ZERO));
        assert_eq!(armed.asks(at(100)), Some(arkham()));
        assert_eq!(armed.asks(at(101)), None, "nothing has answered the ask");
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The instant belongs to the read it came with. A later read that holds
    /// nothing back leaves nothing to ask at, so a word arriving after it
    /// cannot re-arm an instant that has already been asked for.
    #[test]
    fn a_later_read_that_holds_nothing_back_leaves_only_the_interval() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), Some(at(110)));
        armed.asks(at(110));
        armed.came_back(&arkham(), at(115), at(115), None);

        armed.covered(at(120));

        assert_eq!(armed.asks(at(144)), None);
        assert_eq!(armed.asks(at(145)), Some(arkham()));
    }

    /// The case the second candidate is for. A project that does not poll
    /// leaves its changes to a producer, and a held bead falling due is the
    /// one change no producer reports, because nothing is written.
    #[test]
    fn a_project_that_does_not_poll_still_asks_when_its_read_stops_speaking() {
        let mut armed = Armed::polling("arkham".to_string(), None);

        armed.came_back(&arkham(), at(100), at(100), Some(at(110)));

        assert_eq!(armed.asks(at(110)), Some(arkham()));
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// An interval too long to reach is still refused, and refusing it
    /// leaves the other candidate standing rather than disarming the project.
    #[test]
    fn a_project_whose_interval_outruns_time_still_asks_when_its_read_stops_speaking() {
        let mut armed = Armed::polling("arkham".to_string(), Some(Duration::from_secs(u64::MAX)));

        armed.came_back(&arkham(), at(100), at(100), Some(at(110)));

        assert_eq!(armed.asks_in(at(100)), Some(Duration::from_secs(10)));
        assert_eq!(armed.asks(at(110)), Some(arkham()));
    }

    /// A word from a producer says nothing was written, and a held bead
    /// falls due with nothing written — so the word pushes out the interval
    /// and leaves the instant the read stops speaking where it was.
    #[test]
    fn a_word_does_not_push_out_the_instant_a_read_stops_speaking() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), Some(at(125)));

        armed.covered(at(120));

        assert_eq!(armed.asks(at(124)), None);
        assert_eq!(armed.asks(at(125)), Some(arkham()));
    }

    /// Nor does it disarm a project that does not poll, which has only that
    /// instant to ask at.
    #[test]
    fn a_word_leaves_a_project_that_does_not_poll_asking_when_its_read_stops_speaking() {
        let mut armed = Armed::polling("arkham".to_string(), None);
        armed.came_back(&arkham(), at(100), at(100), Some(at(125)));

        armed.covered(at(120));

        assert_eq!(armed.asks(at(125)), Some(arkham()));
    }

    /// When a read stops speaking is the tracker's, not the config's, so a
    /// reader who stops a project polling leaves it asking at that instant.
    #[test]
    fn a_config_that_stops_a_project_polling_leaves_it_asking_when_its_read_stops_speaking() {
        let mut standing = polling();
        standing.came_back(&arkham(), at(100), at(100), Some(at(125)));

        let mut named = standing.still_due(Armed::polling("arkham".to_string(), None));

        assert_eq!(named.asks(at(125)), Some(arkham()));
    }

    /// And an edit anywhere in the file keeps it past the next word, which
    /// otherwise re-arms from the interval alone.
    #[test]
    fn a_config_the_reader_writes_keeps_when_the_last_read_stops_speaking() {
        let mut standing = polling();
        standing.came_back(&arkham(), at(100), at(100), Some(at(125)));

        let mut named = standing.still_due(polling());
        named.covered(at(120));

        assert_eq!(named.asks(at(124)), None);
        assert_eq!(named.asks(at(125)), Some(arkham()));
    }

    /// An interval written under a running `bdi` is the gap after the read the
    /// reload asks for, so a reader who shortens it is not made to wait out
    /// the one they replaced. The read of every project is what the reload
    /// asks for, and it alone puts "read just now" on the screen, so only the
    /// gap that follows it says which interval is in force.
    #[test]
    fn a_poll_interval_the_reader_writes_is_the_gap_after_the_read_it_asks_for() {
        let mut standing = Armed::polling("arkham".to_string(), Some(Duration::from_secs(600)));
        standing.came_back(&arkham(), at(100), at(100), None);

        let mut named = standing.still_due(Armed::polling("arkham".to_string(), Some(EVERY)));
        named.came_back(&Wanted::Everything, at(110), at(110), None);

        assert_eq!(named.asks_in(at(110)), Some(EVERY));
    }

    /// A run that has read nothing has a read on its way already. Arming at
    /// the start would ask a second time for what is being collected.
    #[test]
    fn a_project_whose_first_read_is_still_coming_asks_for_nothing() {
        let mut armed = polling();

        assert_eq!(armed.asks(at(1_000_000)), None);
        assert_eq!(armed.asks_in(at(0)), None);
    }

    /// Push-only: something else reports this project's changes, so nothing
    /// here ever asks, however many reads come back.
    #[test]
    fn a_project_that_does_not_poll_never_asks_for_itself() {
        let mut armed = Armed::polling("arkham".to_string(), None);

        armed.came_back(&arkham(), at(100), at(100), None);

        assert_eq!(armed.asks_in(at(100)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The disarming half of the invariant: one read comes of one ask. A
    /// project that went on asking would queue reads behind itself, which is
    /// the pile-up arming from completion exists to make unrepresentable.
    #[test]
    fn asking_disarms_until_another_read_comes_back() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), None);

        assert_eq!(armed.asks(at(130)), Some(arkham()));

        assert_eq!(armed.asks(at(200)), None, "nothing has answered the ask");
        assert_eq!(armed.asks_in(at(200)), None);

        armed.came_back(&arkham(), at(210), at(210), None);

        assert_eq!(armed.asks(at(240)), Some(arkham()));
    }

    /// A project something keeps reporting for is read on each report, and
    /// each read pushes the poll out past the interval before it arrives, so
    /// the reports cost no polls on top of their reads.
    #[test]
    fn a_project_something_keeps_reporting_for_is_not_also_polled() {
        let mut armed = polling();

        for reported_at in [100, 120, 140, 160] {
            armed.came_back(&arkham(), at(reported_at), at(reported_at), None);
            assert_eq!(
                armed.asks(at(reported_at + 20)),
                None,
                "reported again at {}, so the poll is still out at {}",
                reported_at + 20,
                reported_at + 20
            );
        }

        assert_eq!(
            armed.asks(at(190)),
            Some(arkham()),
            "the reports stopped at 160, so the poll comes due one interval after"
        );
    }

    /// The saving a mixed setup gets: the project with a producer is left out
    /// of the poll its neighbour still needs, rather than swept up with it.
    #[test]
    fn a_project_with_a_producer_is_left_out_of_the_poll_its_neighbour_needs() {
        let mut has_one = Armed::polling("arkham".to_string(), None);
        let mut has_none = Armed::polling("ferry".to_string(), Some(EVERY));

        has_one.came_back(&Wanted::Everything, at(100), at(100), None);
        has_none.came_back(&Wanted::Everything, at(100), at(100), None);

        assert_eq!(has_one.asks(at(130)), None);
        assert_eq!(has_none.asks(at(130)), Some(ferry()));
    }

    /// A poll the reader chose is how they check a producer, so a producer
    /// saying it covers the project does not put that poll off. A heartbeat
    /// shorter than the interval would otherwise keep it from ever asking.
    #[test]
    fn a_word_does_not_put_off_a_poll_the_reader_chose() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), None);

        for covered_at in [110, 120] {
            armed.covered(at(covered_at));
        }

        assert_eq!(armed.asks(at(129)), None);
        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// A read on its way arms the poll when it comes back, and that is later
    /// than any word heard while it was out. Arming on the word as well would
    /// be a second ask behind one nobody has answered yet.
    #[test]
    fn a_word_heard_while_a_read_is_out_arms_nothing() {
        let mut armed = polling();

        armed.covered(at(100));

        assert_eq!(armed.asks_in(at(100)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// A project that does not poll has no poll to push out.
    #[test]
    fn a_word_arms_nothing_for_a_project_that_does_not_poll() {
        let mut armed = Armed::polling("arkham".to_string(), None);
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.covered(at(120));

        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    // ---- rows answered from what a watcher holds --------------------------

    /// A watcher's word that nothing moved puts the poll off as the read it
    /// saves would have.
    #[test]
    fn a_vouch_puts_the_next_poll_an_interval_after_it() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.vouched(at(120), at(119));

        assert_eq!(armed.asks(at(149)), None);
        assert_eq!(armed.asks(at(150)), Some(arkham()));
    }

    /// The default poll stands down for a producer, for good. A vouch only
    /// puts it off, so it is there once the watcher has gone.
    #[test]
    fn a_vouch_never_stands_the_poll_down() {
        let mut armed = polling_until_covered();
        armed.came_back(&arkham(), at(100), at(100), None);

        for vouched_at in [120, 140, 160] {
            armed.vouched(at(vouched_at), at(vouched_at));
        }

        assert_eq!(armed.asks(at(190)), Some(arkham()));
    }

    #[test]
    fn a_vouch_does_not_push_out_the_instant_a_read_stops_speaking() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), Some(at(125)));

        armed.vouched(at(120), at(120));

        assert_eq!(armed.asks(at(124)), None);
        assert_eq!(armed.asks(at(125)), Some(arkham()));
    }

    /// A line saying that a project has lapsed carries the time it was last
    /// current, which keeps it from lapsing no longer than that did.
    #[test]
    fn a_vouch_keeps_a_project_from_lapsing_from_the_time_it_gives() {
        let mut armed = not_polling();
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.vouched(at(150), at(140));
        assert!(!armed.lapsed(at(199)));
        armed.vouched(at(190), at(140));
        assert!(armed.lapsed(at(200)));
    }

    /// A project whose tracker the watcher cannot reach keeps the poll a read
    /// that failed brought back, since a vouch reaches no tracker either.
    #[test]
    fn a_vouch_leaves_a_project_whose_read_went_unanswered_polling() {
        let mut armed = polling_until_covered();
        armed.covered(at(90));
        armed.came_back(&arkham(), at(100), at(100), None);
        armed.went_unanswered(at(100));

        armed.vouched(at(120), at(120));

        assert_eq!(armed.asks(at(150)), Some(arkham()));
    }

    /// Only the poll is put off: the instant a read stops speaking passes
    /// with nothing written, whoever answers for the project.
    #[test]
    fn a_poll_put_off_leaves_the_instant_a_read_stops_speaking_to_ask() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), Some(at(140)));
        armed.puts_off_its_poll(at(130));
        assert_eq!(armed.asks(at(130)), None);
        assert_eq!(armed.asks_in(at(130)), Some(Duration::from_secs(10)));

        armed.puts_off_its_poll(at(140));

        assert_eq!(armed.asks(at(140)), Some(arkham()));
    }

    const COVERED_FOR: Duration = Duration::from_secs(60);

    fn not_polling() -> Armed {
        Armed::polling("arkham".to_string(), None).lapsing_after(COVERED_FOR)
    }

    /// With no poll behind it, a project whose producer has died shows rows
    /// exactly as current-looking as one whose producer is covering it. So
    /// once nothing has vouched for it for the term, it says it has lapsed.
    #[test]
    fn a_project_that_does_not_poll_lapses_a_term_after_its_last_read() {
        let mut armed = not_polling();

        armed.came_back(&arkham(), at(100), at(100), None);

        assert!(!armed.lapsed(at(159)), "the term was not out");
        assert_eq!(armed.lapses_in(at(100)), Some(COVERED_FOR));
        assert!(armed.lapsed(at(160)));
        assert_eq!(armed.lapses_in(at(160)), None, "and lapsed is not a wait");
    }

    /// The word is what keeps a quiet project from lapsing, which is the whole
    /// of what `covered` is for.
    #[test]
    fn a_project_something_says_it_covers_does_not_lapse_while_it_says_so() {
        let mut armed = not_polling();
        armed.came_back(&arkham(), at(100), at(100), None);

        for covered_at in [140, 180, 220] {
            armed.covered(at(covered_at));
            assert!(
                !armed.lapsed(at(covered_at + 40)),
                "covered at {covered_at}"
            );
        }

        assert!(armed.lapsed(at(280)), "the word stopped at 220");
    }

    /// Rows answered from what another process read, such as a watcher's
    /// last answer drawn after it went, vouch only from when they were read.
    #[test]
    fn rows_read_earlier_vouch_from_when_they_were_read() {
        let mut armed = not_polling();

        armed.came_back(&arkham(), at(100), at(70), None);

        assert!(!armed.lapsed(at(129)));
        assert!(armed.lapsed(at(130)));
    }

    /// Rows read before a word that came since do not take that word back.
    #[test]
    fn rows_read_before_a_word_leave_it_standing() {
        let mut armed = not_polling();
        armed.covered(at(90));

        armed.came_back(&arkham(), at(100), at(70), None);

        assert!(!armed.lapsed(at(149)));
        assert!(armed.lapsed(at(150)));
    }

    /// The next ask is armed from the read coming back, however old the rows
    /// it brought: arming from their age would ask again at once, and get
    /// the same rows back.
    #[test]
    fn rows_read_earlier_arm_the_next_ask_from_coming_back() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), at(40), None);

        assert_eq!(armed.asks(at(129)), None);
        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// Unlike the poll, a word heard while a read is out counts: it is a
    /// claim about the rows now, and a read that never comes back is drawn
    /// unanswered whatever this says.
    #[test]
    fn a_word_heard_before_the_first_read_is_back_still_vouches() {
        let mut armed = not_polling();

        armed.covered(at(100));

        assert!(!armed.lapsed(at(159)));
        assert!(armed.lapsed(at(160)));
    }

    /// Nothing is claimed about a project nothing has read yet: the read that
    /// started the run is on its way, and the screen already says so.
    #[test]
    fn a_project_nothing_has_read_or_covered_has_not_lapsed() {
        let armed = not_polling();

        assert!(!armed.lapsed(at(1_000_000)));
        assert_eq!(armed.lapses_in(at(0)), None);
    }

    /// A polled project is kept current by its own poll, which is the
    /// operator's choice and not a producer failing quietly.
    #[test]
    fn a_polled_project_never_lapses() {
        let mut armed = polling().lapsing_after(COVERED_FOR);

        armed.came_back(&arkham(), at(100), at(100), None);

        assert!(!armed.lapsed(at(1_000_000)));
        assert_eq!(armed.lapses_in(at(100)), None);
    }

    /// The word is a claim about now, so an edit to the config keeps it: a
    /// project covered a moment ago is not lapsed by the reader saving a file.
    #[test]
    fn a_config_the_reader_writes_keeps_the_last_word() {
        let mut standing = not_polling();
        standing.came_back(&arkham(), at(100), at(100), None);

        let named = standing.still_due(not_polling());

        assert!(!named.lapsed(at(159)));
        assert!(named.lapsed(at(160)));
    }

    /// And a read of a different project does not: that is the whole of
    /// per-project independence, and it is settled by what the read named.
    #[test]
    fn a_read_of_another_project_leaves_this_one_as_it_was() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.came_back(&ferry(), at(120), at(120), None);

        assert_eq!(
            armed.asks(at(130)),
            Some(arkham()),
            "arkham asks 30 after its own read, not 30 after ferry's"
        );
    }

    /// Two projects read at different instants ask at different instants, and
    /// go on doing so. This is what a global tick could not do: it refreshed
    /// the whole configured set together, so every project paid the cascade
    /// at once.
    #[test]
    fn projects_read_at_different_instants_stay_apart() {
        let mut first = Armed::polling("arkham".to_string(), Some(EVERY));
        let mut second = Armed::polling("ferry".to_string(), Some(EVERY));

        first.came_back(&arkham(), at(100), at(100), None);
        second.came_back(&ferry(), at(112), at(112), None);

        assert_eq!(first.asks_in(at(100)), Some(EVERY));
        assert_eq!(second.asks_in(at(100)), Some(Duration::from_secs(42)));
        assert_eq!(first.asks(at(130)), Some(arkham()));
        assert_eq!(second.asks(at(130)), None, "ferry's own read was later");
    }

    fn polling_until_covered() -> Armed {
        Armed::as_poll_says("arkham".to_string(), Poll::UntilCovered, EVERY)
            .lapsing_after(COVERED_FOR)
    }

    /// A project no producer covers is kept current by its poll, whatever it
    /// would do once one did.
    #[test]
    fn a_project_no_producer_covers_polls() {
        let mut armed = polling_until_covered();

        armed.came_back(&arkham(), at(100), at(100), None);

        assert_eq!(armed.asks(at(130)), Some(arkham()));
        assert!(!armed.lapsed(at(1_000_000)));
    }

    /// The producer replaces the poll rather than backing it up, so once it
    /// has said it covers the project, no read that comes back arms one.
    #[test]
    fn a_project_a_producer_covers_polls_no_more() {
        let mut armed = polling_until_covered();
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.covered(at(110));

        assert_eq!(armed.asks_in(at(110)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);

        armed.came_back(&arkham(), at(150), at(150), None);

        assert_eq!(armed.asks_in(at(150)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// A producer vouches for the tracker, not for a read that never reached
    /// it, so a covered project whose read went unanswered polls until one is
    /// answered, and then stands the poll down again.
    #[test]
    fn a_covered_project_whose_read_went_unanswered_polls_until_one_is_answered() {
        let mut armed = polling_until_covered();
        armed.came_back(&arkham(), at(100), at(100), None);
        armed.covered(at(110));

        armed.came_back(&arkham(), at(150), at(150), None);
        armed.went_unanswered(at(150));

        assert_eq!(armed.asks(at(179)), None);
        assert_eq!(armed.asks(at(180)), Some(arkham()));

        armed.came_back(&arkham(), at(190), at(190), None);

        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The word that would stand the poll down can arrive after the read
    /// that went unanswered, and it leaves the poll standing all the same.
    #[test]
    fn a_word_heard_after_an_unanswered_read_leaves_the_poll_standing() {
        let mut armed = polling_until_covered();
        armed.came_back(&arkham(), at(100), at(100), None);
        armed.went_unanswered(at(100));

        armed.covered(at(110));

        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// Saving the config is not a read, so it leaves the poll standing too.
    #[test]
    fn a_config_the_reader_writes_keeps_polling_a_project_whose_read_went_unanswered() {
        let mut standing = polling_until_covered();
        standing.came_back(&arkham(), at(100), at(100), None);
        standing.covered(at(110));
        standing.came_back(&arkham(), at(150), at(150), None);
        standing.went_unanswered(at(150));

        let mut named = standing.still_due(polling_until_covered());

        assert_eq!(named.asks(at(180)), Some(arkham()));
    }

    /// A producer that goes quiet is shown as having gone, and is not polled
    /// over: a poll quietly coming back would hide the failure.
    #[test]
    fn a_project_whose_producer_goes_quiet_lapses_rather_than_polls() {
        let mut armed = polling_until_covered();
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.covered(at(110));

        assert!(!armed.lapsed(at(169)));
        assert!(armed.lapsed(at(170)));
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// Covering says nothing was written, and a held bead falls due with
    /// nothing written, so a covered project still asks then.
    #[test]
    fn a_project_a_producer_covers_still_asks_when_its_read_stops_speaking() {
        let mut armed = polling_until_covered();
        armed.came_back(&arkham(), at(100), at(100), Some(at(125)));

        armed.covered(at(110));

        assert_eq!(armed.asks(at(124)), None);
        assert_eq!(armed.asks(at(125)), Some(arkham()));
    }

    /// A word heard while the first read is on its way stands the poll down
    /// as much as one heard after: the read that comes back arms no poll.
    #[test]
    fn a_word_heard_while_a_read_is_out_stands_the_poll_down() {
        let mut armed = polling_until_covered();

        armed.covered(at(100));
        armed.came_back(&arkham(), at(105), at(105), None);

        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The cover is a fact about this run, so saving the config does not
    /// bring the poll back.
    #[test]
    fn a_config_the_reader_writes_keeps_the_poll_stood_down() {
        let mut standing = polling_until_covered();
        standing.came_back(&arkham(), at(100), at(100), None);
        standing.covered(at(110));

        let mut named = standing.still_due(polling_until_covered());
        named.came_back(&arkham(), at(120), at(120), None);

        assert_eq!(named.asks(at(1_000_000)), None);
        assert!(named.lapsed(at(180)));
    }

    /// A reader who chooses the poll for a project has it, covered or not.
    #[test]
    fn a_config_that_chooses_the_poll_brings_it_back_under_cover() {
        let mut standing = polling_until_covered();
        standing.came_back(&arkham(), at(100), at(100), None);
        standing.covered(at(110));

        let mut named = standing.still_due(polling());
        named.came_back(&arkham(), at(120), at(120), None);

        assert_eq!(named.asks(at(150)), Some(arkham()));
    }

    /// The reader's choice of the poll outlasts any producer covering the
    /// project.
    #[test]
    fn a_project_whose_poll_the_reader_chose_polls_under_cover() {
        let mut armed = polling().lapsing_after(COVERED_FOR);
        armed.came_back(&arkham(), at(100), at(100), None);

        armed.covered(at(110));
        armed.came_back(&arkham(), at(120), at(120), None);

        assert_eq!(armed.asks(at(150)), Some(arkham()));
        assert!(!armed.lapsed(at(1_000_000)));
    }
}
