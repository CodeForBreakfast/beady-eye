//! Answering one event at a time, until the user quits.
//!
//! Everything that happens to `bdi` reaches here as an `Event` on one
//! channel, and everything the loop does about one it does through `View`.
//! Those two types are the whole of what it knows: it never names a
//! terminal, a forest or a tail, and nothing that produces an event names
//! the loop.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use ratatui::crossterm::event::KeyEvent;

use crate::app::{
    reads_under, Arming, Asked, Awaited, CameBack, Focused, Looked, Outstanding, Reading, Reload,
    Reloaded, Wanted,
};
use crate::clock;
use crate::collect::changes::Heard;
use crate::collect::comments::Commented;
use crate::collect::panes::Answer;
use crate::collect::picture::Fetched;
use crate::collect::watched::FromTheWatcher;
use crate::collect::writes::Wrote;
use crate::model::snapshot::Snapshot;
use crate::view::{phrase, Action, Motion, Notch, Said, Typing};

use super::keys::{action, typing};

/// Everything that reaches the loop.
///
/// A `Snapshot` is large and the other three carry almost nothing, so the
/// collected one is boxed rather than widening every event to its size.
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) enum Event {
    Key(KeyEvent),
    /// A left click, on the column and the row of the screen it landed on.
    Clicked {
        column: u16,
        row: u16,
    },
    /// A wheel notch, and which way it turned.
    Scrolled(Notch),
    /// Text the reader pasted, all of it.
    Pasted(String),
    Resize,
    /// Work has moved on, and what has to be read to see it.
    Changed(Wanted),
    /// The inbound channel has stopped taking connections, and why, or
    /// nothing where it takes them again.
    Taking(Option<String>),
    /// Something outside says it covers this project and nothing in it has
    /// moved, so there is nothing to read.
    Covered(String),
    /// The watcher has answered for this project again and nothing in it has
    /// moved, as of when it says, or as of now where it says nothing.
    Vouched {
        project: String,
        as_of: Option<DateTime<Utc>>,
    },
    /// A collection has come back.
    Collected(Box<Snapshot>),
    /// What was standing, drawn again under a new focus. No read was asked
    /// for it, so it answers none.
    Redrawn(Box<Snapshot>),
    /// A look for what no project's news tells of has come back.
    Looked(CameBack),
    /// The provider has said what is on a pane, or would not say.
    Tailed(Answer),
    /// bd has answered a write made from the bead window.
    Wrote(Wrote),
    /// bd has answered a read of a bead's comments for the bead window.
    Commented(Commented),
    /// The terminal has answered whether it draws pictures.
    DrawsPictures(bool),
    /// The terminal has said whether it holds the picture sent it under an
    /// id.
    HoldsPicture(u32, bool),
    /// A picture the bead window asked for has been fetched, or given up on.
    Fetched(Fetched),
    /// Something outside has asked `bdi` to stop.
    ///
    /// Its own event rather than a keystroke standing in for one: the loop
    /// answers any key at all by taking the bindings window away, so a
    /// synthesised 'q' arriving while that window is up would close the
    /// window and leave `bdi` running.
    Signalled,
    /// The terminal `bdi` draws on has gone.
    TerminalGone,
}

/// Whatever a writer on the inbound channel said of a project it named.
impl From<Heard> for Event {
    fn from(heard: Heard) -> Self {
        match heard {
            Heard::Changed(project) | Heard::Written(project) => {
                Event::Changed(Wanted::Project(project))
            }
            Heard::Covered(project) => Event::Covered(project),
        }
    }
}

/// Whatever the watcher said of a project the view reads through it.
impl From<FromTheWatcher> for Event {
    fn from(said: FromTheWatcher) -> Self {
        match said {
            FromTheWatcher::Heard(heard) => Event::from(heard),
            FromTheWatcher::Vouched { project, as_of } => Event::Vouched { project, as_of },
        }
    }
}

/// Every answer the provider gives reaches the loop as one of these, which is
/// the
/// whole of what `collect::panes` knows about the loop: it is handed a
/// `Sender` and told nothing about where it goes.
impl From<Answer> for Event {
    fn from(answer: Answer) -> Self {
        Event::Tailed(answer)
    }
}

impl From<Wrote> for Event {
    fn from(wrote: Wrote) -> Self {
        Event::Wrote(wrote)
    }
}

impl From<Commented> for Event {
    fn from(commented: Commented) -> Self {
        Event::Commented(commented)
    }
}

impl From<Fetched> for Event {
    fn from(fetched: Fetched) -> Self {
        Event::Fetched(fetched)
    }
}

/// What the foot would have said of each write bd refused after the loop
/// stopped reading: a reader who quits straight after a write still hears
/// that it was not made.
pub(super) fn refused_while_leaving(events: &Receiver<Event>) -> Vec<String> {
    events
        .try_iter()
        .filter_map(|event| match event {
            Event::Wrote(Wrote {
                bead,
                write,
                refused: Some(why),
                ..
            }) => Some(phrase::said(&Said::NotWritten { bead, write, why })),
            _ => None,
        })
        .collect()
}

/// What the screen has on it.
///
/// The loop holds this rather than the view because it decides what a
/// keystroke means: while the bindings are up every keystroke means "take
/// them away", and while a bead is up a motion moves the bead rather than
/// the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Showing {
    Forest,
    Bindings,
    /// The selected bead, whole, in a window over the forest.
    Bead,
    /// The prompt taking a bead's id, at the foot over the keys.
    ///
    /// A state of the screen rather than a flag beside one, because it is
    /// what a keystroke means that changes: while it is up almost every key
    /// is a character of an id, and the bindings the same keys carry are not
    /// reachable at all.
    Searching,
    /// The bead window, with the entry taking the words of a write at the
    /// foot. Its keys are the search prompt's, for the reason that state
    /// gives.
    Writing,
}

/// What a click over the bead window came to.
///
/// Three answers where a press usually gives two, because taking the window
/// down is the loop's and what was under the pointer is the view's, and
/// neither can answer for the other.
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) enum Landed {
    /// A reference the forest can reach, and the window has gone to the bead
    /// it names.
    Followed,
    /// A Button of the bead's A2UI surface that a press reaches, which the
    /// window has pressed.
    Pressed,
    /// The page, and nothing on it to go to.
    Nothing,
    /// Off the page — the window's own border, or the band beneath it —
    /// which is how a pointer takes the window away.
    Away,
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
    /// The rows of `project` on the screen were still current as of `as_of`.
    /// Whether that changes the screen.
    fn vouched(&mut self, project: &str, as_of: DateTime<Utc>) -> bool;
    /// The agents were looked at, and nothing drawn had moved. Whether that
    /// changes the screen, which a release waiting for them to be listed
    /// does.
    fn looked(&mut self, looked: Looked) -> bool;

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

    /// Take what the provider said about a pane it was asked to read or to focus,
    /// reporting whether the screen has changed. `now` is when the answer
    /// landed, which is what the next read of that pane is timed from.
    fn tailed(&mut self, answer: Answer, now: DateTime<Utc>) -> bool;

    /// Take the terminal's answer to whether it draws pictures, reporting
    /// whether the screen has changed.
    fn draws_pictures(&mut self, draws: bool) -> bool;

    /// Take what came of fetching a picture the bead window asked for,
    /// reporting whether the screen has changed.
    fn fetched(&mut self, fetched: Fetched) -> bool;

    /// Take the terminal's word on whether it holds the picture sent it
    /// under `id`, reporting whether the screen has changed.
    fn holds_picture(&mut self, id: u32, holds: bool) -> bool;

    /// Ask the provider for the pane the band is showing again, where the band has
    /// been showing it for its interval. Nothing on the screen changes for
    /// the ask: the rows stand until the answer lands.
    ///
    /// The tail's own clock, apart from the projects': a pane is read in a
    /// few milliseconds where a tracker is read in seconds, and a band that
    /// waited for the trackers' tick would show a pane as it was half a
    /// minute ago.
    fn reread(&mut self, now: DateTime<Utc>);

    /// How long until the band is due to read its pane again, or nothing
    /// where it is not going to: the band names no pane, or a read of it is
    /// still on its way.
    fn rereads_in(&self, now: DateTime<Utc>) -> Option<Duration>;

    /// Take what a check of the config file found, reporting whether the
    /// screen has changed. `now` is when the file was looked at, which is
    /// what an interval the reader has just written is measured from.
    ///
    /// Handed the outcome rather than a verdict, for the reason `tailed` is
    /// handed the provider's answer: what the foot says about a config that
    /// will not load is the view's to decide, and the loop's part is knowing
    /// when the file was looked at.
    ///
    /// And the outcome carries the config, so what the view draws with is a
    /// read of the file in force rather than of the file the run opened on.
    /// Every setting the view owns is settled in one place from it — a
    /// setting the view learns some other way is one a reload cannot reach,
    /// which is what this hands it rather than the verdict alone.
    fn reloaded(&mut self, reloaded: Reloaded<'_>, now: DateTime<Utc>) -> bool;

    /// Take what the inbound channel says of the connections it takes, which
    /// is why it stopped or nothing where it takes them again, reporting
    /// whether the screen has changed.
    fn taking(&mut self, stopped: Option<String>) -> bool;

    /// Take note that the reader has pressed something — a key, a button, a
    /// wheel notch — before the loop works out what it means, reporting
    /// whether the screen has changed for the press alone.
    ///
    /// The loop's business rather than the view's, because the loop is where
    /// every press arrives and the view hears only the ones the mapping
    /// answers: a key bound to nothing, `?`, `^R` and the key that closes
    /// the bindings never reach `apply`, and what the view says until the
    /// reader's next press has to go on their next press.
    fn pressed(&mut self) -> bool;

    /// Make whatever the last search step opened the reader's, so no later
    /// step shuts it.
    ///
    /// The loop's to ask for the reason `pressed` is: `?`, `^R` and the key
    /// that closes the bindings are acts of the reader's that never reach
    /// `apply`.
    fn keep_what_is_open(&mut self);

    /// Apply one action, reporting whether the screen has changed.
    fn apply(&mut self, action: Action) -> bool;

    /// Take one keystroke into the prompt that is up, the search prompt or
    /// the entry taking a write's words, reporting whether the screen has
    /// changed.
    ///
    /// The loop knows a prompt is up and the view holds what has been typed
    /// into it, which is the split `Showing::Bead` and the bead view already
    /// have: what a keystroke means is the loop's, and what is on the screen
    /// for it is the view's.
    fn typing(&mut self, typing: Typing) -> bool;

    /// Take what bd answered to a write, reporting whether the screen has
    /// changed.
    fn wrote(&mut self, wrote: &Wrote) -> bool;

    /// Take what bd answered to a read of a bead's comments, reporting
    /// whether the screen has changed.
    fn commented(&mut self, commented: Commented) -> bool;

    /// Let go of the bead the window was on, once the window is down.
    fn closed_bead(&mut self);

    /// Put text the reader pasted into the prompt that is up, reporting
    /// whether the screen has changed.
    ///
    /// All of it at once rather than a keystroke per character, because each
    /// keystroke is a search step and a paste is one thing to search for.
    fn pasted(&mut self, text: &str) -> bool;

    /// Move the bead view by one motion, reporting whether the screen has
    /// changed. The selection under it does not move: the view is what the
    /// motion is about while a bead is up, and the loop is what knows one is.
    fn scroll(&mut self, motion: Motion) -> bool;

    /// Move the forest's view one notch of the wheel, reporting whether the
    /// screen has changed. The selection does not move: a notch asks for the
    /// window onto the trees and not for the row the reader is standing on.
    fn scrolled(&mut self, notch: Notch) -> bool;

    /// The same over the bead window, which has a view of its own. A notch
    /// travels the same distance in either, and further than the motion the
    /// same key would make — which is what makes this a question of its own
    /// rather than a `scroll` the loop spells with a `Motion`.
    fn scrolled_bead(&mut self, notch: Notch) -> bool;

    /// Whether the bead view is still on the bead it was opened on.
    ///
    /// A collection can move the selection off it — the bead closed and
    /// folded into a run, or left the tracker — and a view drawn from the
    /// selection would then show another bead, or nothing, under a title the
    /// reader did not open. The loop asks after every collection, and takes
    /// the view down when the answer is no.
    fn bead_still_shown(&self) -> bool;

    /// The beads the forest is focused on, and whether the bead window is on
    /// a claim it could offer to release. The loop tells the collector
    /// whenever this changes, so a collection builds only the trees the
    /// screen draws, and lists the agents each time a release rests on it.
    fn focused_on(&self) -> Focused;

    /// Press the Button or input the bead view's ring is on, or go to the
    /// bead it is on, reporting whether it did either.
    ///
    /// Nothing where the ring is on neither, or on a bead the forest draws
    /// nowhere — the loop leaves the key to mean what it meant before, which
    /// is to focus the pane.
    fn follow(&mut self) -> bool;

    /// Whether the entry is up over the bead view. A press on an input of
    /// the bead's A2UI surface that takes typing opens it, and the loop asks
    /// after a press so the keys go to it.
    fn entering(&self) -> bool;

    /// Whether a Modal is open on the bead's A2UI surface, which holds the
    /// bead view's write keys off, as the page does.
    fn holds_a_modal(&self) -> bool;

    /// Close the Modal opened last on the bead's A2UI surface, reporting
    /// whether one was open.
    fn close_a_modal(&mut self) -> bool;

    /// Go back to the bead a reference was followed from, reporting whether
    /// there was one. Nothing on the bead the view was opened on, which is
    /// where the way back leads out of the view altogether.
    fn retrace(&mut self) -> bool;

    /// Select whatever is drawn on one row of the screen, reporting whether
    /// the screen has changed.
    ///
    /// A row is a fact about the frame rather than about the forest, so this
    /// is the loop's other seam: the loop knows where the pointer was and
    /// nothing about what is drawn there.
    fn clicked(&mut self, row: u16) -> bool;

    /// Press the Button of the bead's A2UI surface drawn at one column of
    /// one row of the bead window, or go to the bead a reference drawn on
    /// that row names, reporting what the click came to.
    ///
    /// The same seam again over the window: the loop knows a bead is up and
    /// where the pointer was, and the view knows what it drew there. What
    /// the window is drawn over is not the forest's answer to that row, so
    /// this is a question of its own rather than a `clicked` the view
    /// answers differently while a window is up.
    fn clicked_bead(&mut self, column: u16, row: u16) -> Landed;

    /// Draw the screen as it stands at `now`, the instant every project's age
    /// and the frame its mark is on are measured against.
    fn draw(&mut self, showing: Showing, now: DateTime<Utc>) -> anyhow::Result<()>;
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
    arms: &Arming,
    mut reload: Option<Reload>,
) -> anyhow::Result<()> {
    let mut showing = Showing::Forest;
    let mut drawn_at = clock::now();
    // The collector starts focused where the view does.
    let mut focus = Focus::starting(view.focused_on());
    view.draw(showing, drawn_at)?;

    while let Some(waited) = wait(
        events,
        sleeps_for(
            view,
            &outstanding,
            &reading,
            &focus,
            reload.as_ref(),
            drawn_at,
            clock::now(),
        ),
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
        view.reread(now);
        // A run reading a config file looks at it here; a run that found no
        // file to read has nothing to look at, and never will — the whole of
        // what it is working to came from the directory it was started in.
        let noticed = looked_at(
            view,
            reload.as_mut(),
            &mut reading,
            arms,
            ask,
            &mut outstanding,
            now,
        );

        if woken || told || lapsed || noticed {
            drawn_at = now;
            view.draw(showing, drawn_at)?;
        }
    }

    Ok(())
}

/// Look at the config file where the run has one, and do what a config the
/// reader has written asks of the rest of the run. Whether the screen changed
/// for what the check found.
///
/// The file is read here, on the loop's own thread, and what a reload
/// produces is what goes behind the collector's seam. The two are not the
/// same cost and they are not the same wait: a check is a few kilobytes off
/// the page cache and a handful of local `git` calls, once per edit, where
/// the collector's queue is bounded only by a tracker that never answers.
/// Put the check behind that seam and a reader who breaks their config while
/// a tracker is hung is never told it will not load — which is the
/// disappearance the notice exists to prevent. So the check stays where the
/// reader's answer can be drawn on the next frame, and the collection it
/// causes goes where every other collection already goes.
///
/// Five things follow a config the reader has written: the projects that
/// poll become the ones it names, the names the inbound channel accepts
/// become those same ones, how long a read may go unanswered becomes what it
/// says, the collector is told to work to it, and every project is read under
/// it. The last two are in that order because a collection carries no config
/// with it — the collector reads under whatever it is working to when the
/// read arrives — so a read that overtook the config would draw a whole
/// screen read under the file the reader has just replaced. Nothing here
/// arranges that: the channel is in order, and the read waits out its window
/// behind the config already on it.
///
/// The first two are one write, which is what `Reading` is for. Both are
/// settled before the read is asked for, which is what lets a frame carrying
/// the new project stand as proof the new names are in force.
///
/// The patience is the loop's own share of what the view's is: every setting
/// `[tui]` names is a gap somebody waits out, and the two the *screen* waits
/// out go to the view through `reloaded` above. This one is here because a
/// read that has stopped getting anywhere is the loop's to notice.
fn looked_at(
    view: &mut dyn View,
    reload: Option<&mut Reload>,
    reading: &mut Reading,
    arms: &Arming,
    ask: &Sender<Asked>,
    outstanding: &mut Outstanding,
    now: DateTime<Utc>,
) -> bool {
    let Some(reload) = reload else {
        return view.reloaded(Reloaded::Untouched, now);
    };
    let reloaded = reload.checks(now);
    let noticed = view.reloaded(reloaded, now);
    let Reloaded::Fresh(written) = reloaded else {
        return noticed;
    };
    reads_under(written, arms, reading, outstanding);
    if ask
        .send(Asked::Reloaded(Box::new(written.clone())))
        .is_err()
    {
        return noticed;
    }
    let told = asked_for(view, outstanding, Wanted::Everything);
    told || noticed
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
/// Seven deadlines where there was one, and the loop tells them apart only by
/// doing all seven things when it wakes. What that costs is asking each of
/// the seven whether it is due on a wake that was one of the others'; what it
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
    reload: Option<&Reload>,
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
        view.rereads_in(now),
        reload.and_then(|reload| reload.checks_in(now)),
        reading.next_due_in(now),
        focus.looks_in(now),
    ]
    .into_iter()
    .flatten()
    .min();
    clock::sleeps_for(due_in)
}

/// Whether an event makes whatever the last search step opened the reader's,
/// which every key and click does but a search step.
///
/// `/` opens the prompt, every key at it edits the search, steps it or closes
/// it, and a click there leaves the prompt as Esc does. A wheel notch
/// moves no fold and no selection.
fn keeps_what_is_open(event: &Event, showing: Showing) -> bool {
    match event {
        Event::Key(_) | Event::Clicked { .. }
            if matches!(showing, Showing::Searching | Showing::Writing) =>
        {
            false
        }
        Event::Key(key) => !matches!(
            action(*key),
            Some(Action::NextMatch | Action::PreviousMatch | Action::Search)
        ),
        Event::Clicked { .. } => true,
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
    let pressed = matches!(
        event,
        Event::Key(_) | Event::Clicked { .. } | Event::Scrolled(_)
    ) && view.pressed();
    if keeps_what_is_open(&event, *showing) {
        view.keep_what_is_open();
    }
    let had_bead = matches!(*showing, Showing::Bead | Showing::Writing);
    let changed = match event {
        // Any key at all, because a reader who opened the bindings by
        // accident must not have to find the one key that closes them.
        Event::Key(_) if *showing == Showing::Bindings => {
            *showing = Showing::Forest;
            true
        }
        // The bead view is the hub: a motion moves the bead, Tab moves it on
        // to the next bead this one names, Enter goes to that bead or else
        // focuses the pane, `f` focuses it whatever the view is on, and Esc
        // closes the Modal opened last on the bead's A2UI surface, or goes
        // back — to the bead a reference was followed from where there is
        // one, and out to the forest on the bead the view was opened on.
        // `q` leaves altogether, as it does from the bindings, so the forest
        // a reader was looking at is still there to quit from — the whole way
        // back out rather than one step of it, which is what makes it worth
        // having beside Esc. A refresh lands behind the view and leaves it
        // up; the bindings go up over the forest, since the key that takes
        // them away lands there.
        Event::Key(key) if *showing == Showing::Bead => match action(key) {
            Some(Action::Back) => {
                if !view.close_a_modal() && !view.retrace() {
                    *showing = Showing::Forest;
                }
                true
            }
            Some(Action::Quit) => {
                *showing = Showing::Forest;
                true
            }
            Some(Action::Move(motion)) => view.scroll(motion),
            Some(action @ (Action::NextRelated | Action::PreviousRelated)) => view.apply(action),
            Some(Action::ShowBead) => {
                let changed = view.follow() || view.apply(Action::Focus);
                if view.entering() {
                    *showing = Showing::Writing;
                }
                changed
            }
            Some(Action::Focus) => view.apply(Action::Focus),
            Some(Action::CopyId) => view.apply(Action::CopyId),
            Some(Action::ShowBindings) => {
                *showing = Showing::Bindings;
                true
            }
            Some(Action::Refresh) => asked_for(view, outstanding, Wanted::Everything),
            // A write given words opens the entry for them, where the view
            // says the bead takes the write at all. Any other is made at once.
            // An open Modal holds every write off, as the page's does.
            Some(Action::Write(_)) if view.holds_a_modal() => false,
            Some(Action::Write(write)) => {
                let opened = view.apply(Action::Write(write));
                if opened && write.is_typed() {
                    *showing = Showing::Writing;
                }
                opened
            }
            Some(
                Action::CollapseOrParent
                | Action::ExpandOrChild
                | Action::ToggleFold
                | Action::ExpandSubtree
                | Action::CollapseSubtree
                | Action::RestoreSubtree
                | Action::ExpandForest
                | Action::CollapseForest
                | Action::RestoreDefault
                | Action::CycleSpine
                | Action::CycleSpineForest
                | Action::ToggleFilter
                | Action::ToggleReadyList
                | Action::NextView
                | Action::ToggleTail
                | Action::FocusForest
                | Action::Search
                | Action::NextMatch
                | Action::PreviousMatch,
            )
            | None => false,
        },
        // The prompt takes the keys, and it has to: the bindings screen is
        // dismissed by any key at all so that a reader who opened it by
        // accident is not trapped, and a prompt working that way could not be
        // typed into. Esc is the way out that puts the forest back as it stood
        // at `/`, and `^C` is the way out of `bdi` altogether — answered here
        // by the table, because raw mode swallows it and nothing else would.
        Event::Key(key) if *showing == Showing::Searching => match typing(key) {
            Some(step @ (Typing::Sought | Typing::Abandoned)) => {
                *showing = Showing::Forest;
                view.typing(step);
                true
            }
            Some(step) => view.typing(step),
            None => match action(key) {
                Some(Action::Quit) => return None,
                _ => false,
            },
        },
        // The entry takes the keys as the search prompt does, and Enter makes
        // the write and Esc leaves it unmade, both back to the bead window.
        // There are no matches to step through.
        Event::Key(key) if *showing == Showing::Writing => match typing(key) {
            Some(step @ (Typing::Sought | Typing::Abandoned)) => {
                *showing = Showing::Bead;
                view.typing(step);
                true
            }
            Some(Typing::NextMatch | Typing::PreviousMatch) => false,
            Some(step) => view.typing(step),
            None => match action(key) {
                Some(Action::Quit) => return None,
                _ => false,
            },
        },
        Event::Key(key) => match action(key) {
            Some(Action::Quit) => return None,
            Some(Action::ShowBindings) => {
                *showing = Showing::Bindings;
                true
            }
            // Up only where there is a bead to show: the view says whether
            // the selection is on one, and a row that is not a bead leaves
            // the forest exactly as it was.
            Some(Action::ShowBead) => {
                let opened = view.apply(Action::ShowBead);
                if opened {
                    *showing = Showing::Bead;
                }
                opened
            }
            // The same line the inbound channel's arm is, and that is
            // Graeme's ruling rather than a tidy-up: the refresh key acts
            // exactly like a notification, with no bypass and no path of its
            // own. What it does not share is which projects it names, because
            // a key nobody aimed at a project asks about all of them.
            Some(Action::Refresh) => asked_for(view, outstanding, Wanted::Everything),
            // Up over the foot, taking the keys with it until the reader
            // leaves it. What the prompt holds is the view's, so the view is
            // told the prompt has opened and the loop keeps only that it is.
            Some(Action::Search) => {
                *showing = Showing::Searching;
                view.apply(Action::Search)
            }
            // The ring is over a window that is not up, so there is nothing
            // here for it to step. Answered where the key is read rather
            // than passed down for the forest to decline, so what a key means
            // in each view is settled in the one place that knows which view
            // is up.
            Some(Action::NextRelated | Action::PreviousRelated) => false,
            // A write is made to the bead the window is showing, and no
            // window is up.
            Some(Action::Write(_)) => false,
            Some(action) => view.apply(action),
            None => false,
        },
        // Anywhere but the prompt a paste is dropped rather than read as a
        // run of keys, any of which could be a binding.
        Event::Pasted(text) if matches!(*showing, Showing::Searching | Showing::Writing) => {
            view.pasted(&text)
        }
        Event::Pasted(_) => false,
        // A click or a notch takes the bindings away and does no more,
        // for the same reason a key does: the window is over the forest,
        // so the rows under the pointer are rows nobody can see.
        Event::Clicked { .. } | Event::Scrolled(_) if *showing == Showing::Bindings => {
            *showing = Showing::Forest;
            true
        }
        // And it leaves the prompt, which is a reader looking away from what
        // they were typing. The forest goes back to how it stood at `/`, as
        // Esc puts it back: what they typed was never confirmed.
        Event::Clicked { .. } | Event::Scrolled(_) if *showing == Showing::Searching => {
            *showing = Showing::Forest;
            view.typing(Typing::Abandoned);
            true
        }
        // And it leaves the entry with the write unmade, as Esc does.
        Event::Clicked { .. } | Event::Scrolled(_) if *showing == Showing::Writing => {
            *showing = Showing::Bead;
            view.typing(Typing::Abandoned);
            true
        }
        // Over the bead view a click is answered by whatever it landed on,
        // because there the rows under the pointer are rows the reader is
        // looking at — and the references the window draws are the one thing
        // on that screen a pointer could otherwise not reach.
        Event::Clicked { column, row } if *showing == Showing::Bead => {
            match view.clicked_bead(column, row) {
                Landed::Pressed if view.entering() => {
                    *showing = Showing::Writing;
                    true
                }
                Landed::Followed | Landed::Pressed => true,
                Landed::Nothing => false,
                Landed::Away => {
                    *showing = Showing::Forest;
                    true
                }
            }
        }
        // A notch moves the bead, as it moves the forest, and by the same
        // distance: a reader turning the wheel is making one gesture and it
        // covers the same ground wherever they are looking.
        Event::Scrolled(notch) if *showing == Showing::Bead => view.scrolled_bead(notch),
        Event::Clicked { row, .. } => view.clicked(row),
        Event::Scrolled(notch) => view.scrolled(notch),
        Event::Resize => true,
        Event::Changed(wanted) => {
            reading.moved(&wanted);
            asked_for(view, outstanding, wanted)
        }
        Event::Taking(stopped) => view.taking(stopped),
        Event::Covered(covered) => {
            reading.covered(&covered, clock::now());
            false
        }
        Event::Vouched { project, as_of } => {
            let now = clock::now();
            let as_of = as_of.unwrap_or(now);
            // The rows on the screen are not the ones vouched for while the
            // redraw for a new focus is on its way, which brings the date.
            reading.vouched(&project, as_of, outstanding.awaits(&project), now)
                && focus.is_answered()
                && view.vouched(&project, as_of)
        }
        Event::Collected(snapshot) => {
            let read = outstanding.came_back();
            let now = clock::now();
            reading.read_unasked(&snapshot, |project| outstanding.awaits(project), now);
            reading.came_back(
                read,
                &snapshot.projects,
                &snapshot.speaks_until,
                &snapshot.vouched_elsewhere,
                &snapshot.failed_projects,
                now,
            );
            focus.looked(snapshot.generated_at, snapshot.agents_due_at);
            let snapshot =
                reading.as_vouched_for(*snapshot, |project| outstanding.awaits(project), now);
            let shown = focus.is_answered() && shows(view, showing, snapshot);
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
            shows_unasked(view, showing, outstanding, reading, focus, *snapshot)
        }
        Event::Looked(CameBack::Anew(snapshot)) => {
            focus.look_came_back(snapshot.generated_at, snapshot.agents_due_at, clock::now());
            shows_unasked(view, showing, outstanding, reading, focus, *snapshot)
        }
        Event::Looked(CameBack::AsBefore(looked)) => {
            focus.look_came_back(looked.at, looked.agents_due_at, clock::now());
            focus.is_answered() && view.looked(looked)
        }
        Event::Tailed(answer) => view.tailed(answer, clock::now()),
        Event::DrawsPictures(draws) => view.draws_pictures(draws),
        Event::Fetched(fetched) => view.fetched(fetched),
        Event::HoldsPicture(id, holds) => view.holds_picture(id, holds),
        // A write that landed has changed the bead, so its project is read
        // again to draw the bead as it now stands.
        Event::Wrote(wrote) => {
            let said = view.wrote(&wrote);
            let read = wrote.refused.is_none()
                && asked_for(view, outstanding, Wanted::Project(wrote.bead.project));
            said || read
        }
        Event::Commented(commented) => view.commented(commented),
        // The same `None` 'q' hands back, and for the same reason: it is
        // returning that drops the screen, and dropping the screen is
        // what hands the terminal back.
        Event::Signalled | Event::TerminalGone => return None,
    };
    if had_bead && !matches!(*showing, Showing::Bead | Showing::Writing) {
        view.closed_bead();
    }
    Some(pressed || changed)
}

/// Show a snapshot that no read was asked for.
fn shows_unasked(
    view: &mut dyn View,
    showing: &mut Showing,
    outstanding: &Outstanding,
    reading: &mut Reading,
    focus: &Focus,
    snapshot: Snapshot,
) -> bool {
    let is_awaited = |project: &str| outstanding.awaits(project);
    let now = clock::now();
    reading.read_unasked(&snapshot, is_awaited, now);
    let snapshot = reading.as_vouched_for(snapshot, is_awaited, now);
    focus.is_answered() && shows(view, showing, snapshot)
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
    told: Focused,
    unanswered: usize,
    /// When the agents were last looked at, and are to be next. Nothing
    /// before the first collection, and none while a look is on its way.
    looks: Option<(DateTime<Utc>, DateTime<Utc>)>,
    is_looking: bool,
}

impl Focus {
    fn starting(told: Focused) -> Self {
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

/// Show a snapshot in place of the one on the screen, reporting whether the
/// screen has changed.
fn shows(view: &mut dyn View, showing: &mut Showing, snapshot: Snapshot) -> bool {
    let was_showing = *showing;
    let changed = view.collected(snapshot);
    // A collection that moved the selection off the bead the view was
    // opened on takes the view down with it: drawn from the selection, it
    // would show another bead, or nothing, under a title the reader did not
    // open, and a forest that looked ordinary would go on answering keys as
    // a bead.
    if matches!(*showing, Showing::Bead | Showing::Writing) && !view.bead_still_shown() {
        if *showing == Showing::Writing {
            view.typing(Typing::Abandoned);
        }
        *showing = Showing::Forest;
    }
    // One that changed the surface an entry was typing a value for, with no
    // place in the new surface for the value, takes the entry away, and the
    // keys go back to the bead window.
    if *showing == Showing::Writing && !view.entering() {
        *showing = Showing::Bead;
    }
    changed || *showing != was_showing
}

/// Ask for a read, and say so on the screen at the instant it was asked for
/// rather than at the instant it leaves.
///
/// The two are no longer the same moment — a read waits out its window before
/// it is sent — and it is the ask the reader is owed. `^R` did nothing a
/// reader could see once already, and a mark that waited for the window would
/// be that bead again on a shorter timescale.
///
/// **Every way of making a read outstanding goes through here**, so that
/// saying so is the ask's own business rather than something each caller has
/// to remember. A message on the inbound channel, `^R`, and a project asking
/// for itself are the three; a fourth belongs on this call and not beside it.
fn asked_for(view: &mut dyn View, outstanding: &mut Outstanding, wanted: Wanted) -> bool {
    outstanding.ask(wanted, clock::now()) && view.collecting(outstanding.awaited())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    pub(in crate::tui) use crate::app::fixtures::at_once;
    use crate::app::fixtures::{read, reads, A_LONG_WINDOW};
    use crate::app::Armed;
    use crate::collect::changes::Reported;
    use crate::config::{Config, Poll};
    use crate::model::join::BeadKey;
    use crate::model::snapshot::{FailedProject, TrackerFailure};
    use crate::tui::fixtures::{a_snapshot, arkham, ferry, reading, A_MOMENT, PATIENCE};
    use crate::tui::keys::tests::{control, key};
    use crate::tui::wire::collector;
    use crate::view::{Edit, Write};
    use chrono::TimeDelta;
    use ratatui::crossterm::event::KeyCode;
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    /// A view that remembers what the loop did to it.
    #[derive(Default)]
    struct Recorder {
        applied: Vec<Action>,
        /// The motions the bead view was moved by, apart from the actions,
        /// because the whole question is which of the two a key reached.
        scrolled: Vec<Motion>,
        /// The notches each view was turned by, kept apart from the motions
        /// for the same reason: which of the two a wheel report reached is
        /// the whole question, and they are different distances.
        notched: Vec<Notch>,
        notched_bead: Vec<Notch>,
        clicked: Vec<u16>,
        /// The keystrokes the search prompt was handed, apart from the
        /// actions, because the whole question is which of the two a key
        /// reached.
        typed: Vec<Typing>,
        /// What each paste into the search prompt carried, apart from the
        /// keystrokes, because the whole question is whether a paste reached
        /// it as one.
        pasted: Vec<String>,
        /// The rows a click over the bead window asked about, apart from the
        /// forest's, because the whole question is which of the two the loop
        /// sent one to.
        clicked_bead: Vec<u16>,
        /// What the bead window says a click over it landed on. Nothing where
        /// a test has not said, which is a click that landed on the page and
        /// found nothing to go to.
        lands_on: Option<Landed>,
        /// Whether the selection is on a row with no bead to show, for the
        /// tests about Enter on one.
        not_a_bead: bool,
        /// Whether the bead view's ring is on a bead the forest can go to,
        /// for the tests about the key that follows one. Off, so a test that
        /// says nothing about references gets Enter meaning what it meant
        /// before there were any.
        on_a_reference: bool,
        /// Whether Enter, or a click over the bead window, opens the entry,
        /// as a press on an input that takes typing does.
        opens_the_entry: bool,
        /// Whether a collection takes the entry away, as one changing the
        /// surface it types a value for does where the new surface has no
        /// place for the value.
        collection_closes_the_entry: bool,
        /// Whether a reference has been followed and there is a bead to go
        /// back to, for the tests about the way back.
        somewhere_to_go_back_to: bool,
        /// How many Modals are open on the bead's A2UI surface, which Esc
        /// closes one at a time before it goes back.
        modals_open: usize,
        /// How many times the view was asked to follow a reference and to go
        /// back, in the order the loop asked, so a test can tell a key the
        /// loop swallowed from one it passed on.
        followed: usize,
        retraced: usize,
        /// Whether a collection takes the selection off the bead the view
        /// was opened on, for the tests about one landing behind the view.
        collection_moves_the_selection: bool,
        /// Whether every collection brings back what the screen already says.
        collections_find_nothing_moved: bool,
        collected: usize,
        /// The date each snapshot shown gave arkham's rows.
        arkham_read_at: Vec<Option<DateTime<Utc>>>,
        /// Each project the view was told is still current, and as of when.
        vouched: Vec<(String, DateTime<Utc>)>,
        /// What each look that drew nothing told the view.
        looked: Vec<Looked>,
        /// The beads the forest is focused on, which a test sets between
        /// events as a key or a collection would.
        focused_on: Focused,
        /// What the view was told is outstanding, in the order it was told.
        /// What and not how many: a project line answers for its own rows, so
        /// a test that only counted could not tell a refresh of one project
        /// from a refresh of the lot.
        awaited: Vec<Vec<Awaited>>,
        /// Which projects the view was told had lapsed, in the order it was
        /// told.
        lapsed: Vec<Vec<String>>,
        /// The instant each frame was drawn at, in the order they were drawn.
        drawn_at: Vec<DateTime<Utc>>,
        /// The instant each deadline was asked to be measured from, in the
        /// order the loop asked.
        measured_at: RefCell<Vec<DateTime<Utc>>>,
        showing: Vec<Showing>,
        /// What a click reports back, for the tests about a click that lands
        /// on no row.
        nothing_under_the_pointer: bool,
        /// What a press reports back, for the tests about a screen that
        /// changes for the press alone.
        pressing_changes: bool,
        /// How many things the view had been asked to do when each press was
        /// heard, in the order they were heard: the order the view hears
        /// things in is the whole of what these record. Every kind of doing
        /// is counted, because a click and a notch are presses that reach no
        /// action at all.
        pressed_after: Vec<usize>,
        /// How many times the loop made what a search step opened the
        /// reader's.
        kept: usize,
        /// How long this view says it is from reading its pane again, for
        /// the tests about the band's own clock. Nothing, as a band with no
        /// pane says.
        rereads_in: Option<Duration>,
        /// The instant of each time the loop asked the band to read its pane
        /// again, in the order it asked.
        ///
        /// Also the instant the loop looked at everything else that had
        /// fallen due, and the only record a test has of one: the loop takes
        /// the clock once a pass and hands that same instant to the projects'
        /// asks, to the read at the front and to the band. So a test asking
        /// when the armed projects were last consulted reads this.
        reread_at: Vec<DateTime<Utc>>,
        /// Sent the instant of every pass of the loop, where a test drives
        /// the loop by what it does rather than for a window of wall clock.
        /// The loop asks the band to read its pane once a pass whether or not
        /// one is due, so this is where the view sees a pass go by. A pass
        /// after the test has stopped watching has nobody left to tell,
        /// which is not a failure.
        ///
        /// The instant and not a bare tick, because a test can want a pass at
        /// a particular time rather than an nth pass: a project's poll comes
        /// round on the clock, so the pass that proves it was declined is the
        /// first one past its interval however many came before.
        went_round: Option<Sender<DateTime<Utc>>>,
        /// What bd answered to each write, in the order the loop handed them
        /// on.
        wrote: Vec<Wrote>,
        /// Whether the bead the window is on refuses a write, as a release
        /// on a bead with no orphaned claim does.
        refuses_writes: bool,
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
        fn collected(&mut self, snapshot: Snapshot) -> bool {
            self.collected += 1;
            self.arkham_read_at
                .push(snapshot.read_at.get("arkham").copied());
            !self.collections_find_nothing_moved
        }

        fn vouched(&mut self, project: &str, as_of: DateTime<Utc>) -> bool {
            self.vouched.push((project.to_string(), as_of));
            true
        }

        fn looked(&mut self, looked: Looked) -> bool {
            self.looked.push(looked);
            false
        }

        fn collecting(&mut self, awaited: &[Awaited]) -> bool {
            self.awaited.push(awaited.to_vec());
            true
        }

        /// Changed only when it is, as `Shown` says: the loop tells the view
        /// every pass, and a view that redrew for each telling would make
        /// every loop test here count frames nobody asked for.
        fn lapsed(&mut self, projects: &[String]) -> bool {
            let changed = self
                .lapsed
                .last()
                .map_or(!projects.is_empty(), |told| told != projects);
            self.lapsed.push(projects.to_vec());
            changed
        }

        /// Nothing on this view says anything about a config, and no test
        /// here hands the loop a file to look at. What a check does to the
        /// foot is `Shown`'s, where a test can read the row it lands on.
        fn reloaded(&mut self, _reloaded: Reloaded<'_>, _now: DateTime<Utc>) -> bool {
            false
        }

        /// What the channel's word does to the foot is `Shown`'s too.
        fn taking(&mut self, _stopped: Option<String>) -> bool {
            false
        }

        /// The same rule `Shown` keeps, so a loop test is asking the loop
        /// what it asks a real screen: a read outstanding is a frame away
        /// from being out of date, and this view has no ages on it.
        fn holds_for(&self, drawn_at: DateTime<Utc>) -> Option<Duration> {
            self.measured_at.borrow_mut().push(drawn_at);
            let told = self.awaited.last()?;
            (!told.is_empty()).then_some(phrase::FRAME)
        }

        fn tailed(&mut self, _answer: Answer, _now: DateTime<Utc>) -> bool {
            true
        }

        fn draws_pictures(&mut self, _draws: bool) -> bool {
            false
        }

        fn fetched(&mut self, _fetched: Fetched) -> bool {
            false
        }

        fn holds_picture(&mut self, _id: u32, _holds: bool) -> bool {
            false
        }

        fn reread(&mut self, now: DateTime<Utc>) {
            self.reread_at.push(now);
            if let Some(went_round) = &self.went_round {
                let _ = went_round.send(now);
            }
        }

        fn rereads_in(&self, _now: DateTime<Utc>) -> Option<Duration> {
            self.rereads_in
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

        fn wrote(&mut self, wrote: &Wrote) -> bool {
            self.wrote.push(wrote.clone());
            true
        }

        fn commented(&mut self, _commented: Commented) -> bool {
            false
        }

        fn closed_bead(&mut self) {}

        fn pressed(&mut self) -> bool {
            self.pressed_after
                .push(self.applied.len() + self.clicked.len() + self.notched.len());
            self.pressing_changes
        }

        fn keep_what_is_open(&mut self) {
            self.kept += 1;
        }

        /// Shift+F focuses the forest on one bead, and puts it back where it
        /// was focused, as the forest does.
        fn apply(&mut self, action: Action) -> bool {
            self.applied.push(action);
            if action == Action::FocusForest && self.focused_on.on.is_empty() {
                self.focused_on.on.insert(a_focused_bead());
            } else if action == Action::FocusForest {
                self.focused_on.on.clear();
            }
            match action {
                Action::ShowBead => !self.not_a_bead,
                Action::Write(_) => !self.refuses_writes,
                _ => true,
            }
        }

        fn scroll(&mut self, motion: Motion) -> bool {
            self.scrolled.push(motion);
            true
        }

        fn scrolled(&mut self, notch: Notch) -> bool {
            self.notched.push(notch);
            true
        }

        fn scrolled_bead(&mut self, notch: Notch) -> bool {
            self.notched_bead.push(notch);
            true
        }

        fn bead_still_shown(&self) -> bool {
            !(self.collection_moves_the_selection && self.collected > 0)
        }

        fn focused_on(&self) -> Focused {
            self.focused_on.clone()
        }

        fn follow(&mut self) -> bool {
            self.followed += 1;
            self.on_a_reference
        }

        fn entering(&self) -> bool {
            self.opens_the_entry
                && self.followed + self.clicked_bead.len() > 0
                && !(self.collection_closes_the_entry && self.collected > 0)
        }

        fn holds_a_modal(&self) -> bool {
            self.modals_open > 0
        }

        fn close_a_modal(&mut self) -> bool {
            let open = self.modals_open > 0;
            self.modals_open = self.modals_open.saturating_sub(1);
            open
        }

        fn retrace(&mut self) -> bool {
            self.retraced += 1;
            self.somewhere_to_go_back_to
        }

        fn clicked(&mut self, row: u16) -> bool {
            self.clicked.push(row);
            !self.nothing_under_the_pointer
        }

        fn clicked_bead(&mut self, _column: u16, row: u16) -> Landed {
            self.clicked_bead.push(row);
            self.lands_on.unwrap_or(Landed::Nothing)
        }

        fn draw(&mut self, showing: Showing, now: DateTime<Utc>) -> anyhow::Result<()> {
            self.drawn_at.push(now);
            self.showing.push(showing);
            Ok(())
        }
    }

    /// The projects that ask for themselves, where the test is not about
    /// them. Nothing is armed at the start of a run either — the first read
    /// arms every project when it comes back.
    pub(in crate::tui) fn nothing_armed() -> Vec<Armed> {
        Vec::new()
    }

    /// A run with no config file to look at again. What the loop does with
    /// one is `Reload`'s own tests and the pty test that drives the binary;
    /// what these say is that the loop reaches everything else without one.
    pub(in crate::tui) fn nothing_watched() -> Option<Reload> {
        None
    }

    /// The names the inbound channel accepts, where the test is not about
    /// them. A test that is about them keeps a clone of its own and reads
    /// that back after the reload — every clone is the one set, which is
    /// what the connection threads rest on.
    fn nothing_reported() -> Reported {
        Reported::default()
    }

    /// What the run reads, where only the polling half is the test's subject.
    pub(in crate::tui) fn a_run_reading(polling: Vec<Armed>) -> Reading {
        Reading::of(polling, nothing_reported())
    }

    /// One poll per project the config names, at the interval these tests
    /// wait out, and none for a project whose own key says it does not poll
    /// — which is what a run makes of the config where the command line said
    /// nothing about polling.
    ///
    /// A run with nothing to look at never asks for this; the tests about a
    /// config the reader has written are the ones it answers.
    pub(in crate::tui) fn polling_every_interval() -> Arming {
        Box::new(|cfg: &Config| {
            cfg.read()
                .map(|project| Armed::as_poll_says(project.name.clone(), project.poll, AN_INTERVAL))
                .collect()
        })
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.applied,
            [Action::Move(Motion::NextRow), Action::ToggleFold],
            "q ends the loop, so nothing after it is applied"
        );
    }

    /// `?` puts the bindings up and holds them there, and the next keystroke
    /// takes them away whatever it is — including one nothing is bound to,
    /// which is why the dismissal cannot live in the mapping.
    #[test]
    fn a_question_mark_shows_the_bindings_and_the_next_key_takes_them_away() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Char('?')),
            key(KeyCode::Char('z')),
            key(KeyCode::Char('?')),
            key(KeyCode::Char('j')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bindings,
                Showing::Forest,
                Showing::Bindings,
                Showing::Forest,
            ]
        );
        assert!(
            view.applied.is_empty(),
            "j closed the bindings rather than moving the selection: {:?}",
            view.applied
        );
    }

    /// The prompt is the opposite of the bindings window, and deliberately:
    /// there any key at all takes it away, here every key is a character of
    /// an id. `a` would toggle the filter and `j` would move the selection on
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
            &polling_every_interval(),
            nothing_watched(),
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
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Searching,
                Showing::Searching,
                Showing::Searching,
                Showing::Forest,
            ]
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.typed,
            [Typing::Edit(Edit::Character('x')), Typing::Abandoned],
            "Esc asked for the id it was leaving behind"
        );
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Searching,
                Showing::Searching,
                Showing::Forest,
            ]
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
            &polling_every_interval(),
            nothing_watched(),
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
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Searching,
                Showing::Searching,
                Showing::Searching,
                Showing::Searching,
                Showing::Forest,
            ]
        );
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.typed, [Typing::Edit(Edit::Character('q'))]);
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Searching, Showing::Searching],
            "^C ended the run, so nothing after it was drawn"
        );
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
            &polling_every_interval(),
            nothing_watched(),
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert!(view.pasted.is_empty());
        assert_eq!(view.applied, [Action::Move(Motion::NextRow)]);
    }

    /// A click or a notch leaves the prompt, as it leaves the bindings: the
    /// reader has looked away from what they were typing. It leaves it the
    /// way Esc does, so the selection is theirs and not the pointer's.
    #[test]
    fn a_click_leaves_the_prompt_and_asks_for_nothing() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Char('/'))),
            Event::Clicked { column: 0, row: 3 },
            Event::Key(key(KeyCode::Char('q'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.typed, [Typing::Abandoned]);
        assert!(
            view.clicked.is_empty(),
            "the click selected a row under the prompt: {:?}",
            view.clicked
        );
    }

    /// While the bindings are up, `q` is a key like any other: it puts them
    /// away. The forest a reader was looking at is still there to quit from.
    #[test]
    fn quitting_from_the_bindings_takes_two_presses_and_the_first_is_not_lost() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Char('?')),
            key(KeyCode::Char('q')),
            key(KeyCode::Char('q')),
            key(KeyCode::Char('j')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bindings, Showing::Forest],
            "the second q ended the loop, so nothing was drawn after it"
        );
    }

    /// A collection landing behind the bindings is taken, and the bindings
    /// stay up: a view that vanished under the refresh tick would be one a
    /// reader could not finish reading.
    #[test]
    fn a_collection_arriving_behind_the_bindings_leaves_them_up() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Char('?'))),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.collected, 1);
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bindings, Showing::Bindings]
        );
    }

    /// Enter puts the selected bead up and Esc takes it away, and the row it
    /// was opened from is untouched: nothing but the opening reached the
    /// forest, so the reader is back where they were.
    #[test]
    fn enter_shows_the_bead_and_esc_goes_back_to_the_forest() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Enter),
            key(KeyCode::Esc),
            key(KeyCode::Char('j')),
            key(KeyCode::Char('q')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Forest,
                Showing::Forest
            ]
        );
        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::Move(Motion::NextRow)],
            "j after Esc moved the selection, so the forest was back"
        );
    }

    fn driven(view: &mut Recorder, events: Receiver<Event>) {
        let (ask, _asked) = mpsc::channel();
        drive(
            view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");
    }

    /// While the entry is up a key is a character of the comment, so `q` is
    /// a letter of it rather than the way back out.
    #[test]
    fn a_write_given_words_takes_them_in_the_entry_and_enter_makes_it() {
        let mut view = Recorder::default();
        driven(
            &mut view,
            pressing([
                key(KeyCode::Enter),
                key(KeyCode::Char('m')),
                key(KeyCode::Char('q')),
                key(KeyCode::Enter),
                key(KeyCode::Char('q')),
                key(KeyCode::Char('q')),
            ]),
        );

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Writing,
                Showing::Writing,
                Showing::Bead,
                Showing::Forest,
            ]
        );
        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::Write(Write::Comment)]
        );
        assert_eq!(
            view.typed,
            [Typing::Edit(Edit::Character('q')), Typing::Sought]
        );
    }

    #[test]
    fn esc_leaves_the_entry_for_the_bead_window() {
        let mut view = Recorder::default();
        driven(
            &mut view,
            pressing([
                key(KeyCode::Enter),
                key(KeyCode::Char('x')),
                key(KeyCode::Esc),
                key(KeyCode::Char('j')),
                key(KeyCode::Char('q')),
                key(KeyCode::Char('q')),
            ]),
        );

        assert_eq!(view.typed, [Typing::Abandoned]);
        assert_eq!(
            view.scrolled,
            [Motion::NextRow],
            "j after Esc scrolled the bead, so the window was back"
        );
    }

    /// A click while the entry is up leaves it with the write unmade, as Esc
    /// does, and lands on nothing.
    #[test]
    fn a_click_leaves_the_entry_for_the_bead_window() {
        let mut view = Recorder::default();
        driven(
            &mut view,
            waiting(vec![
                Event::Key(key(KeyCode::Enter)),
                Event::Key(key(KeyCode::Char('x'))),
                Event::Clicked { column: 0, row: 3 },
                Event::Key(key(KeyCode::Char('j'))),
                Event::Key(key(KeyCode::Char('q'))),
                Event::Key(key(KeyCode::Char('q'))),
            ]),
        );

        assert_eq!(view.typed, [Typing::Abandoned]);
        assert!(view.clicked.is_empty(), "the click landed on nothing");
        assert_eq!(
            view.scrolled,
            [Motion::NextRow],
            "j after the click scrolled the bead, so the window was back"
        );
    }

    /// A write given no words has nothing to wait for, so it is made at the
    /// press and the window stays as it was.
    #[test]
    fn a_write_given_no_words_is_made_at_the_press() {
        let mut view = Recorder::default();
        driven(
            &mut view,
            pressing([
                key(KeyCode::Enter),
                key(KeyCode::Char('o')),
                key(KeyCode::Char('j')),
                key(KeyCode::Char('q')),
                key(KeyCode::Char('q')),
            ]),
        );

        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::Write(Write::Reopen)]
        );
        assert!(view.typed.is_empty(), "{:?}", view.typed);
        assert_eq!(view.scrolled, [Motion::NextRow]);
    }

    /// A release on a bead whose claim has its agent opens nothing, and the
    /// key after it is the bead window's.
    #[test]
    fn a_write_the_bead_refuses_opens_no_entry() {
        let mut view = Recorder {
            refuses_writes: true,
            ..Recorder::default()
        };
        driven(
            &mut view,
            pressing([
                key(KeyCode::Enter),
                key(KeyCode::Char('m')),
                key(KeyCode::Char('j')),
                key(KeyCode::Char('q')),
                key(KeyCode::Char('q')),
            ]),
        );

        assert!(!view.showing.contains(&Showing::Writing));
        assert_eq!(view.scrolled, [Motion::NextRow]);
    }

    /// The write keys are the bead window's. In the forest no window is up,
    /// so there is no bead they would be made to.
    #[test]
    fn a_write_key_in_the_forest_reaches_nothing() {
        let mut view = Recorder::default();
        driven(
            &mut view,
            pressing([key(KeyCode::Char('x')), key(KeyCode::Char('q'))]),
        );

        assert!(view.applied.is_empty(), "{:?}", view.applied);
    }

    fn wrote(refused: Option<&str>) -> Wrote {
        Wrote {
            bead: BeadKey {
                project: "arkham".to_string(),
                id: "ark-1".to_string(),
            },
            write: Write::Close,
            refused: refused.map(String::from),
            at: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    /// The bead is drawn as it now stands once its project has been read
    /// again, so a write that landed asks for that read.
    #[test]
    fn a_write_that_landed_reads_its_project_again() {
        let mut view = Recorder::default();
        driven(&mut view, waiting(vec![Event::Wrote(wrote(None))]));

        assert_eq!(view.wrote, [wrote(None)]);
        assert_eq!(view.collecting(), [vec![arkham()]]);
    }

    #[test]
    fn a_write_bd_refused_is_said_and_reads_nothing() {
        let mut view = Recorder::default();
        let refused = wrote(Some("ark-1 is already closed"));
        driven(&mut view, waiting(vec![Event::Wrote(refused.clone())]));

        assert_eq!(view.wrote, [refused]);
        assert!(view.collecting().is_empty(), "{:?}", view.collecting());
    }

    /// A write bd answers once the loop has stopped reading is said as it
    /// would have been at the foot, and one that landed is not mentioned.
    #[test]
    fn a_write_refused_once_the_loop_has_stopped_is_still_said() {
        let (events, waiting) = mpsc::channel();
        events.send(Event::Wrote(wrote(None))).expect("sent");
        events
            .send(Event::Wrote(wrote(Some("ark-1 is already closed"))))
            .expect("sent");

        assert_eq!(
            refused_while_leaving(&waiting),
            ["arkham · ark-1 · not closed: ark-1 is already closed"]
        );
    }

    /// A row with no bead on it has nothing to show, so Enter there puts no
    /// view up and the next key reaches the forest as it always did.
    #[test]
    fn enter_on_a_row_that_is_not_a_bead_leaves_the_forest_up() {
        let mut view = Recorder {
            not_a_bead: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Enter),
            key(KeyCode::Char('j')),
            key(KeyCode::Char('q')),
            key(KeyCode::Char('k')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Forest],
            "nothing was drawn for the Enter, and j drew the forest"
        );
        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::Move(Motion::NextRow)]
        );
        assert!(view.scrolled.is_empty(), "{:?}", view.scrolled);
    }

    /// While a bead is up a motion moves the bead, and the selection under
    /// it stays where the view was opened from.
    #[test]
    fn a_motion_in_the_bead_view_scrolls_the_bead_and_not_the_forest() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Enter),
            key(KeyCode::Char('j')),
            control('d'),
            key(KeyCode::Esc),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.scrolled, [Motion::NextRow, Motion::HalfScreenDown]);
        assert_eq!(
            view.applied,
            [Action::ShowBead],
            "no motion reached the forest"
        );
    }

    /// The view is the hub: Enter and `f` from inside it focus the bead's
    /// pane, `y` copies its id, and the view stays up for the reader to come
    /// back to.
    #[test]
    fn enter_f_and_y_in_the_bead_view_act_on_the_bead_and_leave_the_view_up() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Char('f'))),
            Event::Key(key(KeyCode::Char('y'))),
            Event::Key(key(KeyCode::Char('q'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.applied,
            [
                Action::ShowBead,
                Action::Focus,
                Action::Focus,
                Action::CopyId
            ]
        );
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Bead,
                Showing::Bead,
                Showing::Bead,
                Showing::Forest
            ]
        );
    }

    /// `q` in the bead view goes back, as it does from the bindings: the
    /// forest a reader was looking at is still there to quit from.
    /// `Enter` in the bead view asks the view to follow first, and focuses the
    /// pane only where there was nothing to follow. One key, two meanings,
    /// decided by what the window is on rather than by a second binding.
    #[test]
    fn enter_in_the_bead_view_focuses_the_pane_where_there_is_nothing_to_follow() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Enter)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.followed, 1, "the follow was not tried");
        assert_eq!(view.applied, [Action::ShowBead, Action::Focus]);
    }

    /// `Enter` on an input that takes typing opens the entry, so the keys
    /// after it are characters of the value, and `Esc` leaves the entry for
    /// the bead window.
    #[test]
    fn enter_on_an_input_that_takes_typing_hands_the_keys_to_the_entry() {
        let mut view = Recorder {
            on_a_reference: true,
            opens_the_entry: true,
            ..Recorder::default()
        };
        driven(
            &mut view,
            pressing([
                key(KeyCode::Enter),
                key(KeyCode::Enter),
                key(KeyCode::Char('q')),
                key(KeyCode::Esc),
                key(KeyCode::Char('q')),
                key(KeyCode::Char('q')),
            ]),
        );

        assert_eq!(
            view.typed,
            [Typing::Edit(Edit::Character('q')), Typing::Abandoned]
        );
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Writing,
                Showing::Writing,
                Showing::Bead,
                Showing::Forest,
            ]
        );
    }

    /// A click on an input that takes typing opens the entry, as `Enter` on
    /// it does, and a notch of the wheel then leaves it.
    #[test]
    fn a_click_on_an_input_that_takes_typing_opens_the_entry() {
        let mut view = Recorder {
            lands_on: Some(Landed::Pressed),
            opens_the_entry: true,
            ..Recorder::default()
        };
        driven(
            &mut view,
            waiting(vec![
                Event::Key(key(KeyCode::Enter)),
                Event::Clicked { column: 0, row: 3 },
                Event::Scrolled(Notch::Down),
            ]),
        );

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Writing,
                Showing::Bead
            ]
        );
        assert_eq!(view.typed, [Typing::Abandoned]);
    }

    #[test]
    fn enter_on_a_bead_the_window_names_follows_it_and_focuses_nothing() {
        let mut view = Recorder {
            on_a_reference: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Enter)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.followed, 1);
        assert_eq!(
            view.applied,
            [Action::ShowBead],
            "the pane was focused on a press that went somewhere"
        );
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Bead],
            "following a bead left the view"
        );
    }

    /// `Esc` goes back a bead where there is one, and leaves for the forest
    /// only when there is not — the browser's back, which is what `back`
    /// already means to everyone.
    #[test]
    fn esc_goes_back_a_bead_before_it_leaves_the_view() {
        let mut view = Recorder {
            somewhere_to_go_back_to: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Esc)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.retraced, 1);
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Bead],
            "Esc left the view with a bead still to go back to"
        );
    }

    /// `Esc` closes a Modal open on the bead's A2UI surface before it goes
    /// back, as it does on the page.
    #[test]
    fn esc_closes_an_open_modal_before_it_goes_back() {
        let mut view = Recorder {
            modals_open: 1,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Esc)),
            Event::Key(key(KeyCode::Esc)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.modals_open, 0);
        assert_eq!(view.retraced, 1, "the second Esc did not go back");
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Bead,
                Showing::Forest
            ]
        );
    }

    /// A write key does nothing while a Modal is open on the bead's A2UI
    /// surface, as on the page, and makes its write once the Modal is closed.
    #[test]
    fn a_write_key_writes_nothing_behind_an_open_modal() {
        let mut view = Recorder {
            modals_open: 1,
            ..Recorder::default()
        };
        driven(
            &mut view,
            pressing([
                key(KeyCode::Enter),
                key(KeyCode::Char('m')),
                key(KeyCode::Esc),
                key(KeyCode::Char('m')),
            ]),
        );

        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::Write(Write::Comment)]
        );
        assert_eq!(view.modals_open, 0);
        assert_eq!(view.showing.last(), Some(&Showing::Writing));
    }

    #[test]
    fn esc_leaves_the_view_where_there_is_no_bead_to_go_back_to() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Esc)),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.retraced, 1, "the way back was not tried");
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Forest]
        );
    }

    /// `q` is the whole way out rather than one step of it, which is what
    /// makes it worth having beside `Esc`: a reader three beads deep gets
    /// back to the forest they were reading without pressing four times.
    #[test]
    fn q_leaves_the_bead_view_whatever_there_is_to_go_back_to() {
        let mut view = Recorder {
            somewhere_to_go_back_to: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Char('q'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.retraced, 0, "q asked for a step back");
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Forest]
        );
    }

    /// `Tab` reaches the view only from the bead view. In the forest there is
    /// no window naming beads, so it is a key that does nothing rather than
    /// one that moves the selection.
    #[test]
    fn tab_steps_the_ring_in_the_bead_view_and_does_nothing_in_the_forest() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = pressing([
            key(KeyCode::Tab),
            key(KeyCode::Enter),
            key(KeyCode::Tab),
            key(KeyCode::Tab),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::NextRelated, Action::NextRelated],
            "the Tab pressed in the forest reached the view"
        );
    }

    /// A collection landing behind the bead view is taken, and the view
    /// stays up: one that vanished under the refresh tick would be one a
    /// reader could not finish reading.
    #[test]
    fn a_collection_arriving_behind_the_bead_view_leaves_it_up() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.collected, 1);
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Bead]
        );
    }

    /// `codex review` on this change, and it is right: a collection that
    /// moved the selection off the bead left the loop in the bead view with
    /// nothing drawn in it, so a forest that looked ordinary ignored every
    /// motion and answered `q` by leaving a view nobody could see. The view
    /// comes down instead, and the next key reaches the forest.
    #[test]
    fn a_collection_that_moves_the_selection_off_the_bead_takes_the_view_down() {
        let mut view = Recorder {
            collection_moves_the_selection: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Collected(Box::new(a_snapshot())),
            Event::Key(key(KeyCode::Char('j'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Forest,
                Showing::Forest
            ]
        );
        assert_eq!(
            view.applied,
            [Action::ShowBead, Action::Move(Motion::NextRow)],
            "j after the collection moved the selection rather than the bead"
        );
        assert!(view.scrolled.is_empty(), "{:?}", view.scrolled);
    }

    /// A collection that takes the entry away, because the surface it was
    /// typing a value for changed and has no place for it, puts the bead
    /// window back, so the next key means what it means there rather than
    /// a letter of an entry nobody can see.
    #[test]
    fn a_collection_that_takes_the_entry_away_puts_the_bead_window_back() {
        let mut view = Recorder {
            opens_the_entry: true,
            collection_closes_the_entry: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Key(key(KeyCode::Enter)),
            Event::Collected(Box::new(a_snapshot())),
            Event::Key(key(KeyCode::Char('j'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Writing,
                Showing::Bead,
                Showing::Bead
            ]
        );
        assert!(view.typed.is_empty(), "{:?}", view.typed);
        assert_eq!(view.scrolled, [Motion::NextRow]);
    }

    /// A notch over the bead view moves the bead, rather than the selection
    /// under it — and reaches the view as a notch rather than as the motion
    /// the same key would make, because the two travel different distances.
    #[test]
    fn a_notch_over_the_bead_view_scrolls_it() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Scrolled(Notch::Down),
            Event::Key(key(KeyCode::Char('q'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.notched_bead, [Notch::Down]);
        assert!(
            view.applied
                .iter()
                .all(|action| *action == Action::ShowBead),
            "the notch moved the selection: {:?}",
            view.applied
        );
    }

    /// A click over the bead view goes to the window rather than to the
    /// forest, whatever it lands on: the rows under the pointer are the rows
    /// the reader is looking at, which is what the bindings window cannot
    /// say.
    #[test]
    fn a_click_over_the_bead_view_asks_the_window_and_not_the_forest() {
        let view = a_click_over_the_bead_view(Landed::Nothing);

        assert_eq!(view.clicked_bead, [3]);
        assert!(
            view.clicked.is_empty(),
            "the click reached the forest as well: {:?}",
            view.clicked
        );
    }

    /// A click the window went to a bead on leaves the window up, and the
    /// screen is drawn again for the bead it went to.
    #[test]
    fn a_click_that_followed_a_reference_leaves_the_window_up() {
        let view = a_click_over_the_bead_view(Landed::Followed);

        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Bead, Showing::Bead]
        );
        assert_eq!(view.notched_bead, [Notch::Down], "{:?}", view.applied);
    }

    /// A click that pressed a Button of the bead's surface leaves the window
    /// up, and the screen is drawn again with the ring on the Button.
    #[test]
    fn a_click_that_pressed_a_button_leaves_the_window_up() {
        let view = a_click_over_the_bead_view(Landed::Pressed);

        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Bead, Showing::Bead]
        );
    }

    /// A click on the page that went nowhere leaves the window up and the
    /// screen unredrawn: nothing about it moved.
    #[test]
    fn a_click_that_went_nowhere_leaves_the_window_up_and_draws_nothing() {
        let view = a_click_over_the_bead_view(Landed::Nothing);

        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bead, Showing::Bead]
        );
        assert_eq!(view.notched_bead, [Notch::Down], "{:?}", view.applied);
    }

    /// And a click off the page takes the window away, which is what a click
    /// over the bead view has always done. The notch behind it lands on the
    /// forest, which is what says the window has really gone rather than been
    /// drawn over.
    #[test]
    fn a_click_off_the_page_takes_the_window_away() {
        let view = a_click_over_the_bead_view(Landed::Away);

        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bead,
                Showing::Forest,
                Showing::Forest
            ]
        );
        assert!(view.notched_bead.is_empty(), "{:?}", view.notched_bead);
        assert_eq!(view.notched, [Notch::Down]);
        assert_eq!(view.applied, [Action::ShowBead]);
    }

    /// Show a bead, click a row over it and turn the wheel, with the window
    /// answering that click the way the test says. The notch is what asks
    /// where the loop thinks it is afterwards: over a window it moves the
    /// bead, and over the forest it moves the forest's own view.
    fn a_click_over_the_bead_view(lands_on: Landed) -> Recorder {
        let mut view = Recorder {
            lands_on: Some(lands_on),
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(key(KeyCode::Enter)),
            Event::Clicked { column: 0, row: 3 },
            Event::Scrolled(Notch::Down),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");
        view
    }

    #[test]
    fn a_forced_refresh_asks_for_a_collection_and_the_loop_reads_on() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Key(control('r')),
            Event::Key(key(KeyCode::Char('j'))),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(reads(asked.try_iter()), [Wanted::Everything]);
        assert_eq!(
            view.applied,
            [Action::Move(Motion::NextRow)],
            "the loop read on rather than waiting for the collection"
        );
    }

    /// The bead this came from: `^R` did nothing a reader could see. The
    /// keystroke asked for a collection and then evaluated to no change at
    /// all, so `view.draw` was never called and the screen stayed
    /// byte-identical for the seconds the collection took.
    #[test]
    fn the_refresh_key_puts_something_on_the_screen_before_the_snapshot_lands() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![Event::Key(control('r'))]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![Wanted::Everything]],
            "the view was told a collection began, and over which projects"
        );
        assert_eq!(
            view.drawn(),
            2,
            "the first frame, and one for the keystroke"
        );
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
        let events = waiting(vec![Event::Key(control('r'))]);

        drive(
            &mut view,
            &events,
            &ask,
            gathering(A_LONG_WINDOW),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![Wanted::Everything]],
            "the mark belongs to the ask"
        );
        assert!(
            asked.try_iter().next().is_none(),
            "and the read had not gone: marked before sent, not after"
        );
    }

    /// What the window is for. A producer with nothing to lose by talking
    /// says the same thing many times in a moment, and each saying used to be
    /// a read of its own — absorbed only once one was already in flight.
    #[test]
    fn a_burst_about_one_project_inside_the_window_costs_one_read() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting((0..100).map(|_| Event::Changed(arkham())).collect());

        drive(
            &mut view,
            &events,
            &ask,
            gathering(A_LONG_WINDOW),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()]],
            "a hundred messages, one read, and the screen told once"
        );
    }

    /// A project a producer covers is read once for each burst of reports
    /// about it and never polled, while its neighbour goes on polling.
    ///
    /// The producer replaces the poll rather than backing it up, so the
    /// assertion that matters is an absence: once covered, the only reads of
    /// arkham are the ones its bursts asked for. The loop is held open until
    /// ferry has polled three more times after arkham's last burst, so
    /// arkham has been due that often by the same clock and was declined.
    #[test]
    fn a_covered_project_is_read_once_per_burst_and_never_polled_while_its_neighbour_polls() {
        const A_BURST: usize = 5;
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let (send, events) = mpsc::channel();
        let collector = thread::spawn(move || {
            let report = |event: Event| send.send(event).expect("the loop's end is open");
            let burst = || {
                for _ in 0..A_BURST {
                    report(Event::Changed(arkham()));
                }
            };
            let mut reached = Vec::new();
            let mut bursts = 0;
            let mut ferry_after_last_burst = 0;
            while let Ok(ask_made) = asked.recv_timeout(A_MOMENT) {
                reached.push(read(ask_made));
                report(Event::Collected(Box::new(a_snapshot())));
                let of = |project: Wanted| reached.iter().filter(|it| **it == project).count();
                if of(arkham()) > 2 {
                    break;
                } else if reached.len() == 1 {
                    report(Event::Covered("arkham".to_string()));
                    burst();
                    bursts = 1;
                } else if bursts == 1 && of(arkham()) == 1 && of(ferry()) >= 2 {
                    burst();
                    bursts = 2;
                } else if bursts == 2 && of(arkham()) == 2 && ferry_after_last_burst == 0 {
                    ferry_after_last_burst = of(ferry());
                } else if ferry_after_last_burst > 0 && of(ferry()) >= ferry_after_last_burst + 3 {
                    break;
                }
            }
            reached
        });

        let mut outstanding = gathering(an_interval());
        outstanding.ask(Wanted::Everything, Utc::now());
        drive(
            &mut view,
            &events,
            &ask,
            outstanding,
            a_run_reading(vec![
                Armed::as_poll_says("arkham".to_string(), Poll::UntilCovered, AN_INTERVAL),
                Armed::as_poll_says("ferry".to_string(), Poll::UntilCovered, AN_INTERVAL),
            ]),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        let reached = collector.join().expect("the thread ran");
        let of = |project: Wanted| reached.iter().filter(|it| **it == project).count();
        assert_eq!(
            of(arkham()),
            2,
            "arkham was read for its two bursts and for nothing else: {reached:?}"
        );
        assert!(
            of(ferry()) >= 5,
            "while ferry, which nothing covered, polled on: {reached:?}"
        );
    }

    /// CameBack or not is the view's to say of a collection, as it is of a key.
    /// One that takes the window down has changed the screen whatever the
    /// view says of the rows.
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
                &polling_every_interval(),
                nothing_watched(),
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

        let taking_the_window_down = Recorder {
            collections_find_nothing_moved: true,
            collection_moves_the_selection: true,
            ..Recorder::default()
        };
        assert_eq!(
            drawn_for(
                taking_the_window_down,
                vec![Event::Key(key(KeyCode::Enter)), redrawn()]
            ),
            3,
            "the opening frame, the window going up, and it coming down"
        );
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
                &Focus::starting(Focused::default()),
                None,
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
        sooner.came_back(&ferry(), now, now, None);

        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &outstanding,
                &a_run_reading(vec![sooner]),
                &Focus::starting(Focused::default()),
                None,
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
                &Focus::starting(Focused::default()),
                None,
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
            None,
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
            let mut focus = Focus::starting(Focused::default());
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
            sleeps_for_the_agents(&Focus::starting(Focused::default()), now),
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
            let mut focus = Focus::starting(Focused::default());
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
            let mut focus = Focus::starting(Focused::default());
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
        let mut focus = Focus::starting(Focused::default());
        focus.looked(now, Some(now + TimeDelta::seconds(10)));

        assert_eq!(
            sleeps_for_the_agents(&focus, now - TimeDelta::hours(1)),
            Some(Duration::ZERO)
        );
    }

    /// The band's next read of its pane is the fourth deadline, and it is
    /// the view's to say: the loop knows nothing about panes.
    #[test]
    fn the_loop_sleeps_until_the_band_is_due_to_read_its_pane_again() {
        let now = Utc::now();
        let mut outstanding = gathering(A_LONG_WINDOW);
        outstanding.ask(arkham(), now);
        let view = Recorder {
            rereads_in: Some(AN_INTERVAL),
            ..Recorder::default()
        };

        assert_eq!(
            sleeps_for(
                &view,
                &outstanding,
                &a_run_reading(nothing_armed()),
                &Focus::starting(Focused::default()),
                None,
                now,
                now
            ),
            Some(AN_INTERVAL),
            "the pane falls due long before the window is out"
        );
    }

    /// The config check has to be in the deadline set, and nothing about a
    /// running `bdi` says so: a screen with an age on it goes stale every
    /// second, so the loop wakes far more often than the check falls due and
    /// looks at the file on somebody else's clock. A screen saying nothing
    /// that goes stale is where the term is the whole of it — a `bdi` with
    /// no age drawn, no read outstanding and no project polling would sleep
    /// until the reader touched a key, and a config edited under it would
    /// never be read.
    #[test]
    fn a_loop_with_nothing_else_due_still_wakes_to_look_at_the_config() {
        let now = Utc::now();
        let reload = a_config_looked_at_every(AN_INTERVAL, now);

        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &at_once(),
                &a_run_reading(nothing_armed()),
                &Focus::starting(Focused::default()),
                Some(&reload),
                now,
                now
            ),
            Some(AN_INTERVAL),
            "nothing else is going to wake it"
        );
    }

    /// A file `bdi` would look at every `every`, from `now`. Nothing here
    /// reads it — `checks_in` answers off the deadline alone — so the path
    /// names nothing and the parse is never reached.
    fn a_config_looked_at_every(every: Duration, now: DateTime<Utc>) -> Reload {
        Reload::watching(
            std::path::PathBuf::from("/a/config/nothing/here/opens"),
            every,
            crate::config::Config::naming(Vec::new()),
            Box::new(crate::config::Config::from_toml),
            now,
        )
    }

    const ARKHAM_ALONE: &str = "[[projects]]\nname = \"arkham\"\npath = \"/srv/work/arkham\"\n";
    const FERRY_ALONE: &str = "[[projects]]\nname = \"ferry\"\npath = \"/srv/work/ferry\"\n";
    const ARKHAM_AND_FERRY: &str = "[[projects]]\nname = \"arkham\"\npath = \"/srv/work/arkham\"\n\n[[projects]]\nname = \"ferry\"\npath = \"/srv/work/ferry\"\n";
    const ARKHAM_TOLD_INSTEAD: &str = "[[projects]]\nname = \"arkham\"\npath = \"/srv/work/arkham\"\npoll = false\n\n[[projects]]\nname = \"ferry\"\npath = \"/srv/work/ferry\"\n";

    fn a_config(text: &str) -> Config {
        Config::from_toml(text).expect("the fixture parses")
    }

    /// A config file of this test's own, saying `written`, which `bdi` is
    /// working to `in_force` and looks at every `AN_INTERVAL` from now.
    ///
    /// A real file and a real parse, unlike `a_config_looked_at_every`: what
    /// these tests are about is the config a check produces reaching the rest
    /// of the run, so the check has to produce one.
    fn a_config_file_saying(named: &str, written: &str, in_force: &str) -> Reload {
        let path =
            std::env::temp_dir().join(format!("bdi-drive-{named}-{}.toml", std::process::id()));
        std::fs::write(&path, written).expect("the config is ours to write");
        Reload::watching(
            path,
            AN_INTERVAL,
            a_config(in_force),
            Box::new(Config::from_toml),
            Utc::now(),
        )
    }

    fn a_focused_bead() -> BeadKey {
        BeadKey {
            project: "arkham".to_string(),
            id: "ark-1".to_string(),
        }
    }

    fn on_the_focused_bead() -> Focused {
        Focused {
            on: BTreeSet::from([a_focused_bead()]),
            on_a_release_since: None,
        }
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                Asked::Focused(on_the_focused_bead()),
                Asked::Focused(Focused::default())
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
            &polling_every_interval(),
            nothing_watched(),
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
                    agents_listed_at: None,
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        let heard = collecting.join().expect("the asks are heard");
        assert_eq!(heard, vec![Asked::Look; 4]);
        assert!(view.looked.len() >= 3, "{:?}", view.looked);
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.collected, 1);
        assert!(view.awaited.is_empty(), "{:?}", view.awaited);
    }

    // ---- the watcher saying nothing moved --------------------------------

    /// arkham, read already and polling every `every`, for a run whose
    /// watcher does or does not answer for it.
    fn arkham_read(every: Duration, is_answered_for: bool) -> Reading {
        let mut reading = Reading::of(
            vec![Armed::polling("arkham".to_string(), Some(every))],
            nothing_reported(),
        )
        .answered_for(move |_| is_answered_for);
        let read = Snapshot {
            projects: vec!["arkham".to_string()],
            ..a_snapshot()
        };
        reading.came_back(
            Some(arkham()),
            &read.projects,
            &read.speaks_until,
            &read.vouched_elsewhere,
            &read.failed_projects,
            Utc::now(),
        );
        reading
    }

    /// What is asked for while `events` arrive and for `wait` after, looks at
    /// the agents left out, and the view it left.
    fn reads_asked_for(
        reading: Reading,
        events: Vec<Event>,
        wait: Duration,
    ) -> (Vec<Wanted>, Recorder) {
        let mut view = Recorder::default();
        let (to, from) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        for event in events {
            to.send(event).expect("the loop's end is open");
        }
        let stopping = thread::spawn(move || {
            thread::sleep(wait);
            let _ = to.send(Event::Signalled);
        });
        drive(
            &mut view,
            &from,
            &ask,
            at_once(),
            reading,
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");
        stopping.join().expect("the loop was stopped");
        let read = asked.try_iter().filter_map(|asked| match asked {
            Asked::Read(wanted) => Some(wanted),
            _ => None,
        });
        (read.collect(), view)
    }

    fn vouched(project: &str, as_of: Option<DateTime<Utc>>) -> Event {
        Event::Vouched {
            project: project.to_string(),
            as_of,
        }
    }

    /// An answer that says nothing has moved asks for no read, and dates the
    /// project's rows by the time it gives.
    #[test]
    fn an_answer_with_nothing_moved_starts_no_read_and_dates_the_project() {
        let as_of = Utc::now() - TimeDelta::seconds(7);

        let (read, view) = reads_asked_for(
            a_run_reading(nothing_armed()),
            vec![vouched("arkham", Some(as_of))],
            Duration::from_millis(50),
        );

        assert_eq!(read, []);
        assert_eq!(view.vouched, [("arkham".to_string(), as_of)]);
        assert!(view.awaited.is_empty(), "{:?}", view.awaited);
    }

    /// A vouch heard while a read is out dates what the read brings, unless
    /// news of the project came after it: those are other rows.
    #[test]
    fn news_of_a_project_ends_a_vouch_heard_before_it() {
        let read_at = Utc::now() - TimeDelta::seconds(20);
        let vouched_at = Utc::now() - TimeDelta::seconds(10);
        let brought = || {
            Event::Collected(Box::new(Snapshot {
                read_at: BTreeMap::from([("arkham".to_string(), read_at)]),
                ..a_snapshot()
            }))
        };
        let last_dated = |events: Vec<Event>| {
            let reading = a_run_reading(nothing_armed());
            let (_, view) = reads_asked_for(reading, events, Duration::from_millis(50));
            view.arkham_read_at.last().copied().flatten()
        };
        let news = || Event::Changed(arkham());
        let vouch = || vouched("arkham", Some(vouched_at));

        assert_eq!(
            last_dated(vec![news(), vouch(), brought()]),
            Some(vouched_at)
        );
        assert_eq!(
            last_dated(vec![news(), vouch(), news(), brought(), brought()]),
            Some(read_at)
        );
    }

    /// The last read's rows are not on the screen while the redraw for a new
    /// focus is on its way, so a vouch for them dates none that are.
    #[test]
    fn an_answer_heard_under_a_focus_since_left_dates_nothing_on_the_screen() {
        let (_, view) = reads_asked_for(
            a_run_reading(nothing_armed()),
            vec![
                Event::Key(key(KeyCode::Char('F'))),
                vouched("arkham", Some(Utc::now())),
            ],
            Duration::from_millis(50),
        );

        assert_eq!(view.vouched, []);
    }

    /// A watcher that still cannot reach a tracker gives no time, and the
    /// failure is as fresh as its word of it.
    #[test]
    fn an_answer_that_gives_no_time_is_dated_as_it_arrives() {
        let before = Utc::now();

        let (_, view) = reads_asked_for(
            a_run_reading(nothing_armed()),
            vec![vouched("arkham", None)],
            Duration::from_millis(50),
        );

        let [(_, as_of)] = &view.vouched[..] else {
            panic!("told once: {:?}", view.vouched);
        };
        assert!(*as_of >= before);
    }

    /// The poll is for a project nothing says anything of. One a watcher is
    /// answering for is read when the watcher says it has moved.
    #[test]
    fn a_poll_asks_for_nothing_while_a_watcher_answers_for_the_project() {
        let every = Duration::from_millis(40);
        let polled = |is_answered_for| {
            let wait = Duration::from_millis(400);
            reads_asked_for(arkham_read(every, is_answered_for), Vec::new(), wait).0
        };

        assert_eq!(polled(true), []);
        assert_eq!(polled(false), [arkham()]);
    }

    /// Nor does the poll of one the watcher answers for and has news of wait
    /// behind anything: the news is what asks.
    #[test]
    fn news_of_a_project_a_watcher_answers_for_is_read_at_once() {
        let (read, _) = reads_asked_for(
            arkham_read(AN_INTERVAL, true),
            vec![Event::Changed(arkham())],
            Duration::from_millis(50),
        );

        assert_eq!(read, [arkham()]);
    }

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
            &polling_every_interval(),
            nothing_watched(),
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

    /// The collector is told the config the reader has written, and it is
    /// that one rather than the one the run started on.
    ///
    /// The order the two arrive in is asserted below and is not what this
    /// discriminates *while the ask and the read share one ordered channel*.
    /// No edit to `looked_at` puts the read first today, because the ask only
    /// queues and the send is a pass later. Take that construction away — a
    /// second channel, a queue between them — and the assertion is the thing
    /// that notices, which is why it is worth keeping: a collection carries
    /// no config with it, so a read that overtook one would draw a whole
    /// screen read under the file the reader has just replaced.
    #[test]
    fn the_collector_is_told_the_config_the_reader_has_written() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = going_round(&mut view, A_FEW_PASSES, Vec::new());

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            Some(a_config_file_saying(
                "gained",
                ARKHAM_AND_FERRY,
                ARKHAM_ALONE,
            )),
        )
        .expect("the loop runs");

        assert_eq!(
            asked.try_iter().collect::<Vec<_>>(),
            [
                Asked::Reloaded(Box::new(a_config(ARKHAM_AND_FERRY))),
                Asked::Read(Wanted::Everything)
            ],
            "the collector was handed the config the reader wrote, and then \
             asked to read every project under it"
        );
    }

    /// The other thing a config the reader has written settles, and the one
    /// with no read behind it to make it visible.
    ///
    /// Asserted here rather than left to the pty test alone because this is
    /// where the write happens and this is where a `still_armed` that stopped
    /// feeding it would go unnoticed: the loop would poll the right projects
    /// and the channel would answer for the wrong ones, and every screen in
    /// the suite would be identical either way.
    #[test]
    fn the_inbound_channel_is_told_the_config_the_reader_has_written() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = going_round(&mut view, A_FEW_PASSES, Vec::new());
        let reported = Reported::watching(["arkham".to_string()]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            Reading::of(nothing_armed(), reported.clone()),
            &polling_every_interval(),
            Some(a_config_file_saying("accepts", FERRY_ALONE, ARKHAM_ALONE)),
        )
        .expect("the loop runs");

        assert_eq!(
            (reported.take("ferry"), reported.take("arkham")),
            (
                crate::collect::changes::Answer::Watched(crate::collect::changes::Heard::Changed(
                    "ferry".to_string()
                )),
                crate::collect::changes::Answer::Unwatched("arkham".to_string())
            ),
            "the channel accepts the project the reader added and refuses \
             the one they took out, without the run being started again"
        );
    }

    /// `[tui] unanswered_after_seconds` written under a running `bdi` is how
    /// long the next read may go unanswered. The run opens on a patience far
    /// longer than the one written, so the read the reload asks for carrying
    /// the written one is only possible if `looked_at` handed it over.
    #[test]
    fn a_patience_written_under_a_running_bdi_governs_the_next_read() {
        const PATIENT: &str = "\n[tui]\nunanswered_after_seconds = 300\n";
        const IMPATIENT: &str = "\n[tui]\nunanswered_after_seconds = 1\n";
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = going_round(&mut view, A_FEW_PASSES, Vec::new());

        drive(
            &mut view,
            &events,
            &ask,
            Outstanding::waiting(TimeDelta::seconds(300), TimeDelta::zero()),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            Some(a_config_file_saying(
                "patience",
                &format!("{ARKHAM_ALONE}{IMPATIENT}"),
                &format!("{ARKHAM_ALONE}{PATIENT}"),
            )),
        )
        .expect("the loop runs");

        let patience_of_each_read: Vec<TimeDelta> = view
            .awaited
            .iter()
            .flatten()
            .filter(|read| read.wanted == Wanted::Everything)
            .map(|read| read.patience)
            .collect();
        assert_eq!(
            patience_of_each_read,
            [TimeDelta::seconds(1)],
            "the read the reload asked for may go unanswered for the patience \
             the reader wrote"
        );
    }

    /// The whole sequence a config the reader has written sets off, driven
    /// until the first project asks for itself: `armed` is what the run was
    /// polling, `written` is what the reader has left in the file, and what
    /// comes back is everything that reached the collector.
    ///
    /// It has to be the whole sequence rather than the set of polls. Nothing
    /// the reload does arms a project — a project the file names is disarmed
    /// exactly as every project is at startup — and what arms them is the
    /// read the reload asked for coming back, so the answer to *which
    /// projects poll* is one round trip past the edit.
    fn until_a_project_asks_for_itself(
        named: &str,
        armed: Vec<Armed>,
        in_force: &str,
        written: &str,
    ) -> Vec<Asked> {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let (send, events) = mpsc::channel();

        let holding = thread::spawn(move || {
            let mut reached = Vec::new();
            while let Ok(one) = asked.recv_timeout(A_MOMENT) {
                let arms_them = one == Asked::Read(Wanted::Everything);
                let polled = matches!(one, Asked::Read(Wanted::Project(_)));
                reached.push(one);
                if arms_them {
                    send.send(Event::Collected(Box::new(a_snapshot())))
                        .expect("the loop's end of the channel is open");
                }
                if polled {
                    break;
                }
            }
            drop(send);
            reached
        });

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(armed),
            &polling_every_interval(),
            Some(a_config_file_saying(named, written, in_force)),
        )
        .expect("the loop runs");

        holding.join().expect("the thread ran")
    }

    /// The projects that poll are the projects the config now names: the one
    /// the file gained asks for itself, and the one it lost stops asking.
    #[test]
    fn the_projects_that_poll_are_the_ones_the_config_now_names() {
        let reached = until_a_project_asks_for_itself(
            "swapped",
            vec![Armed::polling("arkham".to_string(), Some(AN_INTERVAL))],
            ARKHAM_ALONE,
            FERRY_ALONE,
        );

        assert_eq!(
            reached.last(),
            Some(&Asked::Read(ferry())),
            "the project the config gained asked for itself once its read \
             came back"
        );
        assert!(
            !reached.contains(&Asked::Read(arkham())),
            "and the project the config lost asked for nothing: {reached:?}"
        );
    }

    /// And a project the reader has stopped polling stops polling, though the
    /// file still names it and `bdi` goes on reading it.
    ///
    /// `poll` is one of the settings a project's own entry carries, and a
    /// reader turning it off has said something about the run they are
    /// looking at rather than about the next one: they have deployed
    /// something that reports this project's changes and want to see whether
    /// it is working. A poll that outlived the edit would be `bdi` quietly
    /// covering for the very producer they are testing.
    #[test]
    fn a_project_the_reader_has_stopped_polling_asks_no_more() {
        let reached = until_a_project_asks_for_itself(
            "told-instead",
            vec![
                Armed::polling("arkham".to_string(), Some(AN_INTERVAL)),
                Armed::polling("ferry".to_string(), Some(AN_INTERVAL)),
            ],
            ARKHAM_AND_FERRY,
            ARKHAM_TOLD_INSTEAD,
        );

        assert_eq!(
            reached.last(),
            Some(&Asked::Read(ferry())),
            "the project the edit left alone asked for itself"
        );
        assert!(
            !reached.contains(&Asked::Read(arkham())),
            "and the one it stopped polling asked for nothing, though it is \
             still read: {reached:?}"
        );
    }

    /// A project the run was not reading, which a collection came back
    /// having read for a blocker a drawn bead waits on, asks for itself from
    /// then on and is accepted on the inbound channel, as a project the run
    /// was started reading is.
    #[test]
    fn a_project_a_collection_read_on_demand_polls_and_is_accepted_from_then_on() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let (send, events) = mpsc::channel();
        let reported = Reported::watching(["arkham".to_string()]);
        let mut outstanding = at_once();
        outstanding.ask(Wanted::Everything, Utc::now());

        let holding = thread::spawn(move || {
            let mut reached = Vec::new();
            while let Ok(one) = asked.recv_timeout(A_MOMENT) {
                let polled = matches!(one, Asked::Read(Wanted::Project(_)));
                if one == Asked::Read(Wanted::Everything) {
                    let read_ferry_too = Snapshot {
                        projects: vec!["arkham".to_string(), "ferry".to_string()],
                        ..a_snapshot()
                    };
                    send.send(Event::Collected(Box::new(read_ferry_too)))
                        .expect("the loop's end of the channel is open");
                }
                reached.push(one);
                if polled {
                    break;
                }
            }
            drop(send);
            reached
        });

        drive(
            &mut view,
            &events,
            &ask,
            outstanding,
            Reading::of(
                vec![Armed::polling("arkham".to_string(), None)],
                reported.clone(),
            )
            .unread(vec![Armed::polling("ferry".to_string(), Some(AN_INTERVAL))]),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            holding.join().expect("the thread ran").last(),
            Some(&Asked::Read(ferry())),
            "the project read on demand asked for itself once its read came back"
        );
        assert_eq!(
            reported.take("ferry"),
            crate::collect::changes::Answer::Watched(crate::collect::changes::Heard::Changed(
                "ferry".to_string()
            )),
            "and the channel accepts a report for it"
        );
    }

    /// When the band's interval is up the loop asks it to read its pane
    /// again, and not before: the band is what decides whether anything is
    /// due, so the loop asks on every wake and the first wake is the
    /// interval.
    #[test]
    fn the_band_is_asked_to_read_its_pane_again_once_its_interval_is_up() {
        let mut view = Recorder {
            rereads_in: Some(AN_INTERVAL),
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = going_round(&mut view, 1, Vec::new());
        let started = Utc::now();

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        let first = view
            .reread_at
            .first()
            .expect("the loop went round before it was let go");
        assert!(
            *first - started >= TimeDelta::from_std(AN_INTERVAL).expect("a short interval"),
            "the band was asked at {first}, before its interval was up from {started}"
        );
    }

    /// A wake for the band's deadline alone draws nothing: the ask changes
    /// nothing on the screen, and the answer, when it lands, says for itself
    /// whether it did. A loop that redrew for every one of these would write
    /// to the terminal four times a second for as long as a pane was
    /// selected, whether or not the pane had said anything.
    #[test]
    fn a_wake_for_the_bands_read_alone_draws_nothing() {
        let mut view = Recorder {
            rereads_in: Some(AN_INTERVAL),
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();
        let events = going_round(&mut view, A_FEW_PASSES, Vec::new());

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert!(
            view.reread_at.len() >= A_FEW_PASSES,
            "the loop was let go after {} passes, so the frames below say nothing about repeated wakes",
            view.reread_at.len()
        );
        assert_eq!(view.drawn(), 1, "the first frame, and no other");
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
                &Focus::starting(Focused::default()),
                None,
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
                &Focus::starting(Focused::default()),
                None,
                drawn_at,
                now
            ),
            Some(Duration::ZERO),
            "the frame ran out before the loop asked, so it wakes at once"
        );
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
        let events = waiting(vec![Event::Key(key(KeyCode::Char('x')))]);
        let mut overdue = Armed::polling("arkham".to_string(), Some(AN_INTERVAL));
        overdue.came_back(
            &arkham(),
            Utc::now() - TimeDelta::hours(1),
            Utc::now() - TimeDelta::hours(1),
            None,
        );

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![overdue]),
            &polling_every_interval(),
            nothing_watched(),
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
        lapsed.came_back(
            &arkham(),
            Utc::now() - TimeDelta::hours(1),
            Utc::now() - TimeDelta::hours(1),
            None,
        );
        lapsed
    }

    /// With no poll behind it, a project whose producer has gone is drawn
    /// exactly as one whose producer is covering it, unless the loop says
    /// which it is.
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
            &polling_every_interval(),
            nothing_watched(),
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
            &polling_every_interval(),
            nothing_watched(),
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
            reads_sent_after(
                vec![Event::Changed(ferry()), collected, anything()],
                at_once()
            ),
            [ferry(), arkham()]
        );
    }

    /// A read a pane brought on that cannot reach the tracker is tried again
    /// at the project's poll, though a producer has stood the poll down.
    #[test]
    fn a_project_read_for_a_pane_is_polled_again_where_that_read_failed() {
        let sent_after = |failed_projects: Vec<FailedProject>| {
            let (ask, asked) = mpsc::channel();
            let drawn = Snapshot {
                failed_projects,
                speaks_until: BTreeMap::new(),
                ..arkham_read_for_a_pane()
            };
            let events = waiting(vec![
                Event::Covered("arkham".to_string()),
                Event::Redrawn(Box::new(drawn)),
                Event::Key(key(KeyCode::Char('x'))),
            ]);
            let until_covered =
                Armed::as_poll_says("arkham".to_string(), Poll::UntilCovered, Duration::ZERO);
            drive(
                &mut Recorder::default(),
                &events,
                &ask,
                at_once(),
                a_run_reading(vec![until_covered]),
                &polling_every_interval(),
                nothing_watched(),
            )
            .expect("the loop runs");
            drop(ask);
            reads(asked)
        };
        let failed = FailedProject {
            project: "arkham".to_string(),
            tracker: TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            },
        };

        assert_eq!(sent_after(Vec::new()), []);
        assert_eq!(sent_after(vec![failed]), [arkham()]);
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        drop(ask);
        assert_eq!(reads(asked), [arkham()]);
    }

    /// The read already on its way is what says when the project is due
    /// next, so one a pane brought on meanwhile asks for no other.
    #[test]
    fn a_project_read_for_a_pane_while_its_own_read_is_on_its_way_asks_for_nothing() {
        let sent = reads_sent_after(
            vec![
                Event::Changed(arkham()),
                Event::Key(key(KeyCode::Char('x'))),
                Event::Redrawn(Box::new(arkham_read_for_a_pane())),
                Event::Key(key(KeyCode::Char('x'))),
                // An ask made meanwhile is sent once that read comes back.
                Event::Collected(Box::new(a_snapshot())),
            ],
            at_once(),
        );

        assert_eq!(sent, [arkham()]);
    }

    /// Rows another process read, such as a watcher's last answer held after
    /// it went, vouch for the project only from when that process read them.
    #[test]
    fn rows_another_process_read_an_hour_ago_have_lapsed() {
        let an_hour_ago =
            BTreeMap::from([("arkham".to_string(), Utc::now() - TimeDelta::hours(1))]);
        let collected = Snapshot {
            read_at: an_hour_ago.clone(),
            vouched_elsewhere: an_hour_ago,
            ..a_snapshot()
        };

        assert_eq!(
            lapsed_once_collected(collected.clone()),
            Some(vec!["arkham".to_string()])
        );
        let read_for_a_pane = Snapshot {
            read_for_a_pane: BTreeSet::from(["arkham".to_string()]),
            ..collected
        };
        assert_eq!(
            lapsed_once(Event::Redrawn(Box::new(read_for_a_pane)), at_once()),
            Some(vec!["arkham".to_string()])
        );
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        view.lapsed.last().cloned()
    }

    /// The word is what keeps a quiet project from lapsing, and it asks for
    /// no read: the whole of what a producer covering a tracker nobody
    /// touches needs to be able to say.
    #[test]
    fn a_word_from_something_covering_a_project_keeps_it_from_lapsing_and_reads_nothing() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![Event::Covered("arkham".to_string())]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(vec![lapsed_an_hour_ago()]),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert!(
            view.lapsed.iter().all(Vec::is_empty),
            "covered, so never lapsed: {:?}",
            view.lapsed
        );
        assert!(view.collecting().is_empty(), "and nothing was asked for");
        assert!(
            asked.try_recv().is_err(),
            "and nothing reached the collector"
        );
    }

    /// A project lapses on the clock with nothing happening, so the loop has
    /// to wake for it rather than wait for the next event to notice.
    #[test]
    fn the_loop_wakes_when_a_project_would_lapse() {
        let now = Utc::now();
        let mut lapsing = Armed::polling("arkham".to_string(), None).lapsing_after(AN_INTERVAL);
        lapsing.came_back(&arkham(), now, now, None);

        assert_eq!(
            sleeps_for(
                &Recorder::default(),
                &at_once(),
                &a_run_reading(vec![lapsing]),
                &Focus::starting(Focused::default()),
                None,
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

        drive(
            view,
            &events,
            &ask,
            started(),
            a_run_reading(vec![armed]),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        holding.join().expect("the thread ran").ok().map(read)
    }

    /// The instant a read stops speaking for its tracker reaches the loop on
    /// the snapshot, and a project that does not poll asks for itself then:
    /// a held bead falling due is the one change no producer reports.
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

    /// And the reader is told, exactly as they are told about a read a
    /// message or `^R` asked for. A project that asked for itself and said
    /// nothing about it is the bead `^R` came from over again: rows replaced
    /// under a reader with nothing to mark that they were about to be.
    ///
    /// The case is live rather than theoretical, which is why this is a test
    /// rather than a line of `asks_for_what_is_due`'s doc: the poll is the
    /// one way of asking that `a_collection_nobody_asked_for_is_still_said_on
    /// _the_screen` cannot reach, because a poll does not arrive as an
    /// `Event::Changed`.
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        let (first, asked) = holding.join().expect("the thread ran");
        let reached_the_collector = reads(first.into_iter().chain(asked.try_iter()));
        let asked_at = *view.asked_at().first().expect("arkham asked once");
        let last_looked = *view.reread_at.last().expect("the loop went round");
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

    /// Enough passes of the loop that what it does on a second one is being
    /// asked about, and few enough that waiting them out is quick.
    const A_FEW_PASSES: usize = 5;

    /// What is outstanding as a run has it when the loop starts: the first
    /// collection asked for and not yet come back. Nothing is armed until it
    /// does.
    fn started() -> Outstanding {
        let mut outstanding = at_once();
        outstanding.ask(Wanted::Everything, Utc::now());
        outstanding
    }

    /// The timer and the inbound socket start collections nobody pressed a
    /// key for, which is the case the bead calls worse: rows appear and
    /// statuses flip under a reader with nothing to mark that they did.
    #[test]
    fn a_collection_nobody_asked_for_is_still_said_on_the_screen() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![Event::Changed(arkham())]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.collecting(), [vec![arkham()]]);
        assert_eq!(view.drawn(), 2);
    }

    // ---- the mark on a collecting project turns ---------------------------

    /// `bdi-7ao.43` drove the loop on a pty at `9cb221d`: with `bd` stubbed to
    /// hang, `bdi` wrote 64 bytes once, at +0.018s, and never again in 35
    /// seconds, while still answering keys in 21 ms. A collection reports
    /// nothing until it is done, so nothing was ever going to redraw the mark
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
        // Two passes: the collection starting, and the frame it drew running
        // out. A window of wall clock would ask instead how many frames a
        // real 320 ms buys, which is the scheduler's answer and not the
        // loop's.
        let events = going_round(&mut view, 2, vec![Event::Changed(arkham())]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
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
            Event::Changed(arkham()),
            Event::Changed(ferry()),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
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
        let events = waiting(vec![Event::Changed(arkham())]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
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

    /// A project reported for again while it is being read is a read of its
    /// own, queued behind the one running and served once that comes back.
    ///
    /// Which projects the view is told about, and nothing about the stamps.
    /// The loop hands `Outstanding` the clock, and two reads of it a pass
    /// apart are equal on a clock answering at microseconds — so what the
    /// second read is stamped with is `what_waits`'s to say.
    #[test]
    fn a_project_reported_for_again_while_it_is_read_starts_a_wait_of_its_own() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(arkham()),
            Event::Changed(arkham()),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()], vec![arkham(), arkham()], vec![arkham()]],
            "the one in flight, then it with the second waiting, then the \
             second alone"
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
            Event::Changed(arkham()),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()], vec![]],
            "the one the event asked for, and nothing once it landed"
        );
    }

    /// `bdi-7ao.81`: a request made while a collection is running is kept
    /// rather than sent, and the project it names has to say so. Nothing else
    /// on its line can — the rows under it are the last collection's and look
    /// exactly as they did, so a line that waited for the request to be sent
    /// would draw a resting mark over rows nothing is on its way to replace,
    /// for as long as the collection in front of it takes.
    #[test]
    fn a_request_waiting_its_turn_is_said_beside_the_one_in_flight() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();
        let events = waiting(vec![Event::Changed(arkham()), Event::Changed(ferry())]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.collecting(),
            [vec![arkham()], vec![arkham(), ferry()]],
            "the one in flight, then it and the one behind it"
        );
        assert_eq!(view.drawn(), 3, "and the screen changed for it");
    }

    #[test]
    fn only_one_collection_runs_at_a_time() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(arkham()),
            Event::Changed(ferry()),
            Event::Key(control('r')),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            reads(asked.try_iter()),
            [arkham()],
            "the two behind it wait for the one in flight to come back"
        );
    }

    /// What a refresh naming a project costs: the collection in flight is no
    /// longer reading what every other request would ask for, so a request
    /// dropped while it runs is a change lost — which is the failure the
    /// inbound channel exists to prevent.
    #[test]
    fn a_change_that_arrived_mid_collection_is_asked_for_when_it_comes_back() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(arkham()),
            Event::Changed(ferry()),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(reads(asked.try_iter()), [arkham(), ferry()]);
    }

    /// A project reported for again while it is being read is read again: the
    /// collection in flight may have passed it before the message arrived.
    #[test]
    fn a_project_reported_for_twice_is_read_again_rather_than_deduped() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(arkham()),
            Event::Changed(arkham()),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(reads(asked.try_iter()), [arkham(), arkham()]);
    }

    /// Whatever waits behind a collection is bounded by the projects there
    /// are: a whole collection reads them all, so it stands in for every
    /// single project waiting with it.
    #[test]
    fn a_whole_collection_absorbs_the_projects_waiting_beside_it() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(arkham()),
            Event::Changed(ferry()),
            Event::Key(control('r')),
            Event::Changed(ferry()),
            Event::Collected(Box::new(a_snapshot())),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            reads(asked.try_iter()),
            [arkham(), Wanted::Everything],
            "ferry was going to be read by the whole collection anyway"
        );
    }

    /// What an interval shorter than a collection costs, which is what the
    /// refresh interval is set against: the ticks that pass while a
    /// collection runs collapse into the one waiting behind it, so the work
    /// is one collection per collection rather than one per tick, and a
    /// timer set faster than the tracker can answer cannot pile up.
    #[test]
    fn the_intervals_passing_during_a_collection_cost_one_collection_between_them() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(Wanted::Everything),
            Event::Changed(Wanted::Everything),
            Event::Changed(Wanted::Everything),
            Event::Collected(Box::new(a_snapshot())),
            Event::Collected(Box::new(a_snapshot())),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            reads(asked.try_iter()),
            [Wanted::Everything, Wanted::Everything],
            "three ticks over one collection asked for one more, not two"
        );
    }

    #[test]
    fn a_collection_that_comes_back_reaches_the_view() {
        let mut view = Recorder::default();
        let (ask, asked) = mpsc::channel();
        let events = waiting(vec![
            Event::Changed(arkham()),
            Event::Collected(Box::new(a_snapshot())),
            Event::Changed(ferry()),
        ]);

        drive(
            &mut view,
            &events,
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.collected, 1);
        assert_eq!(
            reads(asked.try_iter()),
            [arkham(), ferry()],
            "the collection was over, so the second change asked for its own"
        );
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

        // The user forces a refresh, then scrolls while it is outstanding.
        for event in [
            Event::Key(control('r')),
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
                at_once(),
                a_run_reading(nothing_armed()),
                &polling_every_interval(),
                nothing_watched(),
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
            &polling_every_interval(),
            nothing_watched(),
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.drawn(),
            1,
            "the first draw and no other: the loop returned rather than \
             going on to the resize behind the signal"
        );
    }

    /// The bindings window swallows any key at all, which is why a signal is
    /// not one. A synthesised 'q' here would take the window away and leave
    /// `bdi` running.
    #[test]
    fn a_signal_ends_the_loop_with_the_bindings_up() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('?'))),
                Event::Signalled,
                Event::Resize,
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.drawn(),
            2,
            "the first draw and the bindings: the signal ended the run rather \
             than closing the window"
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
            &polling_every_interval(),
            nothing_watched(),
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.drawn(), 1, "the first draw and no other");
    }

    /// The foot says what the reader copied until their next press, and a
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
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.drawn(), 2, "the first draw and one for the press");
    }

    /// Every press reaches the view before what it means does, so a `y`
    /// pressed twice says *copied* rather than taking its own line off.
    /// Keys, clicks and wheel notches alike: each is the reader's doing.
    #[test]
    fn the_view_hears_a_press_before_it_hears_what_the_press_means() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('y'))),
                Event::Clicked { column: 0, row: 3 },
                Event::Scrolled(Notch::Down),
                Event::Key(key(KeyCode::Char('?'))),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.applied, [Action::CopyId]);
        assert_eq!(view.clicked, [3]);
        assert_eq!(view.notched, [Notch::Down]);
        assert_eq!(
            view.pressed_after,
            [0, 1, 2, 3],
            "a press is heard before the action it turns out to be"
        );
    }

    /// Every key and click the reader presses makes what a search step opened
    /// theirs, the ones that never reach `apply` included: `?` opens the
    /// bindings and the key after it only closes them.
    #[test]
    fn a_press_that_is_not_a_search_step_keeps_what_is_open() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('y'))),
                Event::Key(key(KeyCode::Char('?'))),
                Event::Key(key(KeyCode::Char('j'))),
                Event::Clicked { column: 0, row: 3 },
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.kept, 4);
    }

    /// `n`, `N` and every key at the prompt are steps or close it, and `/`
    /// opens it. A wheel notch moves no fold and no
    /// selection, so it is not an act on what a step opened either.
    #[test]
    fn a_search_step_and_a_wheel_notch_keep_nothing_open() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('n'))),
                Event::Key(key(KeyCode::Char('N'))),
                Event::Key(key(KeyCode::Char('/'))),
                Event::Key(key(KeyCode::Char('x'))),
                Event::Clicked { column: 0, row: 3 },
                Event::Key(key(KeyCode::Char('/'))),
                Event::Key(key(KeyCode::Char('x'))),
                Event::Key(key(KeyCode::Enter)),
                Event::Scrolled(Notch::Down),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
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

    /// `bdi-6so`: every deadline the loop sleeps on is measured from the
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
            &polling_every_interval(),
            nothing_watched(),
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

    // ---- the pointer ------------------------------------------------------

    #[test]
    fn a_click_reaches_the_view_as_the_row_it_landed_on() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Clicked { column: 0, row: 9 }]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.clicked, [9]);
        assert!(view.applied.is_empty(), "a click asks for no action");
        assert_eq!(view.drawn(), 2, "the first draw, and the click");
    }

    /// The screen is drawn for what changed it. A click on the tail, the key
    /// row or a blank row past the last line changed nothing.
    #[test]
    fn a_click_that_lands_on_no_row_does_not_redraw() {
        let mut view = Recorder {
            nothing_under_the_pointer: true,
            ..Recorder::default()
        };
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![Event::Clicked { column: 0, row: 21 }]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.clicked, [21]);
        assert_eq!(view.drawn(), 1, "the first draw and no other");
    }

    /// The forest holds a viewport of its own, so a notch reaches it as a
    /// notch: the loop hands it neither an action nor a row, and the
    /// selection is not what the wheel is about.
    #[test]
    fn a_wheel_notch_moves_the_forests_view_and_not_its_selection() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Scrolled(Notch::Up),
                Event::Scrolled(Notch::Down),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(view.notched, [Notch::Up, Notch::Down]);
        assert!(view.applied.is_empty(), "a wheel notch is not an action");
        assert!(view.clicked.is_empty(), "a wheel notch points at no row");
    }

    /// The bindings window sits over the forest, so while it is up the rows
    /// under the pointer are rows the reader cannot see. A click takes the
    /// window away and selects nothing, for the same reason any key does.
    #[test]
    fn a_click_over_the_bindings_window_closes_it_and_selects_nothing() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('?'))),
                Event::Clicked { column: 0, row: 9 },
                Event::Clicked { column: 0, row: 9 },
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert_eq!(
            view.clicked,
            [9],
            "the first click took the window away; only the second reached the forest"
        );
        assert_eq!(
            view.showing,
            [
                Showing::Forest,
                Showing::Bindings,
                Showing::Forest,
                Showing::Forest
            ]
        );
    }

    #[test]
    fn a_wheel_notch_over_the_bindings_window_closes_it_and_moves_nothing() {
        let mut view = Recorder::default();
        let (ask, _asked) = mpsc::channel();

        drive(
            &mut view,
            &waiting(vec![
                Event::Key(key(KeyCode::Char('?'))),
                Event::Scrolled(Notch::Down),
            ]),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");

        assert!(view.applied.is_empty());
        assert!(view.notched.is_empty());
        assert_eq!(
            view.showing,
            [Showing::Forest, Showing::Bindings, Showing::Forest]
        );
    }
}
