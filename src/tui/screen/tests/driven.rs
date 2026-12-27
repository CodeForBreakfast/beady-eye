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
use crate::app::{CameBack, Looked};
use crate::collect::comments::Commented;
use crate::collect::run::{FailureKind, RunFailure};
use crate::collect::tracker::OpenFailure;
use crate::model::types::Comment;
use crate::tui::drive::tests::{
    a_run_reading, at_once, nothing_armed, nothing_watched, polling_every_interval, waiting,
};
use crate::tui::drive::{drive, Event};
use crate::tui::fixtures::A_MOMENT;
use ratatui::backend::TestBackend;
use std::mem::ManuallyDrop;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Instant;

impl PutBack for TestBackend {
    fn put_back(&mut self) {}

    fn send(&mut self, _said: &str) -> std::io::Result<()> {
        Ok(())
    }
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

/// The tree's header, which is where that walk leaves the selection.
const THE_TREE: &str = "dun-0tp";

const THE_FIRST_BEAD: &str = "dun-0tp.6";

/// A run of `bdi` over `tracker` with `panes` working in its project, on a
/// screen `rows` tall drawn to the config in force.
struct Run {
    tracker: String,
    panes: Vec<String>,
    cfg: Config,
    rows: u16,
    /// Every write the screen handed on, which no frame shows.
    writing: Writing,
    /// Every bead whose comments the screen asked for.
    commenting: Asked,
}

impl Run {
    fn over(tracker: &str) -> Self {
        Self {
            tracker: tracker.to_string(),
            panes: Vec::new(),
            cfg: the_config_in_force(),
            rows: ROWS,
            writing: Writing::default(),
            commenting: Asked::default(),
        }
    }

    /// The same run under a config that names the tracker's project, which
    /// is where a write finds the tracker to go to.
    fn naming_its_project(self) -> Self {
        let arkham: Project =
            toml::from_str("name = \"arkham\"\npath = \"/srv/work/arkham\"").expect("a project");
        Self {
            cfg: Config::naming(vec![arkham]),
            ..self
        }
    }

    fn with_panes(self, panes: &[&str]) -> Self {
        Self {
            panes: panes.iter().map(|pane| pane.to_string()).collect(),
            ..self
        }
    }

    fn collection(&self) -> Event {
        let panes: Vec<&str> = self.panes.iter().map(String::as_str).collect();
        Event::Collected(Box::new(collected(&self.tracker, &panes)))
    }

    /// The screen the loop left after the first collection and each of
    /// `steps` in turn, and what the provider was asked on the way.
    fn after<const N: usize>(&self, steps: [Vec<Event>; N]) -> (Vec<String>, Asking) {
        let (mut screen, asking) = self.screen();
        driven(&mut screen, &waiting(self.events(steps)));
        (drawn(&screen), asking)
    }

    fn events<const N: usize>(&self, steps: [Vec<Event>; N]) -> Vec<Event> {
        std::iter::once(self.collection())
            .chain(steps.into_iter().flatten())
            .collect()
    }

    /// The screen a run opens on: no project read yet.
    fn screen(&self) -> (Screen<TestBackend>, Asking) {
        let awaiting = Snapshot::awaiting(
            vec!["arkham".to_string()],
            Vec::new(),
            "herdr",
            Scope::default(),
            Filter::LiveAgents,
            an_instant(),
        );
        let panes = Asking::default();
        let screen = Screen {
            terminal: ManuallyDrop::new(
                Terminal::new(TestBackend::new(COLS, self.rows)).expect("a test backend"),
            ),
            shown: Shown::of(
                awaiting,
                Box::new(panes.clone()),
                Box::new(io::sink()),
                Box::new(self.writing.clone()),
                Box::new(Opening::default()),
                Box::new(self.commenting.clone()),
                self.cfg.projects.clone(),
                Drawing::to(&self.cfg),
                nothing_said(),
                an_instant(),
                Box::new(crate::tui::pictured::testing::Unfetched),
            ),
        };
        (screen, panes)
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
        &polling_every_interval(),
        nothing_watched(),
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

/// The bead the bead window is over, off its border title, or nothing where
/// no window is up. The window's title is the top row of the screen, the id
/// first and how far down the bead the reader is after a `·`.
fn window_over(screen: &[String]) -> Option<String> {
    let (_, title) = screen.first()?.split_once('┌')?;
    let named = title.trim_end().trim_end_matches(['─', '┐']);
    Some(named.split(" · ").next().unwrap_or(named).to_string())
}

fn says(screen: &[String], said: &str) -> bool {
    screen.iter().any(|row| row.contains(said))
}

// ---- the writes the bead window makes -------------------------------------

fn the_tree() -> BeadKey {
    BeadKey {
        project: "arkham".to_string(),
        id: THE_TREE.to_string(),
    }
}

/// The reason a close is given is typed at the foot, where the reader can
/// see it, and Enter hands the write on for the bead the window is over.
#[test]
fn a_close_reason_typed_at_the_foot_is_written_to_the_bead_shown() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    let (typing, _) = run.after([walked(), pressed([KeyCode::Enter]), typed("xdone ")]);
    assert!(
        typing
            .last()
            .is_some_and(|foot| foot.contains("close, with the reason: done")),
        "the reason being typed is not on the foot: {typing:#?}"
    );
    assert_eq!(window_over(&typing).as_deref(), Some(THE_TREE));
    assert!(
        run.writing.made().is_empty(),
        "nothing is written before Enter"
    );

    let (written, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("xdone"),
        pressed([KeyCode::Enter]),
    ]);
    assert_eq!(
        run.writing.made(),
        [(
            "arkham".to_string(),
            the_tree(),
            Write::Close,
            "done".to_string()
        )]
    );
    assert_eq!(
        window_over(&written).as_deref(),
        Some(THE_TREE),
        "the window is still up over the bead once the entry has gone"
    );
}

/// Esc takes the entry down and writes nothing.
#[test]
fn esc_at_the_foot_writes_nothing() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    let (left, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("mlater"),
        pressed([KeyCode::Esc]),
    ]);

    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());
    assert_eq!(window_over(&left).as_deref(), Some(THE_TREE));
}

/// A write given no words is handed on at the press.
#[test]
fn a_reopen_is_written_at_the_press() {
    let run = Run::over(&the_tree_changed(|tree| {
        tree["status"] = "closed".into();
    }))
    .naming_its_project();

    run.after([walked(), pressed([KeyCode::Enter]), typed("o")]);

    assert_eq!(
        run.writing.made(),
        [(
            "arkham".to_string(),
            the_tree(),
            Write::Reopen,
            String::new()
        )]
    );
}

/// No seat holds this tree, so bdi flags no claim on it that has lost its
/// agent, and there is nothing to release.
#[test]
fn a_release_on_a_bead_with_no_orphaned_claim_writes_nothing() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    run.after([walked(), pressed([KeyCode::Enter]), typed("u")]);

    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());
}

/// `tracker` drawn again for the bead window going up, over the agents as
/// they were listed at `listed_at`.
fn redrawn_over(tracker: &str, panes: &[&str], listed_at: DateTime<Utc>) -> Vec<Event> {
    vec![Event::Redrawn(Box::new(Snapshot {
        agents_listed_at: Some(listed_at),
        ..collected(tracker, panes)
    }))]
}

/// An instant after any window these tests open.
fn once_the_window_is_up() -> DateTime<Utc> {
    Utc::now() + chrono::TimeDelta::days(1)
}

/// A claim no pane holds is released at the press, naming its holder.
#[test]
fn a_claim_with_no_live_agent_is_released_naming_its_holder() {
    let claimed = claimed_by_carter("{}");
    let run = Run::over(&claimed).naming_its_project();

    run.after([
        walked(),
        pressed([KeyCode::Enter]),
        redrawn_over(&claimed, &[], once_the_window_is_up()),
        typed("u"),
    ]);

    assert_eq!(
        run.writing.made(),
        [(
            "arkham".to_string(),
            the_tree(),
            Write::Release,
            "carter".to_string()
        )]
    );
}

/// The forest may be drawn over agents listed some seconds ago, and an agent
/// that has started since still holds its claim. So the window offers and
/// takes a release only once the agents have been listed since it opened.
#[test]
fn a_release_waits_for_the_agents_to_be_listed_since_the_window_opened() {
    let claimed = claimed_by_carter("{}");
    let run = Run::over(&claimed).naming_its_project();
    let offered = |screen: &[String]| screen.last().is_some_and(|foot| foot.contains("u release"));

    let (opened, _) = run.after([walked(), pressed([KeyCode::Enter]), typed("u")]);
    assert!(!offered(&opened), "{opened:#?}");
    assert!(
        says(&opened, "claimed"),
        "the flag itself stands: {opened:#?}"
    );

    let before = Utc::now() - chrono::TimeDelta::seconds(5);
    let (stale, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        redrawn_over(&claimed, &[], before),
        typed("u"),
    ]);
    assert!(!offered(&stale), "{stale:#?}");
    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());

    let (listed, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        redrawn_over(&claimed, &[], once_the_window_is_up()),
    ]);
    assert!(offered(&listed), "{listed:#?}");
}

/// A look that finds nothing drawn has moved still says that the agents were
/// listed, which is all a release waits for.
#[test]
fn a_look_that_drew_nothing_lets_a_release_be_offered() {
    let claimed = claimed_by_carter("{}");
    let run = Run::over(&claimed).naming_its_project();

    run.after([walked(), pressed([KeyCode::Enter]), looked(), typed("u")]);

    // The collector was told of the claim as the window opened and has yet to
    // answer, so what a look before then found is of another board.
    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());

    let before = Utc::now() - chrono::TimeDelta::seconds(5);
    run.after([
        walked(),
        pressed([KeyCode::Enter]),
        redrawn_over(&claimed, &[], before),
        looked(),
        typed("u"),
    ]);

    assert_eq!(run.writing.made().len(), 1, "{:?}", run.writing.made());
}

/// A clock put back while the window is open leaves when it opened still to
/// come, and no listing would be taken as made since until the clock came
/// round again.
#[test]
fn a_clock_put_back_under_the_window_still_lets_a_release_be_offered() {
    let claimed = claimed_by_carter("{}");
    let run = Run::over(&claimed).naming_its_project();
    let (mut screen, _) = run.screen();
    driven(
        &mut screen,
        &waiting(run.events([walked(), pressed([KeyCode::Enter])])),
    );
    let listed_now = || Snapshot {
        agents_listed_at: Some(Utc::now()),
        ..collected(&claimed, &[])
    };
    let viewing = screen.shown.viewing.as_mut();
    viewing.expect("the window is on a bead").since = Utc::now() + chrono::TimeDelta::hours(1);

    screen.collected(listed_now());
    assert!(
        !screen.shown.offers_a_release(),
        "when that listing was made says nothing of when the window opened"
    );

    screen.collected(listed_now());
    assert!(screen.shown.offers_a_release());
}

/// Agents listed before the clock was put back read as listed since a window
/// that opened after it was.
#[test]
fn agents_listed_before_the_clock_was_put_back_let_no_release_be_offered() {
    let claimed = claimed_by_carter("{}");
    let run = Run::over(&claimed).naming_its_project();

    run.after([
        redrawn_over(&claimed, &[], once_the_window_is_up()),
        walked(),
        pressed([KeyCode::Enter]),
        typed("u"),
    ]);

    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());
}

/// The collector is told while the window is on a claim it could release,
/// and from when, and told again once the window is down.
#[test]
fn the_collector_is_told_while_the_window_is_on_a_claim_with_no_live_agent() {
    let told = |tracker: &str| -> Vec<bool> {
        let run = Run::over(tracker).naming_its_project();
        let (mut screen, _) = run.screen();
        let (ask, asked) = mpsc::channel();
        let steps = [walked(), pressed([KeyCode::Enter]), pressed([KeyCode::Esc])];
        drive(
            &mut screen,
            &waiting(run.events(steps)),
            &ask,
            at_once(),
            a_run_reading(nothing_armed()),
            &polling_every_interval(),
            nothing_watched(),
        )
        .expect("the loop runs");
        let asks = asked.try_iter();
        asks.filter_map(|asked| match asked {
            crate::app::Asked::Focused(focused) => Some(focused.on_a_release_since.is_some()),
            _ => None,
        })
        .collect()
    };

    assert_eq!(told(&claimed_by_carter("{}")), [true, false]);
    assert_eq!(told(THE_DESCRIBED_SUBTREE), Vec::<bool>::new());
}

/// The claim is judged at the press, not when the window was drawn, so an
/// agent that came back since keeps its claim. bd's own check on the holder
/// cannot catch this, because the holder is the same.
#[test]
fn a_claim_whose_agent_came_back_is_not_released() {
    let run = Run::over(&claimed_by_carter("{}")).naming_its_project();
    let seated = redrawn_over(
        &claimed_by_carter(&format!(r#"{{"agent_pane":"{THE_PANE}"}}"#)),
        &[THE_PANE],
        once_the_window_is_up(),
    );

    run.after([walked(), pressed([KeyCode::Enter]), seated, typed("u")]);

    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());
}

/// A bead bd says needs a human offers its response and its dismissal at the
/// foot, each with its key, ahead of the other writes. A bead without the
/// label offers neither.
#[test]
fn a_bead_needing_a_human_offers_its_response_and_dismissal_at_the_foot() {
    let needing = Run::over(&needing_a_human()).naming_its_project();
    let (shown, _) = needing.after([walked(), pressed([KeyCode::Enter])]);
    assert_eq!(window_over(&shown).as_deref(), Some(THE_TREE));
    assert!(
        shown
            .last()
            .is_some_and(|foot| foot.contains("R respond   X dismiss   m comment")),
        "{shown:#?}"
    );

    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();
    let (shown, _) = run.after([walked(), pressed([KeyCode::Enter])]);
    let foot = shown.last().expect("a foot");
    assert!(foot.contains("m comment"), "{shown:#?}");
    assert!(
        !foot.contains("respond") && !foot.contains("dismiss"),
        "{shown:#?}"
    );
}

/// The tree, labelled as needing a human.
fn needing_a_human() -> String {
    the_tree_changed(|tree| tree["labels"] = serde_json::json!(["human"]))
}

/// While bd has yet to answer a response, the window says it is under way,
/// offers no write and takes no second response.
#[test]
fn a_response_under_way_holds_off_every_other_write() {
    let run = Run::over(&needing_a_human()).naming_its_project();

    let (shown, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("Ryes"),
        pressed([KeyCode::Enter]),
        typed("Ragain"),
        pressed([KeyCode::Enter]),
    ]);

    assert_eq!(run.writing.made().len(), 1, "{:?}", run.writing.made());
    assert!(
        says(&shown, &phrase::under_way(Write::Respond)),
        "{shown:#?}"
    );
    let foot = shown.last().expect("a foot");
    assert!(
        !foot.contains("respond") && !foot.contains("m comment"),
        "{shown:#?}"
    );
}

/// A response bd refused changed nothing, so the bead offers it again.
#[test]
fn a_refused_response_is_offered_again() {
    let run = Run::over(&needing_a_human()).naming_its_project();
    let refused = Event::Wrote(Wrote {
        bead: the_tree(),
        write: Write::Respond,
        refused: Some("dun-0tp is already closed".to_string()),
        at: Utc::now(),
    });

    let (shown, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("Ryes"),
        pressed([KeyCode::Enter]),
        vec![refused],
        typed("R"),
    ]);

    assert!(says(&shown, phrase::asks(Write::Respond)), "{shown:#?}");
    assert!(
        !says(&shown, &phrase::under_way(Write::Respond)),
        "{shown:#?}"
    );
}

/// A key for a write the bead does not take is not handed on: an open bead
/// takes no reopen, and a bead without bd's `human` label takes no response
/// or dismissal.
#[test]
fn a_write_the_bead_does_not_take_never_reaches_bd() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    let (left, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("oXRyes"),
        pressed([KeyCode::Enter]),
    ]);

    assert!(run.writing.made().is_empty(), "{:?}", run.writing.made());
    assert!(
        !says(&left, phrase::asks(Write::Respond)),
        "a response was asked for: {left:#?}"
    );
}

/// The tree as bd prints it, with `change` made to its row.
fn the_tree_changed(change: impl Fn(&mut serde_json::Value)) -> String {
    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("a capture of bd list --json");
    for row in rows.iter_mut().filter(|row| row["id"] == THE_TREE) {
        change(row);
    }
    serde_json::to_string(&rows).expect("the rows serialise")
}

/// The tree claimed by carter, with `metadata` on it as bd prints it.
fn claimed_by_carter(metadata: &str) -> String {
    the_tree_changed(|tree| {
        tree["status"] = "in_progress".into();
        tree["assignee"] = "carter".into();
        tree["metadata"] = metadata.into();
    })
}

/// What bd answered is said at the foot, its own words and all, and the
/// reader's next key takes it off.
#[test]
fn a_write_bd_refused_says_why_at_the_foot() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();
    let refused = Event::Wrote(Wrote {
        bead: the_tree(),
        write: Write::Defer,
        refused: Some("invalid date \"someday\"".to_string()),
        at: Utc::now(),
    });

    let (said, _) = run.after([walked(), pressed([KeyCode::Enter]), vec![refused]]);

    assert!(
        said.last().is_some_and(
            |foot| foot.contains("arkham · dun-0tp · not deferred: invalid date \"someday\"")
        ),
        "{said:#?}"
    );
}

/// A deferral with no date typed is not made, because bd takes a deferral
/// without one as a deferral with no end; the foot says why.
#[test]
fn a_deferral_given_no_date_is_not_made() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    let (said, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("z  "),
        pressed([KeyCode::Enter]),
    ]);

    assert!(run.writing.made().is_empty());
    assert!(
        said.last()
            .is_some_and(|foot| foot.contains("arkham · dun-0tp · not deferred: nothing was typed")),
        "{said:#?}"
    );
}

/// A comment pasted over several lines keeps its words apart: the entry is
/// one line, so each line break becomes a space, and the one a copied line
/// ends in is left out.
#[test]
fn a_comment_pasted_over_lines_keeps_its_words_apart() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("m"),
        vec![Event::Pasted("first line\nsecond\tline\n".to_string())],
        pressed([KeyCode::Enter]),
    ]);

    assert_eq!(
        run.writing.made(),
        [(
            "arkham".to_string(),
            the_tree(),
            Write::Comment,
            "first line second line".to_string(),
        )]
    );
}

/// A close needs no reason, so one with nothing typed is made.
#[test]
fn a_close_given_no_reason_is_made() {
    let run = Run::over(THE_DESCRIBED_SUBTREE).naming_its_project();

    run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("x"),
        pressed([KeyCode::Enter]),
    ]);

    assert_eq!(run.writing.made().len(), 1);
}

/// A write to a bead in a project the config in force no longer names has no
/// tracker to go to, and says so rather than going nowhere quietly.
#[test]
fn a_write_with_no_project_to_go_to_says_so() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);

    let (said, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        typed("x"),
        pressed([KeyCode::Enter]),
    ]);

    assert!(run.writing.made().is_empty());
    assert!(
        said.last()
            .is_some_and(|foot| foot.contains("not closed: the config names no project arkham")),
        "{said:#?}"
    );
}

// ---- the comments the bead window reads -----------------------------------

/// The tree with `count` comments on it, as bd lists it.
fn commented_on(count: u64) -> String {
    the_tree_changed(|tree| tree["comment_count"] = count.into())
}

/// A collection of `tracker`, with no pane working in it.
fn collected_again(tracker: &str) -> Event {
    Event::Collected(Box::new(collected(tracker, &[])))
}

fn the_comments() -> Vec<Comment> {
    vec![
        Comment {
            author: "Rowan Ash".to_string(),
            text: "the harbour chart is half drawn".to_string(),
            created_at: "2026-10-06T09:20:18Z".parse().expect("a time"),
        },
        Comment {
            author: "kim".to_string(),
            text: "The crane is booked.".to_string(),
            created_at: "2026-10-07T14:05:00Z".parse().expect("a time"),
        },
    ]
}

/// What bd says when its server is not answering.
fn unavailable() -> OpenFailure {
    OpenFailure::Refused(RunFailure {
        kind: FailureKind::Unavailable,
        program: "bd".to_string(),
        detail: "the server is not answering".to_string(),
        unreadable: None,
        ran: None,
    })
}

fn read_for(bead: BeadKey, read: Result<Vec<Comment>, OpenFailure>) -> Vec<Event> {
    vec![Event::Commented(Commented { bead, read })]
}

/// Opening the window on a bead with comments reads them from its tracker,
/// and the window shows each with its author and time once they are read,
/// at the end of the bead.
#[test]
fn a_window_on_a_bead_with_comments_shows_them_once_they_are_read() {
    let run = Run::over(&commented_on(2)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(the_tree(), Ok(the_comments())),
        pressed([KeyCode::End]),
    ]);

    assert_eq!(
        run.commenting.for_comments(),
        [("arkham".to_string(), the_tree())]
    );
    assert_eq!(window_over(&screen).as_deref(), Some(THE_TREE));
    for said in [
        "COMMENTS",
        "2026-10-06 09:20 Rowan Ash",
        "the harbour chart is half drawn",
        "2026-10-07 14:05 kim",
        "The crane is booked.",
    ] {
        assert!(says(&screen, said), "{said} in {screen:#?}");
    }
}

/// A bead with no comments has none to read, and its window asks for none.
#[test]
fn a_window_on_a_bead_without_comments_reads_none() {
    let run = Run::over(&commented_on(0)).naming_its_project();

    let (screen, _) = run.after([walked(), pressed([KeyCode::Enter])]);

    assert_eq!(window_over(&screen).as_deref(), Some(THE_TREE));
    assert_eq!(run.commenting.for_comments(), []);
    assert!(!says(&screen, "COMMENTS"), "{screen:#?}");
}

/// A collection that leaves the bead as it was reads nothing again, and one
/// that moves its comment count reads its comments again.
#[test]
fn a_collection_that_moves_the_comment_count_reads_the_comments_again() {
    let run = Run::over(&commented_on(1)).naming_its_project();

    run.after([
        walked(),
        pressed([KeyCode::Enter]),
        vec![
            collected_again(&commented_on(1)),
            collected_again(&commented_on(2)),
        ],
    ]);

    assert_eq!(
        run.commenting.for_comments(),
        [
            ("arkham".to_string(), the_tree()),
            ("arkham".to_string(), the_tree())
        ]
    );
}

/// A bead whose comments could not be read says so at the foot rather than
/// showing a bead with none.
#[test]
fn comments_that_could_not_be_read_are_said_at_the_foot() {
    let run = Run::over(&commented_on(2)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(the_tree(), Err(unavailable())),
    ]);

    assert!(
        screen
            .last()
            .is_some_and(|foot| foot.contains("dun-0tp · its comments could not be read")),
        "{screen:#?}"
    );
}

/// Comments read for a bead the window has since left are not shown over
/// the bead it is on now.
#[test]
fn comments_read_for_another_bead_are_not_shown() {
    let run = Run::over(&commented_on(2)).naming_its_project();
    let elsewhere = BeadKey {
        project: "arkham".to_string(),
        id: THE_FIRST_BEAD.to_string(),
    };

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(elsewhere, Ok(the_comments())),
    ]);

    assert_eq!(window_over(&screen).as_deref(), Some(THE_TREE));
    assert!(!says(&screen, "COMMENTS"), "{screen:#?}");
}

/// A window that has closed asks for no more comments, however a collection
/// moves the bead it was on.
#[test]
fn a_closed_window_reads_no_more_comments() {
    let run = Run::over(&commented_on(1)).naming_its_project();

    run.after([
        walked(),
        pressed([KeyCode::Enter]),
        pressed([KeyCode::Esc]),
        vec![collected_again(&commented_on(2))],
    ]);

    assert_eq!(
        run.commenting.for_comments(),
        [("arkham".to_string(), the_tree())]
    );
}

/// Comments asked for again while an earlier read is under way are shown
/// once they come back, whatever came of the earlier read.
#[test]
fn comments_read_again_are_shown_though_the_read_before_failed() {
    let run = Run::over(&commented_on(1)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        vec![collected_again(&commented_on(2))],
        read_for(the_tree(), Err(unavailable())),
        read_for(the_tree(), Ok(the_comments())),
        pressed([KeyCode::End]),
    ]);

    assert_eq!(run.commenting.for_comments().len(), 2);
    assert_eq!(window_over(&screen).as_deref(), Some(THE_TREE));
    assert!(says(&screen, "The crane is booked."), "{screen:#?}");
}

/// A look at the agents that drew nothing, once the window these tests open
/// is up.
fn looked() -> Vec<Event> {
    vec![Event::Looked(CameBack::AsBefore(Looked {
        at: Utc::now(),
        agents_due_at: None,
        agents_listed_at: Some(once_the_window_is_up()),
    }))]
}

/// With no project having news, no collection comes to ask again for comments
/// that could not be read, so a look does.
#[test]
fn comments_not_read_are_asked_for_again_at_the_next_look() {
    let run = Run::over(&commented_on(1)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        looked(),
        read_for(the_tree(), Err(unavailable())),
        looked(),
        looked(),
        read_for(the_tree(), Ok(the_comments())),
        looked(),
    ]);

    assert_eq!(
        run.commenting.for_comments().len(),
        2,
        "asked for once more"
    );
    assert!(
        !says(&screen, "its comments could not be read"),
        "{screen:#?}"
    );
}

/// Comments read after a read that failed take the failure off the foot.
#[test]
fn comments_read_after_a_failure_take_it_off_the_foot() {
    let run = Run::over(&commented_on(2)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(the_tree(), Err(unavailable())),
        vec![collected_again(&commented_on(3))],
        read_for(the_tree(), Ok(the_comments())),
    ]);

    assert!(
        !says(&screen, "its comments could not be read"),
        "{screen:#?}"
    );
}

/// A bead whose comments could not be read and that a collection then finds
/// with none has nothing left unread, and the foot stops saying it has.
#[test]
fn a_bead_found_with_no_comments_has_none_left_unread() {
    let run = Run::over(&commented_on(2)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(the_tree(), Err(unavailable())),
        vec![collected_again(&commented_on(0))],
    ]);

    assert!(
        !says(&screen, "its comments could not be read"),
        "{screen:#?}"
    );
}

/// A window a collection takes down takes what it said of the bead's
/// comments with it.
#[test]
fn a_window_taken_down_stops_saying_its_comments_were_not_read() {
    let run = Run::over(&commented_on(2)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(the_tree(), Err(unavailable())),
        vec![collected_again("[]")],
    ]);

    assert_eq!(window_over(&screen), None);
    assert!(
        !says(&screen, "its comments could not be read"),
        "{screen:#?}"
    );
}

/// A write that landed stays said at the foot over comments not read, since
/// the write is what the reader did.
#[test]
fn a_landed_write_stays_at_the_foot_over_comments_not_read() {
    let run = Run::over(&commented_on(2)).naming_its_project();
    let landed = Event::Wrote(Wrote {
        bead: the_tree(),
        write: Write::Defer,
        refused: None,
        at: Utc::now(),
    });

    let (said, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        vec![landed],
        read_for(the_tree(), Err(unavailable())),
    ]);

    assert!(
        said.last()
            .is_some_and(|foot| foot.contains("arkham · dun-0tp · deferred")),
        "{said:#?}"
    );
}

/// Comments already shown stay shown when a read of them again fails, and
/// the next collection asks for them again.
#[test]
fn comments_shown_stay_when_reading_them_again_fails() {
    let run = Run::over(&commented_on(1)).naming_its_project();

    let (screen, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        read_for(the_tree(), Ok(the_comments())),
        vec![collected_again(&commented_on(2))],
        read_for(the_tree(), Err(unavailable())),
        vec![collected_again(&commented_on(2))],
        pressed([KeyCode::End]),
    ]);

    assert_eq!(run.commenting.for_comments().len(), 3);
    assert_eq!(window_over(&screen).as_deref(), Some(THE_TREE));
    assert!(says(&screen, "The crane is booked."), "{screen:#?}");
}

/// A write bd refused stays at the foot over comments that could not be
/// read, since the write is what the reader did.
#[test]
fn a_refused_write_stays_at_the_foot_over_comments_not_read() {
    let run = Run::over(&commented_on(2)).naming_its_project();
    let refused = Event::Wrote(Wrote {
        bead: the_tree(),
        write: Write::Defer,
        refused: Some("invalid date \"someday\"".to_string()),
        at: Utc::now(),
    });

    let (said, _) = run.after([
        walked(),
        pressed([KeyCode::Enter]),
        vec![refused],
        read_for(the_tree(), Err(unavailable())),
    ]);

    assert!(
        said.last().is_some_and(
            |foot| foot.contains("arkham · dun-0tp · not deferred: invalid date \"someday\"")
        ),
        "{said:#?}"
    );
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
/// the id, Enter to close the prompt and Enter to show the bead it landed on.
#[test]
fn an_id_typed_into_the_prompt_takes_the_reader_to_that_bead() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);

    let (shut, _) = run.after([walked(), typed(SHUT)]);
    assert!(
        !says(&shut, THE_SEARCHED_BEADS_TITLE),
        "the bead is drawn with its tree shut, so the search has no fold to \
         open: {shut:#?}"
    );

    let (prompt, _) = run.after([walked(), typed(SHUT), typed(SEARCH_FOR_IT)]);
    assert!(
        prompt
            .last()
            .is_some_and(|foot| foot.contains(SEARCH_FOR_IT)),
        "the characters typed after `/` are not on the foot: {prompt:#?}"
    );

    let (landed, _) = run.after([
        walked(),
        typed(SHUT),
        typed(SEARCH_FOR_IT),
        pressed([KeyCode::Enter, KeyCode::Enter]),
    ]);
    assert_eq!(
        window_over(&landed).as_deref(),
        Some(THE_SEARCHED_BEAD),
        "the search did not leave the selection on the bead it named: \
         {landed:#?}"
    );
}

/// The same id pasted into the prompt, as a terminal sends a paste once `bdi`
/// has asked for it bracketed.
#[test]
fn an_id_pasted_into_the_prompt_takes_the_reader_to_that_bead() {
    let (landed, _) = Run::over(THE_DESCRIBED_SUBTREE).after([
        walked(),
        typed(SHUT),
        typed("/"),
        vec![Event::Pasted(THE_SEARCHED_BEAD.to_string())],
        pressed([KeyCode::Enter, KeyCode::Enter]),
    ]);
    assert_eq!(
        window_over(&landed).as_deref(),
        Some(THE_SEARCHED_BEAD),
        "the pasted id did not reach the prompt: {landed:#?}"
    );
}

/// Down onto the first bead and Enter, which shows it. One motion rather than
/// two: the anomaly the tree's orphaned dependencies raise is drawn between
/// the header and the first bead, and a motion passes over it.
fn the_first_bead_shown() -> Vec<Event> {
    pressed([KeyCode::Char('j'), KeyCode::Enter])
}

/// The arrow the window draws to a bead's parent, which the forest draws too
/// and so can be gone to.
const A_REFERENCE_THAT_CAN_BE_FOLLOWED: &str = "↑";

/// A click on a reference the forest can reach goes to the bead it names.
///
/// `G` takes the window to the end of the first bead, where its sections are:
/// the description is longer than the screen. The row is read off the frame
/// the loop drew rather than worked out, which would run the arithmetic under
/// test a second time.
#[test]
fn a_click_on_a_reference_goes_to_the_bead_it_names() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (page, _) = run.after([walked(), the_first_bead_shown(), typed("G")]);
    assert_eq!(
        window_over(&page).as_deref(),
        Some(THE_FIRST_BEAD),
        "no window opened over the first bead: {page:#?}"
    );
    let on = the_one_row(&page, A_REFERENCE_THAT_CAN_BE_FOLLOWED);

    let (after, _) = run.after([
        walked(),
        the_first_bead_shown(),
        typed("G"),
        vec![Event::Clicked { column: 0, row: on }],
    ]);
    assert_eq!(
        window_over(&after).as_deref(),
        Some(THE_TREE),
        "the click on the parent did not go to it: {after:#?}"
    );
}

#[track_caller]
fn the_one_row(screen: &[String], said: &str) -> u16 {
    let rows: Vec<usize> = (0..screen.len())
        .filter(|row| screen[*row].contains(said))
        .collect();
    let [row] = rows[..] else {
        panic!("{said:?} is drawn on rows {rows:?}, not on one: {screen:#?}");
    };
    u16::try_from(row).expect("a screen this short")
}

/// The window a click on the row saying `said` opens: the click, then Enter.
fn the_window_a_click_opens(said: &str) -> Option<String> {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (forest, _) = run.after([walked()]);
    let on = the_one_row(&forest, said);
    let (opened, _) = run.after([
        walked(),
        vec![Event::Clicked { column: 0, row: on }],
        pressed([KeyCode::Enter]),
    ]);
    window_over(&opened)
}

/// The titles the forest draws the tree's header and its first bead under.
const THE_TREES_TITLE: &str = "Every outside program";
const THE_FIRST_BEADS_TITLE: &str = "Change sources";

/// A click on a bead's row, and then Enter: the window that opens names the
/// bead drawn on that row rather than the one the selection was on.
#[test]
fn a_click_on_a_beads_row_selects_the_bead_drawn_there() {
    assert_eq!(
        the_window_a_click_opens(THE_FIRST_BEADS_TITLE).as_deref(),
        Some(THE_FIRST_BEAD),
        "the click landed on the first bead's row, and the window that opened \
         is not that bead's"
    );
}

/// The same with the click landing where the selection already is, which is
/// what makes the test above about the click: a click that moved nothing at
/// all would leave the selection on the tree's header.
#[test]
fn a_click_on_the_row_the_selection_rests_on_opens_that_row() {
    assert_eq!(
        the_window_a_click_opens(THE_TREES_TITLE).as_deref(),
        Some(THE_TREE),
        "the click landed on the tree's header, and the window that opened is \
         not the tree's"
    );
}

/// The word the foot says a copied id with, from `view::phrase`.
const COPIED: &str = "copied";

/// `y` puts the selected bead's id on the foot, and a key the mapping answers
/// with nothing takes it off again for being a press.
#[test]
fn a_key_bound_to_nothing_still_takes_the_copied_id_off_the_foot() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (said, _) = run.after([walked(), typed("y")]);
    assert!(
        says(&said, COPIED),
        "`y` put nothing on the foot, so there was never a line for the next \
         press to take off: {said:#?}"
    );

    let (after, _) = run.after([walked(), typed("y"), typed("z")]);
    assert!(
        !says(&after, COPIED),
        "the reader has pressed something since, and the foot still says what \
         they copied: {after:#?}"
    );
}

/// A pane working in the project and on no bead, which is the forest's last
/// row.
const THE_PANE: &str = "wT:p7";

/// A tree shorter than the screen leaves the band half of it: the rule and
/// nineteen of the pane's lines on forty rows. What the frame found room for
/// is what the next read of the pane asks for, so the ask says the frame told
/// the band.
#[test]
fn a_short_tree_on_a_tall_screen_shows_half_a_screen_of_the_pane() {
    let (screen, asking) = Run::over("[]").with_panes(&[THE_PANE]).after([typed("G")]);
    assert_eq!(
        asking.reads().last().map(String::as_str),
        Some(format!("{THE_PANE} {}", ROWS / 2 - 1).as_str()),
        "the read did not ask for a band of half the screen: {screen:#?}"
    );
}

/// Once the provider has answered, the band asks for its pane again on its
/// own clock, with nothing else to wake the loop: the one project was read
/// months before the frame, so its age holds the frame far longer than a
/// test waits.
///
/// The channel stays open until the second ask arrives or `A_MOMENT` is up,
/// so a band that forgot its clock fails on the count rather than hanging.
#[test]
fn the_band_asks_for_its_pane_again_on_its_own_clock() {
    let run = Run::over("[]").with_panes(&[THE_PANE]);
    let (mut screen, asking) = run.screen();
    let (to, events) = mpsc::channel();
    for event in run.events([
        typed("G"),
        vec![Event::Tailed(read(THE_PANE, &["rebuilding"]))],
    ]) {
        to.send(event)
            .expect("the loop's end of the channel is open");
    }
    let watching = asking.clone();
    thread::spawn(move || {
        let giving_up = Instant::now() + A_MOMENT;
        while watching.reads().len() < 2 && Instant::now() < giving_up {
            thread::sleep(Duration::from_millis(10));
        }
        drop(to);
    });

    driven(&mut screen, &events);

    assert_eq!(
        asking.reads().len(),
        2,
        "the band asked for its pane {:?} after the provider answered once",
        asking.reads()
    );
}

/// Tab moves the window's ring onto the first bead's parent, and Enter goes
/// there.
fn the_parent_followed() -> Vec<Event> {
    pressed([KeyCode::Tab, KeyCode::Enter])
}

/// Following the parent moves the forest to it and redraws the window there.
#[test]
fn following_a_bead_the_window_names_takes_the_reader_to_it() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (opened, _) = run.after([walked(), the_first_bead_shown()]);
    assert_eq!(
        window_over(&opened).as_deref(),
        Some(THE_FIRST_BEAD),
        "no window opened over the first bead: {opened:#?}"
    );

    let (followed, _) = run.after([walked(), the_first_bead_shown(), the_parent_followed()]);
    assert_eq!(
        window_over(&followed).as_deref(),
        Some(THE_TREE),
        "the window is not on the bead that was followed: {followed:#?}"
    );
}

/// And `Esc` comes back to the bead it was followed from, rather than out to
/// the forest.
#[test]
fn the_way_back_returns_to_the_bead_the_reference_was_followed_from() {
    let (back, _) = Run::over(THE_DESCRIBED_SUBTREE).after([
        walked(),
        the_first_bead_shown(),
        the_parent_followed(),
        pressed([KeyCode::Esc]),
    ]);
    assert_eq!(
        window_over(&back).as_deref(),
        Some(THE_FIRST_BEAD),
        "the way back did not return to the bead the reference was followed \
         from: {back:#?}"
    );
}

/// A word of the opening lines of the first bead's description that its
/// title stops short of, and one of its last lines. The window is far too
/// short for both at once.
const THE_TOP_OF_THE_BEAD: &str = "shape";
const THE_FOOT_OF_THE_BEAD: &str = "twice";

/// Notches enough to reach the foot of that bead from its top, and more.
const NOTCHES: usize = 40;

/// The wheel over the bead window moves the window down the bead.
#[test]
fn the_wheel_moves_the_bead_window_down_its_bead() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (at_the_top, _) = run.after([walked(), the_first_bead_shown()]);
    assert!(
        says(&at_the_top, THE_TOP_OF_THE_BEAD) && !says(&at_the_top, THE_FOOT_OF_THE_BEAD),
        "the window opens at the top of its bead, and this one did not: \
         {at_the_top:#?}"
    );

    let (wheeled, _) = run.after([
        walked(),
        the_first_bead_shown(),
        (0..NOTCHES).map(|_| Event::Scrolled(Notch::Down)).collect(),
    ]);
    assert!(
        says(&wheeled, THE_FOOT_OF_THE_BEAD),
        "{NOTCHES} notches of the wheel left the window where it was: \
         {wheeled:#?}"
    );
}

/// The capture with the first bead taken out of it, which is a bead that has
/// left the tracker.
fn without_the_first_bead() -> String {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("a capture of bd list --json");
    let kept: Vec<serde_json::Value> = rows
        .into_iter()
        .filter(|row| row["id"] != THE_FIRST_BEAD)
        .collect();
    assert_eq!(kept.len(), 4, "the capture has to have held that bead");
    serde_json::to_string(&kept).expect("rows serialise")
}

/// A collection that no longer holds the bead the window is on takes the
/// window down: drawn from the selection, it would otherwise show another
/// bead under a title the reader did not open.
#[test]
fn a_collection_that_drops_the_shown_bead_takes_the_window_down() {
    let (after, _) = Run::over(THE_DESCRIBED_SUBTREE).after([
        walked(),
        the_first_bead_shown(),
        vec![Run::over(&without_the_first_bead()).collection()],
    ]);
    assert_eq!(
        window_over(&after),
        None,
        "the tracker no longer holds that bead and a window is still up: \
         {after:#?}"
    );
}

/// And a collection that still holds it leaves the window up, or the test
/// above is met by a window that closes on every collection.
#[test]
fn a_collection_that_keeps_the_shown_bead_leaves_the_window_up() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (after, _) = run.after([walked(), the_first_bead_shown(), vec![run.collection()]]);
    assert_eq!(
        window_over(&after).as_deref(),
        Some(THE_FIRST_BEAD),
        "the tracker still holds that bead and its window has gone: {after:#?}"
    );
}

/// The whole of the bead window's key row and of the forest's, and a word of
/// each that the other does not say, for the absences: `? keys` is on both.
const THE_WINDOWS_KEYS: &str = "Esc back   ? keys   Tab related   y id";
const THE_FORESTS_KEYS: &str = "a all   ? keys   / find   q quit";
const A_WORD_ONLY_THE_FOREST_SAYS: &str = "q quit";
const A_WORD_ONLY_THE_WINDOW_SAYS: &str = "Tab related";

fn foot(screen: &[String]) -> &str {
    screen.last().expect("a screen with rows on it")
}

/// Opening a bead puts the window's keys on the foot, and leaving it puts the
/// forest's back. The reading before the bead is opened is what makes the
/// two after it mean something.
#[test]
fn the_foot_says_the_windows_keys_while_it_is_up_and_the_forests_when_it_has_gone() {
    let run = Run::over(THE_DESCRIBED_SUBTREE);
    let (forest, _) = run.after([walked()]);
    assert!(
        foot(&forest).contains(THE_FORESTS_KEYS),
        "the forest's own keys are not on its foot: {forest:#?}"
    );

    let (window, _) = run.after([walked(), the_first_bead_shown()]);
    assert!(
        foot(&window).contains(THE_WINDOWS_KEYS),
        "the bead window is up and its keys are not on the foot: {window:#?}"
    );
    assert!(
        !foot(&window).contains(A_WORD_ONLY_THE_FOREST_SAYS),
        "the bead window is up and the forest's keys are still on the foot: \
         {window:#?}"
    );

    let (back, _) = run.after([walked(), the_first_bead_shown(), pressed([KeyCode::Esc])]);
    assert!(
        foot(&back).contains(THE_FORESTS_KEYS),
        "the window has gone and the forest's keys have not come back: {back:#?}"
    );
    assert!(
        !foot(&back).contains(A_WORD_ONLY_THE_WINDOW_SAYS),
        "the window has gone and its keys are still on the foot: {back:#?}"
    );
}

/// What the same command said about a project of six loose roots and two
/// small trees: enough lines for a short screen's forest to scroll by more
/// than a notch.
const THE_LOOSE_ROOTS: &str = include_str!("../../../../tests/fixtures/bulk_loose_roots.json");

/// Nine rows leave the forest five, over nine lines, so the furthest it can
/// scroll is four: one further than a notch goes.
const NINE_ROWS: u16 = 9;

/// The fourth line of the forest, which is on screen before the notch and
/// after it.
const A_ROOT_THE_NOTCH_KEEPS_ON_SCREEN: &str = "dun-b1";

/// How far one notch moves the view for a run whose config says nothing.
/// Written out rather than read off the default, which would agree with any
/// number it was given.
const THREE_LINES: u16 = 3;

/// One notch of the wheel moves the forest three lines down.
///
/// Asserted as the distance one row travelled rather than the row it arrived
/// on, which is the same for every notch big enough to reach the end of the
/// forest.
#[test]
fn a_notch_moves_the_forest_three_lines() {
    let run = Run {
        rows: NINE_ROWS,
        ..Run::over(THE_LOOSE_ROOTS)
    };
    let (before, _) = run.after([typed("agj")]);
    let was = the_one_row(&before, A_ROOT_THE_NOTCH_KEEPS_ON_SCREEN);

    let (after, _) = run.after([typed("agj"), vec![Event::Scrolled(Notch::Down)]]);
    let now = the_one_row(&after, A_ROOT_THE_NOTCH_KEEPS_ON_SCREEN);

    assert_eq!(
        was.checked_sub(now),
        Some(THREE_LINES),
        "one notch moved the view from row {was} to row {now}: {after:#?}"
    );
}
