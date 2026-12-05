//! A run's open-files limit, read and lowered from outside it, and a report
//! sent until the run turns one away, for a test of what `bdi` does once it
//! holds as many files as it may.
//!
//! Linux only, because the descriptors a run holds are read off `/proc`.

/// The limits on how many files `pid` may hold open.
pub fn open_files(pid: u32) -> libc::rlimit {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let read = unsafe {
        libc::prlimit(
            pid as libc::pid_t,
            libc::RLIMIT_NOFILE,
            std::ptr::null(),
            &mut limit,
        )
    };
    assert_eq!(read, 0, "{}", std::io::Error::last_os_error());
    limit
}

/// Set the soft limit on how many files `pid` may hold open, leaving its
/// hard limit as it was.
pub fn limit_open_files(pid: u32, soft: libc::rlim_t) {
    let limit = libc::rlimit {
        rlim_cur: soft,
        ..open_files(pid)
    };
    let set = unsafe {
        libc::prlimit(
            pid as libc::pid_t,
            libc::RLIMIT_NOFILE,
            &limit,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
}

/// How many descriptors `pid` holds open.
pub fn descriptors_held(pid: u32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("the run is ours to read")
        .count()
}

/// The descriptor `pid` would be given next. A soft limit at it refuses the
/// next one, since a descriptor has to be below the limit.
pub fn lowest_free_descriptor(pid: u32) -> libc::rlim_t {
    let held = descriptors_of(pid);
    (0..)
        .find(|descriptor| !held.contains(descriptor))
        .expect("a descriptor is free")
}

/// The soft limit that brings `pid` to its limit and keeps its spare below
/// it.
///
/// A run can hold its spare above a descriptor it has closed, such as one
/// held for a moment as it opened its socket. A limit at the lowest free
/// descriptor would leave the spare above it, and closing a spare above the
/// limit frees nothing a connection can be taken on. Under this one, the
/// free descriptors below the spare are taken first. A descriptor held above
/// the spare, such as one the run was started with, is left above the limit.
pub fn past_its_spare(pid: u32) -> libc::rlim_t {
    let lowest_free = lowest_free_descriptor(pid);
    spares_of(pid)
        .last()
        .map_or(lowest_free, |spare| lowest_free.max(spare + 1))
}

/// Wait, for at most `giving_up`, until `pid` holds its spare: the
/// read-only `/dev/null` it keeps to turn a connection away on.
///
/// A run that has lost its spare holds it again on the next descriptor to
/// free, before it takes a connection. A single descriptor freed for a
/// connection while it holds none goes to the spare instead.
///
/// A command the run starts holds a read-only `/dev/null` too, for as long as
/// starting it takes, and one it fails to start at its limit holds it for
/// less. So the spare is a descriptor that stays a read-only `/dev/null` on
/// every look for [`HELD_STEADILY`].
pub fn until_it_holds_its_spare(pid: u32, giving_up: std::time::Duration) {
    let started = std::time::Instant::now();
    let mut held_throughout = spares_of(pid);
    let mut since = std::time::Instant::now();
    while held_throughout.is_empty() || since.elapsed() < HELD_STEADILY {
        assert!(
            started.elapsed() < giving_up,
            "the run holds its spare again"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
        let held = spares_of(pid);
        held_throughout.retain(|descriptor| held.contains(descriptor));
        if held_throughout.is_empty() {
            held_throughout = held;
            since = std::time::Instant::now();
        }
    }
}

/// Longer than a run at its limit without its spare waits before it tries
/// to hold one again, and far longer than a command takes to start.
const HELD_STEADILY: std::time::Duration = std::time::Duration::from_millis(300);

/// Each read-only `/dev/null` `pid` holds other than its standard streams.
/// One is its spare, and any other is the end of a command's input it is
/// starting with nothing to read.
fn spares_of(pid: u32) -> std::collections::BTreeSet<libc::rlim_t> {
    descriptors_of(pid)
        .into_iter()
        .filter(|descriptor| *descriptor > 2)
        .filter(|descriptor| {
            let is_null = std::fs::read_link(format!("/proc/{pid}/fd/{descriptor}"))
                .is_ok_and(|target| target == std::path::Path::new("/dev/null"));
            is_null && opened_to_read_only(pid, *descriptor)
        })
        .collect()
}

/// Whether `pid` opened `descriptor` to read and not to write, from the
/// octal flags `/proc` gives for it. A descriptor closed since it was listed
/// is not.
fn opened_to_read_only(pid: u32, descriptor: libc::rlim_t) -> bool {
    let Ok(info) = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{descriptor}")) else {
        return false;
    };
    info.lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .and_then(|flags| u32::from_str_radix(flags.trim(), 8).ok())
        .is_some_and(|flags| flags & libc::O_ACCMODE as u32 == libc::O_RDONLY as u32)
}

fn descriptors_of(pid: u32) -> std::collections::BTreeSet<libc::rlim_t> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("the run is ours to read")
        .map(|entry| {
            let entry = entry.expect("the run is ours to read");
            entry
                .file_name()
                .to_string_lossy()
                .parse()
                .expect("a descriptor is a number")
        })
        .collect()
}

/// What a run did with a report sent to it.
#[derive(Debug, PartialEq)]
pub enum Answered {
    With(String),
    /// It closed the connection unanswered.
    Dropped,
    /// It has done nothing with it yet.
    Waiting,
}

/// The reports the run at the socket `at` answered once its limit was
/// lowered, sent one at a time until it turned one away. Each is sent on its
/// own, so the run runs out of room before the one it turns away.
pub fn a_report_turned_away(at: &std::path::Path) -> Vec<std::os::unix::net::UnixStream> {
    let mut taken_past_the_limit = Vec::new();
    loop {
        let reporting =
            std::os::unix::net::UnixStream::connect(at).expect("the socket queues the connection");
        match reported_on(&reporting) {
            Answered::Dropped => return taken_past_the_limit,
            Answered::With(_) => taken_past_the_limit.push(reporting),
            Answered::Waiting => panic!("the run left a report waiting rather than turn it away"),
        }
        assert!(
            taken_past_the_limit.len() < PAST_THE_LIMIT,
            "the run kept taking connections past its limit"
        );
    }
}

/// What the run did with a report sent on `reporting`, read for
/// [`UNTAKEN_AFTER`]. A run that turns the connection away can close it
/// before the report is sent.
fn reported_on(mut reporting: &std::os::unix::net::UnixStream) -> Answered {
    use std::io::{ErrorKind, Write};
    match writeln!(reporting, "arkham") {
        Ok(()) => answered_within(reporting, UNTAKEN_AFTER),
        Err(why)
            if matches!(
                why.kind(),
                ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
            ) =>
        {
            Answered::Dropped
        }
        Err(why) => panic!("the report is ours to send ({why})"),
    }
}

/// What the run at the socket `at` answers to a report sent on a new
/// connection, read for `quiet`.
pub fn a_new_report_answered(at: &std::path::Path, quiet: std::time::Duration) -> Answered {
    use std::io::Write;
    let mut reporting =
        std::os::unix::net::UnixStream::connect(at).expect("the socket queues the connection");
    writeln!(reporting, "arkham").expect("the report is ours to send");
    answered_within(&reporting, quiet)
}

/// What the run answered on `reporting`, read for `quiet`.
pub fn answered_within(
    reporting: &std::os::unix::net::UnixStream,
    quiet: std::time::Duration,
) -> Answered {
    use std::io::{BufRead, ErrorKind};
    reporting
        .set_read_timeout(Some(quiet))
        .expect("a read nothing answers is ours to give up on");
    let mut line = String::new();
    match std::io::BufReader::new(reporting).read_line(&mut line) {
        Ok(0) => Answered::Dropped,
        Ok(_) => Answered::With(line),
        Err(why) if why.kind() == ErrorKind::ConnectionReset => Answered::Dropped,
        Err(why) if why.kind() == ErrorKind::WouldBlock => Answered::Waiting,
        Err(why) => panic!("the connection is ours to read ({why})"),
    }
}

/// Long enough for a run that is going to take a connection to have taken
/// it.
const UNTAKEN_AFTER: std::time::Duration = std::time::Duration::from_millis(500);

/// More connections than a run with no descriptor free takes before it turns
/// one away. A collection or a check of the config can hold a descriptor
/// for a moment as the limit is lowered, and the run takes a connection on
/// each one that closes, and on each free descriptor below its spare.
const PAST_THE_LIMIT: usize = 16;
