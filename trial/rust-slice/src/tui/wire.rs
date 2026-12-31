//! Turning everything that happens into events on the loop's channel.
//!
//! A keystroke, a signal and a collection coming back are all the same kind of thing by
//! the time they leave here: an `Event` on the one channel the loop waits
//! on. Each source blocks on its own thread so the loop never has to.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use ratatui::crossterm::event::{self, KeyEventKind};
use signal_hook::iterator::Signals;

use crate::app::{Asked, CameBack};

use super::drive::Event;
use super::leaving;
use super::Collecting;

/// The loop's ends: the events it waits on, and the channel a collection is
/// asked for on.
pub(super) type Wired = (Receiver<Event>, Sender<Asked>);

/// Start everything that produces events, and hand back the loop's ends.
pub(super) fn wire(collect: Collecting, asked_to_stop: Signals) -> Wired {
    let (to_the_loop, events) = mpsc::channel();
    let (ask, asked) = mpsc::channel();

    let collecting = to_the_loop.clone();
    thread::spawn(move || collector(collect, &asked, &collecting));

    let typing = to_the_loop.clone();
    thread::spawn(move || keys(&typing));

    thread::spawn(move || signalled(asked_to_stop, &to_the_loop));

    (events, ask)
}

/// Collect on demand, off the UI thread.
///
/// One collection is dozens of remote round trips per project, and the view
/// has to stay under the user's hands throughout.
///
/// Only a look can be answered with no drawing.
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

/// Read the terminal until it has nothing more to say.
fn keys(to: &Sender<Event>) {
    while let Ok(read) = event::read() {
        let Some(event) = incoming(read) else {
            continue;
        };
        if to.send(event).is_err() {
            return;
        }
    }
}

/// What the loop is told about one thing the terminal reported, where it is
/// told anything at all.
///
/// A key that is only being released is not a keystroke; on terminals that
/// report releases at all, taking both would act on every binding twice.
fn incoming(read: event::Event) -> Option<Event> {
    match read {
        event::Event::Key(key) if key.kind == KeyEventKind::Press => Some(Event::Key(key)),
        event::Event::Resize(..) => Some(Event::Resize),
        event::Event::Paste(text) => Some(Event::Pasted(text)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::tui::fixtures::arkham;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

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
        };
        let drawn = crate::tui::fixtures::a_snapshot();
        let mut looks = [CameBack::AsBefore(as_before), drawn.clone().into()].into_iter();
        for asking in [
            Asked::Read(arkham()),
            Asked::Focused(std::collections::BTreeSet::new()),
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

    /// A key only being released is not a keystroke, and nothing else the terminal reports is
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

    /// A paste reaches the loop as the one event carrying all of it, not as
    /// a keystroke for each character in it.
    #[test]
    fn a_paste_is_one_event_carrying_the_whole_of_it() {
        assert_eq!(
            incoming(event::Event::Paste("dun-0tp.7".to_string())),
            Some(Event::Pasted("dun-0tp.7".to_string()))
        );
    }
}
