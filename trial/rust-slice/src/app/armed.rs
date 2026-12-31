//! When a project asks to be read again.
//!
//! Something has to ask for a project nothing else reports changes for, and
//! this is what does. It is armed by the read that came back and disarmed by
//! the ask it makes, so a project is always one or the other — a read on its
//! way, or an ask armed to start one.

use std::time::Duration;

use chrono::{DateTime, Utc};

use super::due::{due_after, instant_after};
use crate::app::Wanted;
use crate::config::{Config, Poll, Scope};

/// One disarmed `Armed` per project a config names.
///
/// Handed to the loop rather than worked out by it, so how long a project
/// waits is settled where `bdi` is run.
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
        Self::polling(project, (poll != Poll::Never).then_some(every))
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
    /// The rows it read vouch for the project only from `as_of`, the instant
    /// they were last vouched for, which is earlier than `at` where they
    /// were answered from what another process read.
    pub fn came_back(
        &mut self,
        wanted: &Wanted,
        at: DateTime<Utc>,
        speaks_until: Option<DateTime<Utc>>,
    ) {
        if wanted.names(&self.project) {
            self.was_read(at, speaks_until);
        }
    }

    /// This project has been read, whatever was asked for.
    pub(super) fn was_read(&mut self, at: DateTime<Utc>, speaks_until: Option<DateTime<Utc>>) {
        self.unanswered = false;
        self.speaks_until = speaks_until;
        self.at = self.due_from(at);
        self.vouched_at = Some(at);
    }

    /// The read that came back could not reach this project's tracker, so it
    /// asks again until a read does, whatever its poll says.
    pub(super) fn went_unanswered(&mut self, at: DateTime<Utc>) {
        self.unanswered = true;
        self.at = self.due_from(at);
    }

    /// Whether nothing has vouched for this project's rows for longer than
    /// it may go. Only a project that does not poll can lapse: a polled one
    /// is kept current by its own poll.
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

    /// How long after a read this project asks for another.
    fn every(&self) -> Option<Duration> {
        self.every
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

        armed.came_back(&arkham(), at(100), None);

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

        armed.came_back(&arkham(), at(100), None);

        assert_eq!(armed.asks_in(at(100)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The whole of the design: the interval is a gap after the read rather
    /// than a period the read happens inside.
    #[test]
    fn a_project_asks_again_one_interval_after_the_read_that_answered_it() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), None);

        assert_eq!(armed.asks(at(129)), None, "the interval was not out");
        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// A read that stops speaking for its tracker before the interval is out
    /// asks at the instant it stops, because that is when `bd ready` starts
    /// answering differently with nothing written to say so.
    #[test]
    fn a_read_that_stops_speaking_before_the_interval_asks_when_it_stops() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), Some(at(110)));

        assert_eq!(armed.asks_in(at(100)), Some(Duration::from_secs(10)));
        assert_eq!(armed.asks(at(109)), None, "the read still speaks");
        assert_eq!(armed.asks(at(110)), Some(arkham()));
    }

    /// And one that speaks for longer than the interval leaves the interval
    /// in charge.
    #[test]
    fn a_read_that_speaks_past_the_interval_leaves_the_interval_in_charge() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), Some(at(500)));

        assert_eq!(armed.asks_in(at(100)), Some(EVERY));
        assert_eq!(armed.asks(at(130)), Some(arkham()));
    }

    /// A read that had stopped speaking by the time it came back is due at
    /// once, and asks once: the ask disarms, as every ask does, and only the
    /// read it brings back arms again.
    #[test]
    fn a_read_that_stopped_speaking_before_it_came_back_asks_once() {
        let mut armed = polling();

        armed.came_back(&arkham(), at(100), Some(at(90)));

        assert_eq!(armed.asks_in(at(100)), Some(Duration::ZERO));
        assert_eq!(armed.asks(at(100)), Some(arkham()));
        assert_eq!(armed.asks(at(101)), None, "nothing has answered the ask");
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The case the second candidate is for: a held bead falling due is a
    /// change in what is drawn, though nothing is written.
    #[test]
    fn a_project_that_does_not_poll_still_asks_when_its_read_stops_speaking() {
        let mut armed = Armed::polling("arkham".to_string(), None);

        armed.came_back(&arkham(), at(100), Some(at(110)));

        assert_eq!(armed.asks(at(110)), Some(arkham()));
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// An interval too long to reach is still refused, and refusing it
    /// leaves the other candidate standing rather than disarming the project.
    #[test]
    fn a_project_whose_interval_outruns_time_still_asks_when_its_read_stops_speaking() {
        let mut armed = Armed::polling("arkham".to_string(), Some(Duration::from_secs(u64::MAX)));

        armed.came_back(&arkham(), at(100), Some(at(110)));

        assert_eq!(armed.asks_in(at(100)), Some(Duration::from_secs(10)));
        assert_eq!(armed.asks(at(110)), Some(arkham()));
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

        armed.came_back(&arkham(), at(100), None);

        assert_eq!(armed.asks_in(at(100)), None);
        assert_eq!(armed.asks(at(1_000_000)), None);
    }

    /// The disarming half of the invariant: one read comes of one ask. A
    /// project that went on asking would queue reads behind itself, which is
    /// the pile-up arming from completion exists to make unrepresentable.
    #[test]
    fn asking_disarms_until_another_read_comes_back() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), None);

        assert_eq!(armed.asks(at(130)), Some(arkham()));

        assert_eq!(armed.asks(at(200)), None, "nothing has answered the ask");
        assert_eq!(armed.asks_in(at(200)), None);

        armed.came_back(&arkham(), at(210), None);

        assert_eq!(armed.asks(at(240)), Some(arkham()));
    }

    /// A project something keeps reporting for is read on each report, and
    /// each read pushes the poll out past the interval before it arrives, so
    /// the reports cost no polls on top of their reads.
    #[test]
    fn a_project_something_keeps_reporting_for_is_not_also_polled() {
        let mut armed = polling();

        for reported_at in [100, 120, 140, 160] {
            armed.came_back(&arkham(), at(reported_at), None);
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

    /// A project that does not poll is left out of the poll its neighbour
    /// still needs, rather than swept up with it.
    #[test]
    fn a_project_that_does_not_poll_is_left_out_of_the_poll_its_neighbour_needs() {
        let mut has_one = Armed::polling("arkham".to_string(), None);
        let mut has_none = Armed::polling("ferry".to_string(), Some(EVERY));

        has_one.came_back(&Wanted::Everything, at(100), None);
        has_none.came_back(&Wanted::Everything, at(100), None);

        assert_eq!(has_one.asks(at(130)), None);
        assert_eq!(has_none.asks(at(130)), Some(ferry()));
    }

    const COVERED_FOR: Duration = Duration::from_secs(60);

    fn not_polling() -> Armed {
        Armed::polling("arkham".to_string(), None).lapsing_after(COVERED_FOR)
    }

    /// With no poll behind it, a project shows rows that look current however
    /// old they are. So
    /// once nothing has vouched for it for the term, it says it has lapsed.
    #[test]
    fn a_project_that_does_not_poll_lapses_a_term_after_its_last_read() {
        let mut armed = not_polling();

        armed.came_back(&arkham(), at(100), None);

        assert!(!armed.lapsed(at(159)), "the term was not out");
        assert_eq!(armed.lapses_in(at(100)), Some(COVERED_FOR));
        assert!(armed.lapsed(at(160)));
        assert_eq!(armed.lapses_in(at(160)), None, "and lapsed is not a wait");
    }

    /// Nothing is claimed about a project nothing has read yet: the read that
    /// started the run is on its way, and the screen already says so.
    #[test]
    fn a_project_nothing_has_read_or_covered_has_not_lapsed() {
        let armed = not_polling();

        assert!(!armed.lapsed(at(1_000_000)));
        assert_eq!(armed.lapses_in(at(0)), None);
    }

    /// A polled project is kept current by its own poll.
    #[test]
    fn a_polled_project_never_lapses() {
        let mut armed = polling().lapsing_after(COVERED_FOR);

        armed.came_back(&arkham(), at(100), None);

        assert!(!armed.lapsed(at(1_000_000)));
        assert_eq!(armed.lapses_in(at(100)), None);
    }

    /// And a read of a different project does not: that is the whole of
    /// per-project independence, and it is settled by what the read named.
    #[test]
    fn a_read_of_another_project_leaves_this_one_as_it_was() {
        let mut armed = polling();
        armed.came_back(&arkham(), at(100), None);

        armed.came_back(&ferry(), at(120), None);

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

        first.came_back(&arkham(), at(100), None);
        second.came_back(&ferry(), at(112), None);

        assert_eq!(first.asks_in(at(100)), Some(EVERY));
        assert_eq!(second.asks_in(at(100)), Some(Duration::from_secs(42)));
        assert_eq!(first.asks(at(130)), Some(arkham()));
        assert_eq!(second.asks(at(130)), None, "ferry's own read was later");
    }

    fn polling_until_covered() -> Armed {
        Armed::as_poll_says("arkham".to_string(), Poll::UntilCovered, EVERY)
            .lapsing_after(COVERED_FOR)
    }

    /// A project that says nothing about polling is kept current by its poll.
    #[test]
    fn a_project_that_says_nothing_polls() {
        let mut armed = polling_until_covered();

        armed.came_back(&arkham(), at(100), None);

        assert_eq!(armed.asks(at(130)), Some(arkham()));
        assert!(!armed.lapsed(at(1_000_000)));
    }
}
