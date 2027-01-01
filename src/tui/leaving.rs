//! A deadline on leaving, whatever the terminal is doing.
//!
//! Putting the screen back is a write, and so is any frame the loop is in the
//! middle of. A terminal nobody drains blocks a write for ever, so a `bdi`
//! told to quit on one never gets as far as exiting — and a terminating
//! signal cannot end it either, because `bdi` answers those rather than dying
//! of them.

use std::thread;
use std::time::Duration;

/// How long `bdi` has to leave once told to. Putting the screen back takes
/// milliseconds, so a run still here at this point is waiting on its terminal.
const LEAVING_WITHIN: Duration = Duration::from_secs(3);

/// How long one wait for the terminal to go lasts before it is asked again.
/// macOS does not wake a wait for a hang-up that comes while typed input is
/// still unread, and answers the next one at once.
const ASKED_AGAIN_AFTER: Duration = Duration::from_millis(500);

/// Wait until the terminal `bdi` draws on has gone.
///
/// The hang-up signal cannot be relied on to say so. Closing a terminal
/// signals the process leading its session, and where that is a shell
/// ignoring the signal, `bdi` is never sent one. Crossterm does not say so
/// either: its read of a terminal that has gone never returns, and spins.
pub(super) fn wait_for_the_terminal_to_go() {
    let mut terminal = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: libc::POLLHUP,
        revents: 0,
    };
    let patience = ASKED_AGAIN_AFTER.as_millis() as libc::c_int;
    loop {
        match unsafe { libc::poll(&mut terminal, 1, patience) } {
            0 => {}
            gone if gone > 0 => return,
            _could_not_ask => thread::sleep(ASKED_AGAIN_AFTER),
        }
    }
}

/// Exit at the deadline if nothing else has, leaving the screen as it is.
///
/// What `bdi` queued for the terminal is discarded first. Darwin's close of a
/// terminal waits for its output queue to empty, and the last close happens
/// inside exit, where nothing can interrupt it: a process left there sits in
/// `ps`'s `E` state for as long as the terminal goes undrained.
///
/// Discarding the queue wakes a write blocked on it, which would fill it again
/// before exit stops the writer. So the terminal is told to discard output
/// first, and a BSD terminal's write checks that each time round its loop.
/// The flag outlives `bdi` until the next key typed at the terminal, or a
/// shell resetting the terminal's modes, clears it. It cannot be cleared
/// before exit, because `bdi`'s own writes would fill the queue again.
pub(super) fn leave_by_the_deadline() {
    thread::spawn(|| {
        thread::sleep(LEAVING_WITHIN);
        discard_output();
        unsafe {
            libc::tcflush(libc::STDOUT_FILENO, libc::TCOFLUSH);
            libc::_exit(libc::EXIT_FAILURE);
        }
    });
}

fn discard_output() {
    unsafe {
        let mut terminal = std::mem::zeroed::<libc::termios>();
        if libc::tcgetattr(libc::STDOUT_FILENO, &mut terminal) == 0 {
            terminal.c_lflag |= libc::FLUSHO;
            libc::tcsetattr(libc::STDOUT_FILENO, libc::TCSANOW, &terminal);
        }
    }
}

/// Wait for the terminal to take everything written to it, under the
/// deadline.
///
/// Waited for here so that the wait the last close would make in exit has
/// nothing left to wait for, and so that this wait, unlike that one, is one
/// the deadline can still end.
pub(super) fn hand_over_what_was_written() {
    unsafe { libc::tcdrain(libc::STDOUT_FILENO) };
}
