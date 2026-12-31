//! What a reader with a tracker and nothing else sees.
//!
//! The commonest machine `bdi` will ever run on, and the one no test could
//! reach before: it has bd, it has no herdr, and it has never heard of one.

mod terminal;

use std::path::Path;
use std::time::Duration;

use terminal::driver::{Driven, GIVING_UP};
use terminal::shims::{shims_first_with_nothing_called, ShimmedTracker};
use terminal::{a_home_naming_one_project, contains, ENTER_ALTERNATE_SCREEN};

const ROWS: u16 = 40;
const COLS: u16 = 120;

/// A gap this long between bytes means the collection is over and drawn.
const A_SILENCE: Duration = Duration::from_millis(300);

/// What `bd list --all --json` said about this project's own tracker.
const THE_TRACKER: &str = include_str!("fixtures/bd_list.json");

/// The one root in that capture. No pane sits in the temp `HOME`, so this row
/// is on the screen only because a run with no panes draws every tree.
const THE_ROOT: &[u8] = "bdi-2bb".as_bytes();

/// One word of the foot notice, *no herdr session · agents are not shown*,
/// that nothing else `bdi` writes says. One word rather than the
/// phrase, because a repaint reaches the wire a word at a time with a cursor
/// move where each space would be.
///
/// *herdr* would be the wrong word, because it is on the key row.
const A_WORD_OF_THE_NOTICE: &[u8] = "shown".as_bytes();

/// A `bdi` run against a tracker holding the capture, in `environment`.
fn drawn_by(bdi: &mut Driven) -> Vec<u8> {
    bdi.read_until(ENTER_ALTERNATE_SCREEN, GIVING_UP);
    bdi.settle(A_SILENCE, GIVING_UP);
    bdi.everything()
}

/// The tracker every run here reads, beside a `HOME` naming its project.
fn a_project_in(home: &Path) -> ShimmedTracker {
    let tracker = ShimmedTracker::beside(home);
    tracker.holds(THE_TRACKER);
    tracker
}

/// A machine with nothing installed to provide agents draws its
/// work and is not warned about a program it has never had.
#[test]
fn a_run_with_no_provider_installed_draws_every_tree_and_is_not_warned() {
    let home = a_home_naming_one_project("no-provider");
    let tracker = a_project_in(&home);
    let mut environment = tracker.environment();
    environment.retain(|(key, _)| key != "PATH");
    environment.push(shims_first_with_nothing_called("herdr", &home));

    let mut bdi = Driven::bdi(ROWS, COLS, home.clone(), &environment);
    let drawn = drawn_by(&mut bdi);

    assert!(
        contains(&drawn, THE_ROOT),
        "the tracker's root was not drawn: {}",
        bdi.timeline()
    );
    assert!(
        !contains(&drawn, A_WORD_OF_THE_NOTICE),
        "a machine with no herdr was warned about herdr: {}",
        bdi.timeline()
    );
}
