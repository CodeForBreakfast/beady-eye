//! Answering one event at a time, until the user quits.
//!
//! Everything that happens to `bdi` reaches here as an `Event` on one
//! channel, and everything the loop does about one it does through `View`.
//! Those two types are the whole of what it knows: it never names a
//! terminal, a forest or a tail, and nothing that produces an event names
//! the loop.

use std::collections::BTreeSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use ratatui::crossterm::event::KeyEvent;

use crate::app::{Asked, Awaited, CameBack, Outstanding, Reading, Wanted};
use crate::clock;
use crate::model::join::BeadKey;
use crate::model::snapshot::Snapshot;
use crate::view::{Action, Typing};

use super::keys::{action, typing};

/// Everything that reaches the loop.
///
/// A `Snapshot` is large and the other three carry almost nothing, so the
/// collected one is boxed rather than widening every event to its size.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) enum Event {
    Key(KeyEvent),
    /// Text the reader pasted, all of it.
    Pasted(String),
    Resize,
    /// A collection has come back.
    Collected(Box<Snapshot>),
    /// What was standing, drawn again under a new focus. No read was asked
    /// for it, so it answers none.
    Redrawn(Box<Snapshot>),
    /// A look for what no project's news tells of has come back.
    Looked(CameBack),
    /// Something outside has asked `bdi` to stop.
    ///
    /// Its own event rather than a keystroke standing in for one: the loop
    /// answers any key at all at the search prompt as a character of the search, so a
    /// synthesised 'q' arriving there would leave `bdi` running.
    Signalled,
}

/// What the screen has on it.
///
/// The loop holds this rather than the view because it decides what a
/// keystroke means: while the prompt is up almost every key is a character
/// of the search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Showing {
    Forest,
    /// The prompt taking a bead's id, at the foot over the keys.
    ///
    /// A state of the screen rather than a flag beside one, because it is
    /// what a keystroke means that changes: while it is up almost every key
    /// is a character of an id, and the bindings the same keys carry are not
    /// reachable at all.
    Searching,
}

/// The rows on the screen and what the user has done to them.
///
/// The seam the loop steers the view across: the loop knows the actions and
/// nothing about rows, and the view knows the rows and only the names of the
/// keys it is handed.
pub(super) trait View {
    /// Show a snapshot just collected, in place of the one on the screen,
    /// reporting whether the screen has changed.
    fn collected(&mut self, snapshot: Snapshot) -> bool;

    /// Say which reads are outstanding, or that none are, reporting whether
    /// the screen has changed.
    ///
    /// The view is told when a read is asked for and told again when one
    /// comes back, so what is on the screen and what the trackers are being
    /// asked are never more than one event apart. It is told *which
    /// projects*, because each project's line says for itself whether its own
    /// rows are about to be replaced — and *when each was asked for*, because
    /// a read that has stopped getting anywhere is drawn exactly like one
    /// just asked for until something measures the wait.
    ///
    /// A sequence rather than the one in flight: a read waiting its turn is
    /// as outstanding as the one being served, and the projects it names have
    /// nothing else on the screen to say so.
    fn collecting(&mut self, awaited: &[Awaited]) -> bool;

    /// Say which projects nothing has vouched for lately, reporting whether
    /// the screen has changed.
    ///
    /// The loop knows, because it is where a read coming back and a word from
    /// something covering a project both arrive. The view is told every pass,
    /// and a project's line says it has lapsed until the loop says otherwise.
    fn lapsed(&mut self, projects: &[String]) -> bool;

    /// How long what is drawn goes on being true with nothing happening, or
    /// nothing where it stays true however long the reader leaves it.
    ///
    /// The loop asks the view rather than deciding for itself, because what
    /// goes stale is what is drawn: an age is a duration and says a different
    /// thing a second later, and a mark part way through turning is a frame
    /// behind by the time the next one is due.
    ///
    /// Measured from `drawn_at`, the instant the frame on the screen was
    /// drawn at, and not from a read of the clock: what is drawn was true
    /// then, and a deadline decided against a later instant is a deadline
    /// for a frame nobody drew. A mark that came to rest between the draw
    /// and the ask holds for nothing at all, and the frame showing it
    /// turning would stand until some unrelated event arrived.
    fn holds_for(&self, drawn_at: DateTime<Utc>) -> Option<Duration>;

    /// Take note that the reader has pressed a key before the loop works out what it means, reporting
    /// whether the screen has changed for the press alone.
    ///
    /// The loop's business rather than the view's, because the loop is where
    /// every press arrives and the view hears only the ones the mapping
    /// answers: a key bound to nothing and `?` never reach `apply`, and what the view says until the
    /// reader's next press has to go on their next press.
    fn pressed(&mut self) -> bool;

    /// Make whatever the last search step opened the reader's, so no later
    /// step shuts it.
    ///
    /// The loop's to ask for the reason `pressed` is: `?` is an act of
    /// the reader's that never reaches `apply`.
    fn keep_what_is_open(&mut self);

    /// Apply one action, reporting whether the screen has changed.
    fn apply(&mut self, action: Action) -> bool;

    /// Take one keystroke into the prompt that is up, reporting whether the screen has
    /// changed.
    ///
    /// The loop knows a prompt is up and the view holds what has been typed
    /// into it, which is the split `Showing::Bead` and the bead view already
    /// have: what a keystroke means is the loop's, and what is on the screen
    /// for it is the view's.
    fn typing(&mut self, typing: Typing) -> bool;

    /// Put text the reader pasted into the prompt that is up, reporting
    /// whether the screen has changed.
    ///
    /// All of it at once rather than a keystroke per character, because each
    /// keystroke is a search step and a paste is one thing to search for.
    fn pasted(&mut self, text: &str) -> bool;

    /// The beads the forest is focused on. The loop tells the collector
    /// whenever this changes, so a collection builds only the trees the
    /// screen draws.
    fn focused_on(&self) -> BTreeSet<BeadKey>;

    /// Draw the screen as it stands at `now`, the instant every project's age
    /// and the frame its mark is on are measured against.
    fn draw(&mut self, now: DateTime<Utc>) -> anyhow::Result<()>;
}

/// What the loop waited for and got.
enum Waited {
    Event(Event),
    /// What is drawn has stopped being true and nothing has happened: an age
    /// has moved on, or the collecting mark is due its next frame.
    Aged,
}

/// The next thing the loop answers, or nothing where there will never be
/// another.
///
/// Every wait in here is a wait on the one channel: a keystroke, a resize, a
/// project reporting a change and a collection coming back are the same kind
/// of thing to the loop. The one deadline it ever sleeps until is `holds_for`
/// — how long what is drawn goes on being true — because the screen now says
/// things that go stale on their own: an age, and a mark part way through
/// turning. Where it says neither, there is no deadline and the loop waits as
/// long as it has to.
fn wait(events: &Receiver<Event>, holds_for: Option<Duration>) -> Option<Waited> {
    let Some(holds_for) = holds_for else {
        return events.recv().ok().map(Waited::Event);
    };
    match events.recv_timeout(holds_for) {
        Ok(event) => Some(Waited::Event(event)),
        Err(RecvTimeoutError::Timeout) => Some(Waited::Aged),
        Err(RecvTimeoutError::Disconnected) => None,
    }
}

/// Read events until the user quits.
///
/// The collection already in flight is handed in rather than started here.
/// The run's first collection is asked for before the screen opens, so that
/// the first frame this draws already carries the mark saying every project
/// is being read — a forest with no rows and no mark would be a forest that
/// looks read and is not. Where that ask happens is `run`'s business, which
/// is where the order everything starts in is decided.
pub(super) fn drive(
    view: &mut dyn View,
    events: &Receiver<Event>,
    ask: &Sender<Asked>,
    mut outstanding: Outstanding,
    mut reading: Reading,
) -> anyhow::Result<()> {
    let mut showing = Showing::Forest;
    let mut drawn_at = clock::now();
    // The collector starts focused where the view does.
    let mut focus = Focus::starting(view.focused_on());
    view.draw(drawn_at)?;

    while let Some(waited) = wait(
        events,
        sleeps_for(view, &outstanding, &reading, &focus, drawn_at, clock::now()),
    ) {
        let woken = match waited {
            // Nothing has happened and a deadline is up. Where it is the
            // frame's, what is drawn is out of date, which is the whole of
            // what makes the mark turn and the ages advance: a collection
            // is dozens of round trips and reports nothing until it is done.
            // The other deadlines — a project asking for itself again, a
            // read leaving once its window is out, the band reading its pane
            // again — change nothing on the screen by themselves, and what
            // each of them does about the screen it says below.
            Waited::Aged => ran_out(view, drawn_at, clock::now()),
            Waited::Event(event) => {
                let Some(changed) = answered(
                    view,
                    &mut outstanding,
                    &mut reading,
                    &mut focus,
                    &mut showing,
                    event,
                ) else {
                    return Ok(());
                };
                changed
            }
        };

        // Whatever has fallen due, whether a deadline or an event woke us: a
        // project's own ask coming round, the read at the front leaving, and
        // the band's next read of its pane. Done in one place rather than on
        // each arm, so that the loop cannot answer an event and forget to
        // look.
        let now = clock::now();
        let told = asks_for_what_is_due(view, &mut outstanding, &mut reading, now);
        let lapsed = view.lapsed(&reading.lapsed(now));
        focus.refocused(view, ask);
        focus.looks(ask, now);
        outstanding.sends(ask, now);
        // A run reading a config file looks at it here; a run that found no
        // file to read has nothing to look at, and never will — the whole of
        // what it is working to came from the directory it was started in.

        if woken || told || lapsed {
            drawn_at = now;
            view.draw(drawn_at)?;
        }
    }

    Ok(())
}

/// Ask for whatever the projects that arm themselves are now due to ask for.
/// Whether the screen changed for it.
///
/// Through `asked_for`, the same way a message and `^R` ask, so that a poll's
/// own read is said on the screen without this having to remember to say it.
/// A further way of making a read outstanding belongs on that call for the
/// same reason: the marking is the rule's, not each caller's.
fn asks_for_what_is_due(
    view: &mut dyn View,
    outstanding: &mut Outstanding,
    reading: &mut Reading,
    now: DateTime<Utc>,
) -> bool {
    let mut told = false;
    for wanted in reading.due(now) {
        told |= asked_for(view, outstanding, wanted);
    }
    told
}

/// Whether the frame drawn at `drawn_at` has run out by `now`: the view said
/// how long it would hold, and that long has passed.
fn ran_out(view: &dyn View, drawn_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    let since_drawn = (now - drawn_at).to_std().unwrap_or_default();
    view.holds_for(drawn_at)
        .is_some_and(|held| held <= since_drawn)
}

/// How long the loop may sleep: until what is drawn stops being true, until a
/// project asks for itself or lapses, until the read at the front is due to
/// leave, until the band is due to read its pane again, until the config file
/// is due to be looked at, or until the agents are due to be looked at again —
/// whichever comes first, and nothing where none of them will.
///
/// Several deadlines where there was one, and the loop tells them apart only by
/// doing every one of its things when it wakes. What that costs is asking each
/// of them whether it is due on a wake that was one of the others'; what it
/// saves is a second way for the loop to be woken.
///
/// Two instants, because the screen's deadline is about the frame on it and
/// the other two are about now: `drawn_at` is when that frame was drawn, and
/// a loop woken by an event that drew nothing is still sleeping on the frame
/// from before. The view says how long the frame holds from then, and what
/// is slept from now is whatever of that is left.
fn sleeps_for(
    view: &dyn View,
    outstanding: &Outstanding,
    reading: &Reading,
    focus: &Focus,
    drawn_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Option<Duration> {
    let since_drawn = (now - drawn_at).to_std().unwrap_or_default();
    let holds_for = view
        .holds_for(drawn_at)
        .map(|held| held.saturating_sub(since_drawn));

    let due_in = [
        holds_for,
        outstanding.sends_in(now),
        reading.next_due_in(now),
        focus.looks_in(now),
    ]
    .into_iter()
    .flatten()
    .min();
    clock::sleeps_for(due_in)
}

/// Whether an event makes whatever the last search step opened the reader's,
/// which every key does but a search step.
///
/// `/` opens the prompt, every key at it edits the search, steps it or closes
/// it.
fn keeps_what_is_open(event: &Event, showing: Showing) -> bool {
    match event {
        Event::Key(_) if showing == Showing::Searching => false,
        Event::Key(key) => !matches!(
            action(*key),
            Some(Action::NextMatch | Action::PreviousMatch | Action::Search)
        ),
        _ => false,
    }
}

/// Answer one event, reporting whether the screen has changed — or nothing
/// where it was the event that ends the run.
fn answered(
    view: &mut dyn View,
    outstanding: &mut Outstanding,
    reading: &mut Reading,
    focus: &mut Focus,
    showing: &mut Showing,
    event: Event,
) -> Option<bool> {
    // Heard before the press is read, so a `y` pressed twice sets its line
    // on the foot after the first press has taken it off, not before.
    let pressed = matches!(event, Event::Key(_)) && view.pressed();
    if keeps_what_is_open(&event, *showing) {
        view.keep_what_is_open();
    }
    let changed = match event {
        // The prompt is up, so the keys it takes are read before the
        // bindings are: a letter is a character of an id here, and the
        // binding the same letter carries in the forest is not reachable.
        Event::Key(key) if *showing == Showing::Searching => match typing(key) {
            Some(step @ (Typing::Sought | Typing::Abandoned)) => {
                *showing = Showing::Forest;
                view.typing(step);
                true
            }
            Some(step) => view.typing(step),
            // `^C` is what a reader presses to be out of a program, and a
            // prompt that swallowed it would be the one place in `bdi` where
            // it did nothing. `q` cannot be the way out here, because an id
            // may hold one.
            None => match action(key) {
                Some(Action::Quit) => return None,
                _ => false,
            },
        },
        Event::Key(key) => match action(key) {
            Some(Action::Quit) => return None,
            Some(Action::Search) => {
                *showing = Showing::Searching;
                view.apply(Action::Search)
            }
            Some(action) => view.apply(action),
            None => false,
        },
        Event::Pasted(text) if *showing == Showing::Searching => view.pasted(&text),
        Event::Pasted(_) => false,
        Event::Resize => true,
        Event::Collected(snapshot) => {
            let read = outstanding.came_back();
            let now = clock::now();
            reading.read_unasked(&snapshot, |project| outstanding.awaits(project), now);
            reading.came_back(
                read,
                &snapshot.projects,
                &snapshot.speaks_until,
                &snapshot.failed_projects,
                now,
            );
            focus.looked(snapshot.generated_at, snapshot.agents_due_at);
            let shown = focus.is_answered() && view.collected(*snapshot);
            // Told after the rows land, and told whatever came of the
            // collection that ended: another may have been waiting behind
            // it, and where none was, a line left saying it was being
            // read would say so over rows that had already arrived.
            let told = view.collecting(outstanding.awaited());
            shown || told
        }
        Event::Redrawn(snapshot) => {
            focus.redrawn();
            focus.looked(snapshot.generated_at, snapshot.agents_due_at);
            shows_unasked(view, outstanding, reading, focus, *snapshot)
        }
        Event::Looked(CameBack::Anew(snapshot)) => {
            focus.look_came_back(snapshot.generated_at, snapshot.agents_due_at, clock::now());
            shows_unasked(view, outstanding, reading, focus, *snapshot)
        }
        Event::Looked(CameBack::AsBefore(looked)) => {
            focus.look_came_back(looked.at, looked.agents_due_at, clock::now());
            false
        }
        // The same `None` 'q' hands back, and for the same reason: it is
        // returning that drops the screen, and dropping the screen is
        // what hands the terminal back.
        Event::Signalled => return None,
    };
    Some(pressed || changed)
}

/// Show a snapshot that no read was asked for.
fn shows_unasked(
    view: &mut dyn View,
    outstanding: &Outstanding,
    reading: &mut Reading,
    focus: &Focus,
    snapshot: Snapshot,
) -> bool {
    reading.read_unasked(
        &snapshot,
        |project| outstanding.awaits(project),
        clock::now(),
    );
    focus.is_answered() && view.collected(snapshot)
}

/// How long the collector goes without looking at the agents, whatever else
/// is quiet. No project's news says that one has moved, nor that a session
/// has started, nor that the time a flag turns on has come.
const LOOKS_EVERY: TimeDelta = TimeDelta::seconds(1);

/// What the collector was last told the view is on, how many of those
/// tellings it has yet to answer with a redraw, and when it is next to look
/// at the agents.
///
/// The collector answers its asks one at a time and in order, so any
/// snapshot arriving while a telling is unanswered was drawn under a focus
/// the view has left. Shown, it would draw the trees of that focus, and
/// the view would take a bead it is now focused on for gone.
struct Focus {
    told: BTreeSet<BeadKey>,
    unanswered: usize,
    /// When the agents were last looked at, and are to be next. Nothing
    /// before the first collection, and none while a look is on its way.
    looks: Option<(DateTime<Utc>, DateTime<Utc>)>,
    is_looking: bool,
}

impl Focus {
    fn starting(told: BTreeSet<BeadKey>) -> Self {
        Focus {
            told,
            unanswered: 0,
            looks: None,
            is_looking: false,
        }
    }

    /// Tell the collector what the view is on, where that is not what it was
    /// last told. A key, or a collection that ended the focus, changes what
    /// the view is on.
    fn refocused(&mut self, view: &dyn View, ask: &Sender<Asked>) {
        let focused_on = view.focused_on();
        if focused_on != self.told && ask.send(Asked::Focused(focused_on.clone())).is_ok() {
            self.told = focused_on;
            self.unanswered += 1;
        }
    }

    /// The agents were looked at `at`, by a collection or a look, with the
    /// next listing of them due at `due` where one was kept.
    fn looked(&mut self, at: DateTime<Utc>, due: Option<DateTime<Utc>>) {
        let next = at + LOOKS_EVERY;
        self.looks = Some((at, due.map_or(next, |due| due.min(next))));
    }

    /// Have the collector look at the agents, where that is due.
    fn looks(&mut self, ask: &Sender<Asked>, now: DateTime<Utc>) {
        if self.looks_in(now) == Some(Duration::ZERO) {
            // Only a collector that has gone takes no ask, and then no look
            // is ever due again.
            let _ = ask.send(Asked::Look);
            self.is_looking = true;
        }
    }

    /// The look on its way came back at `now`, having begun `at`. One that
    /// took longer than there is between looks is not followed by another at
    /// once.
    fn look_came_back(
        &mut self,
        at: DateTime<Utc>,
        due: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) {
        self.is_looking = false;
        let is_slow = now - at >= LOOKS_EVERY;
        self.looked(if is_slow { now } else { at }, due.filter(|_| !is_slow));
    }

    /// How long until the agents are due to be looked at, or nothing where a
    /// look or a redraw on its way does it. A clock put back since the last
    /// look says nothing about how long ago that was, so one is due.
    fn looks_in(&self, now: DateTime<Utc>) -> Option<Duration> {
        let (last, next) = self
            .looks
            .filter(|_| !self.is_looking && self.is_answered())?;
        Some(match now < last {
            true => Duration::ZERO,
            false => (next - now).to_std().unwrap_or_default(),
        })
    }

    fn redrawn(&mut self) {
        self.unanswered = self.unanswered.saturating_sub(1);
    }

    /// Whether a snapshot arriving now was drawn under the focus in force.
    fn is_answered(&self) -> bool {
        self.unanswered == 0
    }
}

/// Ask for a read, and say so on the screen at the instant it was asked for
/// rather than at the instant it leaves.
///
/// The two are no longer the same moment — a read waits out its window before
/// it is sent — and it is the ask the reader is owed.
///
/// **Every way of making a read outstanding goes through here**, so that
/// saying so is the ask's own business rather than something each caller has
/// to remember.
fn asked_for(view: &mut dyn View, outstanding: &mut Outstanding, wanted: Wanted) -> bool {
    outstanding.ask(wanted, clock::now()) && view.collecting(outstanding.awaited())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    pub(in crate::tui) use crate::app::fixtures::at_once;
    use crate::app::fixtures::{read, reads, A_LONG_WINDOW};
    use crate::app::Armed;
    use crate::app::Looked;
    use crate::model::join::BeadKey;

    use crate::tui::fixtures::{a_snapshot, arkham, ferry, reading, A_MOMENT, PATIENCE};
    use crate::tui::keys::tests::{control, key};
    use crate::tui::wire::collector;
    use crate::view::{phrase, Edit, Motion};
    use chrono::TimeDelta;
    use ratatui::crossterm::event::KeyCode;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    /// Remembers what it was told, in the order it was told it.
    #[derive(Default)]
    struct Recorder {
        applied: Vec<Action>,
        typed: Vec<Typing>,
        pasted: Vec<String>,
        /// Whether a collection changes nothing the view draws.
        collections_find_nothing_moved: bool,
        collected: usize,
        /// What the view says its forest is focused on.
        focused_on: BTreeSet<BeadKey>,
        /// What the view was told is outstanding, each time it was told.
        awaited: Vec<Vec<Awaited>>,
        /// Which projects the view was told had lapsed, each time.
        lapsed: Vec<Vec<String>>,
        /// The instant each frame was drawn at.
        drawn_at: Vec<DateTime<Utc>>,
        /// The instant each deadline was measured from, in the order the
        /// loop asked for one.
        measured_at: RefCell<Vec<DateTime<Utc>>>,
        /// What a press reports back, for the tests about a screen that
        /// changes for the press alone.
        pressing_changes: bool,
        /// How many things the view had been asked to do when each press was
        /// heard, in the order they were heard.
        pressed_after: Vec<usize>,
        /// How many times the loop made what a search step opened the
        /// reader's.
        kept: usize,
        /// The instant of each pass of the loop. The loop says which
        /// projects have lapsed once a pass whether or not any has, so that
        /// is where the view sees a pass go by.
        went_round_at: Vec<DateTime<Utc>>,
        /// Sent the instant of every pass, where a test drives the loop by
        /// what it does rather than for a window of wall clock. A pass after
        /// the test has stopped watching has nobody left to tell, which is
        /// not a failure.
        went_round: Option<Sender<DateTime<Utc>>>,
    }

    impl Recorder {
        /// How many frames the loop drew.
        fn drawn(&self) -> usize {
            self.drawn_at.len()
        }

        /// Which projects the view was told about, in the order it was told,
        /// with the instants left out. Most of these tests are about which
        /// collections the loop starts and in what order; the ones about the
        /// stamps read `awaited` itself.
        fn collecting(&self) -> Vec<Vec<Wanted>> {
            self.awaited
                .iter()
                .map(|told| told.iter().map(|it| it.wanted.clone()).collect())
                .collect()
        }

        /// When each read the view was told about was asked for, in the order
        /// it was told, flattened: the tests that read this are about how one
        /// stamp compares with another rather than about which telling each
        /// came in.
        fn asked_at(&self) -> Vec<chrono::DateTime<Utc>> {
            self.awaited
                .iter()
                .flat_map(|told| told.iter().map(|it| it.asked_at))
                .collect()
        }
    }

    impl View for Recorder {
        fn collected(&mut self, _snapshot: Snapshot) -> bool {
            self.collected += 1;
            !self.collections_find_nothing_moved
        }

        fn collecting(&mut self, awaited: &[Awaited]) -> bool {
            self.awaited.push(awaited.to_vec());
            true
        }

        /// Changed only when it is, as `Shown` says: the loop tells the view
        /// every pass, and a view that redrew for each telling would make
        /// every loop test here count frames nobody asked for.
        fn lapsed(&mut self, projects: &[String]) -> bool {
            let now = Utc::now();
            self.went_round_at.push(now);
            if let Some(went_round) = &self.went_round {
                let _ = went_round.send(now);
            }
            let changed = self
                .lapsed
                .last()
                .map_or(!projects.is_empty(), |told| told != projects);
            self.lapsed.push(projects.to_vec());
            changed
        }

        /// The same rule `Shown` keeps, so a loop test is asking the loop
        /// what it asks a real screen: a read outstanding is a frame away
        /// from being out of date, and this view has no ages on it.
        fn holds_for(&self, drawn_at: DateTime<Utc>) -> Option<Duration> {
            self.measured_at.borrow_mut().push(drawn_at);
            let told = self.awaited.last()?;
            (!told.is_empty()).then_some(phrase::FRAME)
        }

        fn pressed(&mut self) -> bool {
            self.pressed_after.push(self.applied.len());
            self.pressing_changes
        }

        fn keep_what_is_open(&mut self) {
            self.kept += 1;
        }

        /// Shift+F focuses the forest on one bead, and puts it back where it
        /// was focused, as the forest does.
        fn apply(&mut self, action: Action) -> bool {
            self.applied.push(action);
            if action == Action::FocusForest && self.focused_on.is_empty() {
                self.focused_on.insert(a_focused_bead());
            } else if action == Action::FocusForest {
                self.focused_on.clear();
            }
            true
        }

        /// What the prompt holds is `Shown`'s, so a loop test asks the loop
        /// only which keystrokes reached it and in what order.
        fn typing(&mut self, typing: Typing) -> bool {
            self.typed.push(typing);
            true
        }

        fn pasted(&mut self, text: &str) -> bool {
            self.pasted.push(text.to_string());
            true
        }

        fn focused_on(&self) -> BTreeSet<BeadKey> {
            self.focused_on.clone()
        }

        fn draw(&mut self, now: DateTime<Utc>) -> anyhow::Result<()> {
            self.drawn_at.push(now);
            Ok(())
        }
    }

    /// The projects that ask for themselves, where the test is not about
    /// them. Nothing is armed at the start of a run either — the first read
    /// arms every project when it comes back.
    pub(in crate::tui) fn nothing_armed() -> Vec<Armed> {
        Vec::new()
    }

    /// What the run reads, where only the polling half is the test's subject.
    pub(in crate::tui) fn a_run_reading(polling: Vec<Armed>) -> Reading {
        Reading::of(polling)
    }

    pub(in crate::tui) fn waiting(events: Vec<Event>) -> Receiver<Event> {
        let (to, from) = mpsc::channel();
        for event in events {
            to.send(event)
                .expect("the loop's end of the channel is open");
        }
        from
    }

    /// A run of keystrokes, in the order the reader pressed them.
    fn pressing<const N: usize>(keys: [KeyEvent; N]) -> Receiver<Event> {
        waiting(keys.into_iter().map(Event::Key).collect())
    }

    /// Everything the loop will see, on a channel held open until the loop
    /// has gone round `passes` times and closed then.
    ///
    /// The counterpart to `waiting` for the tests about what the loop does
    /// when nothing is happening: a list that ran out would close the channel
    /// and end the run before the first deadline was up. What holds it open
    /// is the loop saying it has gone round, so how many passes it gets is
    /// the test's to decide. A window of wall clock instead asks the machine
    /// how much work fits in one, and a machine with several of these running
    /// at once has answered "one pass in a hundred milliseconds" — which
    /// fails a test wanting more, with nothing wrong with the loop.
    ///
    /// `A_MOMENT` bounds a loop that has stopped going round at all, so that
    /// one fails on the count the test asserts rather than hanging the suite.
    /// There is nothing to join: the thread's last act is the drop that ends
    /// the run.
    fn going_round(view: &mut Recorder, passes: usize, first: Vec<Event>) -> Receiver<Event> {
        let (to, from) = mpsc::channel();
        for event in first {
            to.send(event)
                .expect("the loop's end of the channel is open");
        }
        let (went_round, rounds) = mpsc::channel();
        view.went_round = Some(went_round);
        thread::spawn(move || {
            for _ in 0..passes {
                if rounds.recv_timeout(A_MOMENT).is_err() {
                    break;
                }
            }
            drop(to);
        });
        from
    }

    #[test]
    fn a_keypress_reaches_the_view_as_the_action_it_is_bound_to() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Char('j')),
            key(KeyCode::Char(' ')),
            key(KeyCode::Char('q')),
            key(KeyCode::Char('k')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            view.applied,
            [Action::Move(Motion::NextRow), Action::ToggleFold],
            "q ends the loop, so nothing after it is applied"
        );
    }

    /// At the prompt every key is a character of an id. `a` would toggle the filter and `j` would move the selection on
    /// the forest, and inside the prompt neither reaches the forest at all.
    #[test]
    fn while_the_prompt_is_up_a_key_is_a_character_of_an_id_and_not_its_binding() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Char('/')),
            key(KeyCode::Char('a')),
            key(KeyCode::Char('j')),
            key(KeyCode::Enter),
            key(KeyCode::Char('q')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            view.typed,
            [
                Typing::Edit(Edit::Character('a')),
                Typing::Edit(Edit::Character('j')),
                Typing::Sought
            ]
        );
        assert_eq!(
            view.applied,
            [Action::Search],
            "a key typed into the prompt reached the forest"
        );
    }

    /// Esc leaves the prompt, and it is the way out that confirms nothing:
    /// the loop hands the view `Abandoned` rather than `Sought`, so what was
    /// typed is dropped and the forest goes back to where the reader left it.
    #[test]
    fn esc_leaves_the_prompt_without_asking_for_what_was_typed() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Char('/')),
            key(KeyCode::Char('x')),
            key(KeyCode::Esc),
            key(KeyCode::Char('q')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            view.typed,
            [Typing::Edit(Edit::Character('x')), Typing::Abandoned],
            "Esc asked for the id it was leaving behind"
        );
    }

    /// `^G` and `^T` step through the matches while the prompt is up, and
    /// leave it up. They are search steps, so they keep nothing open.
    #[test]
    fn control_g_and_control_t_step_through_the_matches_from_the_prompt() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Char('/'))),
            Event::Key(key(KeyCode::Char('x'))),
            Event::Key(control('g')),
            Event::Key(control('t')),
            Event::Key(key(KeyCode::Enter)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            view.typed,
            [
                Typing::Edit(Edit::Character('x')),
                Typing::NextMatch,
                Typing::PreviousMatch,
                Typing::Sought
            ]
        );
        assert_eq!(view.applied, [Action::Search]);
        assert_eq!(view.kept, 0);
    }

    /// `q` is a character of an id, so the key that leaves `bdi` from every
    /// other view types a letter here. `^C` is what still leaves, because raw
    /// mode swallows it and the mapping's alias is the whole of what answers
    /// it — a reader who cannot get out of a prompt is stuck in a program.
    #[test]
    fn control_c_leaves_bdi_from_the_prompt_where_q_is_a_letter_of_the_id() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Char('/')),
            key(KeyCode::Char('q')),
            control('c'),
            key(KeyCode::Char('j')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.typed, [Typing::Edit(Edit::Character('q'))]);
    }

    /// A paste reaches the prompt as one step carrying the whole of it, so
    /// the prompt searches once for the whole id rather than once for each
    /// character of it.
    #[test]
    fn a_paste_reaches_the_prompt_whole() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Char('/'))),
            Event::Pasted("dun-0tp.7".to_string()),
            Event::Key(key(KeyCode::Enter)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.pasted, ["dun-0tp.7"]);
        assert_eq!(view.typed, [Typing::Sought]);
    }

    /// Away from the prompt a paste is not a run of keystrokes: the `q` in
    /// this one would have ended the run, and the `j` after it would never
    /// have moved the selection.
    #[test]
    fn a_paste_away_from_the_prompt_presses_nothing() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Pasted("q".to_string()),
            Event::Key(key(KeyCode::Char('j'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert!(view.pasted.is_empty());
        assert_eq!(view.applied, [Action::Move(Motion::NextRow)]);
    }

    /// What is outstanding, gathering for `window` before anything leaves.
    fn gathering(window: TimeDelta) -> Outstanding {
        Outstanding::waiting(PATIENCE, window)
    }

    /// The property the debounce must not cost: the screen says a read is
    /// coming at the instant it was asked for, not at the instant it goes.
    ///
    /// `^R` did nothing a reader could see once already — the bead two tests
    /// up — and a window is exactly the thing that would do it again. The two
    /// halves are asserted together on purpose: `view.collecting` alone
    /// passes under any window at all, because the marking path never
    /// observes the send, so it discriminates nothing on its own.
    #[test]
    fn a_read_is_said_on_the_screen_before_its_window_lets_it_go() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            gathering(A_LONG_WINDOW),
            a_run_reading(vec![overdue(arkham())]),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()]],
            "the mark belongs to the ask"
        );
        assert!(
            asked.try_iter().next().is_none(),
            "and the read had not gone: marked before sent, not after"
        );
    }

    /// CameBack or not is the view's to say of a collection, as it is of a key.
    #[test]
    fn a_collection_is_drawn_where_the_view_says_it_changed_the_screen() {
        let drawn_for = |view: Recorder, events: Vec<Event>| {
            let mut view = view;
            let (ask, _asked) = mpsc::channel();
            drive(
                &mut view,
                &waiting(events),
                &ask,
                at_once(),
                a_run_reading(nothing_armed()),
            )
            .expect("the loop runs");
            view.drawn()
        };
        let redrawn = || Event::Redrawn(Box::new(a_snapshot()));
        let nothing_moved = Recorder {
            collections_find_nothing_moved: true,
            ..Recorder::default()
        };

        assert_eq!(drawn_for(Recorder::default(), vec![redrawn()]), 2);
        assert_eq!(drawn_for(nothing_moved, vec![redrawn()]), 1);
    }

    /// The loop sleeps until the first of three deadlines, and a screen that
    /// nothing can stale with no read waiting and nothing armed does not sleep
    /// at all — it waits on the channel until something happens.
    ///
    /// Asserted rather than left to the loop, because a deadline of nothing at
    /// all turns the loop into a spin: it wakes, finds nothing due, redraws and
    /// waits nothing again. That costs a processor and produces no test
    /// failure, only a slow suite.
    #[test]
    fn a_loop_with_nothing_due_sleeps_until_something_happens() {
        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &at_once(),
                &a_run_reading(nothing_armed()),
                &Focus::starting(BTreeSet::new()),
                Utc::now(),
                Utc::now()
            ),
            None
        );
    }

    #[test]
    fn the_loop_sleeps_until_the_soonest_of_what_it_is_waiting_for() {
        let now = Utc::now();
        let mut outstanding = gathering(A_LONG_WINDOW);
        outstanding.ask(arkham(), now);
        let mut sooner = Armed::polling("ferry".to_string(), Some(AN_INTERVAL));
        sooner.came_back(&ferry(), now, None);

        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &outstanding,
                &a_run_reading(vec![sooner]),
                &Focus::starting(BTreeSet::new()),
                now,
                now
            ),
            Some(AN_INTERVAL),
            "the poll comes round long before the window is out"
        );
        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &outstanding,
                &a_run_reading(nothing_armed()),
                &Focus::starting(BTreeSet::new()),
                now,
                now
            ),
            A_LONG_WINDOW.to_std().ok(),
            "and with nothing armed, the window is what is left to wait for"
        );
    }

    /// How long the loop sleeps at `now` with nothing to wait for but the
    /// agents.
    fn sleeps_for_the_agents(focus: &Focus, now: DateTime<Utc>) -> Option<Duration> {
        sleeps_for(
            &Recorder::default(),
            &at_once(),
            &a_run_reading(nothing_armed()),
            focus,
            now,
            now,
        )
    }

    /// The agents are looked at once a second whether or not any project has
    /// news, and sooner where a listing kept from before falls due sooner.
    #[test]
    fn the_loop_sleeps_until_the_agents_are_due_to_be_looked_at_again() {
        let now = Utc::now();
        let sleeps = |due: Option<TimeDelta>| {
            let mut focus = Focus::starting(BTreeSet::new());
            focus.looked(now, due.map(|due| now + due));
            sleeps_for_the_agents(&focus, now)
        };

        assert_eq!(sleeps(None), Some(Duration::from_secs(1)));
        assert_eq!(
            sleeps(Some(TimeDelta::seconds(10))),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            sleeps(Some(TimeDelta::milliseconds(300))),
            Some(Duration::from_millis(300))
        );
    }

    /// Before anything is drawn there is nothing for a look to find moved.
    #[test]
    fn the_loop_waits_for_the_first_collection_before_it_looks() {
        let now = Utc::now();

        assert_eq!(
            sleeps_for_the_agents(&Focus::starting(BTreeSet::new()), now),
            None
        );
    }

    /// Whatever is on its way looks at the agents, so the loop sleeps until
    /// it is back rather than ask again at once.
    #[test]
    fn a_look_or_a_redraw_on_its_way_leaves_no_look_due() {
        let now = Utc::now();
        let (ask, _asked) = mpsc::channel();
        let overdue = || {
            let mut focus = Focus::starting(BTreeSet::new());
            focus.looked(now - TimeDelta::seconds(5), None);
            focus
        };

        let mut looking = overdue();
        looking.looks(&ask, now);
        assert_eq!(sleeps_for_the_agents(&looking, now), None);

        let mut redrawing = overdue();
        let refocused = Recorder {
            focused_on: on_the_focused_bead(),
            ..Recorder::default()
        };
        redrawing.refocused(&refocused, &ask);
        assert_eq!(sleeps_for_the_agents(&redrawing, now), None);
        redrawing.redrawn();
        assert_eq!(sleeps_for_the_agents(&redrawing, now), Some(Duration::ZERO));
    }

    /// A look made to wait on a session that will not answer takes as long as
    /// it takes, and the next leaves the same gap after it.
    #[test]
    fn a_slow_look_is_not_followed_by_another_at_once() {
        let now = Utc::now();
        let sleeps_after = |took: TimeDelta| {
            let mut focus = Focus::starting(BTreeSet::new());
            focus.look_came_back(now - took, Some(now - took + TimeDelta::seconds(2)), now);
            sleeps_for_the_agents(&focus, now)
        };

        assert_eq!(
            sleeps_after(TimeDelta::milliseconds(300)),
            Some(Duration::from_millis(700))
        );
        assert_eq!(
            sleeps_after(TimeDelta::seconds(5)),
            Some(Duration::from_secs(1))
        );
    }

    /// A clock put back says nothing about how long ago the last look was, so
    /// the next does not wait for the clock to come round again.
    #[test]
    fn a_clock_put_back_has_the_agents_looked_at() {
        let now = Utc::now();
        let mut focus = Focus::starting(BTreeSet::new());
        focus.looked(now, Some(now + TimeDelta::seconds(10)));

        assert_eq!(
            sleeps_for_the_agents(&focus, now - TimeDelta::hours(1)),
            Some(Duration::ZERO)
        );
    }

    fn a_focused_bead() -> BeadKey {
        BeadKey {
            project: "arkham".to_string(),
            id: "ark-1".to_string(),
        }
    }

    fn on_the_focused_bead() -> BTreeSet<BeadKey> {
        BTreeSet::from([a_focused_bead()])
    }

    /// The collector is told the beads the forest is focused on each time
    /// they change, and only then. What it draws again for them answers no
    /// read, so nothing outstanding is said to have come back.
    #[test]
    fn the_collector_is_told_when_the_focus_changes_and_its_redraw_answers_no_read() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Char('F'))),
            Event::Redrawn(Box::new(a_snapshot())),
            Event::Key(key(KeyCode::Char('j'))),
            Event::Key(key(KeyCode::Char('F'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                Asked::Focused(on_the_focused_bead()),
                Asked::Focused(BTreeSet::new())
            ]
        );
        assert_eq!(view.collected, 1, "the redraw is shown");
        assert!(
            view.awaited.is_empty(),
            "and nothing is said about the reads: {:?}",
            view.awaited
        );
    }

    /// The asks that reach a collector answering none of them, from the
    /// events handed to a loop that is stopped once nothing is asked for
    /// `quiet`, each with when it came.
    fn asked_once_left_alone(events: Vec<Event>, quiet: Duration) -> Vec<(Asked, DateTime<Utc>)> {
        let (to, from) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        for event in events {
            to.send(event).expect("the loop's end is open");
        }
        let hearing = thread::spawn(move || {
            let mut heard = Vec::new();
            while let Ok(ask) = asked.recv_timeout(quiet) {
                heard.push((ask, Utc::now()));
            }
            let _ = to.send(Event::Signalled);
            heard
        });

        drive(
            &mut Recorder::default(),
            &from,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");
        hearing.join().expect("the asks are heard")
    }

    /// With no project reporting and none polling, the agents are looked at
    /// again when a listing kept from before falls due, and once.
    #[test]
    fn the_agents_are_looked_at_when_they_fall_due_whatever_else_is_quiet() {
        let due = Utc::now() + TimeDelta::milliseconds(50);
        let kept = Snapshot {
            agents_due_at: Some(due),
            ..a_snapshot()
        };

        let asked = asked_once_left_alone(
            vec![Event::Collected(Box::new(kept))],
            Duration::from_millis(500),
        );

        let [(ask, at)] = &asked[..] else {
            panic!("asked for one look: {asked:?}");
        };
        assert_eq!(*ask, Asked::Look);
        assert!(*at >= due);
    }

    /// A collection that listed every session says no time for the next, and
    /// the look a second later finds when that is.
    #[test]
    fn a_collection_that_listed_every_session_is_looked_past_within_a_second() {
        let listed = a_snapshot();
        let at = listed.generated_at;
        assert_eq!(listed.agents_due_at, None);

        let asked = asked_once_left_alone(
            vec![Event::Collected(Box::new(listed))],
            Duration::from_millis(1_500),
        );

        let [(ask, asked_at)] = &asked[..] else {
            panic!("asked for one look: {asked:?}");
        };
        assert_eq!(*ask, Asked::Look);
        assert!(
            *asked_at - at >= TimeDelta::seconds(1),
            "{}",
            *asked_at - at
        );
    }

    /// However long nothing else is heard, each look that comes back finding
    /// nothing moved is followed by another, and none starts a read.
    #[test]
    fn the_agents_are_looked_at_again_and_again_with_nothing_else_heard() {
        let (to, from) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        let first = Snapshot {
            generated_at: Utc::now() - TimeDelta::seconds(1),
            ..a_snapshot()
        };
        to.send(Event::Collected(Box::new(first)))
            .expect("the loop's end is open");
        let collecting = thread::spawn(move || {
            let mut heard = Vec::new();
            while heard.len() < 4 {
                heard.push(asked.recv_timeout(A_MOMENT).expect("another look"));
                let at = Utc::now();
                let _ = to.send(Event::Looked(CameBack::AsBefore(Looked {
                    at,
                    agents_due_at: Some(at + TimeDelta::milliseconds(20)),
                })));
            }
            let _ = to.send(Event::Signalled);
            heard
        });
        let mut view = Recorder::default();

        drive(
            &mut view,
            &from,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        let heard = collecting.join().expect("the asks are heard");
        assert_eq!(heard, vec![Asked::Look; 4]);
        assert_eq!(view.collected, 1, "none of them drew anything");
        assert!(view.awaited.iter().all(Vec::is_empty), "{:?}", view.awaited);
    }

    /// A look that found something moved shows it, as a redraw does, and
    /// answers no read.
    #[test]
    fn a_look_that_finds_something_moved_is_shown() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![Event::Looked(a_snapshot().into())]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.collected, 1);
        assert!(view.awaited.is_empty(), "{:?}", view.awaited);
    }

    // ---- a collection that moved nothing ---------------------------------

    /// A collection behind a look for the agents comes back saying they are
    /// still due. The look on its way lists them, so no other is asked for.
    #[test]
    fn a_collection_behind_a_look_for_the_agents_asks_for_no_other() {
        let overdue = || Snapshot {
            agents_due_at: Some(Utc::now() - TimeDelta::seconds(1)),
            ..a_snapshot()
        };

        let asked = asked_once_left_alone(
            vec![
                Event::Collected(Box::new(overdue())),
                Event::Collected(Box::new(overdue())),
            ],
            Duration::from_millis(200),
        );

        assert_eq!(asked.len(), 1, "{asked:?}");
    }

    /// A snapshot drawn under a focus the reader has since left is not
    /// shown, so it cannot say a bead the forest is now focused on has
    /// gone. Only the redraw for the focus in force is shown, and a
    /// collection landing before it still answers its read.
    #[test]
    fn a_snapshot_drawn_under_a_focus_since_left_is_not_shown() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Char('F'))),
            Event::Key(key(KeyCode::Char('F'))),
            Event::Key(key(KeyCode::Char('F'))),
            Event::Redrawn(Box::new(a_snapshot())),
            Event::Collected(Box::new(a_snapshot())),
            Event::Redrawn(Box::new(a_snapshot())),
            Event::Redrawn(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(asked.try_iter().count(), 3, "one ask for each change");
        assert_eq!(view.collected, 1, "only the last redraw is shown");
        assert_eq!(
            view.awaited.last(),
            Some(&Vec::new()),
            "the collection still said what was left outstanding"
        );
    }

    /// The view says how long its frame holds from the instant it was drawn,
    /// and the loop sleeps from now — so what it sleeps is what is left of
    /// the frame, not the whole of it again. A wake that draws nothing is
    /// where the two instants part: a key bound to nothing at 30 ms into an
    /// 80 ms frame leaves 50 ms, and one after the frame has run out leaves
    /// nothing, which is a wake rather than a full frame more of a stale
    /// screen.
    #[test]
    fn a_deadline_decided_after_the_frame_is_what_is_left_of_it() {
        let now = Utc::now();
        let mut view = Recorder::default();
        View::collecting(&mut view, &[reading(arkham(), now)]);

        let drawn_at = now - TimeDelta::milliseconds(30);
        assert_eq!(
            sleeps_for(
                &view,
                &at_once(),
                &a_run_reading(nothing_armed()),
                &Focus::starting(BTreeSet::new()),
                drawn_at,
                now
            ),
            Some(phrase::FRAME - Duration::from_millis(30)),
        );
        let drawn_at = now - TimeDelta::milliseconds(100);
        assert_eq!(
            sleeps_for(
                &view,
                &at_once(),
                &a_run_reading(nothing_armed()),
                &Focus::starting(BTreeSet::new()),
                drawn_at,
                now
            ),
            Some(Duration::ZERO),
            "the frame ran out before the loop asked, so it wakes at once"
        );
    }

    /// A project that polls every minute and last read an hour ago, so it
    /// asks for itself the first time the loop goes round.
    pub(in crate::tui) fn overdue(project: Wanted) -> Armed {
        let Wanted::Project(name) = &project else {
            panic!("one project polls, not {project:?}");
        };
        let mut overdue = Armed::polling(name.clone(), Some(Duration::from_secs(60)));
        let an_hour_ago = Utc::now() - TimeDelta::hours(1);
        overdue.came_back(&project, an_hour_ago, None);
        overdue
    }

    /// A key that asks the view for nothing, which sends the loop round once.
    pub(in crate::tui) fn going_round_once() -> Event {
        Event::Key(key(KeyCode::Char('x')))
    }

    /// A poll coming due beside an event that changed nothing still reaches
    /// the screen.
    ///
    /// The narrow case the loop's `told` exists for. A poll usually arrives as
    /// its own deadline, and the loop redraws for a deadline whatever else it
    /// finds — so the only way a due poll can go undrawn is by falling in the
    /// same pass as an event the view had nothing to say about.
    #[test]
    fn a_poll_falling_beside_a_keystroke_that_changed_nothing_still_redraws() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham())]),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()]],
            "the poll asked, and said so"
        );
        assert_eq!(
            view.drawn(),
            2,
            "the first frame, and one for the read the keystroke landed beside"
        );
    }

    /// A project that does not poll, last vouched for longer ago than it may
    /// go.
    fn lapsed_an_hour_ago() -> Armed {
        let mut lapsed = Armed::polling("arkham".to_string(), None).lapsing_after(AN_INTERVAL);
        lapsed.came_back(&arkham(), Utc::now() - TimeDelta::hours(1), None);
        lapsed
    }

    /// With no poll behind it, a project is drawn as current however old its
    /// rows are, unless the loop says so.
    #[test]
    fn a_project_nothing_vouches_for_is_said_to_have_lapsed() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![Event::Key(key(KeyCode::Char('x')))]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![lapsed_an_hour_ago()]),
        )
        .expect("the loop runs");

        assert_eq!(view.lapsed.last(), Some(&vec!["arkham".to_string()]));
        assert_eq!(
            view.drawn(),
            2,
            "the first frame, and one for the lapse the keystroke landed beside"
        );
    }

    /// A snapshot that read arkham because of what a pane names, and whose
    /// read of it stops speaking at once.
    fn arkham_read_for_a_pane() -> Snapshot {
        Snapshot {
            read_for_a_pane: BTreeSet::from(["arkham".to_string()]),
            speaks_until: BTreeMap::from([("arkham".to_string(), Utc::now())]),
            ..a_snapshot()
        }
    }

    /// The reads the loop has sent once `events` have come, with arkham and
    /// ferry polling so seldom that neither is due by then.
    fn reads_sent_after(events: Vec<Event>, outstanding: Outstanding) -> Vec<Wanted> {
        let (ask, asked) = mpsc::channel();
        let seldom = |project: &str| Armed::polling(project.to_string(), Some(AN_INTERVAL));

        drive(
            &mut Recorder::default(),
            &waiting(events),
            &ask,
            outstanding,
            a_run_reading(vec![seldom("arkham"), seldom("ferry")]),
        )
        .expect("the loop runs");

        drop(ask);
        reads(asked)
    }

    /// Whichever drawing read it, a project read because of what a pane
    /// names is due again when that read stops speaking for its tracker.
    #[test]
    fn a_project_read_for_a_pane_is_asked_for_when_that_read_stops_speaking() {
        let anything = || Event::Key(key(KeyCode::Char('x')));
        let redrawn = Event::Redrawn(Box::new(arkham_read_for_a_pane()));
        assert_eq!(
            reads_sent_after(vec![redrawn, anything()], at_once()),
            [arkham()]
        );

        let collected = Event::Collected(Box::new(arkham_read_for_a_pane()));
        assert_eq!(
            reads_sent_after(vec![anything(), collected, anything()], started()),
            [Wanted::Everything, arkham()]
        );
    }

    /// A pane can bring on a tree that is the first to need a project the
    /// scope left out, which is polled from that redraw on.
    #[test]
    fn a_project_a_redraw_was_the_first_to_need_is_polled_from_then_on() {
        let (ask, asked) = mpsc::channel();
        let drawn = Snapshot {
            projects: vec!["arkham".to_string()],
            ..a_snapshot()
        };
        let events = waiting(vec![
            Event::Redrawn(Box::new(drawn)),
            Event::Key(key(KeyCode::Char('x'))),
        ]);
        let unread = vec![Armed::polling("arkham".to_string(), Some(Duration::ZERO))];

        drive(
            &mut Recorder::default(),
            &events,
            &ask,
            at_once(),
            a_run_reading(Vec::new()).unread(unread),
        )
        .expect("the loop runs");

        drop(ask);
        assert_eq!(reads(asked), [arkham()]);
    }

    /// The read already on its way is what says when the project is due
    /// next, so one a pane brought on meanwhile asks for no other.
    #[test]
    fn a_project_read_for_a_pane_while_its_own_read_is_on_its_way_asks_for_nothing() {
        let mut reading_arkham = at_once();
        reading_arkham.ask(arkham(), Utc::now());
        let sent = reads_sent_after(
            vec![
                Event::Key(key(KeyCode::Char('x'))),
                Event::Redrawn(Box::new(arkham_read_for_a_pane())),
                Event::Key(key(KeyCode::Char('x'))),
                // An ask made meanwhile is sent once that read comes back.
                Event::Collected(Box::new(a_snapshot())),
            ],
            reading_arkham,
        );

        assert_eq!(sent, [arkham()]);
    }

    /// A read of this run's own vouches for the project once it comes back,
    /// however long ago it began.
    #[test]
    fn a_read_begun_an_hour_ago_vouches_once_it_is_back() {
        let collected = Snapshot {
            read_at: BTreeMap::from([("arkham".to_string(), Utc::now() - TimeDelta::hours(1))]),
            ..a_snapshot()
        };

        assert_eq!(lapsed_once_collected(collected), Some(Vec::new()));
    }

    fn lapsed_once_collected(collected: Snapshot) -> Option<Vec<String>> {
        lapsed_once(Event::Collected(Box::new(collected)), started())
    }

    /// What the view was last told had lapsed, once `drawn` comes back for
    /// arkham, which does not poll and lapses a minute after a vouch.
    fn lapsed_once(drawn: Event, outstanding: Outstanding) -> Option<Vec<String>> {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![drawn, Event::Key(key(KeyCode::Char('x')))]);
        let not_polling =
            Armed::polling("arkham".to_string(), None).lapsing_after(Duration::from_secs(60));

        drive(
            &mut view,
            &events,
            &ask,
            outstanding,
            a_run_reading(vec![not_polling]),
        )
        .expect("the loop runs");

        view.lapsed.last().cloned()
    }

    /// A project lapses on the clock with nothing happening, so the loop has
    /// to wake for it rather than wait for the next event to notice.
    #[test]
    fn the_loop_wakes_when_a_project_would_lapse() {
        let now = Utc::now();
        let mut lapsing = Armed::polling("arkham".to_string(), None).lapsing_after(AN_INTERVAL);
        lapsing.came_back(&arkham(), now, None);

        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &at_once(),
                &a_run_reading(vec![lapsing]),
                &Focus::starting(BTreeSet::new()),
                now,
                now
            ),
            Some(AN_INTERVAL)
        );
    }

    /// One read comes back for a project that polls, and the loop is driven
    /// until that project's own ask reaches the collector.
    fn until_arkham_asks_for_itself(view: &mut Recorder) -> Option<Wanted> {
        until_arkham_asks_after(
            view,
            a_snapshot(),
            Armed::polling("arkham".to_string(), Some(AN_INTERVAL)),
        )
    }

    /// `collected` comes back for arkham, armed as `armed`, and the loop is
    /// driven until arkham's own ask reaches the collector.
    ///
    /// The events channel is held open by a thread rather than drained from a
    /// list, because what is being waited on is the loop's own deadline: a
    /// list that ran out would close the channel and end the run before the
    /// interval was up.
    fn until_arkham_asks_after(
        view: &mut Recorder,
        collected: Snapshot,
        armed: Armed,
    ) -> Option<Wanted> {
        let (ask, asked) = mpsc::channel();
        let (send, events) = mpsc::channel();
        send.send(Event::Collected(Box::new(collected)))
            .expect("the loop's end of the channel is open");
        let holding = thread::spawn(move || {
            let asked_for = asked.recv_timeout(A_MOMENT);
            drop(send);
            asked_for
        });

        drive(view, &events, &ask, started(), a_run_reading(vec![armed])).expect("the loop runs");

        holding.join().expect("the thread ran").ok().map(read)
    }

    /// The instant a read stops speaking for its tracker reaches the loop on
    /// the snapshot, and a project that does not poll asks for itself then.
    #[test]
    fn a_project_that_does_not_poll_asks_for_itself_once_its_read_stops_speaking() {
        let mut view = Recorder::default();
        let mut collected = a_snapshot();
        collected
            .speaks_until
            .insert("arkham".to_string(), Utc::now());

        let asked_for = until_arkham_asks_after(
            &mut view,
            collected,
            Armed::polling("arkham".to_string(), None),
        );

        assert_eq!(asked_for, Some(arkham()));
    }

    /// The invariant the refresh path rests on, and neither half can see it
    /// alone: a project always has a read outstanding or an ask armed, so a
    /// project whose reads keep coming back never stops being read.
    ///
    /// Nothing but a read coming back arms one. This is the arming half; the
    /// test below it is the half that must not happen.
    #[test]
    fn a_project_asks_for_itself_again_once_its_read_comes_back() {
        let mut view = Recorder::default();

        let asked_for = until_arkham_asks_for_itself(&mut view);

        assert_eq!(
            asked_for,
            Some(arkham()),
            "the read that came back armed arkham, and its interval came round"
        );
    }

    /// And the reader is told, exactly as they are told about the
    /// first. A project that asked for itself and said
    /// nothing about it would be rows replaced
    /// under a reader with nothing to mark that they were about to be.
    #[test]
    fn a_project_that_asked_for_itself_says_so_on_the_screen() {
        let mut view = Recorder::default();

        until_arkham_asks_for_itself(&mut view);

        assert_eq!(
            view.collecting().last(),
            Some(&vec![arkham()]),
            "the poll's own read is said on the screen like any other"
        );
    }

    /// The mirror, and it is the hazard arming-from-completion deliberately
    /// keeps: a read that never comes back arms nothing, so a hung tracker
    /// goes quiet here rather than piling reads up behind itself. What says
    /// so on the screen is the unanswered mark on the read still standing.
    ///
    /// Two things hold this and only one of them is `Armed`'s, which is worth
    /// knowing before reading a pass here as proof of either. Measured by
    /// breaking each: taking the disarm out of `Armed::asks` leaves this
    /// green, because `queue` drops an ask for a project that already has one
    /// outstanding, so a free-running poll reaches the collector once
    /// whatever it does here — `a_project_whose_read_never_comes_back_asks_no_more`
    /// in `armed` is what guards the disarm. What this one guards is the
    /// loop: that arming happens on the read coming back, and that no second
    /// read is ever sent for an ask nobody answered. Emptying
    /// `Armed::came_back` fails it.
    ///
    /// The window it is about opens *after* the one ask the loop is entitled
    /// to, and the loop is held open until the window has opened rather than
    /// for a length of wall clock. The ask goes out on the pass its interval
    /// comes round, so a run that got that pass and no other satisfies the
    /// assertion below having given the loop no opportunity to misbehave —
    /// which is a pass, not a flake, and so nothing draws attention to it.
    /// What the loop is let go on instead is a pass a whole interval past
    /// that ask: arkham came due again with the ask still outstanding, and
    /// `Armed::asks` declined it.
    #[test]
    fn a_project_whose_ask_is_never_answered_asks_no_more() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let (send, events) = mpsc::channel();
        let (went_round, rounds) = mpsc::channel();
        view.went_round = Some(went_round);
        send.send(Event::Collected(Box::new(a_snapshot())))
            .expect("the loop's end of the channel is open");
        let holding = thread::spawn(move || {
            let first = asked.recv_timeout(A_MOMENT).ok();
            let comes_due_again = Utc::now() + an_interval();
            while rounds
                .recv_timeout(A_MOMENT)
                .is_ok_and(|looked_at| looked_at < comes_due_again)
            {}
            drop(send);
            (first, asked)
        });

        drive(
            &mut view,
            &events,
            &ask,
            started(),
            a_run_reading(vec![Armed::polling(
                "arkham".to_string(),
                Some(AN_INTERVAL),
            )]),
        )
        .expect("the loop runs");

        let (first, asked) = holding.join().expect("the thread ran");
        let reached_the_collector = reads(first.into_iter().chain(asked.try_iter()));
        let asked_at = *view.asked_at().first().expect("arkham asked once");
        let last_looked = *view.went_round_at.last().expect("the loop went round");
        assert!(
            last_looked - asked_at >= an_interval(),
            "the loop last looked at what was due {} after the ask, so arkham \
             never came due again while that ask stood",
            last_looked - asked_at
        );
        assert_eq!(
            reached_the_collector,
            [arkham()],
            "arkham came due again and was declined: nothing had answered it"
        );
    }

    /// `AN_INTERVAL` measured the way the loop's own instants are.
    fn an_interval() -> TimeDelta {
        TimeDelta::from_std(AN_INTERVAL).expect("a short interval")
    }

    /// Short enough that a test waiting out several is not slow, and long
    /// enough that a loop doing its work in between is not racing it.
    const AN_INTERVAL: Duration = Duration::from_millis(20);

    /// What is outstanding as a run has it when the loop starts: the first
    /// collection asked for and not yet come back. Nothing is armed until it
    /// does.
    fn started() -> Outstanding {
        let mut outstanding = at_once();
        outstanding.ask(Wanted::Everything, Utc::now());
        outstanding
    }

    /// The timer starts collections nobody pressed a key for: rows appear and
    /// statuses flip under a reader, so the screen says one is on its way.
    #[test]
    fn a_collection_nobody_asked_for_is_still_said_on_the_screen() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham())]),
        )
        .expect("the loop runs");

        assert_eq!(view.collecting(), [vec![arkham()]]);
        assert_eq!(view.drawn(), 2);
    }

    // ---- the mark on a collecting project turns ---------------------------

    /// A collection reports
    /// nothing until it is done, so nothing redraws the mark
    /// but a deadline of the loop's own.
    #[test]
    fn a_wait_gives_up_when_what_is_drawn_stops_being_true() {
        // An event well after the deadline, so a wait that kept none answers
        // with that instead of never answering at all: a loop that stopped
        // redrawing must fail here rather than hang.
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            thread::sleep(phrase::FRAME * 8);
            let _ = send.send(Event::Resize);
        });
        let began = Instant::now();

        let waited = wait(&events, Some(phrase::FRAME));

        assert!(matches!(waited, Some(Waited::Aged)));
        assert!(began.elapsed() >= phrase::FRAME, "{:?}", began.elapsed());
    }

    /// And only where something is going to go stale. A screen that says
    /// nothing time can falsify is woken by events alone: this returns the
    /// event rather than a deadline that would have come first.
    #[test]
    fn a_wait_on_a_screen_nothing_can_stale_sleeps_until_an_event() {
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            thread::sleep(phrase::FRAME * 3);
            let _ = send.send(Event::Resize);
        });

        assert!(matches!(
            wait(&events, None),
            Some(Waited::Event(Event::Resize))
        ));
    }

    /// The deadline running out is not an event: nothing has happened, so the
    /// loop draws the screen as it now is and asks the view nothing.
    #[test]
    fn a_frame_running_out_redraws_the_screen_and_nothing_else() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        // Three passes: the collection starting, the frame it drew running
        // out, and the one after it. A window of wall clock would ask instead how many frames a
        // real 320 ms buys, which is the scheduler's answer and not the
        // loop's.
        let events = going_round(&mut view, 3, vec![going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham())]),
        )
        .expect("the loop runs");

        assert!(
            view.drawn() > 2,
            "the first frame, the collection starting, and the mark turning: {}",
            view.drawn()
        );
        assert_eq!(view.collecting(), [vec![arkham()]], "no second collection");
        assert_eq!(view.applied, [], "and no action for a frame running out");
    }

    /// A request that arrived mid-collection is sent the moment the one in
    /// flight comes back, from inside `came_back` rather than from an event.
    /// A view told only about the collections an event started would say the
    /// screen was resting while a second one ran.
    #[test]
    fn the_collection_that_starts_behind_another_is_said_too() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            going_round_once(),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham()), overdue(ferry())]),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()], vec![arkham(), ferry()], vec![ferry()]],
            "the one the event asked for, then it with ferry waiting behind \
             it, then ferry alone once the first came back"
        );
        assert_eq!(view.collected, 1);
    }

    /// The bead: nothing on the collection path measures the wait, so a
    /// tracker hung for an hour is drawn as one asked half a second ago. The
    /// loop is where the ask happens, so the loop is where it is stamped.
    #[test]
    fn a_collection_is_stamped_with_the_moment_it_was_asked_for() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let before = Utc::now();
        let events = waiting(vec![going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham())]),
        )
        .expect("the loop runs");

        let asked_at = view.asked_at();
        assert_eq!(asked_at.len(), 1, "one collection was started");
        assert!(
            (before..=Utc::now()).contains(&asked_at[0]),
            "the stamp is the moment of the ask: {before} .. {} .. {}",
            asked_at[0],
            Utc::now()
        );
    }

    /// A collection coming back with nothing waiting behind it leaves the
    /// view resting. Saying otherwise would leave a mark turning on the
    /// project's line until the next refresh, over rows that had already
    /// arrived.
    ///
    /// The snapshot arriving is the end of the collection that produced it,
    /// and this is where that is said. The view is told what is in flight
    /// after every collection ends, so nothing it holds has to be unset by
    /// the arrival of rows.
    #[test]
    fn a_collection_with_nothing_behind_it_leaves_the_view_resting() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            going_round_once(),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham())]),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()], vec![]],
            "the one the event asked for, and nothing once it landed"
        );
    }

    /// A request made while a collection is running is kept
    /// rather than sent, and the project it names has to say so. Nothing else
    /// on its line can — the rows under it are the last collection's and look
    /// exactly as they did, so a line that waited for the request to be sent
    /// would draw a resting mark over rows nothing is on its way to replace,
    /// for as long as the collection in front of it takes.
    #[test]
    fn a_request_waiting_its_turn_is_said_beside_the_one_in_flight() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham()), overdue(ferry())]),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()], vec![arkham(), ferry()]],
            "the one in flight, then it and the one behind it"
        );
        assert_eq!(view.drawn(), 2, "and the screen changed for it");
    }

    #[test]
    fn only_one_collection_runs_at_a_time() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![going_round_once(), going_round_once()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham()), overdue(ferry())]),
        )
        .expect("the loop runs");

        assert_eq!(
            reads(asked.try_iter()),
            [arkham()],
            "the one behind it waits for the one in flight to come back"
        );
    }

    /// A project whose poll comes round while another's read is in flight is
    /// kept rather than dropped, and read once that one is back.
    #[test]
    fn a_project_due_mid_collection_is_asked_for_when_it_comes_back() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            going_round_once(),
            going_round_once(),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue(arkham()), overdue(ferry())]),
        )
        .expect("the loop runs");

        assert_eq!(reads(asked.try_iter()), [arkham(), ferry()]);
    }

    #[test]
    fn a_collection_that_takes_its_time_does_not_hold_up_the_loop() {
        let (to_the_loop, events) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();

        let collecting = to_the_loop.clone();
        let worker = thread::spawn(move || {
            collector(
                Box::new(move |_| {
                    let _ = held.recv();
                    Some(a_snapshot().into())
                }),
                &asked,
                &collecting,
            );
        });

        // The user scrolls while the first collection is outstanding.
        for event in [
            Event::Key(key(KeyCode::Char('j'))),
            Event::Key(key(KeyCode::Char('q'))),
        ] {
            to_the_loop.send(event).expect("the loop is watching");
        }

        // The outstanding collection holds the channel open, so `q` reaching
        // `Quit` is the only thing that ends this loop. A thread of its own is
        // what lets the wait for that run out, rather than run on forever.
        let (finished, ended) = mpsc::channel();
        let driving = thread::spawn(move || {
            let mut view = Recorder::default();
            let outcome = drive(
                &mut view,
                &events,
                &ask,
                started(),
                a_run_reading(nothing_armed()),
            );
            let _ = finished.send(());
            (view, outcome)
        });
        ended
            .recv_timeout(A_MOMENT)
            .expect("the loop ended on q with the collection still outstanding");
        let (view, outcome) = driving.join().expect("the loop's thread ends");
        outcome.expect("the loop runs");

        assert_eq!(view.applied, [Action::Move(Motion::NextRow)]);
        assert_eq!(view.collected, 0, "the collection is still outstanding");

        drop(release);
        worker.join().expect("the collector ends with its channels");
    }

    #[test]
    fn a_loop_whose_events_run_out_ends() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(Vec::new()),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert!(view.applied.is_empty());
    }

    /// The loop ends the way 'q' ends it, so the screen is dropped and the
    /// terminal put back. Nothing else in the loop can do that.
    ///
    /// The signal is waiting in the channel before the loop starts, which is
    /// also the case `run` produces: the signals are taken before the screen
    /// is opened, so one arriving in between is read as the loop's first
    /// event. The resize behind it is what makes a failure show — without it
    /// the channel runs dry and the loop ends whatever the arm does.
    #[test]
    fn a_signal_ends_the_loop() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Signalled, Event::Resize]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            view.drawn(),
            1,
            "the first draw and no other: the loop returned rather than \
             going on to the resize behind the signal"
        );
    }

    #[test]
    fn a_resize_redraws_and_nothing_else() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Resize]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert!(view.applied.is_empty());
        assert_eq!(asked.try_iter().count(), 0);
        assert_eq!(view.drawn(), 2, "the first draw, and the resize");
    }

    /// The screen is drawn for what changed it. A key bound to nothing
    /// changed nothing.
    #[test]
    fn a_key_bound_to_nothing_does_not_redraw() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Key(key(KeyCode::Char('z')))]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.drawn(), 1, "the first draw and no other");
    }

    /// The foot says where a search landed until their next press, and a
    /// key bound to nothing is a press. A screen that changed for the press
    /// alone is redrawn for it.
    #[test]
    fn a_key_bound_to_nothing_redraws_where_the_press_alone_changed_the_screen() {
        let mut view = Recorder {
            pressing_changes: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Key(key(KeyCode::Char('z')))]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.drawn(), 2, "the first draw and one for the press");
    }

    /// Every press reaches the view before what it means does, so an
    /// `n` pressed twice says where it landed rather than taking its own line
    /// off.
    #[test]
    fn the_view_hears_a_press_before_it_hears_what_the_press_means() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('j'))),
                Event::Key(key(KeyCode::Char('n'))),
                Event::Key(key(KeyCode::Char('z'))),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(
            view.applied,
            [Action::Move(Motion::NextRow), Action::NextMatch]
        );
        assert_eq!(
            view.pressed_after,
            [0, 1, 2],
            "a press is heard before the action it turns out to be"
        );
    }

    /// Every key the reader presses makes what a search step opened theirs, a
    /// key bound to nothing included.
    #[test]
    fn a_press_that_is_not_a_search_step_keeps_what_is_open() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('l'))),
                Event::Key(key(KeyCode::Char('z'))),
                Event::Key(key(KeyCode::Char('j'))),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.kept, 3);
    }

    /// `n`, `N` and every key at the prompt are steps or close it, and `/`
    /// opens it.
    #[test]
    fn a_search_step_keeps_nothing_open() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('n'))),
                Event::Key(key(KeyCode::Char('N'))),
                Event::Key(key(KeyCode::Char('/'))),
                Event::Key(key(KeyCode::Char('x'))),
                Event::Key(key(KeyCode::Esc)),
                Event::Key(key(KeyCode::Char('/'))),
                Event::Key(key(KeyCode::Char('x'))),
                Event::Key(key(KeyCode::Enter)),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        assert_eq!(view.kept, 0);
        assert_eq!(
            view.applied,
            [
                Action::NextMatch,
                Action::PreviousMatch,
                Action::Search,
                Action::Search
            ],
            "every key reached the loop"
        );
    }

    /// Every deadline the loop sleeps on is measured from the
    /// instant the frame on the screen was drawn at, never from a later read
    /// of the clock. A deadline decided later than the frame is a deadline
    /// for a frame nobody drew: a mark that came to rest in between holds
    /// for nothing at all, and the frame showing it turning stands until some
    /// unrelated event arrives.
    ///
    /// Across a keystroke that draws nothing as well as one that draws,
    /// because that is where a fresh read would be furthest from the frame:
    /// the loop wakes, decides a deadline, and the frame on the screen is
    /// still the one from before.
    #[test]
    fn a_deadline_is_measured_from_the_instant_the_frame_on_the_screen_was_drawn_at() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Resize, Event::Key(key(KeyCode::Char('z')))]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
        )
        .expect("the loop runs");

        let [first, second] = view.drawn_at[..] else {
            panic!(
                "the first frame and one for the resize: {:?}",
                view.drawn_at
            );
        };
        assert_eq!(
            *view.measured_at.borrow(),
            [first, second, second],
            "one deadline after each frame, and one after the key that drew nothing"
        );
    }
}
