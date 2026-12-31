//! The loop over the real `Screen`, drawn on a buffer rather than a tty.
//!
//! `Screen` is a `View` that hands each call to `Shown`, and the loop is the
//! only thing that calls it. `Shown`'s own tests reach past every one of those
//! hand-offs, so a `Screen::pasted` that dropped the text would leave them all
//! green. Each test here hands the loop a run of events, lets it go round
//! until they are spent, and reads the last frame it drew.
//!
//! A reading in the middle of a run is a second run that stops there: the
//! loop holds what is on screen between events, and a run handed back halfway
//! would start again on the forest.

use super::fold_keys::collected;
use super::*;
use crate::tui::drive::tests::{a_run_reading, at_once, nothing_armed, waiting};
use crate::tui::drive::{drive, Event};
use ratatui::backend::TestBackend;
use std::mem::ManuallyDrop;
use std::sync::mpsc::{self, Receiver};

impl PutBack for TestBackend {
    fn put_back(&mut self) {}
}

const ROWS: u16 = 40;
const COLS: u16 = 120;

/// What `bd list --all --limit 0 --json` said about one open epic and the four
/// open beads under it, each with the prose it was written with.
const THE_DESCRIBED_SUBTREE: &str =
    include_str!("../../../../tests/fixtures/bd_described_subtree.json");

/// The keys that open that tree and leave the selection on its header: every
/// tree rather than only the staffed ones, since no pane sits on it, back to
/// the first row, down onto the tree, open it, and back up and down again.
const OPEN_THE_TREE: &str = "agjlgj";

/// A run of `bdi` over `tracker`, drawn to a config that says nothing.
struct Run {
    tracker: String,
}

impl Run {
    fn over(tracker: &str) -> Self {
        Self {
            tracker: tracker.to_string(),
        }
    }

    fn collection(&self) -> Event {
        Event::Collected(Box::new(collected(&self.tracker, &[])))
    }

    /// The screen the loop left after the first collection and each of
    /// `steps` in turn.
    fn after<const N: usize>(&self, steps: [Vec<Event>; N]) -> Vec<String> {
        let mut screen = self.screen();
        let events = std::iter::once(self.collection())
            .chain(steps.into_iter().flatten())
            .collect();
        driven(&mut screen, &waiting(events));
        drawn(&screen)
    }

    /// The screen a run opens on: no project read yet.
    fn screen(&self) -> Screen<TestBackend> {
        let awaiting = Snapshot::awaiting(
            vec!["arkham".to_string()],
            Vec::new(),
            "herdr",
            Scope::default(),
            Filter::LiveAgents,
            an_instant(),
        );
        Screen {
            terminal: ManuallyDrop::new(
                Terminal::new(TestBackend::new(COLS, ROWS)).expect("a test backend"),
            ),
            shown: shown(awaiting),
        }
    }
}

fn driven(screen: &mut Screen<TestBackend>, events: &Receiver<Event>) {
    let (ask, _asked) = mpsc::channel();
    drive(
        screen,
        events,
        &ask,
        at_once(),
        a_run_reading(nothing_armed()),
    )
    .expect("the loop runs");
}

fn drawn(screen: &Screen<TestBackend>) -> Vec<String> {
    Painted::read(screen.terminal.backend().buffer()).rows()
}

fn typed(keys: &str) -> Vec<Event> {
    keys.chars()
        .map(|typed| Event::Key(key(KeyCode::Char(typed))))
        .collect()
}

fn pressed<const N: usize>(codes: [KeyCode; N]) -> Vec<Event> {
    codes
        .into_iter()
        .map(|code| Event::Key(key(code)))
        .collect()
}

fn walked() -> Vec<Event> {
    typed(OPEN_THE_TREE)
}

fn says(screen: &[String], said: &str) -> bool {
    screen.iter().any(|row| row.contains(said))
}

/// `c`, which shuts the selected node and everything under it, so the search
/// has a fold to open.
const SHUT: &str = "c";

/// A bead in the tree, and its own title, which says its row is drawn.
const THE_SEARCHED_BEAD: &str = "dun-0tp.7";
const THE_SEARCHED_BEADS_TITLE: &str = "phrase.rs is one file";

/// `/` and that bead's id, without the Enter that closes the prompt.
const SEARCH_FOR_IT: &str = "/dun-0tp.7";

/// The id of a bead in the tree, typed into the prompt and searched for: `/`,
/// the id, and Enter to close the prompt, which leaves the foot naming the
/// bead it landed on.
#[test]
fn an_id_typed_into_the_prompt_takes_the_reader_to_that_bead() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);

    let shut = run.after([walked(), typed(SHUT)]);
    assert!(
        !says(&shut, THE_SEARCHED_BEADS_TITLE),
        "the bead is drawn with its tree shut, so the search has no fold to \
         open: {shut:#?}"
    );

    let prompt = run.after([walked(), typed(SHUT), typed(SEARCH_FOR_IT)]);
    assert!(
        prompt
            .last()
            .is_some_and(|foot| foot.contains(SEARCH_FOR_IT)),
        "the characters typed after `/` are not on the foot: {prompt:#?}"
    );

    let landed = run.after([
        walked(),
        typed(SHUT),
        typed(SEARCH_FOR_IT),
        pressed([KeyCode::Enter]),
    ]);
    assert_eq!(
        landed.last().map(|foot| foot.contains(THE_SEARCHED_BEAD)),
        Some(true),
        "the search did not leave the selection on the bead it named: \
         {landed:#?}"
    );
}

/// The same id pasted into the prompt, as a terminal sends a paste once `bdi`
/// has asked for it bracketed.
#[test]
fn an_id_pasted_into_the_prompt_takes_the_reader_to_that_bead() {
    let landed = Run::over(THE_DESCRIBED_SUBTREE).after([
        walked(),
        typed(SHUT),
        typed("/"),
        vec![Event::Pasted(THE_SEARCHED_BEAD.to_string())],
        pressed([KeyCode::Enter]),
    ]);
    assert_eq!(
        landed.last().map(|foot| foot.contains(THE_SEARCHED_BEAD)),
        Some(true),
        "the pasted id did not reach the prompt: {landed:#?}"
    );
}

/// What the foot says of a search that landed on the one bead it matches.
const LANDED: &str = "the only match";

/// A search says where it landed on the foot, and a key the mapping answers
/// with nothing takes it off again for being a press.
#[test]
fn a_key_bound_to_nothing_still_takes_what_a_search_said_off_the_foot() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let said = run.after([walked(), typed(SEARCH_FOR_IT), pressed([KeyCode::Enter])]);
    assert!(
        says(&said, LANDED),
        "the search put nothing on the foot, so there was never a line for the next \
         press to take off: {said:#?}"
    );

    let after = run.after([
        walked(),
        typed(SEARCH_FOR_IT),
        pressed([KeyCode::Enter]),
        typed("z"),
    ]);
    assert!(
        !says(&after, LANDED),
        "the reader has pressed something since, and the foot still says what \
         they searched for: {after:#?}"
    );
}
