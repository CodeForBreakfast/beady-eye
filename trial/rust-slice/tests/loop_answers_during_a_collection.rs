//! Whether the loop answers the keyboard while a tracker is being read.
//!
//! `bdi` reads trackers on a worker thread and the loop draws what comes back,
//! so a keystroke during a collection is answered at once. That is a claim
//! about which thread does what, and nothing but a terminal `bdi` is typed at
//! can hold it: run the binary and read what it printed and a loop that
//! blocked for four seconds and one that never blocked leave the same output.
//!
//! Nothing here is asserted against a clock. The tracker is held outright
//! rather than made slow, so "the key was answered before the collection came
//! back" is an ordering that holds at any speed — it cannot go red on a loaded
//! machine, only on a `bdi` that stopped answering.

mod terminal;

use std::time::{Duration, Instant};

use beady_eye::view::phrase::FRAME;
use terminal::driver::{Driven, GIVING_UP};
use terminal::shims::ShimmedTracker;
use terminal::{a_home_naming_one_project, row_of};

const ROWS: u16 = 40;
const COLS: u16 = 120;

/// A gap this long between bytes means the frame is over, on a screen with a
/// collection running on it. There is no long quiet to wait for then: the project being read wears a mark that turns,
/// and `bdi` redraws it every `FRAME`. Half a frame still lands between two
/// bursts, which is all this wait was ever for — that what arrives next is an
/// answer to the keystroke rather than the tail of the frame before it.
fn between_frames() -> Duration {
    FRAME / 2
}

/// How long a keystroke gets before waiting for it is called stalling.
/// Nothing is asserted against it: it is what a stalled loop is reported in
/// rather than waited on for a minute. A key measures 3 to 15 ms healthy, so
/// this is hundreds of times what a working `bdi` needs.
const LONG_ENOUGH_TO_ANSWER: Duration = Duration::from_secs(10);

/// `/` and a word to search for, which is drawn at the foot whatever the
/// forest holds. A movement key on a screen with one unread project has
/// nowhere to move to, and would report a live loop as a stalled one.
const SEARCH: &[u8] = b"/moth";
/// What the foot says once every key of it has been acted on. Asserting on
/// it rather than on "some bytes arrived" is what keeps this test honest
/// while the project's mark turns: those bytes arrive on their own.
const SEARCHED_FOR: &[u8] = "moth".as_bytes();

#[test]
fn a_keystroke_is_answered_while_a_collection_is_outstanding() {
    let home = a_home_naming_one_project("outstanding");
    let tracker = ShimmedTracker::beside(&home);
    tracker.hang();
    let mut bdi = Driven::bdi(ROWS, COLS, home.clone(), &tracker.environment());
    bdi.read_until(terminal::ENTER_ALTERNATE_SCREEN, GIVING_UP);
    tracker.wait_until_holding(GIVING_UP);
    bdi.settle(between_frames(), GIVING_UP);

    bdi.send(SEARCH);

    let giving_up = Instant::now() + LONG_ENOUGH_TO_ANSWER;
    while row_of(&bdi.everything(), SEARCHED_FOR).is_none() {
        assert!(
            Instant::now() < giving_up,
            "bdi did not answer a keystroke while its tracker was being read, \
             so the loop waits on collections rather than drawing what they \
             send back.\n{}",
            bdi.timeline()
        );
        std::thread::sleep(between_frames());
    }
}
