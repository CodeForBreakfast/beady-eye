//! `F` draws the selected bead as the only root, and `F` again puts the
//! forest back. The selected bead is on the screen once all of it is back,
//! however long the bead was focused for.
//!
//! Focused for long enough, `bdi` is left holding only the focused tree, so the
//! forest comes back in two parts, and the second moves the bead down it.

// This needs only some of what the dataset offers.
#[allow(dead_code)]
mod invented;
mod terminal;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use invented::Size;
use ratatui::style::Modifier;
use terminal::driver::{Driven, Mark};
use terminal::screen::{Screen, Seen};

const ROWS: u16 = 50;
const COLS: u16 = 160;

/// Long enough for a debug build to read the dataset on a busy machine.
const PATIENCE: Duration = Duration::from_secs(60);

const A_GLANCE: Duration = Duration::from_millis(5);

const AT_ONCE: Duration = Duration::ZERO;

/// Long enough, once the bead is focused, for its tree to be built on its own.
const HALF_A_SECOND: Duration = Duration::from_millis(500);

/// The mark of a project whose read is on its way. It turns by the clock, so
/// one that stands still on the hour leaves it at this.
const BEING_READ: &str = "⠋";

const THE_BEAD: &str = "Reopen the old crossing";

/// What the foot says of the search until the next key is pressed.
const THE_ONLY_MATCH: &str = "the only match";

/// The line drawn just above the bead, in the tree before its own. It is drawn
/// while the whole forest is and not while the bead is focused.
const THE_LINE_ABOVE: &str = "Re-fit the quiet ferry before the brass harbour";

/// A `bdi` reading the dataset, and what its terminal shows.
struct Reading {
    bdi: Driven,
    screen: Screen,
    heard: Mark,
}

impl Reading {
    fn of(dataset: &Path) -> Self {
        let mut run = Command::new("sh");
        run.arg(dataset.join("run")).arg(env!("CARGO_BIN_EXE_bdi"));
        let bdi = Driven::started_by(run, ROWS, COLS);
        Self {
            heard: bdi.start(),
            screen: Screen::new(ROWS, COLS),
            bdi,
        }
    }

    fn shows(&mut self) -> Seen {
        let heard = self.bdi.heard_since(&mut self.heard);
        self.screen.take(&heard);
        self.screen.seen()
    }

    #[track_caller]
    fn wait_until(&mut self, wanted: &str, shown: impl Fn(&Seen) -> bool) {
        let giving_up = Instant::now() + PATIENCE;
        loop {
            let seen = self.shows();
            if shown(&seen) {
                return;
            }
            assert!(
                Instant::now() < giving_up,
                "never {wanted}:\n{}",
                seen.text()
            );
            std::thread::sleep(A_GLANCE);
        }
    }
}

fn the_dataset() -> PathBuf {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .expect("cargo made the directory")
        .join(format!("put-back-{}", std::process::id()));
    if directory.exists() {
        std::fs::remove_dir_all(&directory).expect("an earlier run's is ours to clear");
    }
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    invented::fill(Size::Typical, &directory, &directory).expect("the dataset is ours to write");
    directory
}

fn is_drawn(seen: &Seen, title: &str) -> bool {
    seen.text().contains(title)
}

fn the_bead_is_selected(seen: &Seen) -> bool {
    (0..seen.rows.len()).any(|row| {
        let is_selected = seen.rows[row]
            .iter()
            .any(|cell| cell.look.attributes.contains(Modifier::REVERSED));
        is_selected && seen.row(row).contains(THE_BEAD)
    })
}

fn is_focused(seen: &Seen) -> bool {
    the_bead_is_selected(seen) && !is_drawn(seen, THE_LINE_ABOVE)
}

fn is_put_back(seen: &Seen) -> bool {
    the_bead_is_selected(seen) && is_drawn(seen, THE_LINE_ABOVE)
}

#[test]
fn the_selected_bead_is_on_the_screen_once_the_forest_is_put_back() {
    let dataset = the_dataset();
    for focused_for in [AT_ONCE, HALF_A_SECOND] {
        let mut reading = Reading::of(&dataset);
        reading.wait_until("read every project", |seen| {
            is_drawn(seen, "kadath  ✓") && !is_drawn(seen, BEING_READ)
        });
        reading.bdi.send(b"/reopen the old\r");
        reading.wait_until("found the bead", |seen| {
            the_bead_is_selected(seen) && is_drawn(seen, THE_ONLY_MATCH)
        });

        reading.bdi.send(b"F");
        if focused_for > AT_ONCE {
            reading.wait_until("focused the bead", is_focused);
            std::thread::sleep(focused_for);
        }
        reading.bdi.send(b"F");

        reading.wait_until(
            &format!("put the forest back around the bead, focused for {focused_for:?}"),
            |seen| is_put_back(seen) && !is_drawn(seen, THE_ONLY_MATCH),
        );
        reading.bdi.settle(HALF_A_SECOND, PATIENCE);
        let seen = reading.shows();
        assert!(
            is_put_back(&seen),
            "the forest moved on without the bead, focused for {focused_for:?}:\n{}",
            seen.text()
        );
    }
    std::fs::remove_dir_all(&dataset).expect("the dataset is ours to clear");
}
