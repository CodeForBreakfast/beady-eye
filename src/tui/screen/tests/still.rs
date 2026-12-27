//! A screen is drawn again only where something on it has changed, which is
//! asked of the real `Screen` over the frame it last drew: a mark or an age no
//! row of that frame shows sets no deadline and answers no telling, and one
//! brought back onto the screen is drawn as it stands and goes on moving.

use super::*;
use crate::tui::drive::tests::{
    a_run_reading, at_once, nothing_armed, nothing_watched, polling_every_interval, waiting,
};
use crate::tui::drive::{drive, Event};
use crate::view::phrase::FRAME;
use ratatui::backend::TestBackend;
use std::mem::ManuallyDrop;
use std::sync::mpsc;

const WIDE: u16 = 80;

/// Wide enough for the grove's counts, and not for an age beside its name.
const NARROW: u16 = 20;

const TALL: u16 = 40;

/// Short enough that a grove opened out does not fit on it.
const SHORT: u16 = 12;

/// Every instant a test here measures a mark's frame from is an even number of
/// seconds on, which is a whole number of frames.
fn seconds(count: i64) -> chrono::TimeDelta {
    chrono::TimeDelta::seconds(count)
}

fn screen_over(snapshot: Snapshot, columns: u16, rows: u16) -> Screen<TestBackend> {
    screen_of_a_run(shown(snapshot), columns, rows)
}

fn screen_of_a_run(shown: Shown, columns: u16, rows: u16) -> Screen<TestBackend> {
    Screen {
        terminal: ManuallyDrop::new(
            Terminal::new(TestBackend::new(columns, rows)).expect("a test backend"),
        ),
        shown,
    }
}

/// A grove of `beads`, read at the instant every frame here is counted from.
fn a_grove_read(beads: usize) -> Snapshot {
    let mut snapshot = a_grove(beads);
    snapshot.read_at.insert("grove".to_string(), an_instant());
    snapshot
}

/// The same grove with a second project under it, read at the same instant.
fn a_grove_over_a_ferry(beads: usize) -> Snapshot {
    let mut snapshot = a_grove_read(beads);
    let mut ferry = Tree::clone(&snapshot.collected[0]);
    ferry.project = "ferry".to_string();
    ferry.beads.truncate(1);
    ferry.children = vec![Vec::new()];
    ferry.beads[0].project = "ferry".to_string();
    let ferry = Arc::new(ferry);
    snapshot.trees.push(Arc::clone(&ferry));
    snapshot.collected.push(ferry);
    snapshot.projects.push("ferry".to_string());
    snapshot.read_at.insert("ferry".to_string(), an_instant());
    snapshot
}

fn grove() -> Wanted {
    Wanted::Project("grove".to_string())
}

fn frame_at(screen: &mut Screen<TestBackend>, showing: Showing, now: DateTime<Utc>) -> Vec<String> {
    screen.draw(showing, now).expect("a draw into memory");
    Painted::read(screen.terminal.backend().buffer()).rows()
}

/// The row a project's own line is on, with what it says of its freshness.
fn line_of<'a>(frame: &'a [String], project: &str) -> Option<&'a str> {
    frame
        .iter()
        .find(|row| row.contains(&format!("▾ {project}")) || row.contains(&format!("▸ {project}")))
        .map(String::as_str)
}

/// A grove opened out on a short screen and turned down past its own line.
fn a_grove_scrolled_off_its_line() -> Screen<TestBackend> {
    let mut screen = screen_over(a_grove_read(30), WIDE, SHORT);
    screen.apply(Action::ExpandForest);
    frame_at(&mut screen, Showing::Forest, an_instant());
    assert!(screen.scrolled(Notch::Down));
    let frame = frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(line_of(&frame, "grove"), None, "{frame:#?}");
    screen
}

#[test]
fn a_screen_with_no_mark_and_no_age_on_it_is_never_due_again() {
    let mut screen = a_grove_scrolled_off_its_line();
    assert_eq!(screen.holds_for(an_instant()), None, "for its age");

    assert!(!screen.collecting(&[reading(grove(), an_instant())]));
    assert_eq!(screen.holds_for(an_instant()), None, "for its mark");
    assert!(!screen.lapsed(&["grove".to_string()]));
}

/// A project read and not drawn has no line, so nothing of it is on the
/// screen beside a project whose age is.
#[test]
fn a_project_the_screen_does_not_draw_sets_no_deadline() {
    let mut snapshot = a_grove_read(2);
    snapshot.read_at.insert(
        "grove".to_string(),
        an_instant() - chrono::TimeDelta::hours(2),
    );
    snapshot.read_at.insert("ferry".to_string(), an_instant());
    let mut screen = screen_over(snapshot, WIDE, TALL);
    frame_at(&mut screen, Showing::Forest, an_instant());

    assert_eq!(
        screen.holds_for(an_instant()),
        Some(Duration::from_secs(60 * 60)),
        "the drawn project's hour, not the other's second"
    );
    assert!(!screen.collecting(&[reading(ferry(), an_instant())]));
    assert_eq!(
        screen.holds_for(an_instant()),
        Some(Duration::from_secs(60 * 60))
    );
}

#[test]
fn a_line_scrolled_back_is_drawn_as_it_stands_and_goes_on_moving() {
    let mut screen = a_grove_scrolled_off_its_line();
    let later = an_instant() + seconds(8);
    screen.collecting(&[reading(grove(), later)]);

    assert!(screen.scrolled(Notch::Up));
    let frame = frame_at(&mut screen, Showing::Forest, later);

    let line = line_of(&frame, "grove").expect("the line is back");
    assert!(line.contains("8s ago"), "{line:?}");
    assert!(!line.contains('✓'), "it is being read: {line:?}");
    assert_eq!(screen.holds_for(later), Some(FRAME));
    assert!(screen.collecting(&[]), "and it says when the read is over");
    assert_eq!(screen.holds_for(later), Some(Duration::from_secs(1)));
}

/// The bead window goes over the project's line, and closing it is a change
/// of its own that puts the line back.
#[test]
fn a_line_under_the_bead_window_waits_for_the_window_to_close() {
    let mut screen = screen_over(a_grove_read(2), WIDE, TALL);
    screen.apply(Action::ExpandForest);
    frame_at(&mut screen, Showing::Forest, an_instant());
    screen.apply(Action::Move(Motion::NextRow));
    assert!(screen.apply(Action::ShowBead));

    let covered = frame_at(&mut screen, Showing::Bead, an_instant());
    assert_eq!(line_of(&covered, "grove"), None, "{covered:#?}");
    assert_eq!(screen.holds_for(an_instant()), None);
    assert!(!screen.collecting(&[reading(grove(), an_instant())]));

    let later = an_instant() + seconds(8);
    let uncovered = frame_at(&mut screen, Showing::Forest, later);
    let line = line_of(&uncovered, "grove").expect("the line is back");
    assert!(line.contains("8s ago"), "{line:?}");
    assert_eq!(screen.holds_for(later), Some(FRAME));
}

/// Hiding the band gives the forest its rows, and the line one of them now
/// shows is dated as it stands.
#[test]
fn a_line_the_band_kept_off_the_screen_is_dated_once_the_band_goes() {
    let mut screen = screen_over(a_grove_over_a_ferry(6), WIDE, 14);
    screen.apply(Action::ExpandForest);
    let banded = frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(line_of(&banded, "ferry"), None, "{banded:#?}");
    assert!(!screen.collecting(&[reading(ferry(), an_instant())]));

    assert!(screen.apply(Action::ToggleTail));
    let later = an_instant() + seconds(4);
    let whole = frame_at(&mut screen, Showing::Forest, later);

    let line = line_of(&whole, "ferry").expect("the line has a row");
    assert!(line.contains("4s ago"), "{line:?}");
    assert_eq!(screen.holds_for(later), Some(FRAME));
}

/// A resize is drawn whatever is on the screen, and the frame it draws says
/// what the next one waits for.
#[test]
fn a_line_a_resize_makes_room_on_is_dated_as_it_stands() {
    let mut screen = screen_over(a_grove_read(2), NARROW, TALL);
    let cramped = frame_at(&mut screen, Showing::Forest, an_instant());
    let line = line_of(&cramped, "grove").expect("the line is drawn");
    assert!(!line.contains("ago"), "{line:?}");
    assert!(!screen.collecting(&[reading(grove(), an_instant())]));

    screen.terminal.backend_mut().resize(WIDE, TALL);
    let later = an_instant() + seconds(4);
    let wide = frame_at(&mut screen, Showing::Forest, later);

    let line = line_of(&wide, "grove").expect("the line is drawn");
    assert!(line.contains("4s ago"), "{line:?}");
    assert_eq!(screen.holds_for(later), Some(FRAME));
}

/// An age a row has no room for may fit once it is said in the next unit up:
/// `1m ago` is a column shorter than `59s ago`. So the row is due then, and
/// at no second before it.
#[test]
fn a_row_with_no_room_for_an_age_is_due_only_when_the_age_gets_shorter() {
    let ages = |screen: &mut Screen<TestBackend>, after: i64| {
        let frame = frame_at(screen, Showing::Forest, an_instant() + seconds(after));
        let line = line_of(&frame, "grove").expect("the line is drawn");
        line.contains("ago")
    };
    let columns = (NARROW..WIDE)
        .find(|columns| {
            let mut screen = screen_over(a_grove_read(2), *columns, TALL);
            ages(&mut screen, 60) && !ages(&mut screen, 59)
        })
        .expect("a width that fits the one and not the other");
    let mut screen = screen_over(a_grove_read(2), columns, TALL);

    assert!(!ages(&mut screen, 20));
    assert_eq!(
        screen.holds_for(an_instant() + seconds(20)),
        Some(Duration::from_secs(40))
    );
    assert!(ages(&mut screen, 60));
    assert_eq!(
        screen.holds_for(an_instant() + seconds(60)),
        Some(Duration::from_secs(60)),
        "and the age it now says goes on moving"
    );
}

/// The filter holds the grove's beads back, and the line under them comes up
/// onto the screen.
#[test]
fn a_line_the_filter_brings_on_is_dated_as_it_stands() {
    let mut screen = screen_over(a_grove_over_a_ferry(30), WIDE, SHORT);
    screen.apply(Action::Move(Motion::NextRow));
    screen.apply(Action::ExpandSubtree);
    let opened = frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(line_of(&opened, "ferry"), None, "{opened:#?}");
    assert!(!screen.collecting(&[reading(ferry(), an_instant())]));

    assert!(screen.apply(Action::ToggleFilter));
    let later = an_instant() + seconds(6);
    let filtered = frame_at(&mut screen, Showing::Forest, later);

    let line = line_of(&filtered, "ferry").expect("the line is drawn");
    assert!(line.contains("6s ago"), "{line:?}");
    assert_eq!(screen.holds_for(later), Some(FRAME));
}

/// A project no collection has read draws its line with nothing beside its
/// name, so a read of it is a mark the line has yet to show.
#[test]
fn the_first_read_of_a_project_puts_a_mark_on_its_line() {
    let awaiting = Snapshot::awaiting(
        vec!["grove".to_string()],
        Vec::new(),
        "herdr",
        Scope::default(),
        Filter::LiveAgents,
        an_instant(),
    );
    let mut screen = screen_over(awaiting, WIDE, TALL);
    frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(screen.holds_for(an_instant()), None);

    assert!(screen.collecting(&[reading(grove(), an_instant())]));
    frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(screen.holds_for(an_instant()), Some(FRAME));
}

/// Two reads can name one project, and its line says how long the first has
/// been on its way. One asked for behind it changes nothing on the line.
#[test]
fn a_read_queued_behind_another_changes_no_line() {
    let mut screen = screen_over(a_grove_read(2), WIDE, TALL);
    let first = reading(grove(), an_instant());
    assert!(screen.collecting(std::slice::from_ref(&first)));
    frame_at(&mut screen, Showing::Forest, an_instant());

    let queued = reading(Wanted::Everything, an_instant() + seconds(1));
    assert!(!screen.collecting(&[first, queued.clone()]));
    assert!(
        screen.collecting(&[queued]),
        "the one it said has come back"
    );
}

// ---- what a collection changes --------------------------------------------

/// The same snapshot read again: what a collection that found nothing moved
/// brings back, dated later.
fn read_again(snapshot: &Snapshot, project: &str, at: DateTime<Utc>) -> Snapshot {
    let mut again = snapshot.clone();
    again.generated_at = at;
    again.read_at.insert(project.to_string(), at);
    again
}

#[test]
fn a_collection_that_found_nothing_moved_changes_only_the_age_it_moves() {
    let read = a_grove_over_a_ferry(30);
    let mut screen = screen_over(read.clone(), WIDE, SHORT);
    screen.apply(Action::ExpandForest);
    let frame = frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(line_of(&frame, "ferry"), None, "{frame:#?}");
    let later = an_instant() + seconds(8);

    let ferry_read = read_again(&read, "ferry", later);
    assert!(!screen.collected(ferry_read.clone()), "no row says it");
    assert!(
        screen.collected(read_again(&ferry_read, "grove", later)),
        "the grove's line says when it was read"
    );
    let frame = frame_at(&mut screen, Showing::Forest, later);
    let line = line_of(&frame, "grove").expect("the line is drawn");
    assert!(line.contains("0s ago"), "{line:?}");
}

/// A vouch moves a project's age as the read it saves would have, and no
/// other project's.
#[test]
fn a_vouch_changes_only_the_age_of_the_project_it_is_of() {
    let mut screen = screen_over(a_grove_over_a_ferry(30), WIDE, SHORT);
    screen.apply(Action::ExpandForest);
    frame_at(&mut screen, Showing::Forest, an_instant());
    let later = an_instant() + seconds(8);

    assert!(!screen.vouched("ferry", later), "no row says it");
    assert!(!screen.vouched("arkham", later), "nor was that ever read");
    assert!(screen.vouched("grove", later));
    assert!(!screen.vouched("grove", later), "and it says so already");
    let late = an_instant() + seconds(4);
    assert!(!screen.vouched("grove", late), "nor does one heard late");

    let frame = frame_at(&mut screen, Showing::Forest, later);
    let line = line_of(&frame, "grove").expect("the line is drawn");
    assert!(line.contains("0s ago"), "{line:?}");
}

/// Trees built again and the same are no change, and the ones before them are
/// let go rather than held beside them.
#[test]
fn trees_built_again_as_they_were_change_nothing_and_replace_the_last() {
    let mut screen = screen_over(a_grove_read(2), WIDE, TALL);
    frame_at(&mut screen, Showing::Forest, an_instant());
    let last = Arc::downgrade(&screen.shown.forest.snapshot().collected[0]);

    assert!(!screen.collected(a_grove_read(2)));
    assert!(last.upgrade().is_none(), "the last trees are still held");
}

#[test]
fn a_collection_that_moved_a_bead_changes_the_screen() {
    let read = a_grove_read(2);
    let mut screen = screen_over(read.clone(), WIDE, TALL);
    screen.apply(Action::ExpandForest);
    frame_at(&mut screen, Showing::Forest, an_instant());
    let mut moved = read;
    let mut tree = Tree::clone(&moved.collected[0]);
    tree.beads[1].title = "a bead felled overnight".to_string();
    let tree = Arc::new(tree);
    moved.trees = vec![Arc::clone(&tree)];
    moved.collected = vec![tree];

    assert!(screen.collected(moved));
    let frame = frame_at(&mut screen, Showing::Forest, an_instant());
    assert!(
        frame.iter().any(|row| row.contains("felled overnight")),
        "{frame:#?}"
    );
}

/// The first read of a project that holds nothing takes its waiting line
/// away, with no tree changed.
#[test]
fn a_first_read_that_found_no_work_changes_the_screen() {
    let mut waiting = a_grove_read(2);
    waiting.projects.push("ferry".to_string());
    let mut screen = screen_over(waiting.clone(), WIDE, TALL);
    let frame = frame_at(&mut screen, Showing::Forest, an_instant());
    assert!(line_of(&frame, "ferry").is_some(), "{frame:#?}");

    assert!(screen.collected(read_again(&waiting, "ferry", an_instant())));
    let frame = frame_at(&mut screen, Showing::Forest, an_instant());
    assert_eq!(line_of(&frame, "ferry"), None, "{frame:#?}");
}

/// The bead window says a write is waiting to be read until a read begun
/// since lands, and that read may find nothing else moved.
#[test]
fn a_read_that_catches_up_with_a_write_changes_the_window() {
    let read = a_grove_read(2);
    let mut screen = screen_over(read.clone(), WIDE, TALL);
    screen.apply(Action::ExpandForest);
    screen.apply(Action::Move(Motion::NextRow));
    assert!(screen.apply(Action::ShowBead));
    let on = screen
        .shown
        .viewing
        .as_ref()
        .expect("the window is on a bead")
        .bead
        .clone();
    screen.shown.unread.handed(on.clone(), Write::Close);
    screen.wrote(&Wrote {
        bead: on,
        write: Write::Close,
        refused: None,
        at: an_instant() + seconds(2),
    });
    frame_at(&mut screen, Showing::Bead, an_instant() + seconds(2));

    let before_the_write = read_again(&read, "grove", an_instant() + seconds(1));
    assert!(!screen.collected(before_the_write.clone()));
    let since_the_write = read_again(&before_the_write, "grove", an_instant() + seconds(3));
    assert!(screen.collected(since_the_write));
}

/// A write that moved nothing the watcher holds brings no read back, and its
/// word that nothing has moved since is what the write was waiting for.
#[test]
fn a_vouch_from_after_a_write_catches_up_with_it() {
    let mut screen = screen_over(a_grove_read(2), WIDE, TALL);
    screen.apply(Action::ExpandForest);
    screen.apply(Action::Move(Motion::NextRow));
    assert!(screen.apply(Action::ShowBead));
    let viewing = screen.shown.viewing.as_ref();
    let on = viewing.expect("the window is on a bead").bead.clone();
    screen.shown.unread.handed(on.clone(), Write::Close);
    screen.wrote(&Wrote {
        bead: on,
        write: Write::Close,
        refused: None,
        at: an_instant() + seconds(2),
    });
    frame_at(&mut screen, Showing::Bead, an_instant() + seconds(2));

    assert!(!screen.vouched("grove", an_instant() + seconds(1)));
    assert!(screen.vouched("grove", an_instant() + seconds(3)));
}

/// What leaves the foot on a clock still leaves on time with no mark and no
/// age on the screen beside it.
#[test]
fn a_notice_settled_at_startup_retires_with_no_age_on_the_screen() {
    let started = an_instant();
    let mut screen = screen_of_a_run(
        shown_saying(a_grove_read(30), vec![Notice::NoInboundChannel], started),
        WIDE,
        SHORT,
    );
    screen.apply(Action::ExpandForest);
    frame_at(&mut screen, Showing::Forest, started);
    screen.scrolled(Notch::Down);
    let frame = frame_at(&mut screen, Showing::Forest, started);
    assert_eq!(line_of(&frame, "grove"), None, "{frame:#?}");

    assert_eq!(screen.holds_for(started), Some(Duration::from_secs(60)));
    let retired = started + seconds(60);
    frame_at(&mut screen, Showing::Forest, retired);
    assert_eq!(screen.holds_for(retired), None);
}

// ---- the loop over the screen ----------------------------------------------

/// How many frames the loop draws for `events`, past the one it opens on.
fn frames_drawn_for(screen: &mut Screen<TestBackend>, events: Vec<Event>) -> usize {
    let (ask, _asked) = mpsc::channel();
    let before = screen.terminal.get_frame().count();
    drive(
        screen,
        &waiting(events),
        &ask,
        at_once(),
        a_run_reading(nothing_armed()),
        &polling_every_interval(),
        nothing_watched(),
    )
    .expect("the loop runs");
    screen.terminal.get_frame().count() - before - 1
}

/// Asking for a read, the read coming back with nothing moved and a redraw
/// under the focus in force each pass without a frame where no line on the
/// screen says so, and a bead that moved is drawn at once.
#[test]
fn the_loop_draws_only_what_changes_the_screen() {
    let mut screen = a_grove_scrolled_off_its_line();
    let again = read_again(&a_grove_read(30), "grove", Utc::now());
    let quiet = |snapshot: &Snapshot| {
        vec![
            Event::Changed(grove()),
            Event::Collected(Box::new(snapshot.clone())),
            Event::Redrawn(Box::new(snapshot.clone())),
        ]
    };

    assert_eq!(frames_drawn_for(&mut screen, quiet(&again)), 0);

    let moved = Event::Collected(Box::new(read_again(&a_grove_read(31), "grove", Utc::now())));
    assert_eq!(frames_drawn_for(&mut screen, vec![moved]), 1);
}

/// The same events with the project's line on the screen are each drawn: its
/// mark starts turning, and its age starts over.
#[test]
fn the_loop_draws_a_read_of_a_project_whose_line_is_on_the_screen() {
    let mut screen = screen_over(a_grove_read(2), WIDE, TALL);
    let again = read_again(&a_grove_read(2), "grove", Utc::now());

    assert_eq!(
        frames_drawn_for(&mut screen, vec![Event::Changed(grove())]),
        1
    );
    assert_eq!(
        frames_drawn_for(&mut screen, vec![Event::Collected(Box::new(again))]),
        1
    );
}

/// A read that comes back without dating its project again still takes the
/// turning mark off the line.
#[test]
fn the_loop_draws_a_read_ending_whatever_it_brought_back() {
    let mut screen = screen_over(a_grove_read(2), WIDE, TALL);
    let undated = Event::Collected(Box::new(a_grove_read(2)));

    assert_eq!(
        frames_drawn_for(&mut screen, vec![Event::Changed(grove()), undated]),
        2
    );
}
