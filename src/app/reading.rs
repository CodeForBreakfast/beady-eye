//! The projects a run reads, and the poll each of them keeps.
//!
//! One list settles which projects ask to be read again and which names a
//! producer is answered `ok` for, so the two cannot come apart. Whatever
//! drives it, a view or a watcher with no view, hands it what came back and
//! asks it what is due.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::collect::changes::Reported;
use crate::model::snapshot::{FailedProject, Snapshot};

use super::armed::Armed;
use super::Wanted;

/// The projects that poll, as the config the reader has just written names
/// them: one the file has gained polls, one it has lost stops asking, and one
/// it still names polls as the file now says — `Armed::still_due` is where
/// what the file settles and what its last read settled are told apart.
///
/// A project the file has gained is disarmed, exactly as every project is at
/// startup: what arms it is the read this reload asks for coming back, and
/// arming it here would ask a second time for what is already being
/// collected.
fn still_armed(standing: Vec<Armed>, named: Vec<Armed>) -> Vec<Armed> {
    let mut standing: BTreeMap<String, Armed> = standing
        .into_iter()
        .map(|project| (project.project().to_string(), project))
        .collect();
    named
        .into_iter()
        .map(|named| match standing.remove(named.project()) {
            Some(standing) => standing.still_due(named),
            None => named,
        })
        .collect()
}

/// The projects this run reads, in the two places a config decides them:
/// which of them ask for themselves, and which of them the inbound channel
/// accepts a report for.
///
/// One value rather than two, because one list settles both. A project the
/// loop polls and a project the channel answers `ok` to are the same project
/// by construction here; held apart they would be two lists agreeing by
/// argument, and the argument is what a reader of a bug report is left
/// checking. Only [`Self::now_reading`] writes either, and it writes both.
pub struct Reading {
    polling: Vec<Armed>,
    accepted: Reported,
    /// The projects the config names and this run is not reading, each
    /// armed for the collection that reads it on demand.
    unread: Vec<Armed>,
    /// Whether a watcher is answering for a project, and so says when it
    /// moves.
    is_answered_for: Box<dyn Fn(&str) -> bool + Send>,
    /// How current each project's rows are, as the last snapshot brought
    /// them and as the watcher has vouched for them since.
    drawn: BTreeMap<String, Drawn>,
    /// The same, of each vouched for while a read of it was still to come
    /// back. The rows on the screen are older than that read, so the vouch
    /// waits for the ones it brings.
    vouched_meanwhile: BTreeMap<String, DateTime<Utc>>,
}

/// How current one project's rows are.
#[derive(Debug, Clone, Copy)]
struct Drawn {
    /// When the snapshot that brought them says they were read, which tells
    /// them from the rows of any other read.
    read_at: DateTime<Utc>,
    /// When the watcher last vouched for these rows, where it has.
    vouched_at: Option<DateTime<Utc>>,
}

impl Reading {
    pub fn of(polling: Vec<Armed>, accepted: Reported) -> Self {
        Self {
            polling,
            accepted,
            unread: Vec::new(),
            is_answered_for: Box::new(|_| false),
            drawn: BTreeMap::new(),
            vouched_meanwhile: BTreeMap::new(),
        }
    }

    /// These projects, none of them polled while `is_answered_for` says a
    /// watcher answers for it.
    pub fn answered_for(self, is_answered_for: impl Fn(&str) -> bool + Send + 'static) -> Self {
        Self {
            is_answered_for: Box::new(is_answered_for),
            ..self
        }
    }

    pub fn unread(self, unread: Vec<Armed>) -> Self {
        Self { unread, ..self }
    }

    /// A collection has come back, having read `projects`, after the read
    /// `read` names went out — or nothing, where it was asked for by nobody.
    /// `vouched_elsewhere` dates the rows of each project answered from what
    /// another process read, which vouch for it only from then.
    ///
    /// Every project that read covered now has nothing coming, so this is
    /// where each of them arms its next ask. The only place: a read that
    /// never comes back arms nothing, and the project says its tracker has
    /// stopped answering rather than being quietly polled over.
    pub fn came_back(
        &mut self,
        read: Option<Wanted>,
        projects: &[String],
        speaks_until: &BTreeMap<String, DateTime<Utc>>,
        vouched_elsewhere: &BTreeMap<String, DateTime<Utc>>,
        failed: &[FailedProject],
        now: DateTime<Utc>,
    ) {
        // A project the collection read on demand was read by it as much as
        // any the read named.
        let gained = self.read_on_demand(projects);
        let Some(read) = read else {
            return;
        };
        for project in &mut self.polling {
            let speaks_until = speaks_until.get(project.project()).copied();
            let as_of = vouched_elsewhere
                .get(project.project())
                .copied()
                .unwrap_or(now);
            let read_on_demand = gained.iter().any(|named| named == project.project());
            if read_on_demand {
                project.was_read(now, as_of, speaks_until);
            } else {
                project.came_back(&read, now, as_of, speaks_until);
            }
            let unanswered = failed.iter().any(|f| f.project == project.project());
            if unanswered && (read_on_demand || read.names(project.project())) {
                project.went_unanswered(now);
            }
        }
    }

    /// `drawn` has come back, having read projects that nothing asked for:
    /// those a pane had it read, and those it was the first to need. Each
    /// arms its next ask from that read, but for one with a read of its own
    /// still to come back, which `is_awaited` says and which arms it then.
    pub fn read_unasked(
        &mut self,
        drawn: &Snapshot,
        is_awaited: impl Fn(&str) -> bool,
        now: DateTime<Utc>,
    ) {
        let gained = self.read_on_demand(&drawn.projects);
        for project in &mut self.polling {
            let name = project.project();
            let was_read =
                drawn.read_for_a_pane.contains(name) || gained.iter().any(|gained| gained == name);
            if !was_read || is_awaited(name) {
                continue;
            }
            let speaks_until = drawn.speaks_until.get(name).copied();
            let as_of = drawn.vouched_elsewhere.get(name).copied().unwrap_or(now);
            let unanswered = drawn.failed_projects.iter().any(|f| f.project == name);
            project.was_read(now, as_of, speaks_until);
            if unanswered {
                project.went_unanswered(now);
            }
        }
    }

    /// Something outside says it covers `covered` and nothing in it has
    /// moved.
    pub fn covered(&mut self, covered: &str, now: DateTime<Utc>) {
        for project in self
            .polling
            .iter_mut()
            .filter(|armed| armed.project() == covered)
        {
            project.covered(now);
        }
    }

    /// The watcher says that nothing in `vouched` has moved, and that it was
    /// current as of `as_of`. `is_awaited` says whether a read of the project
    /// is still to come back. Whether the rows on the screen are as current
    /// as that now.
    pub fn vouched(
        &mut self,
        vouched: &str,
        as_of: DateTime<Utc>,
        is_awaited: bool,
        now: DateTime<Utc>,
    ) -> bool {
        if is_awaited {
            self.vouched_meanwhile
                .entry(vouched.to_string())
                .and_modify(|at| *at = as_of.max(*at))
                .or_insert(as_of);
            return false;
        }
        for project in self
            .polling
            .iter_mut()
            .filter(|armed| armed.project() == vouched)
        {
            project.vouched(now, as_of);
        }
        if let Some(drawn) = self.drawn.get_mut(vouched) {
            drawn.vouched_at = drawn.vouched_at.max(Some(as_of));
        }
        true
    }

    /// Something says that what `wanted` names has moved. A vouch still
    /// waiting for a read of it was for the rows before.
    pub fn moved(&mut self, wanted: &Wanted) {
        self.vouched_meanwhile
            .retain(|project, _| !wanted.names(project));
    }

    /// `drawn` as current as the watcher has said each of its projects is,
    /// which may have been since it was drawn.
    pub fn as_vouched_for(
        &mut self,
        mut drawn: Snapshot,
        is_awaited: impl Fn(&str) -> bool,
        now: DateTime<Utc>,
    ) -> Snapshot {
        for (project, &read_at) in &drawn.read_at {
            let is_as_drawn = self
                .drawn
                .get(project)
                .is_some_and(|before| before.read_at == read_at);
            if !is_as_drawn {
                let unvouched = Drawn {
                    read_at,
                    vouched_at: None,
                };
                self.drawn.insert(project.clone(), unvouched);
            }
        }
        let (waiting, answered) = std::mem::take(&mut self.vouched_meanwhile)
            .into_iter()
            .partition(|(project, _)| is_awaited(project));
        self.vouched_meanwhile = waiting;
        for (project, as_of) in answered {
            self.vouched(&project, as_of, false, now);
        }
        for (project, read_at) in &mut drawn.read_at {
            let vouched_at = self.drawn.get(project).and_then(|rows| rows.vouched_at);
            *read_at = vouched_at.map_or(*read_at, |at| at.max(*read_at));
        }
        drawn
    }

    /// The reads the projects that arm themselves are now due to ask for.
    ///
    /// Every project that is due, not the first: several come due together
    /// after a read of everything, and stopping at one would leave the rest
    /// armed in the past.
    pub fn due(&mut self, now: DateTime<Utc>) -> Vec<Wanted> {
        for project in &mut self.polling {
            let is_due = project.asks_in(now) == Some(Duration::ZERO);
            if is_due && (self.is_answered_for)(project.project()) {
                project.puts_off_its_poll(now);
            }
        }
        self.polling
            .iter_mut()
            .filter_map(|project| project.asks(now))
            .collect()
    }

    /// The projects nothing has vouched for lately, as `now` finds them.
    pub fn lapsed(&self, now: DateTime<Utc>) -> Vec<String> {
        self.polling
            .iter()
            .filter(|project| project.lapsed(now))
            .map(|project| project.project().to_string())
            .collect()
    }

    /// How long until a project asks for itself or lapses, whichever is
    /// sooner, or nothing where none of them will.
    pub fn next_due_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        self.polling
            .iter()
            .flat_map(|project| [project.asks_in(now), project.lapses_in(now)])
            .flatten()
            .min()
    }

    /// Take the projects a collection has read into what the run reads, and
    /// hand back those it was not reading until now.
    fn read_on_demand(&mut self, read: &[String]) -> Vec<String> {
        let (gained, unread) = std::mem::take(&mut self.unread)
            .into_iter()
            .partition::<Vec<_>, _>(|project| read.iter().any(|named| named == project.project()));
        self.unread = unread;
        if gained.is_empty() {
            return Vec::new();
        }
        let names = gained
            .iter()
            .map(|project| project.project().to_string())
            .collect();
        self.polling.extend(gained);
        self.accept_what_polls();
        names
    }

    fn accept_what_polls(&self) {
        self.accepted.now_watching(
            self.polling
                .iter()
                .map(|project| project.project().to_string()),
        );
    }

    /// The projects a config the reader has written names, as what the run
    /// reads from here on.
    ///
    /// `still_due` is where what the file settles and what its last read
    /// settled are told apart, so the channel is told what came out of that
    /// rather than what went into it.
    pub fn now_reading(&mut self, named: Vec<Armed>, unread: Vec<Armed>) {
        self.polling = still_armed(std::mem::take(&mut self.polling), named);
        self.unread = unread;
        // The file may have given a project another tracker.
        self.drawn.clear();
        self.vouched_meanwhile.clear();
        self.accept_what_polls();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::fixtures::now;
    use crate::config::Scope;
    use crate::model::snapshot::Filter;
    use chrono::TimeDelta;

    const EVERY: Duration = Duration::from_secs(30);

    fn at(seconds: i64) -> DateTime<Utc> {
        now() + TimeDelta::seconds(seconds)
    }

    /// arkham, read and drawn at the start.
    fn arkham_read() -> Reading {
        let armed = Armed::polling("arkham".to_string(), Some(EVERY));
        let mut reading = Reading::of(vec![armed], Reported::default());
        came_back(&mut reading, at(0));
        assert_eq!(dated(&mut reading, at(0), false), at(0));
        reading
    }

    fn came_back(reading: &mut Reading, read_at: DateTime<Utc>) {
        let nothing = BTreeMap::new();
        let read = Some(Wanted::Project("arkham".to_string()));
        reading.came_back(read, &[], &nothing, &nothing, &[], read_at);
    }

    /// A snapshot whose rows for arkham are as of `read_at`.
    fn drawn(read_at: DateTime<Utc>) -> Snapshot {
        let projects = vec!["arkham".to_string()];
        let filter = Filter::All;
        Snapshot {
            read_at: BTreeMap::from([("arkham".to_string(), read_at)]),
            ..Snapshot::awaiting(
                projects,
                Vec::new(),
                "none",
                Scope::Everything,
                filter,
                now(),
            )
        }
    }

    fn dated(reading: &mut Reading, read_at: DateTime<Utc>, is_awaited: bool) -> DateTime<Utc> {
        reading
            .as_vouched_for(drawn(read_at), |_| is_awaited, at(100))
            .read_at["arkham"]
    }

    /// A collection made for another project still holds the date arkham was
    /// last read at, which the watcher has since moved on.
    #[test]
    fn a_drawing_made_for_another_project_keeps_the_date_a_vouch_gave() {
        let mut reading = arkham_read();

        assert!(reading.vouched("arkham", at(20), false, at(21)));

        assert_eq!(dated(&mut reading, at(0), false), at(20));
        assert_eq!(dated(&mut reading, at(40), false), at(40), "read since");
    }

    /// The rows on the screen are not the ones a vouch speaks of while a read
    /// of the project is on its way, so it dates the ones that read brings.
    #[test]
    fn a_vouch_heard_while_a_read_is_out_dates_what_the_read_brings() {
        let mut reading = arkham_read();

        assert!(!reading.vouched("arkham", at(20), true, at(21)));
        assert_eq!(dated(&mut reading, at(0), true), at(0));

        came_back(&mut reading, at(22));
        assert_eq!(dated(&mut reading, at(18), false), at(20));
    }

    /// What the watcher said first can be heard last.
    #[test]
    fn a_vouch_heard_late_dates_rows_no_earlier_than_one_before_it() {
        for is_awaited in [false, true] {
            let mut reading = arkham_read();
            reading.vouched("arkham", at(20), is_awaited, at(21));

            reading.vouched("arkham", at(10), is_awaited, at(22));

            assert_eq!(dated(&mut reading, at(0), false), at(20), "{is_awaited}");
        }
    }

    /// A watcher that takes over from another may hold older rows than the
    /// one that vouched, which vouched for none of them.
    #[test]
    fn a_vouch_dates_no_rows_but_those_it_was_heard_over() {
        let mut reading = arkham_read();
        reading.vouched("arkham", at(20), false, at(21));

        assert_eq!(dated(&mut reading, at(10), false), at(10));
        assert_eq!(dated(&mut reading, at(10), false), at(10), "drawn again");

        reading.vouched("arkham", at(30), false, at(31));
        assert_eq!(dated(&mut reading, at(10), false), at(30));
    }

    /// The read that brings the news brings other rows than the vouch heard
    /// before it spoke of.
    #[test]
    fn a_vouch_heard_before_the_project_moved_dates_nothing_the_read_brings() {
        for wanted in [Wanted::Project("arkham".to_string()), Wanted::Everything] {
            let mut reading = arkham_read();
            reading.vouched("arkham", at(20), true, at(21));

            reading.moved(&wanted);

            assert_eq!(dated(&mut reading, at(10), false), at(10), "{wanted:?}");
        }
    }

    #[test]
    fn news_of_another_project_leaves_a_vouch_as_it_was() {
        let mut reading = arkham_read();
        reading.vouched("arkham", at(20), true, at(21));

        reading.moved(&Wanted::Project("ferry".to_string()));

        assert_eq!(dated(&mut reading, at(10), false), at(20));
    }

    /// A project whose rows were never read has none for a vouch to date.
    #[test]
    fn a_vouch_dates_no_project_that_has_not_been_read() {
        let mut reading = arkham_read();
        reading.vouched("arkham", at(20), false, at(21));
        let unread = Snapshot {
            read_at: BTreeMap::new(),
            ..drawn(at(0))
        };

        let drawn = reading.as_vouched_for(unread, |_| false, at(22));

        assert!(drawn.read_at.is_empty());
    }

    /// The poll is asked again each time it comes round, and goes out once
    /// the watcher no longer answers for the project.
    #[test]
    fn a_poll_is_put_off_only_while_the_project_is_answered_for() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let answering = Arc::new(AtomicBool::new(true));
        let is_answering = Arc::clone(&answering);
        let mut reading = arkham_read().answered_for(move |_| is_answering.load(Ordering::Relaxed));

        assert_eq!(reading.due(at(30)), []);
        assert_eq!(reading.next_due_in(at(30)), Some(EVERY));
        assert_eq!(reading.due(at(60)), []);

        answering.store(false, Ordering::Relaxed);
        assert_eq!(reading.due(at(89)), []);
        assert_eq!(reading.due(at(90)), [Wanted::Project("arkham".to_string())]);
    }
}
