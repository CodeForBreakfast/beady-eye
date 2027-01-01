//! A terminal of our own to run `bdi` on: the pty harness the suite drives
//! `bdi` with.
//!
//! `bdi` only behaves like a terminal application when it has one, so the
//! tests that read what it writes open a pty and hand it the far end. What is
//! shared here is the machinery for getting a `bdi` onto one; how each test
//! then reads it differs, and stays with the test.
//!
//! Start here rather than writing another one. What it can do is listed
//! rather than left to be found:
//!
//! * a sized pty and a `bdi` owning it, on a command line of the test's own
//!   — [`a_pty`], [`own_the_terminal`], [`bdi_on`],
//!   [`driver::Driven::bdi_with_arguments`];
//! * a `bdi` run to completion on pipes, reaching none of the machine's own
//!   programs — [`bdi_on_pipes`];
//! * a `bdi` that dies with the binary that spawned it, so a test binary
//!   killed before its `Drop` leaves nothing running — [`own_the_terminal`];
//! * typing at it and timestamping what comes back — [`driver::Driven`];
//! * making `bd` slow, so a stalled loop can be told from a slow one —
//!   [`shims::ShimmedTracker`] and `tests/shims/`;
//! * a run whose inbound socket is its own, so its foot carries no notice
//!   about having failed to open one — [`a_socket_of_its_own`];
//! * something outside `bdi` speaking on that socket and reading what it was
//!   answered — [`Producer`], [`the_socket_under`];
//! * a forest with a tracker's beads in it, opened and walked to a known
//!   row — [`over_the_described_subtree`] and [`THE_DESCRIBED_SUBTREE`];
//! * a forest with more lines than a short screen has room for, for a test
//!   about what scrolls — [`over_the_loose_roots`] and [`THE_LOOSE_ROOTS`];
//! * the screen put back together from what reached the wire, as the row a
//!   word is on or as every row's text — [`row_of`], [`rows_of`],
//!   [`rows_drawn`];
//! * the whole of what a terminal shows, colours and attributes with the text,
//!   whatever bytes drew it — [`screen::Screen`];
//! * a run's open descriptors counted, and the run brought to its open-files
//!   limit from outside it — [`descriptors`].
//!
//! The size is why this is a harness rather than a shell one-liner: `script
//! -T` with stdout to a file gives a 0x0 pty, and ratatui then draws an empty
//! frame and yields perfectly plausible timings for a screen with nothing on
//! it. Here it is an argument to `openpty` and cannot be forgotten.

// Each test binary uses the part of this that binary needs, so an unused item
// here is not a dead one.
#![allow(dead_code)]

#[cfg(target_os = "linux")]
pub mod descriptors;
pub mod driver;
pub mod screen;
pub mod shims;
pub mod web;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use beady_eye::collect::changes::testing::socket_temp_dir;

/// The terminal is on the alternate screen from here. Waited for rather than
/// slept through: the screen opens in tens of milliseconds and every tracker
/// is read after it, so a sleep long enough to be safe is a sleep spent
/// watching a `bdi` that has been drawing for most of it.
pub const ENTER_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049h";

/// A pty: the end the test reads, and the end `bdi` draws on.
///
/// The master stays with whoever calls this, which is what decides who can
/// hang the pty up: it hangs up when the last *master* handle closes, so a
/// spawner whose child inherited a copy can never hang up on it. End of file
/// on the master is a different question with a different answer — it arrives
/// when the last *slave* handle closes, and every one of those is `bdi`'s own
/// stdio, so a read here sees no end of file while `bdi` is alive.
///
/// Which is why the master comes back non-blocking. A frame ends in silence,
/// and with no end of file coming there is nothing else to end a read: one
/// that outlives its `poll` waits for the next frame instead of reporting
/// that this one is over, and a test that waits like that runs to its whole
/// deadline — bdi-2bb.28, measured at 60.05s against 0.66s. Set here, every
/// read on a pty from this harness is bounded by the poll before it. A `bdi`
/// that dies still ends a read the same way it always did: end of file is a
/// read of nothing, blocking or not.
pub fn a_pty(rows: u16, cols: u16) -> (OwnedFd, std::fs::File) {
    let mut ours = 0;
    let mut theirs = 0;
    // Apple's `openpty` takes the size as `*mut winsize`, Linux's as
    // `*const`; a `*mut` coerces to either.
    let mut size = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut ours,
                &mut theirs,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::from_mut(&mut size),
            )
        },
        0,
        "a pty is ours to open"
    );
    // `openpty` hands back a master with no close-on-exec, and `Command`
    // closes only the fds it opened itself, so without this every `bdi` the
    // suite spawns inherits a handle to the terminal it is the far end of.
    // The slave is left as it comes: the child holds three dups of it as its
    // stdio anyway, so a fourth copy is one more handle that dies with it.
    assert_eq!(
        unsafe { libc::fcntl(ours, libc::F_SETFD, libc::FD_CLOEXEC) },
        0,
        "the master is ours to keep to ourselves"
    );
    assert_eq!(
        unsafe { libc::fcntl(ours, libc::F_SETFL, libc::O_NONBLOCK) },
        0,
        "the master is ours to read without blocking"
    );
    unsafe {
        (
            OwnedFd::from_raw_fd(ours),
            std::fs::File::from_raw_fd(theirs),
        )
    }
}

/// Between the fork and the exec: tie the child's life to the process that
/// spawned it, and make the pty its controlling terminal so crossterm finds
/// one to read keys from.
///
/// # Safety
///
/// Runs in the forked child before `exec`, so only async-signal-safe calls
/// belong here. All of these are.
pub fn own_the_terminal(spawned_by: u32) -> std::io::Result<()> {
    die_with(spawned_by)?;
    unsafe {
        if libc::setsid() == -1 {
            return Err(std::io::Error::last_os_error());
        }
        // `ioctl` takes a `c_ulong` request everywhere, but Apple's libc
        // declares `TIOCSCTTY` a `c_uint`, so it is widened to whatever the
        // platform's `ioctl` asks for.
        if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY as _, 0) == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Ask the kernel to kill this child when the process that spawned it dies.
///
/// Every harness here reaps its `bdi` from `Drop`, and a test binary that is
/// killed runs no `Drop`. Nothing outside the process can pick up after it:
/// the `setsid` above gives the child a session and a process group of its
/// own, so a killer working by process group never sees it. Left to itself
/// the child outlives everything and keeps whatever it bound, which is how
/// `bdi` processes came to hold the inbound socket for a whole afternoon.
///
/// The pty hanging up is not a second answer to that. `a_pty` keeps the
/// master to the spawner, so a spawner that dies does hang the pty up — but
/// what that reaps the child by is `bdi`'s own `SIGHUP` handling, which is
/// product code. These leaks happen under mutation, where product code is
/// precisely what is being changed, so a guarantee resting on it is not one.
/// This arming is done before the exec and depends on nothing a mutant can
/// reach, which is why it holds whatever else does.
///
/// Linux only, because a parent-death signal is. On a system without one the
/// `Drop` is all there is.
#[cfg(target_os = "linux")]
pub fn die_with(spawned_by: u32) -> std::io::Result<()> {
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        // The signal fires on a death, so a spawner that died between the
        // fork and the line above has already spent it and this child would
        // be the leak. Nothing has been exec'd yet, so there is nothing to
        // unwind.
        if libc::getppid() != spawned_by as libc::pid_t {
            libc::_exit(1);
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn die_with(_spawned_by: u32) -> std::io::Result<()> {
    Ok(())
}

/// A `HOME` holding a config that names one project by its path and nothing
/// else, so `bdi` gets past config assembly and as far as drawing. The
/// project's path is the same directory, which holds no tracker, so the
/// collection fails fast unless a test puts a [`shims::ShimmedTracker`] on
/// PATH to answer for one.
///
/// A path and nothing else is read in `bdi`'s own environment, which is what
/// a test about `bd` needs: nothing else is run before `bd` is reached, on
/// this machine or on one with no direnv.
///
/// What is drawn is still whatever the machine has to say, where a test gives
/// `bdi` no `PATH` of its own: `bdi` asks herdr for the live agents by a
/// `PATH` lookup, and on a machine running one it answers with that reader's
/// own panes. Nothing here asserts on any of it. These tests read escape
/// sequences, so a frame full of somebody's real panes and a frame saying
/// there is no herdr are the same frame to them.
///
/// A test that puts the shims on `PATH` no longer reaches that herdr: the
/// shim refuses a call it has no answer for rather than handing it on. What
/// is left is the run with no `PATH` at all, which is a read and never a
/// focus.
pub fn a_home_naming_one_project(named: &str) -> PathBuf {
    a_home_naming_one_project_settled(named, "")
}

/// The same, with `settings` appended to the config — a `[tui]` table, say,
/// for a test whose subject is something `bdi` is configured to wait for.
///
/// Handed as text rather than as fields because the config is what a reader
/// of the test has to picture, and every one of these tests is about what
/// `bdi` does with a config a person could have written.
pub fn a_home_naming_one_project_settled(named: &str, settings: &str) -> PathBuf {
    let home = an_empty_home(named);
    std::fs::write(
        home.join(".config/beady-eye/config.toml"),
        format!(
            "[[projects]]\nname = \"arkham\"\npath = \"{}\"\n{settings}",
            home.display()
        ),
    )
    .expect("the config is ours to write");
    home
}

/// A `HOME` named for the test and the process, holding only its config
/// directory. Nothing removes a home once its test is done, so a later run
/// whose process gets the same id is handed this one with whatever the
/// earlier run left in it.
fn an_empty_home(named: &str) -> PathBuf {
    let home = socket_temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
    match std::fs::remove_dir_all(&home) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            panic!("the home an earlier run left is ours to clear: {error}")
        }
        _ => {}
    }
    std::fs::create_dir_all(home.join(".config/beady-eye")).expect("the directory is ours to make");
    home
}

/// A `HOME` whose config does not parse, for a test whose subject is a `bdi`
/// that exits before it has drawn anything: reading the config is the first
/// thing `bdi` does, and a config it cannot read is an error on the way out.
pub fn a_home_whose_config_does_not_parse(named: &str) -> PathBuf {
    let home = an_empty_home(named);
    std::fs::write(
        home.join(".config/beady-eye/config.toml"),
        "[[projects]\nthis is not toml\n",
    )
    .expect("the config is ours to write");
    home
}

/// What a panic said, for a test whose subject is a refusal: the payload is
/// a `String` where the message was formatted and a `&str` where it was not.
pub fn said_by(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|said| said.to_string()))
        .expect("the refusal is a message")
}

/// A `bdi` drawing on the far end of a pty, given `arguments` on its command
/// line and `environment` on top of what the test binary carries.
///
/// The runtime directory a run has is the test's to give and never the
/// machine's: [`a_socket_of_its_own`] gives one, and what a run without one
/// draws is then the same wherever the suite is run rather than following
/// whether whoever is sitting there has a runtime directory and what else is
/// already watching in it.
pub fn bdi_on(
    theirs: &std::fs::File,
    home: &Path,
    arguments: &[&str],
    environment: &[(String, String)],
) -> Child {
    drawing_on(theirs, a_bdi(home, arguments, environment))
}

/// The same, where the process leading the session ignores the hang-up, as a
/// shell can, and waits for `bdi`. Closing the terminal signals the leader
/// alone. The leader is the child handed back, and it exits as a shell would
/// for what became of `bdi`.
pub fn bdi_under_a_leader_ignoring_the_hang_up(theirs: &std::fs::File, home: &Path) -> Child {
    let mut bdi = a_bdi(home, &[], &[]);
    let spawned_by = std::process::id();
    unsafe {
        bdi.pre_exec(move || {
            own_the_terminal(spawned_by)?;
            leave_the_session_to_a_leader_ignoring_the_hang_up()
        });
    }
    on_the_far_end(theirs, bdi)
}

/// Fork, so that what is exec'd next is a child of the session's leader
/// rather than the leader.
///
/// A parent-death signal does not pass to a fork, so the child is armed again
/// against the leader, which dies with the test.
///
/// Runs in the forked child before `exec`, so only async-signal-safe calls
/// belong here.
fn leave_the_session_to_a_leader_ignoring_the_hang_up() -> std::io::Result<()> {
    unsafe {
        let leader = libc::getpid();
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        match libc::fork() {
            -1 => Err(std::io::Error::last_os_error()),
            0 => die_with(leader as u32),
            bdi => {
                // `spawn` returns once every copy of a pipe of its own has
                // closed, and the leader never execs to close the one it has.
                for fd in libc::STDERR_FILENO + 1..MORE_DESCRIPTORS_THAN_A_TEST_HOLDS {
                    libc::close(fd);
                }
                let mut status = 0;
                while libc::waitpid(bdi, &mut status, 0) == -1 {}
                libc::_exit(if libc::WIFEXITED(status) {
                    libc::WEXITSTATUS(status)
                } else {
                    A_SHELL_REPORTS_A_SIGNAL_FROM + libc::WTERMSIG(status)
                })
            }
        }
    }
}

/// A shell exits with this and the signal's number where what it ran died of
/// a signal.
pub const A_SHELL_REPORTS_A_SIGNAL_FROM: i32 = 128;

const MORE_DESCRIPTORS_THAN_A_TEST_HOLDS: libc::c_int = 1024;

fn a_bdi(home: &Path, arguments: &[&str], environment: &[(String, String)]) -> Command {
    let mut bdi = Command::new(env!("CARGO_BIN_EXE_bdi"));
    bdi.args(arguments)
        .current_dir(home)
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .env("PATH", a_path_with_no_herdr_on_it())
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .env_remove("XDG_RUNTIME_DIR")
        .envs(environment.iter().map(|(named, value)| (named, value)));
    bdi
}

/// `command` drawing on the far end of a pty, which is its controlling
/// terminal, and gone when this process is.
pub fn drawing_on(theirs: &std::fs::File, mut command: Command) -> Child {
    let spawned_by = std::process::id();
    unsafe {
        command.pre_exec(move || own_the_terminal(spawned_by));
    }
    on_the_far_end(theirs, command)
}

fn on_the_far_end(theirs: &std::fs::File, mut command: Command) -> Child {
    command
        .stdin(theirs.try_clone().expect("the pty is ours to hand over"))
        .stdout(theirs.try_clone().expect("the pty is ours to hand over"))
        .stderr(theirs.try_clone().expect("the pty is ours to hand over"))
        .spawn()
        .expect("bdi runs")
}

/// A `bdi` for a test that runs it to completion on pipes, given `home` as
/// its `HOME` and the shims first on `PATH`. Where it is started is the
/// test's to say.
///
/// Neither `bd` nor `herdr` it finds is the machine's, and with no runtime
/// directory there is no watcher socket to find. A test that wants a tracker
/// to hold beads layers [`shims::ShimmedTracker::environment`] on top.
pub fn bdi_on_pipes(home: &Path) -> Command {
    let mut bdi = Command::new(env!("CARGO_BIN_EXE_bdi"));
    bdi.env("HOME", home)
        .envs([shims::shims_first_on_path()])
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .env_remove("XDG_RUNTIME_DIR");
    bdi
}

/// The inherited `PATH`, minus every directory holding a `herdr` — the
/// default [`bdi_on`] gives a run that names no `PATH` of its own, so a bare
/// call reads no live herdr session rather than whichever machine it runs on.
///
/// A directory that answers for a program `bdi` doesn't shell out to is left
/// alone: this is about which `herdr` a run can reach, not about narrowing
/// its `PATH` to the shims.
fn a_path_with_no_herdr_on_it() -> String {
    let inherited = std::env::var("PATH").unwrap_or_default();
    inherited
        .split(':')
        .filter(|directory| !Path::new(directory).join("herdr").exists())
        .collect::<Vec<_>>()
        .join(":")
}

pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|at| at == needle)
}

/// Whole frames until every one of `gone` is off one, handed back either
/// way, so an assertion has a frame that still holds one to fail against. `rows` is the
/// height the terminal is at. The height alternates between `tall` and a row
/// less, because a resize to the height it already is is no resize at all
/// and is answered by no whole frame.
pub fn whole_frames_until_gone(
    bdi: &mut driver::Driven,
    rows: &mut u16,
    tall: u16,
    cols: u16,
    gone: &[&[u8]],
    patience: Duration,
) -> Vec<u8> {
    whole_frames_until(bdi, rows, tall, cols, patience, |frame| {
        !gone.iter().any(|said| contains(frame, said))
    })
}

/// Whole frames until one is `done`, handed back either way, as
/// [`whole_frames_until_gone`] hands them back.
pub fn whole_frames_until(
    bdi: &mut driver::Driven,
    rows: &mut u16,
    tall: u16,
    cols: u16,
    patience: Duration,
    done: impl Fn(&[u8]) -> bool,
) -> Vec<u8> {
    let giving_up = std::time::Instant::now() + patience;
    loop {
        *rows = if *rows == tall { tall - 1 } else { tall };
        let whole = bdi.resize(*rows, cols);
        let frame = bdi.answer_to(whole, driver::GIVING_UP);
        if done(&frame) || std::time::Instant::now() >= giving_up {
            return frame;
        }
    }
}

/// The row of the screen `bdi` drew some text on, counted from zero.
///
/// The stream is put back together into the screen it would have drawn, and
/// the needle looked for there, because a row does not reach the pty as one
/// run: a frame is written as the cells that differ from a blank screen, so
/// every cell already blank is skipped and a row's words arrive with a cursor
/// move between each of them. Every row drawn at the terminal's own
/// foreground is that row — a staffed one, and under this scale an ordinary
/// one too — and a search over the bytes finds nothing on any of them while
/// finding whole rows elsewhere.
///
/// The alternative for a test that needs a row is to work it out from the
/// geometry it is testing, which is that arithmetic written a second time and
/// green whenever both copies are wrong the same way.
///
/// Nothing where the text was drawn on no row, or in more than one place: a
/// needle met twice would hand back whichever came first, and a test built on
/// it would press somewhere nobody chose. Read a frame `bdi` was made to
/// repaint whole, since one drawn as a difference from the frame before holds
/// only the cells that moved and the rest of this screen is the frame before,
/// which is not here to be put back.
pub fn row_of(screen: &[u8], needle: &[u8]) -> Option<u16> {
    match rows_of(screen, needle).as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Every row of the screen the text was drawn on, once for each time it was
/// drawn there, which is how a test says *twice*. A search over the stream
/// says it for neither, and for the reason above: the words of a row arrive
/// with a cursor move between them, so the needle is on the wire in pieces.
pub fn rows_of(screen: &[u8], needle: &[u8]) -> Vec<u16> {
    let Ok(needle) = std::str::from_utf8(needle) else {
        return Vec::new();
    };
    drawn_rows(screen)
        .into_iter()
        .flat_map(|(row, said)| said.matches(needle).map(|_| row).collect::<Vec<_>>())
        .collect()
}

/// Every row of the screen as the text on it, top row first, with the cells
/// nothing was written to left blank and each row's trailing blanks dropped —
/// for a test whose assertion is the frame rather than one word of it.
///
/// Read a frame `bdi` was made to repaint whole, for the reason `row_of`
/// gives: one drawn as a difference from the frame before holds only the
/// cells that moved.
pub fn rows_drawn(screen: &[u8]) -> Vec<String> {
    let drawn = drawn_rows(screen);
    let rows = drawn.keys().last().map_or(0, |last| usize::from(*last) + 1);
    (0..rows)
        .map(|row| {
            drawn
                .get(&(row as u16))
                .map_or_else(String::new, |said| said.trim_end().to_string())
        })
        .collect()
}

/// The bead the bead window is over, off its border title, or nothing where
/// no window is up.
///
/// The drawer is the full height above the foot row, so its title is on the
/// top row of the screen, with whatever forest is left beside it drawn to its
/// left. The title is the bead's id and, where the bead is taller than the
/// window, how far down it the reader has got, so the id is what stands
/// before the first `·`.
///
/// Read off the screen the stream would have drawn rather than looked for in
/// the stream, for the reason [`row_of`] gives and one more: the border and
/// the title are drawn in styles of their own, so the corner and the id after
/// it never reach the wire together. Read a frame `bdi` was made to repaint
/// whole.
///
/// **This is what says a window is up**, and it names the bead the window is
/// *over* rather than the one it was opened on. `CLAUDE.md`'s paragraph on
/// pty tests has why that distinction is the whole of an absence assertion
/// here.
pub fn window_over(screen: &[u8]) -> Option<String> {
    let top = rows_drawn(screen).into_iter().next()?;
    let (_, title) = top.split_once('┌')?;
    let named = title.trim_end_matches(['\u{2500}', '\u{2510}']);
    Some(named.split(" · ").next().unwrap_or(named).to_string())
}

/// The escape that opens a control sequence.
const CSI: &[u8] = b"\x1b[";

/// Every row the stream put anything on, as the text that would be on it,
/// with the cells nothing was written to left as the blanks they are.
fn drawn_rows(screen: &[u8]) -> BTreeMap<u16, String> {
    let mut rows: BTreeMap<u16, Vec<char>> = BTreeMap::new();
    let mut at = (0u16, 0u16);
    let mut rest = screen;

    while !rest.is_empty() {
        if rest[0] == ESC {
            let length = escape(rest);
            if let Some(moved) = move_to(&rest[..length]) {
                at = moved;
            }
            rest = &rest[length..];
            continue;
        }

        let text = rest
            .iter()
            .position(|byte| *byte == ESC)
            .unwrap_or(rest.len());
        let said = String::from_utf8_lossy(&rest[..text]).into_owned();
        let row = rows.entry(at.0).or_default();
        for glyph in said.chars() {
            let column = at.1 as usize;
            if row.len() <= column {
                row.resize(column + 1, ' ');
            }
            row[column] = glyph;
            at.1 += 1;
        }
        rest = &rest[text..];
    }

    rows.into_iter()
        .map(|(row, said)| (row, said.into_iter().collect()))
        .collect()
}

/// The byte an escape sequence opens with.
const ESC: u8 = 0x1b;

/// How long the escape sequence at the head of this stream is. A control
/// sequence runs to its final byte; anything else is taken as the two bytes
/// of the escape alone, which is right for the escapes ratatui and crossterm
/// send here and wrong for a string one — nothing draws with those, and a
/// stream that gained one would put its payload on a row as text.
fn escape(sequence: &[u8]) -> usize {
    if !sequence.starts_with(CSI) {
        return sequence.len().min(2);
    }
    sequence[CSI.len()..]
        .iter()
        .position(|byte| (0x40..=0x7e).contains(byte))
        .map_or(sequence.len(), |end| CSI.len() + end + 1)
}

/// Where a cursor move puts the cursor, counted from zero — where the
/// sequence at hand is a cursor move at all.
fn move_to(sequence: &[u8]) -> Option<(u16, u16)> {
    let inside = sequence.strip_prefix(CSI)?;
    let (parameters, end) = inside.split_at(inside.len().checked_sub(1)?);
    if end != b"H" {
        return None;
    }
    let parameters = std::str::from_utf8(parameters).ok()?;
    let (row, column) = match parameters.split_once(';') {
        Some(both) => both,
        None if parameters.is_empty() => ("1", "1"),
        None => (parameters, "1"),
    };
    Some((
        row.parse::<u16>().ok()?.checked_sub(1)?,
        column.parse::<u16>().ok()?.checked_sub(1)?,
    ))
}

/// A runtime directory of this run's own, so it opens its own inbound socket
/// and carries no notice about having failed to.
///
/// The foot gives up the keys to make room for notices, and a notice shifts
/// the rows of the forest a window is drawn over. A run with no runtime
/// directory and nothing telling it where to watch has nowhere to put a
/// socket, so it carries that notice — and [`bdi_on`] takes the machine's
/// runtime directory away from every run, which is what makes the two
/// screens a test can be given the two it chooses between.
///
/// A run told a path by `--socket` or by its config gets its channel that
/// way instead, and this is the environment's way of saying the same thing.
pub fn a_socket_of_its_own(home: &Path) -> (String, String) {
    ("XDG_RUNTIME_DIR".to_string(), home.display().to_string())
}

/// Where a run given [`a_socket_of_its_own`] watches, for a test that wants
/// to speak to it.
pub fn the_socket_under(runtime_directory: &Path) -> PathBuf {
    runtime_directory.join("beady-eye/changes.sock")
}

/// Long enough that an answer which was coming has, and short enough that a
/// test waiting for one that is not is a failure rather than a hang.
const AN_ANSWER: Duration = Duration::from_secs(10);

/// Something outside `bdi` saying a project's work has moved on, holding its
/// connection open the way a real one does: a long-running producer connects
/// once and speaks whenever it has something to say.
///
/// Held open rather than reconnected because that is the shape the protocol
/// is for, and because a fresh connection is entitled to a fresh reading of
/// anything — a test that reconnected would ask the weaker question.
pub struct Producer {
    speaking: UnixStream,
    watching: BufReader<UnixStream>,
}

impl Producer {
    /// Connected to whichever run is watching this socket.
    pub fn connected_to(at: &Path) -> Self {
        let speaking = UnixStream::connect(at)
            .unwrap_or_else(|why| panic!("bdi is watching {} ({why})", at.display()));
        let watching = speaking
            .try_clone()
            .expect("the connection is ours to read");
        watching
            .set_read_timeout(Some(AN_ANSWER))
            .expect("a read that is not answered is ours to give up on");
        Self {
            speaking,
            watching: BufReader::new(watching),
        }
    }

    /// Say one project's work has moved, and hand back what `bdi` answered.
    pub fn says(&mut self, project: &str) -> String {
        writeln!(self.speaking, "{project}").expect("the message is ours to send");
        let mut answer = String::new();
        self.watching
            .read_line(&mut answer)
            .expect("bdi answers every line");
        answer.trim_end().to_string()
    }

    /// Say every one of `lines` in one write, as a burst arrives, and hand
    /// back what `bdi` answered to each.
    pub fn says_at_once(&mut self, lines: &[&str]) -> Vec<String> {
        let burst: String = lines.iter().map(|line| format!("{line}\n")).collect();
        self.speaking
            .write_all(burst.as_bytes())
            .expect("the burst is ours to send");
        lines
            .iter()
            .map(|_| {
                let mut answer = String::new();
                self.watching
                    .read_line(&mut answer)
                    .expect("bdi answers every line");
                answer.trim_end().to_string()
            })
            .collect()
    }
}

/// What `bd list --all --limit 0 --json` said about one open epic of this
/// project's own tracker and the four open beads under it.
///
/// The captures beside it carry no descriptions, and a bead window with
/// nothing in it is one that cannot be scrolled and can hardly be told from
/// the next bead's. These rows carry the prose their beads were written
/// with, which is what the window is for.
pub const THE_DESCRIBED_SUBTREE: &str = include_str!("../fixtures/bd_described_subtree.json");

/// Two views: one of the beads waiting on a signature and not held, and one
/// of the urgent beads.
pub const TWO_VIEWS: &str = r#"
[[views]]
name = "to sign"

[[views.select]]
when = { labels = "signing" }
unless = { labels = "held" }

[[views]]
name = "urgent work"

[[views.select]]
when = { priority = "0" }
"#;

/// The archive, as `bd list --all --json` writes it.
pub const THE_ARCHIVE: &str = r#"[
  {"id":"ark-12","title":"restore the archive","status":"open",
   "priority":1,"issue_type":"epic","created_at":"2026-08-01T09:00:00Z"},
  {"id":"ark-12.1","title":"countersign the folios","status":"open","labels":["signing"],
   "dependencies":[{"issue_id":"ark-12.1","depends_on_id":"ark-12","type":"parent-child"}],
   "priority":2,"issue_type":"task","created_at":"2026-08-02T09:00:00Z"},
  {"id":"ark-12.2","title":"countersign the ledgers","status":"open",
   "labels":["held","signing"],
   "dependencies":[{"issue_id":"ark-12.2","depends_on_id":"ark-12","type":"parent-child"}],
   "priority":2,"issue_type":"task","created_at":"2026-08-03T09:00:00Z"},
  {"id":"ark-12.3","title":"dry the flooded stacks","status":"open",
   "dependencies":[{"issue_id":"ark-12.3","depends_on_id":"ark-12","type":"parent-child"}],
   "priority":0,"issue_type":"task","created_at":"2026-08-04T09:00:00Z"}
]"#;

/// Each view `TWO_VIEWS` names, as its list's heading says it, with the
/// bead of `THE_ARCHIVE` it lists and the beads it leaves out.
pub const EACH_VIEW: [(&str, &str, &str, [&str; 2]); 2] = [
    (
        "to sign",
        "to sign · 1",
        "ark-12.1",
        ["ark-12.2", "ark-12.3"],
    ),
    (
        "urgent work",
        "urgent work · 1",
        "ark-12.3",
        ["ark-12.1", "ark-12.2"],
    ),
];

/// The keys that open that capture's tree and leave the selection on its
/// header: every tree rather than only the staffed ones, back to the first
/// row, down onto the tree, open it — and back to the first row and down
/// again.
///
/// `a` is needed because no pane sits in the temp `HOME`, so the live-agent
/// filter holds the one tree there is behind its project's *no live agent*
/// line rather than drawing its row. The moves are what make the walk the
/// same on every machine: which row the selection rests on at startup follows
/// what herdr says about the panes this machine is running, and `g` is deaf
/// to all of it. They are done twice because the key that opens a tree is
/// also the key that steps into one, so where the selection is afterwards is
/// a fact about the fold rather than about the walk.
const OPEN_THE_TREE: &[u8] = b"agjlgj";

/// Where that walk leaves the forest, counting the rows of the screen from
/// zero: the project, its one tree, the anomaly its orphaned dependencies raise,
/// and then the four beads. Whatever herdr says about this machine's panes
/// is drawn under all of them, so these rows are the same everywhere.
pub const THE_TREES_HEADER: u16 = 1;
pub const THE_FIRST_BEAD: u16 = 3;

/// A `bdi` on a pty of this size over [`THE_DESCRIBED_SUBTREE`], with its
/// tree open and the selection on the tree's header.
///
/// The tracker comes back with it because a test that refreshes has to say
/// what the next collection finds.
pub fn over_the_described_subtree(
    named: &str,
    rows: u16,
    cols: u16,
    settled: Duration,
) -> (driver::Driven, shims::ShimmedTracker) {
    over(
        named,
        THE_DESCRIBED_SUBTREE,
        OPEN_THE_TREE,
        rows,
        cols,
        settled,
    )
}

/// What the same command said about a project of six loose roots and two
/// small trees.
///
/// The described subtree draws seven lines however tall the screen is, and a
/// screen short enough for seven lines to scroll by three has a forest band
/// of four rows — so the third row of the scroll is the last one there is,
/// and a view that moved by five would land in the same place. These roots
/// draw enough lines for the distance to be the distance.
pub const THE_LOOSE_ROOTS: &str = include_str!("../fixtures/bulk_loose_roots.json");

/// The keys that draw every one of those roots and leave the selection on the
/// first: every tree rather than only the staffed ones, back to the first row
/// — both for the reasons [`OPEN_THE_TREE`] gives — and down onto the root
/// under the project, which is a bead and so has a window to name it.
const SHOW_EVERY_ROOT: &[u8] = b"agj";

/// Where that walk leaves the selection, which is the bead a window opened
/// there is over.
pub const THE_FIRST_ROOT: &str = "dun-c3";

/// A `bdi` on a pty of this size over [`THE_LOOSE_ROOTS`], with every root
/// drawn and the selection on the first of them.
pub fn over_the_loose_roots(
    named: &str,
    rows: u16,
    cols: u16,
    settled: Duration,
) -> (driver::Driven, shims::ShimmedTracker) {
    over(named, THE_LOOSE_ROOTS, SHOW_EVERY_ROOT, rows, cols, settled)
}

/// The mark a project wears once a collection has read it whole, drawn in the
/// frame that draws the collection's rows. A walk typed before it lands on a
/// forest with no tree in it yet, and a quiet spell does not say it has come:
/// a `bdi` held off the processor goes quiet mid-collection.
const COLLECTED: &[u8] = "✓".as_bytes();

/// A `bdi` on a pty of this size over one capture, walked to where the tests
/// using it start.
fn over(
    named: &str,
    holds: &str,
    walk: &[u8],
    rows: u16,
    cols: u16,
    settled: Duration,
) -> (driver::Driven, shims::ShimmedTracker) {
    let home = a_home_naming_one_project(named);
    let tracker = shims::ShimmedTracker::beside(&home);
    tracker.holds(holds);
    let mut environment = tracker.environment();
    environment.push(a_socket_of_its_own(&home));

    let mut bdi = driver::Driven::bdi(rows, cols, home, &environment);
    bdi.read_until(COLLECTED, driver::GIVING_UP);
    bdi.send(walk);
    bdi.settle(settled, driver::GIVING_UP);
    (bdi, tracker)
}
