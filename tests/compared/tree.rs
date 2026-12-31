//! The tree two executables draw, held against each other after every key.
//!
//! Both are given the same key at once, and the next only once `bdi` has
//! answered and the other shows what `bdi` shows. That is the whole of the
//! waiting: a screen that never comes to match is a difference, and a machine
//! that is slow to draw one is not.

use std::path::Path;
use std::time::{Duration, Instant};

use super::{alone, Dataset};
use crate::terminal::driver::{Driven, Mark};
use crate::terminal::screen::{Cell, Screen, Seen};

const COLUMNS: u16 = 160;

/// The mark of a project whose read is on its way. It turns by the clock, so
/// one that stands still on the hour leaves it at this.
const BEING_READ: &str = "⠋";

/// How long a debug build may take over one key on a busy machine, and so how
/// long a difference takes to be told.
const ANSWERING: Duration = Duration::from_secs(30);

const A_GLANCE: Duration = Duration::from_millis(5);

/// Many times what any of these runs draws.
const TOO_MUCH: usize = 1 << 28;

/// How many rows that differ are told before the rest are only counted.
const TOLD: usize = 8;

/// One thing done to both terminals.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    /// One key, as a terminal sends it.
    Key(&'static str),
    /// `F`, which puts back the forest a bead was focused in, with that bead
    /// selected. It has to be the last step.
    ///
    /// How far down the forest comes back depends on whether `bdi` had
    /// finished building the focused tree when it was left, and it scrolls
    /// once more if it has yet to build the forest again. Nothing on the
    /// screen says either. So the selection is compared by focusing on it
    /// again, and the forest from its first row, which `g` goes to.
    ForestPutBack,
    /// Each character of this, as a key of its own.
    Typed(&'static str),
    /// Rows and columns.
    Resized(u16, u16),
}

/// An executable on a terminal, and what that terminal shows.
struct Drawing {
    named: &'static str,
    driven: Driven,
    screen: Screen,
    /// Where in what it writes `screen` has got to, and how much that was.
    heard: Mark,
    written: usize,
    shows: Seen,
}

impl Drawing {
    fn started(named: &'static str, dataset: &Dataset, executable: &Path, rows: u16) -> Self {
        let run = dataset.run(executable, &[]);
        let screen = Screen::new(rows, COLUMNS);
        let _alone = alone();
        let driven = Driven::started_by(run, rows, COLUMNS);
        Self {
            named,
            heard: driven.start(),
            driven,
            shows: screen.seen(),
            screen,
            written: 0,
        }
    }

    /// Bring what is shown up to what has been written.
    fn look(&mut self) {
        let heard = self.driven.heard_since(&mut self.heard);
        if heard.is_empty() {
            return;
        }
        self.written += heard.len();
        assert!(
            self.written < TOO_MUCH,
            "{} never stops drawing",
            self.named
        );
        self.screen.take(&heard);
        let unknown = self.screen.not_understood();
        assert!(
            unknown.is_empty(),
            "{} wrote what tests/terminal/screen.rs does not know: {unknown:?}",
            self.named
        );
        self.shows = self.screen.seen();
    }
}

/// `bdi` and another executable, each drawing the tree of one dataset.
pub struct SideBySide {
    bdi: Drawing,
    other: Drawing,
    done: Vec<String>,
}

impl SideBySide {
    /// Start both on terminals `rows` high, which has to be high enough for
    /// the whole tree, and wait until both have read every project and drawn
    /// all of it.
    ///
    /// Only then is every project's mark on the screen to say that it has
    /// been read. A key typed before could be answered by a tree that has
    /// more to come.
    pub fn read(dataset: &Dataset, bdi: &Path, other: &Path, rows: u16, reading: Duration) -> Self {
        let mut both = Self {
            bdi: Drawing::started("bdi", dataset, bdi, rows),
            other: Drawing::started("it", dataset, other, rows),
            done: vec![format!("started on {rows} rows")],
        };
        let foot = usize::from(rows) - 1;
        both.wait(reading, "bdi has read every project", |bdi, _| {
            !bdi.shows.row(foot).is_empty() && !bdi.shows.text().contains(BEING_READ)
        });
        // The band is under the tree, so until it is gone only the top of the
        // screen is the same with a band and without.
        both.wait(reading, "both show the same first row", |bdi, other| {
            bdi.shows.rows[0] == other.shows.rows[0]
        });
        // This takes `bdi`'s band away and gives its rows to the tree. An
        // executable with no band has nothing to do for it.
        both.press("t", reading);
        let whole = &both.bdi.shows;
        assert!(whole.is_alternate, "bdi draws on the ordinary screen");
        assert!(
            whole.row(foot - 1).is_empty() && !whole.text().contains(BEING_READ),
            "{rows} rows are too few for the whole tree"
        );
        both
    }

    pub fn walk(&mut self, steps: &[Step]) {
        for step in steps {
            match *step {
                Step::Key(key) => self.press(key, ANSWERING),
                Step::ForestPutBack => self.put_the_forest_back(),
                Step::Typed(keys) => {
                    for key in keys.chars() {
                        self.press(&key.to_string(), ANSWERING);
                    }
                }
                Step::Resized(rows, columns) => self.resize(rows, columns),
            }
        }
    }

    /// Type `key` at both, and wait until `bdi` has answered it and the other
    /// shows the same.
    fn press(&mut self, key: &str, patience: Duration) {
        self.done.push(key.escape_debug().to_string());
        let before = self.bdi.shows.clone();
        let since = self.bdi.driven.send_now(key.as_bytes());
        self.other.driven.send_now(key.as_bytes());
        self.wait_for_the_answer(&before, since, patience);
    }

    fn resize(&mut self, rows: u16, columns: u16) {
        self.done.push(format!("resized to {rows}x{columns}"));
        let before = self.bdi.shows.clone();
        let [since, _] = [&mut self.bdi, &mut self.other].map(|drawing| {
            drawing.look();
            drawing.screen.resize(rows, columns);
            drawing.shows = drawing.screen.seen();
            drawing.driven.resize(rows, columns)
        });
        self.wait_for_the_answer(&before, since, ANSWERING);
    }

    /// Every step has to change the screen, because a `bdi` that has yet to
    /// answer could not otherwise be told from one that has.
    fn wait_for_the_answer(&mut self, before: &Seen, since: Mark, patience: Duration) {
        self.wait(patience, "bdi has answered", |bdi, _| {
            bdi.driven.has_answered(since) && bdi.shows != *before
        });
        self.wait(patience, "both show the same screen", |bdi, other| {
            bdi.shows == other.shows
        });
    }

    fn put_the_forest_back(&mut self) {
        self.leave_the_focus();
        self.press("F", ANSWERING);
        self.leave_the_focus();
        self.press("g", ANSWERING);
    }

    /// The foot says at once that nothing is focused, and the bead that was
    /// is selected. The forest follows, so its words are waited for.
    fn leave_the_focus(&mut self) {
        self.done.push("F".into());
        let focused = words_above_the_foot(&self.bdi.shows);
        for drawing in [&mut self.bdi, &mut self.other] {
            drawing.driven.send_now(b"F");
        }
        let is_back = |drawing: &Drawing| words_above_the_foot(&drawing.shows) != focused;
        self.wait(ANSWERING, "both have put the forest back", |bdi, other| {
            let foot = |drawing: &Drawing| drawing.shows.rows.last().cloned();
            // Wherever each is scrolled to, the same forest fills as many rows.
            is_back(bdi)
                && is_back(other)
                && blank_rows(&bdi.shows) == blank_rows(&other.shows)
                && foot(bdi) == foot(other)
                && bdi.shows.cursor == other.shows.cursor
        });
    }

    fn wait(&mut self, patience: Duration, until: &str, done: impl Fn(&Drawing, &Drawing) -> bool) {
        let giving_up = Instant::now() + patience;
        loop {
            self.bdi.look();
            self.other.look();
            if done(&self.bdi, &self.other) {
                return;
            }
            self.fail_if(Instant::now() >= giving_up, until);
            std::thread::sleep(A_GLANCE);
        }
    }

    /// Fail where the time is up, or where either has exited and will draw no
    /// more.
    fn fail_if(&mut self, late: bool, until: &str) {
        let exited = [&mut self.bdi, &mut self.other].map(|drawing| {
            let exited = drawing.driven.exited()?;
            drawing.look();
            Some(format!("{} exited, {exited}\n", drawing.named))
        });
        let exited: String = exited.into_iter().flatten().collect();
        assert!(
            !late && exited.is_empty(),
            "never came to where {until}, after {}\n{exited}{}",
            self.done.join(" "),
            differences(&self.bdi.shows, &self.other.shows).join("\n")
        );
    }

    /// Type `key`, which quits, and hold what each leaves behind it against
    /// the other: how it exits, and the terminal as a shell would find it.
    pub fn quit(mut self, key: &str) {
        self.done.push(key.escape_debug().to_string());
        for drawing in [&mut self.bdi, &mut self.other] {
            drawing.driven.send_now(key.as_bytes());
        }
        let giving_up = Instant::now() + ANSWERING;
        let [bdi, other] = [&mut self.bdi, &mut self.other].map(|drawing| loop {
            if let Some(exited) = drawing.driven.exited() {
                drawing.look();
                let unfinished = drawing.screen.unfinished().escape_ascii();
                assert!(
                    unfinished.clone().next().is_none(),
                    "{} left {unfinished} unfinished",
                    drawing.named
                );
                break (exited, &drawing.shows);
            }
            assert!(
                Instant::now() < giving_up,
                "{} did not exit on {key:?}",
                drawing.named
            );
            std::thread::sleep(A_GLANCE);
        });
        assert_eq!(bdi.0, other.0, "they exited differently");
        assert!(!bdi.1.is_alternate, "bdi left its own screen up");
        assert!(
            bdi.1 == other.1,
            "they left the terminal differently\n{}",
            differences(bdi.1, other.1).join("\n")
        );
    }
}

fn blank_rows(seen: &Seen) -> usize {
    let rows = words_above_the_foot(seen);
    rows.iter().filter(|row| row.is_empty()).count()
}

fn words_above_the_foot(seen: &Seen) -> Vec<String> {
    (0..seen.rows.len() - 1).map(|row| seen.row(row)).collect()
}

/// Every row that differs, as both draw it, and the first cell that does
/// where the words are the same.
pub fn differences(bdi: &Seen, other: &Seen) -> Vec<String> {
    let mut found = Vec::new();
    if bdi.is_alternate != other.is_alternate {
        let screen = |seen: &Seen| ["ordinary", "alternate"][usize::from(seen.is_alternate)];
        found.push(format!(
            "bdi is on the {} screen, it on the {}",
            screen(bdi),
            screen(other)
        ));
    }
    if bdi.cursor != other.cursor {
        found.push(format!(
            "the cursor: bdi: {:?}, it: {:?}",
            bdi.cursor, other.cursor
        ));
    }
    for (at, (row, its)) in bdi.rows.iter().zip(&other.rows).enumerate() {
        if row == its {
            continue;
        }
        let (says, it_says) = (bdi.row(at), other.row(at));
        found.push(if says == it_says {
            let column = (0..row.len())
                .find(|column| row[*column] != its[*column])
                .expect("the rows differ in a cell");
            let look = |cell: &Cell| format!("{:?} {:?}", cell.text, cell.look);
            format!(
                "row {at}: {says}\n  at column {column}\n  bdi: {}\n  it:  {}",
                look(&row[column]),
                look(&its[column])
            )
        } else {
            format!("row {at}\n  bdi: {says}\n  it:  {it_says}")
        });
    }
    let more = found.len().saturating_sub(TOLD);
    found.truncate(TOLD);
    if more > 0 {
        found.push(format!("and {more} more rows"));
    }
    found
}
