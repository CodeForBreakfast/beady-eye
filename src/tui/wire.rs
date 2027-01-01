//! Turning everything that happens into events on the loop's channel.
//!
//! A keystroke, a pointer, a signal, a tracker reporting that its work has
//! moved on and a collection coming back are all the same kind of thing by
//! the time they leave here: an `Event` on the one channel the loop waits
//! on. Each source blocks on its own thread so the loop never has to.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use ratatui::crossterm::event::{self, KeyEventKind, MouseButton, MouseEventKind};
use signal_hook::iterator::Signals;

use crate::app::{Asked, CameBack};
use crate::collect::agents::Agents;
use crate::collect::bd;
use crate::collect::changes::{self, Heard, Reported, Socket};
use crate::collect::comments::{self, Comments};
use crate::collect::panes::{Aside, Panes};
use crate::collect::picture::{Fetcher, Fetches};
use crate::collect::watched::{self, FromTheWatcher};
use crate::collect::writes::{Writer, Writes};
use crate::view::{Notch, Notice};

use super::drive::Event;
use super::graphics;
use super::leaving;
use super::{Collecting, Hearing, PassingOn};

/// The inbound channel, or nothing and the two things said in its place.
///
/// Both are deliberate and neither is a copy of the other. The notice is what
/// a reader needs while they are looking: the view is polled rather than
/// reported, so it is only ever as fresh as the refresh interval, and no row
/// above the foot could show that. The stderr line is what they need
/// afterwards: it names the path and the error underneath it, which is the
/// actionable half — another `bdi` holding the socket is closed by hand — and
/// the half no phrase may carry. It is written before the alternate screen
/// opens, so it is still on the primary screen when the view tears down, and
/// it can be redirected to a file where a notice never can.
///
/// Which refusals are worth saying is
/// `changes::opened_unless_a_watcher_holds_it`'s to decide.
fn inbound(
    opened: Result<Socket, changes::Refused>,
    a_watcher_answers: impl FnOnce() -> bool,
) -> (Option<Socket>, Option<Notice>) {
    match changes::opened_unless_a_watcher_holds_it(opened, a_watcher_answers) {
        Ok(socket) => (socket, None),
        Err(refused) => {
            eprintln!("bdi: {refused}");
            (None, Some(said_at_the_foot(&refused)))
        }
    }
}

/// Which refusal this was, in the one form the foot can draw.
///
/// Only one of them is answered by closing something, and it is the one that
/// names a process. The rest are answered by naming a different path, which
/// is a restart rather than something to do while looking at the screen — so
/// those remedies ride the stderr line, which has room for the flag and the
/// key that carry them, and for whatever is standing in the way. The cause is
/// carried through where the reader can act on it without leaving the view
/// and dropped where they cannot, rather than every refusal arriving as the
/// same sentence about being polled.
fn said_at_the_foot(refused: &changes::Refused) -> Notice {
    match refused {
        changes::Refused::AlreadyWatching(_) => Notice::AnotherBdiHadTheInboundChannel,
        changes::Refused::NoRuntimeDirectory
        | changes::Refused::NotASocket(_)
        | changes::Refused::NameOthersMayTake(_)
        | changes::Refused::Unopenable(_, _) => Notice::NoInboundChannel,
    }
}

/// The loop's ends: the events it waits on, the channel a collection is asked
/// for on, the provider to ask what is on a pane, where a write is handed to
/// be made, where a bead's comments are asked for, where a picture is asked
/// for, the inbound socket for as long as there is a view to keep live, and
/// whatever this run of `bdi` has to say about itself.
pub(super) type Wired = (
    Receiver<Event>,
    Sender<Asked>,
    Box<dyn Panes>,
    Box<dyn Writes>,
    Box<dyn Comments>,
    Box<dyn Fetches>,
    Option<Socket>,
    Vec<Notice>,
);

/// Start everything that produces events, and hand back the loop's ends.
pub(super) fn wire(
    reported: Reported,
    agents: Arc<dyn Agents>,
    hearing: Hearing,
    collect: Collecting,
    commenting: bd::Cli<'static>,
    asked_to_stop: Signals,
) -> Wired {
    let Hearing {
        watching_at,
        watcher_at,
        from_the_watcher,
        answered_for: _,
        passing_on,
    } = hearing;
    let (to_the_loop, events) = mpsc::channel();
    let (ask, asked) = mpsc::channel();

    // The provider's own threads, whose answers come back here like everything
    // else's: the loop waits on one channel and never on the provider.
    let panes: Box<dyn Panes> = Box::new(Aside::new(agents, to_the_loop.clone()));
    let writes: Box<dyn Writes> = Box::new(Writer::new(to_the_loop.clone(), watcher_at.clone()));
    let comments: Box<dyn Comments> =
        Box::new(comments::Reader::new(to_the_loop.clone(), commenting));
    let fetches: Box<dyn Fetches> = Box::new(Fetcher::new(to_the_loop.clone()));

    let collecting = to_the_loop.clone();
    thread::spawn(move || collector(collect, &asked, &collecting));

    let typing = to_the_loop.clone();
    thread::spawn(move || keys(&typing));

    let stopping = to_the_loop.clone();
    thread::spawn(move || signalled(asked_to_stop, &stopping));

    let losing_the_terminal = to_the_loop.clone();
    thread::spawn(move || terminal_gone(&losing_the_terminal));

    let (changed, changes) = mpsc::channel();
    // Asked for once, for the life of the run. The socket is a singleton, so
    // a retry cannot make a second channel — it can only move the one there
    // is, at a moment nobody chose: whichever run asks first after the holder
    // goes. What the run without it gives up is freshness and not function,
    // since a project nothing reports for is polled and the foot says so.
    //
    // `reclaim` tells a live holder from litter by connecting, which the
    // holder answers as it would a writer, so a run that keeps asking becomes
    // a standing client of the run that has it. And the notice would stop
    // being settled at startup: a channel arriving later has to retract it,
    // and its `Socket` has to reach the loop, or nothing takes the socket off
    // the filesystem when the run ends.
    //
    // A socket that stops taking connections is said at the foot rather than
    // on stderr, because stderr is the screen here and a line written to it
    // would tear the frame.
    let told_the_loop = to_the_loop.clone();
    let taking = move |taking: changes::Taking<'_>| {
        let stopped = match taking {
            changes::Taking::Stopped(why) => Some(why.to_string()),
            changes::Taking::Again => None,
        };
        let _ = told_the_loop.send(Event::Taking(stopped));
    };
    let (socket, refused) = inbound(
        changes::watch(watching_at, &reported, changed.clone(), taking),
        || watched::answers(watcher_at.as_deref()),
    );

    let watched_to = to_the_loop.clone();
    thread::spawn(move || report(&mut Watched(from_the_watcher), &watched_to));

    thread::spawn(move || {
        report(
            &mut Inbound {
                changes,
                _open: changed,
                passing_on,
            },
            &to_the_loop,
        );
    });

    (
        events,
        ask,
        panes,
        writes,
        comments,
        fetches,
        socket,
        refused.into_iter().collect(),
    )
}

/// What tells `bdi` that a project's work has moved on.
///
/// Something outside `bdi` saying so, over the inbound channel. A project
/// nothing says it for asks for itself instead, which is `Armed`'s job and
/// happens in the loop, because what arms a project is the read that came
/// back and only the loop knows one has.
///
/// Each source runs on its own thread and blocks there, so the loop never
/// sleeps until a deadline of its own.
trait Changes: Send {
    /// Block until there is something to report, and say what it is.
    /// Nothing, where the source has no more to report.
    fn next(&mut self) -> Option<Event>;
}

/// The source for the projects something else reports for: it says the work
/// has moved when a writer has said which project it moved in, and that a
/// project is covered when a writer has said it covers it.
struct Inbound {
    changes: Receiver<Heard>,
    /// Held so the channel never runs out of writers. A source whose last
    /// writer has gone must go quiet, not report as fast as it can.
    _open: Sender<Heard>,
    /// Where each thing a writer says is passed on before it is reported.
    passing_on: PassingOn,
}

impl Changes for Inbound {
    fn next(&mut self) -> Option<Event> {
        let heard = self.changes.recv().ok()?;
        (self.passing_on)(&heard);
        Some(Event::from(heard))
    }
}

/// The source for the projects read through the watcher: each is read
/// again once the watcher has answered for it with something moved, and once
/// the watcher has gone, after which it is read some other way.
struct Watched(Receiver<FromTheWatcher>);

impl Changes for Watched {
    fn next(&mut self) -> Option<Event> {
        self.0.recv().ok().map(Event::from)
    }
}

/// Report one project's changes until the loop stops watching.
fn report(source: &mut dyn Changes, to: &Sender<Event>) {
    while let Some(event) = source.next() {
        if to.send(event).is_err() {
            return;
        }
    }
}

/// Collect on demand, off the UI thread.
///
/// One collection is dozens of remote round trips per project, and the view
/// has to stay under the user's hands throughout.
///
/// A config the reader has written comes down the same channel and answers
/// with nothing, which is what keeps it in order against the reads: it is
/// taken before the collection that reads under it, and the loop that sent
/// both has to know nothing about where either has got to. Only a look can
/// be answered with no drawing.
pub(super) fn collector(mut collect: Collecting, asked: &Receiver<Asked>, to: &Sender<Event>) {
    while let Ok(asked) = asked.recv() {
        let is_a_look = asked == Asked::Look;
        let is_redrawn = matches!(asked, Asked::Focused(_));
        let event = match collect(asked) {
            None => continue,
            Some(drawn) if is_a_look => Event::Looked(drawn),
            Some(CameBack::Anew(snapshot)) if is_redrawn => Event::Redrawn(snapshot),
            Some(CameBack::Anew(snapshot)) => Event::Collected(snapshot),
            Some(CameBack::AsBefore(_)) => continue,
        };
        if to.send(event).is_err() {
            return;
        }
    }
}

/// Wait to be told to stop, and tell the loop when we are.
///
/// A thread of its own, for the same reason `keys` is one: the loop blocks in
/// `recv` with no deadline, so a flag for it to notice on its next pass would
/// go unread through exactly the quiet the loop is waiting out. The handler
/// itself does none of this — `Sender::send` allocates, which no signal
/// handler may — so what runs in the handler is signal-hook's write to a pipe
/// and the waiting happens here.
///
/// The deadline starts here as well as when the screen is put back, because a
/// loop blocked drawing a frame never reads the event and never gets there.
fn signalled(mut asked_to_stop: Signals, to: &Sender<Event>) {
    if asked_to_stop.forever().next().is_some() {
        leaving::leave_by_the_deadline();
        let _ = to.send(Event::Signalled);
    }
}

/// Wait for the terminal to go, and stop the loop as a signal does.
fn terminal_gone(to: &Sender<Event>) {
    leaving::wait_for_the_terminal_to_go();
    leaving::leave_by_the_deadline();
    let _ = to.send(Event::TerminalGone);
}

/// Read the terminal until it has nothing more to say.
fn keys(to: &Sender<Event>) {
    heard_from(&mut Crossterm, to);
}

/// What the keys thread reads.
trait Terminal {
    /// The next thing the terminal reports, waiting for it, or nothing once
    /// it can report nothing more.
    fn read(&mut self) -> Option<event::Event>;
    /// Whether the terminal reports more within `graphics::REPLY_PATIENCE`,
    /// counting what it has already reported and is not yet read.
    fn reports_soon(&mut self) -> bool;
}

/// The terminal `bdi` runs in, as crossterm reads it.
struct Crossterm;

impl Terminal for Crossterm {
    fn read(&mut self) -> Option<event::Event> {
        event::read().ok()
    }

    fn reports_soon(&mut self) -> bool {
        event::poll(graphics::REPLY_PATIENCE).unwrap_or(false)
    }
}

/// Read `terminal` until it has nothing more to say, telling the loop each
/// thing it reports and taking out the terminal's answer to whether it
/// draws pictures and its replies to the pictures sent it.
///
/// An answer can reach `bdi` in parts, over ssh for one, so keys that begin
/// like one are held back while more follows them within
/// `graphics::REPLY_PATIENCE`. A key the reader pressed alone reaches the
/// loop that long after it is read, which is well inside the time between
/// two keystrokes.
fn heard_from(terminal: &mut impl Terminal, to: &Sender<Event>) {
    let mut answer = graphics::Answer::default();
    let tell = |events: Vec<Event>| events.into_iter().all(|event| to.send(event).is_ok());
    loop {
        if answer.holding() && !terminal.reports_soon() {
            let held = answer.waited().into_iter().map(Event::Key).collect();
            if !tell(held) {
                return;
            }
        }
        let Some(read) = terminal.read() else {
            return;
        };
        let events = match read {
            event::Event::Key(key) if key.kind == KeyEventKind::Press => match answer.heard(key) {
                Some(graphics::Heard::Keys(keys)) => keys.into_iter().map(Event::Key).collect(),
                Some(graphics::Heard::Answered(draws)) => vec![Event::DrawsPictures(draws)],
                Some(graphics::Heard::Holds(id, holds)) => vec![Event::HoldsPicture(id, holds)],
                None => Vec::new(),
            },
            read => match incoming(read) {
                Some(event) => {
                    let mut events: Vec<Event> =
                        answer.waited().into_iter().map(Event::Key).collect();
                    events.push(event);
                    events
                }
                None => Vec::new(),
            },
        };
        if !tell(events) {
            return;
        }
    }
}

/// What the loop is told about one thing the terminal reported, where it is
/// told anything at all.
///
/// A key that is only being released is not a keystroke; on terminals that
/// report releases at all, taking both would act on every binding twice.
///
/// Capture turns on far more than the two gestures the forest answers.
/// Crossterm asks for any-event tracking, so the terminal reports every cell
/// the pointer crosses whether a button is down or not, and a reader dragging
/// across the screen produces hundreds. They are dropped here, on the thread
/// that reads them, because the loop must stay under the user's hands: a
/// wedged loop is a `^C` that never reaches the Quit mapping and a terminal
/// left in raw mode.
///
/// So of the pointer only two things are answered — a left click, which names
/// a row, and a wheel notch, which moves the view. A release, a drag,
/// bare motion, the other two buttons and the horizontal wheel are each
/// dropped: none of them names a row the reader is asking for, and
/// right-click in a pane belongs to the terminal's own menu.
fn incoming(read: event::Event) -> Option<Event> {
    match read {
        event::Event::Key(key) if key.kind == KeyEventKind::Press => Some(Event::Key(key)),
        event::Event::Resize(..) => Some(Event::Resize),
        event::Event::Paste(text) => Some(Event::Pasted(text)),
        event::Event::Mouse(mouse) => match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => Some(Event::Clicked {
                column: mouse.column,
                row: mouse.row,
            }),
            MouseEventKind::ScrollUp => Some(Event::Scrolled(Notch::Up)),
            MouseEventKind::ScrollDown => Some(Event::Scrolled(Notch::Down)),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Wanted;
    use crate::tui::fixtures::{arkham, A_MOMENT};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    /// A source that reports only when the test says so.
    struct OnCue(Receiver<Wanted>);

    impl Changes for OnCue {
        fn next(&mut self) -> Option<Event> {
            // A test that has finished with this source drops the cue, and
            // the source goes quiet.
            self.0.recv().ok().map(Event::Changed)
        }
    }

    #[test]
    fn a_project_is_reported_by_whatever_reports_its_changes() {
        let (to_the_loop, events) = mpsc::channel();
        let (cue, cued) = mpsc::channel();
        thread::spawn(move || report(&mut OnCue(cued), &to_the_loop));

        assert!(
            events.recv_timeout(Duration::from_millis(100)).is_err(),
            "nothing was reported until the source said so"
        );

        cue.send(arkham()).expect("the source is watching");

        assert_eq!(
            events.recv_timeout(A_MOMENT).ok(),
            Some(Event::Changed(arkham())),
            "the loop was told which project moved, not just that something did"
        );
    }

    /// A channel whose writers have all gone must go quiet. A source that
    /// returned from `next` the moment it had nothing left would report in a
    /// loop and collect without pause.
    #[test]
    fn an_inbound_channel_with_no_writers_left_goes_quiet() {
        let (to_the_loop, events) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        thread::spawn(move || {
            report(
                &mut Inbound {
                    changes,
                    _open: changed,
                    passing_on: Box::new(|_| {}),
                },
                &to_the_loop,
            );
        });

        assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
    }

    /// The other half of that silence. `OnCue` stands in for the source
    /// everywhere else, so this is the only place `Inbound` is asked what a
    /// name that arrived means — and the answer is the project to collect
    /// for, not just that something moved.
    #[test]
    fn a_project_named_on_the_inbound_channel_is_reported_as_that_project() {
        let (to_the_loop, events) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        let open = changed.clone();
        thread::spawn(move || {
            report(
                &mut Inbound {
                    changes,
                    _open: open,
                    passing_on: Box::new(|_| {}),
                },
                &to_the_loop,
            );
        });

        changed
            .send(Heard::Changed("arkham".to_string()))
            .expect("the source is watching");
        changed
            .send(Heard::Covered("ferry".to_string()))
            .expect("the source is watching");

        assert_eq!(
            events.recv_timeout(A_MOMENT).ok(),
            Some(Event::Changed(arkham())),
            "the loop was told which project a writer said had moved"
        );
        assert_eq!(
            events.recv_timeout(A_MOMENT).ok(),
            Some(Event::Covered("ferry".to_string())),
            "and which one it said it covers, which asks for no read"
        );
    }

    /// What the watcher said moved is read, and what it said did not is only
    /// dated.
    #[test]
    fn what_the_watcher_said_is_reported_as_news_or_as_a_vouch() {
        let (to_the_loop, events) = mpsc::channel();
        let (telling, told) = mpsc::channel();
        let as_of = chrono::Utc::now();
        telling
            .send(FromTheWatcher::Heard(Heard::Changed("arkham".to_string())))
            .expect("the source is watching");
        telling
            .send(FromTheWatcher::Vouched {
                project: "arkham".to_string(),
                as_of: Some(as_of),
            })
            .expect("the source is watching");
        drop(telling);

        report(&mut Watched(told), &to_the_loop);

        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                Event::Changed(arkham()),
                Event::Vouched {
                    project: "arkham".to_string(),
                    as_of: Some(as_of),
                },
            ]
        );
    }

    /// Each kind of ask comes back as its own event, since a redraw answers a
    /// change of focus, a look answers neither that nor a read, and only a
    /// look can come back with nothing drawn.
    #[test]
    fn what_the_collector_made_of_each_ask_comes_back_as_what_was_asked() {
        let (to_the_loop, events) = mpsc::channel();
        let (ask, asked) = mpsc::channel();
        let as_before = crate::app::Looked {
            at: chrono::Utc::now(),
            agents_due_at: None,
            agents_listed_at: None,
        };
        let drawn = crate::tui::fixtures::a_snapshot();
        let mut looks = [CameBack::AsBefore(as_before), drawn.clone().into()].into_iter();
        for asking in [
            Asked::Read(arkham()),
            Asked::Focused(crate::app::Focused::default()),
            Asked::Look,
            Asked::Look,
        ] {
            ask.send(asking).expect("the collector is there");
        }
        drop(ask);
        let made = drawn.clone();

        collector(
            Box::new(move |asked| match asked {
                Asked::Look => looks.next(),
                _ => Some(made.clone().into()),
            }),
            &asked,
            &to_the_loop,
        );

        assert_eq!(
            events.try_iter().collect::<Vec<_>>(),
            [
                Event::Collected(Box::new(drawn.clone())),
                Event::Redrawn(Box::new(drawn.clone())),
                Event::Looked(CameBack::AsBefore(as_before)),
                Event::Looked(drawn.into()),
            ]
        );
    }

    /// A view reading through the watcher collects from what the watcher
    /// holds, so a report that reached the view has to reach the watcher
    /// too, or the change it names never reaches the screen.
    #[test]
    fn what_a_writer_says_on_the_inbound_channel_is_passed_on() {
        let (to_the_loop, _events) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        let (passed, passed_on) = mpsc::channel();
        let open = changed.clone();
        thread::spawn(move || {
            report(
                &mut Inbound {
                    changes,
                    _open: open,
                    passing_on: Box::new(move |heard| {
                        let _ = passed.send(heard.clone());
                    }),
                },
                &to_the_loop,
            );
        });

        changed
            .send(Heard::Covered("ferry".to_string()))
            .expect("the source is watching");

        assert_eq!(
            passed_on.recv_timeout(A_MOMENT).ok(),
            Some(Heard::Covered("ferry".to_string()))
        );
    }

    /// The loop's threads are the loop's: each ends when the loop stops
    /// watching, rather than outliving the screen it was drawing for.
    #[test]
    fn a_reporter_ends_when_the_loop_stops_watching() {
        let (to_the_loop, events) = mpsc::channel();
        let (cue, cued) = mpsc::channel();
        let reporter = thread::spawn(move || report(&mut OnCue(cued), &to_the_loop));

        drop(events);
        let _ = cue.send(arkham());

        assert!(reporter.join().is_ok());
    }

    fn moused(kind: MouseEventKind, row: u16) -> event::Event {
        event::Event::Mouse(event::MouseEvent {
            kind,
            column: ON_COLUMN,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    /// The column and the row every table entry below is reported on, so
    /// that what a test asserts is the kind and not the arithmetic.
    const ON_COLUMN: u16 = 17;
    const ON_ROW: u16 = 9;

    /// Every kind of mouse event a captured terminal reports, and what the
    /// reader makes of it.
    ///
    /// The match is what makes it every one rather than every one anybody
    /// remembered: a kind added to crossterm's enum makes it non-exhaustive,
    /// and the compiler names this function until the list above it has been
    /// decided too.
    fn every_mouse_kind() -> Vec<(MouseEventKind, Option<Event>)> {
        let every = vec![
            (
                MouseEventKind::Down(MouseButton::Left),
                Some(Event::Clicked {
                    column: ON_COLUMN,
                    row: ON_ROW,
                }),
            ),
            (MouseEventKind::Down(MouseButton::Right), None),
            (MouseEventKind::Down(MouseButton::Middle), None),
            (MouseEventKind::Up(MouseButton::Left), None),
            (MouseEventKind::Up(MouseButton::Right), None),
            (MouseEventKind::Up(MouseButton::Middle), None),
            (MouseEventKind::Drag(MouseButton::Left), None),
            (MouseEventKind::Drag(MouseButton::Right), None),
            (MouseEventKind::Drag(MouseButton::Middle), None),
            (MouseEventKind::Moved, None),
            (MouseEventKind::ScrollUp, Some(Event::Scrolled(Notch::Up))),
            (
                MouseEventKind::ScrollDown,
                Some(Event::Scrolled(Notch::Down)),
            ),
            (MouseEventKind::ScrollLeft, None),
            (MouseEventKind::ScrollRight, None),
        ];

        for (kind, _) in &every {
            match kind {
                MouseEventKind::Down(button)
                | MouseEventKind::Up(button)
                | MouseEventKind::Drag(button) => match button {
                    MouseButton::Left | MouseButton::Right | MouseButton::Middle => (),
                },
                MouseEventKind::Moved
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight => (),
            }
        }

        every
    }

    /// The bead this arm exists for: capture turns on every report the
    /// terminal can make, and each one is answered or dropped because it was
    /// decided, not because it fell through a gap.
    #[test]
    fn every_kind_of_mouse_report_is_answered_or_dropped_on_purpose() {
        for (kind, wanted) in every_mouse_kind() {
            assert_eq!(incoming(moused(kind, ON_ROW)), wanted, "{kind:?}");
        }
    }

    /// A click names the column and the row it landed on. Every band spans
    /// the width of the screen, but a row of the bead window can hold two
    /// Buttons side by side.
    #[test]
    fn a_click_is_read_as_the_column_and_row_it_landed_on() {
        for row in [0, 9, 23, u16::MAX] {
            assert_eq!(
                incoming(moused(MouseEventKind::Down(MouseButton::Left), row)),
                Some(Event::Clicked {
                    column: ON_COLUMN,
                    row
                }),
                "row {row}"
            );
        }
    }

    /// The rule that was there before the mouse was: a key only being
    /// released is not a keystroke, and nothing else the terminal reports is
    /// one either.
    #[test]
    fn a_key_release_a_focus_change_and_a_resize_are_read_as_they_were() {
        let pressed = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
        let released = KeyEvent::new_with_kind(
            KeyCode::Char('j'),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        );

        assert_eq!(
            incoming(event::Event::Key(pressed)),
            Some(Event::Key(pressed))
        );
        assert_eq!(incoming(event::Event::Key(released)), None);
        assert_eq!(incoming(event::Event::Resize(80, 24)), Some(Event::Resize));
        assert_eq!(incoming(event::Event::FocusGained), None);
        assert_eq!(incoming(event::Event::FocusLost), None);
    }

    /// When a burst arrives, after the one before it.
    #[derive(Clone, Copy, PartialEq)]
    enum Arriving {
        /// Within the time a reply's next part is waited for.
        Soon,
        /// Long after, as a key the reader presses next does.
        Late,
    }

    /// A terminal that reports in bursts, each of which has arrived in full
    /// by the time its first event is read, and what the loop had been told
    /// before each burst after the first was read.
    struct Bursts {
        bursts: std::collections::VecDeque<(Arriving, std::collections::VecDeque<event::Event>)>,
        heard: Receiver<Event>,
        told_before: Vec<Vec<Event>>,
    }

    impl Bursts {
        /// Bursts each arriving long after the one before it.
        fn of(bursts: Vec<Vec<event::Event>>, heard: Receiver<Event>) -> Self {
            Self::arriving(
                bursts
                    .into_iter()
                    .map(|burst| (Arriving::Late, burst))
                    .collect(),
                heard,
            )
        }

        fn arriving(bursts: Vec<(Arriving, Vec<event::Event>)>, heard: Receiver<Event>) -> Self {
            Bursts {
                bursts: bursts
                    .into_iter()
                    .map(|(arriving, burst)| (arriving, burst.into()))
                    .collect(),
                heard,
                told_before: Vec::new(),
            }
        }
    }

    impl Terminal for Bursts {
        fn read(&mut self) -> Option<event::Event> {
            while self
                .bursts
                .front()
                .is_some_and(|(_, burst)| burst.is_empty())
            {
                self.bursts.pop_front();
                self.told_before.push(self.heard.try_iter().collect());
            }
            self.bursts.front_mut()?.1.pop_front()
        }

        fn reports_soon(&mut self) -> bool {
            match (self.bursts.front(), self.bursts.get(1)) {
                (Some((_, now)), _) if !now.is_empty() => true,
                (_, Some((arriving, _))) => *arriving == Arriving::Soon,
                _ => false,
            }
        }
    }

    /// The events crossterm reads `text` as, an escape reading as Alt on the
    /// character after it, and as Esc where nothing comes after it.
    fn read_as(text: &str) -> Vec<event::Event> {
        let mut read = Vec::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            let key = match c {
                '\x1b' => chars
                    .next()
                    .map_or(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE), |c| {
                        KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
                    }),
                c if c.is_ascii_uppercase() => KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT),
                c => KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            };
            read.push(event::Event::Key(key));
        }
        read
    }

    /// The keys `text` is read as, as the loop is told them.
    fn told(text: &str) -> Vec<Event> {
        read_as(text)
            .into_iter()
            .filter_map(|read| match read {
                event::Event::Key(key) => Some(Event::Key(key)),
                _ => None,
            })
            .collect()
    }

    /// The terminal's answer to whether it draws pictures, arriving among
    /// keys the reader typed ahead of it and after it, is told to the loop
    /// as that, and every key reaches the loop in the order it was pressed.
    #[test]
    fn the_terminals_answer_among_keys_typed_ahead_is_told_apart_from_them() {
        let (to_the_loop, events) = mpsc::channel();
        let (_, nothing) = mpsc::channel();
        let mut terminal = Bursts::of(
            vec![read_as("jj"), read_as("\x1b_Gi=31;OK\x1b\\"), read_as("k")],
            nothing,
        );
        heard_from(&mut terminal, &to_the_loop);
        drop(to_the_loop);
        let mut wanted = told("jj");
        wanted.push(Event::DrawsPictures(true));
        wanted.extend(told("k"));
        assert_eq!(events.iter().collect::<Vec<_>>(), wanted);
    }

    /// The terminal's reply to a picture sent it is told to the loop as
    /// whether it holds that picture, apart from the keys around it.
    #[test]
    fn the_terminals_reply_to_a_picture_is_told_apart_from_keys() {
        let (to_the_loop, events) = mpsc::channel();
        let (_, nothing) = mpsc::channel();
        let mut terminal = Bursts::of(
            vec![
                read_as("j"),
                read_as("\x1b_Gi=12386305;OK\x1b\\"),
                read_as("k"),
            ],
            nothing,
        );
        heard_from(&mut terminal, &to_the_loop);
        drop(to_the_loop);
        let mut wanted = told("j");
        wanted.push(Event::HoldsPicture(12_386_305, true));
        wanted.extend(told("k"));
        assert_eq!(events.iter().collect::<Vec<_>>(), wanted);
    }

    /// Alt and an underscore that the reader pressed, with nothing waiting
    /// after it, reaches the loop before the terminal reports anything more.
    #[test]
    fn alt_underscore_pressed_alone_reaches_the_loop_at_once() {
        let (to_the_loop, events) = mpsc::channel();
        let mut terminal = Bursts::of(vec![read_as("\x1b_"), read_as("j")], events);
        heard_from(&mut terminal, &to_the_loop);
        assert_eq!(terminal.told_before, [told("\x1b_"), told("j")]);
    }

    /// The terminal's answer arriving in two parts, as it can over ssh, is
    /// still told to the loop as the answer, and none of it as keys.
    #[test]
    fn the_terminals_answer_in_two_parts_is_still_told_apart_from_keys() {
        let (to_the_loop, events) = mpsc::channel();
        let (_, nothing) = mpsc::channel();
        let mut terminal = Bursts::arriving(
            vec![
                (Arriving::Late, read_as("j\x1b")),
                (Arriving::Soon, read_as("_Gi=31;OK\x1b\\")),
                (Arriving::Late, read_as("k")),
            ],
            nothing,
        );
        heard_from(&mut terminal, &to_the_loop);
        drop(to_the_loop);
        let mut wanted = told("j");
        wanted.push(Event::DrawsPictures(true));
        wanted.extend(told("k"));
        assert_eq!(events.iter().collect::<Vec<_>>(), wanted);
    }

    /// A terminal that never answers leaves every key the reader's, and
    /// nothing waits for it.
    #[test]
    fn a_terminal_that_never_answers_leaves_every_key_the_readers() {
        let (to_the_loop, events) = mpsc::channel();
        let (_, nothing) = mpsc::channel();
        let mut terminal = Bursts::of(vec![read_as("q?jk/G")], nothing);
        heard_from(&mut terminal, &to_the_loop);
        drop(to_the_loop);
        assert_eq!(events.iter().collect::<Vec<_>>(), told("q?jk/G"));
    }

    /// A paste reaches the loop as the one event carrying all of it, not as
    /// a keystroke for each character in it.
    #[test]
    fn a_paste_is_one_event_carrying_the_whole_of_it() {
        assert_eq!(
            incoming(event::Event::Paste("dun-0tp.7".to_string())),
            Some(Event::Pasted("dun-0tp.7".to_string()))
        );
    }

    /// A directory of this test's own, so a test that binds a socket does not
    /// collide with another run of the suite.
    fn a_socket_path(named: &str) -> std::path::PathBuf {
        let dir = crate::collect::changes::testing::socket_temp_dir()
            .join(format!("bdi-{named}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a directory to put the socket in");
        dir.join("beady-eye").join("changes.sock")
    }

    /// `bdi-7ao.61`: this is the arm that flattened. Every refusal produced
    /// the one notice, so the screen said what it cost the reader and never
    /// what did it — and the reader could not tell a session with no runtime
    /// directory, where there is nothing to be done, from another `bdi`
    /// holding the socket, where there is. The pid rides along because
    /// finding the holder is the whole of the remedy.
    #[test]
    fn a_socket_another_bdi_holds_is_said_to_be_that_rather_than_just_lost() {
        let (socket, notice) = inbound(
            Err(changes::Refused::AlreadyWatching(std::path::PathBuf::from(
                "/run/user/1000/beady-eye/changes.sock",
            ))),
            || false,
        );

        assert!(socket.is_none());
        assert_eq!(notice, Some(Notice::AnotherBdiHadTheInboundChannel));
    }

    /// The watcher takes the socket from whatever holds it and the view reads
    /// through the watcher, so a view refused beside one is polled no more
    /// than one that holds the socket, and a notice saying it was would be
    /// false.
    #[test]
    fn a_socket_held_beside_an_answering_watcher_says_nothing() {
        let (socket, notice) = inbound(
            Err(changes::Refused::AlreadyWatching(std::path::PathBuf::from(
                "/run/user/1000/beady-eye/changes.sock",
            ))),
            || true,
        );

        assert!(socket.is_none());
        assert_eq!(notice, None);
    }

    /// The refusals with nothing behind them a reader could close say what
    /// the loss costs and stop there — a foot that offered a remedy for a
    /// session with no runtime directory would send them looking for a
    /// process that does not exist.
    #[test]
    fn a_channel_lost_to_nothing_anyone_can_close_offers_no_remedy() {
        for refused in [
            changes::Refused::NoRuntimeDirectory,
            changes::Refused::Unopenable(
                std::path::PathBuf::from("/run/user/1000/beady-eye/changes.sock"),
                std::io::Error::from(std::io::ErrorKind::PermissionDenied),
            ),
        ] {
            let (_, notice) = inbound(Err(refused), || false);

            assert_eq!(notice, Some(Notice::NoInboundChannel));
        }
    }

    /// A session with a working channel has nothing to say about itself, and
    /// a foot that warned anyway would teach a reader to ignore it.
    #[test]
    fn a_channel_that_opens_says_nothing() {
        let (changed, _changes) = mpsc::channel();
        let at = a_socket_path("inbound");

        let (socket, notice) = inbound(
            changes::watch(
                Some(at),
                &Reported::watching(["arkham".to_string()]),
                changed,
                |_| {},
            ),
            || false,
        );

        assert!(socket.is_some());
        assert_eq!(notice, None);
    }

    /// The seam nothing else crosses. `collect::changes` is tested up to the
    /// `Receiver<String>` it hands over, and everything above reads that
    /// receiver as a given, so the run from a writer on the socket to an
    /// event on the loop's channel is asserted here or nowhere. What it adds
    /// over the test at the rule is that the two halves agree on what a
    /// message is: a line the channel accepts comes out as the project the
    /// collection reads.
    #[test]
    fn a_writer_on_the_socket_moves_the_project_it_named_on_the_loops_channel() {
        let (to_the_loop, events) = mpsc::channel();
        let (changed, changes) = mpsc::channel();
        let at = a_socket_path("reported");

        let _socket = changes::watch(
            Some(at.clone()),
            &Reported::watching(["arkham".to_string()]),
            changed.clone(),
            |_| {},
        )
        .expect("a socket of this test's own");

        thread::spawn(move || {
            report(
                &mut Inbound {
                    changes,
                    _open: changed,
                    passing_on: Box::new(|_| {}),
                },
                &to_the_loop,
            );
        });

        let mut writer = UnixStream::connect(&at).expect("bdi is watching");
        writeln!(writer, "arkham").expect("the channel takes a line");

        assert_eq!(
            events.recv_timeout(A_MOMENT).ok(),
            Some(Event::Changed(arkham())),
            "what a writer said on the socket reached the loop as a project to collect for"
        );
    }
}
