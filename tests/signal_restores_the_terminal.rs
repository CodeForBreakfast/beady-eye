//! What a signal leaves behind on the terminal.
//!
//! `bdi` puts the terminal on the alternate screen, into raw mode and into
//! reporting the mouse, and puts all of it back from `Drop`. A signal with no
//! handler terminates the process outright, so none of that runs and the
//! shell underneath comes back unusable. These tests kill a real `bdi` on a
//! real pty and read what it wrote on the way out.

use std::os::unix::process::ExitStatusExt;
use std::time::Duration;

mod terminal;

use terminal::driver::{Driven, GIVING_UP};
use terminal::shims::ShimmedTracker;
use terminal::{
    a_home_naming_one_project, a_home_naming_one_project_settled, contains, ENTER_ALTERNATE_SCREEN,
};

/// The pty the tests draw on.
const ROWS: u16 = 40;
const COLS: u16 = 120;

/// The terminal is off the alternate screen from here. Its absence after a
/// signal is the bug.
const LEAVE_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049l";
/// The mouse modes `EnableMouseCapture` turns on, each paired with the reset
/// that has to follow it. A terminal left reporting the mouse writes an
/// escape sequence into whatever runs next for every cell the pointer
/// crosses, which reaches the reader as input typing itself.
const MOUSE_OFF: [(&str, &[u8]); 5] = [
    ("normal tracking", b"\x1b[?1000l"),
    ("button tracking", b"\x1b[?1002l"),
    ("any-event tracking", b"\x1b[?1003l"),
    ("urxvt coordinates", b"\x1b[?1015l"),
    ("SGR coordinates", b"\x1b[?1006l"),
];

/// A terminal left taking pastes bracketed hands whatever runs next the
/// markers around every paste as text.
const BRACKETED_PASTE_OFF: &[u8] = b"\x1b[?2004l";

/// The exit code of a Rust program whose main thread panicked.
const A_PANIC: i32 = 101;

/// A shell exits with this and the signal's number where what it ran died of
/// a signal.
const A_SHELL_REPORTS_A_SIGNAL_FROM: i32 = 128;

/// Quiet for this long, `bdi` has drawn what its first collection brought.
const NOTHING_LEFT_TO_DRAW: Duration = Duration::from_secs(1);

/// Long enough for a process that is going to die to have died.
const LONG_ENOUGH_TO_DIE: Duration = Duration::from_secs(10);

#[test]
fn a_terminate_puts_the_terminal_back() {
    assert_restored_after(libc::SIGTERM, "SIGTERM");
}

#[test]
fn an_interrupt_puts_the_terminal_back() {
    assert_restored_after(libc::SIGINT, "SIGINT");
}

/// A hangup reaches `bdi` when the terminal it is drawing on goes away, which
/// is how a multiplexer reclaims a pane.
#[test]
fn a_hangup_puts_the_terminal_back() {
    assert_restored_after(libc::SIGHUP, "SIGHUP");
}

/// Closing a pane takes the terminal with it. `bdi` is hung up on, and every
/// write it makes after that fails, putting the terminal back included. None
/// of those failures may abort `bdi` or panic it.
///
/// Leaving with a failure is allowed: a frame that fails to draw before the
/// hangup is read ends the loop with that error.
#[test]
fn a_terminal_that_goes_leaves_bdi_to_exit_without_aborting() {
    let mut bdi = Driven::bdi(ROWS, COLS, a_home_naming_one_project("gone"), &[]);
    bdi.read_until(ENTER_ALTERNATE_SCREEN, GIVING_UP);

    assert_exits_once_its_terminal_goes(bdi);
}

/// Closing a terminal signals only the process leading its session. Where
/// that is a shell ignoring the signal, `bdi` is never sent one, and has only
/// the terminal to tell it.
///
/// The terminal goes while `bdi` has nothing to draw, since a frame that fails
/// to draw would end it too.
#[test]
fn a_terminal_that_goes_without_a_hangup_reaching_bdi_still_ends_it() {
    let home = a_home_naming_one_project_settled("gone-unsignalled", NOTHING_ELSE_WILL_COLLECT);
    let mut bdi = Driven::bdi_under_a_shell_ignoring_the_hang_up(ROWS, COLS, home);
    bdi.read_until(ENTER_ALTERNATE_SCREEN, GIVING_UP);
    bdi.settle(NOTHING_LEFT_TO_DRAW, GIVING_UP);

    assert_exits_once_its_terminal_goes(bdi);
}

/// Take the terminal from `bdi` and assert that it exits of its own accord.
fn assert_exits_once_its_terminal_goes(mut bdi: Driven) {
    let exited = bdi.hang_up(LEAVES_WITHIN).unwrap_or_else(|| {
        panic!("bdi was still running {LEAVES_WITHIN:?} after its terminal went")
    });

    assert_eq!(
        exited.signal(),
        None,
        "bdi died of a signal after its terminal went: {exited}"
    );
    let code = exited.code().expect("it exited, so it has a code");
    assert!(
        code < A_SHELL_REPORTS_A_SIGNAL_FROM,
        "bdi died of a signal after its terminal went: {exited}"
    );
    assert_ne!(code, A_PANIC, "bdi panicked after its terminal went");
}

/// Run `bdi` on a pty until it is drawing, signal it, and assert it handed
/// the terminal back on the way out.
fn assert_restored_after(signal: i32, named: &str) {
    let mut bdi = Driven::bdi(ROWS, COLS, a_home_naming_one_project(named), &[]);
    bdi.read_until(ENTER_ALTERNATE_SCREEN, GIVING_UP);

    let restoring = signal_and_read(&mut bdi, signal, LONG_ENOUGH_TO_DIE);

    assert_put_back(&restoring, named);
}

/// A refresh interval no test here will ever reach, so the only collection is
/// the one `bdi` asks for at startup.
const NOTHING_ELSE_WILL_COLLECT: &str = "[tui]\nrefresh_seconds = 600\n";

/// How long a `bdi` waiting on a tracker has to leave once signalled. Leaving
/// takes tens of milliseconds, so this is a bound and not a race.
const LEAVES_WITHIN: Duration = Duration::from_secs(1);

/// A terminate while the trackers are still being read leaves at once and
/// puts the terminal back.
///
/// This is what `bdi` takes on for opening its screen before it has read
/// anything, and the one place that trade can be looked at rather than
/// argued about. During that wait there is now a screen to put back, so the
/// signal has to be answered rather than obeyed — and it has to be answered
/// by the loop, without waiting for a collection that may not come back.
///
/// `bd` is held for the life of the test, so the collection this interrupts
/// cannot have come back: what is on the screen when the signal lands is the
/// forest with its marks still turning.
#[test]
fn a_terminate_while_a_collection_is_held_leaves_within_a_second() {
    assert_left_promptly_mid_collection(libc::SIGTERM, "SIGTERM");
}

#[test]
fn an_interrupt_while_a_collection_is_held_leaves_within_a_second() {
    assert_left_promptly_mid_collection(libc::SIGINT, "SIGINT");
}

fn assert_left_promptly_mid_collection(signal: i32, named: &str) {
    let home = a_home_naming_one_project_settled(
        &format!("{named}-mid-collection"),
        NOTHING_ELSE_WILL_COLLECT,
    );
    let tracker = ShimmedTracker::beside(&home);
    tracker.hang();

    let mut bdi = Driven::bdi(ROWS, COLS, home, &tracker.environment());
    bdi.read_until(ENTER_ALTERNATE_SCREEN, GIVING_UP);
    tracker.wait_until_holding(GIVING_UP);

    let restoring = signal_and_read(&mut bdi, signal, LEAVES_WITHIN);

    assert!(
        bdi.exited().is_some(),
        "bdi was still running {LEAVES_WITHIN:?} after a {named} during a collection"
    );
    assert_put_back(&restoring, &format!("a {named} during a collection"));
}

/// Assert that what `bdi` wrote on the way out turned off everything it
/// turned on.
fn assert_put_back(restoring: &[u8], after: &str) {
    let said = String::from_utf8_lossy(restoring);
    assert!(
        contains(restoring, LEAVE_ALTERNATE_SCREEN),
        "{after} left the terminal on the alternate screen; \
         it wrote {} bytes on the way out: {said:?}",
        restoring.len()
    );
    for (mode, off) in MOUSE_OFF {
        assert!(
            contains(restoring, off),
            "{after} left the terminal reporting the mouse ({mode}): {said:?}"
        );
    }
    assert!(
        contains(restoring, BRACKETED_PASTE_OFF),
        "{after} left the terminal taking pastes bracketed: {said:?}"
    );
}

/// Send a signal and collect everything written after it.
fn signal_and_read(bdi: &mut Driven, signal: i32, patience: Duration) -> Vec<u8> {
    let before = bdi.mark();
    assert_eq!(
        unsafe { libc::kill(bdi.pid(), signal) },
        0,
        "the signal is ours to send"
    );
    bdi.last_words(before, patience)
}
