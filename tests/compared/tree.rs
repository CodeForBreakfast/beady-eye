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

/// How much of what is written is taken between looks at the clock.
const A_PART: usize = 4096;

const A_GLANCE: Duration = Duration::from_millis(5);

/// How many rows that differ are told before the rest are only counted.
const TOLD: usize = 8;

/// One thing done to both terminals.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    /// One key, as a terminal sends it.
    Key(&'static str),
    /// `F`, these keys while the selected bead is drawn as the only root, and
    /// `F` again to put the forest back.
    ///
    /// On a terminal too short for all of it, how far down the forest comes
    /// back depends on whether `bdi` had finished building the focused tree
    /// when it was left, which nothing on the screen says. So this is for a
    /// terminal that all of it fits on.
    Focused(&'static [&'static str]),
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
    /// Where in what it writes `screen` has got to.
    heard: Mark,
    /// When it is given up on, unless it has come to what is waited for.
    giving_up: Instant,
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
            giving_up: Instant::now(),
            driven,
            shows: screen.seen(),
            screen,
        }
    }

    /// Bring what is shown up to what has been written.
    fn look(&mut self) {
        let heard = self.driven.heard_since(&mut self.heard);
        self.takes(&heard);
    }

    /// Change the terminal's size, with what was written for the old size
    /// shown at that one.
    fn resize(&mut self, rows: u16, columns: u16) -> Mark {
        let resized = self.driven.resize(rows, columns);
        let heard = self.driven.heard_until(&mut self.heard, resized);
        self.takes(&heard);
        self.screen.resize(rows, columns);
        self.shows = self.screen.seen();
        resized
    }

    fn takes(&mut self, heard: &[u8]) {
        assert!(
            !self.driven.has_said_too_much(),
            "{} never stops drawing",
            self.named
        );
        if heard.is_empty() {
            return;
        }
        for part in heard.chunks(A_PART) {
            assert!(
                Instant::now() < self.giving_up,
                "{} drew so much that it was given up on",
                self.named
            );
            self.screen.take(part);
        }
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
        both.allow(reading);
        let foot = usize::from(rows) - 1;
        let start = both.bdi.driven.start();
        let has_read = |drawing: &Drawing| {
            !drawing.shows.row(foot).is_empty() && !drawing.shows.text().contains(BEING_READ)
        };
        // The band is under the tree, so until it is gone only the top of the
        // screen is the same with a band and without.
        both.wait("both have read every project", |bdi, other| {
            bdi.driven.has_answered(start)
                && has_read(bdi)
                && has_read(other)
                && bdi.shows.rows[0] == other.shows.rows[0]
        });
        assert!(shows_the_band(&both.bdi.shows), "bdi draws no band");
        // This takes `bdi`'s band away and gives its rows to the tree. An
        // executable with no band has nothing to do for it.
        both.press_in_time("t", |_, now| !shows_the_band(now));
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
                Step::Key(key) => self.press(key, |before, now| before != now),
                Step::Focused(keys) => self.focus(keys),
                Step::Typed(keys) => {
                    for key in keys.chars() {
                        self.press(&key.to_string(), |before, now| before != now);
                    }
                }
                Step::Resized(rows, columns) => self.resize(rows, columns),
            }
        }
    }

    /// The forest comes back in parts, the tree the bead is in before the rest,
    /// so the whole of what was there is waited for.
    fn focus(&mut self, keys: &[&str]) {
        let forest = words_above_the_foot(&self.bdi.shows);
        for key in ["F"].iter().chain(keys) {
            self.press(key, |before, now| before != now);
        }
        self.press("F", |_, now| words_above_the_foot(now) == forest);
    }

    /// Type `key` at both, and wait until `bdi` has answered it and the other
    /// shows the same. `answers` says, of `bdi`'s screens before and after,
    /// whether the second holds the whole answer.
    fn press(&mut self, key: &str, answers: impl Fn(&Seen, &Seen) -> bool) {
        self.allow(ANSWERING);
        self.press_in_time(key, answers);
    }

    /// The same, in what is left of the time already allowed.
    fn press_in_time(&mut self, key: &str, answers: impl Fn(&Seen, &Seen) -> bool) {
        self.done.push(key.escape_debug().to_string());
        let before = self.bdi.shows.clone();
        let since = self.bdi.driven.send_now(key.as_bytes());
        self.other.driven.send_now(key.as_bytes());
        self.wait_for_the_answer(since, |now| answers(&before, now));
    }

    fn resize(&mut self, rows: u16, columns: u16) {
        self.allow(ANSWERING);
        self.done.push(format!("resized to {rows}x{columns}"));
        let before = self.bdi.shows.clone();
        let since = self.bdi.resize(rows, columns);
        self.other.resize(rows, columns);
        self.wait_for_the_answer(since, |now| before != *now);
    }

    /// Every step has to change the screen, because a `bdi` that has yet to
    /// answer could not otherwise be told from one that has.
    fn wait_for_the_answer(&mut self, since: Mark, is_whole: impl Fn(&Seen) -> bool) {
        self.wait("bdi has answered", |bdi, _| {
            bdi.driven.has_answered(since) && is_whole(&bdi.shows)
        });
        self.wait("both show the same screen", |bdi, other| {
            bdi.shows == other.shows
        });
    }

    /// How long both have from now, over as many waits as it takes.
    fn allow(&mut self, patience: Duration) {
        let giving_up = Instant::now() + patience;
        self.bdi.giving_up = giving_up;
        self.other.giving_up = giving_up;
    }

    fn wait(&mut self, until: &str, done: impl Fn(&Drawing, &Drawing) -> bool) {
        let mut was = false;
        loop {
            self.bdi.look();
            self.other.look();
            let is = done(&self.bdi, &self.other);
            // Twice running, because the end of a frame can be written after
            // the look and before it is asked for.
            if is && was {
                return;
            }
            was = is;
            if is {
                continue;
            }
            self.fail_if(Instant::now() >= self.bdi.giving_up, until);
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
        self.allow(ANSWERING);
        self.done.push(key.escape_debug().to_string());
        for drawing in [&mut self.bdi, &mut self.other] {
            drawing.driven.send_now(key.as_bytes());
        }
        let [bdi, other] = [&mut self.bdi, &mut self.other].map(|drawing| loop {
            let exited = drawing.driven.exited();
            drawing.look();
            if let Some(exited) = exited {
                assert!(
                    !drawing.screen.is_unfinished(),
                    "{} left the terminal waiting for more",
                    drawing.named
                );
                break (exited, &drawing.shows);
            }
            assert!(
                Instant::now() < drawing.giving_up,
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

/// Whether the rule over `bdi`'s band is up, as it is drawn while the
/// selection is on a project and so names no pane.
fn shows_the_band(seen: &Seen) -> bool {
    let is_a_rule = |row: &String| !row.is_empty() && row.chars().all(|drawn| drawn == '─');
    words_above_the_foot(seen).iter().any(is_a_rule)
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
    if bdi.rows.len() != other.rows.len() {
        let high = (bdi.rows.len(), other.rows.len());
        found.push(format!("bdi: {} rows, it: {}", high.0, high.1));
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
            let apart = row.iter().zip(its).position(|(cell, it)| cell != it);
            let Some(column) = apart else {
                let wide = (row.len(), its.len());
                found.push(format!("row {at}: bdi: {} wide, it: {}", wide.0, wide.1));
                continue;
            };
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
