//! `bdi watch` reads every configured project, reads one again when a
//! producer reports it, will not start beside a watcher already running, and
//! sends each consumer the beads it watches. A one-shot `bdi` reads through
//! it where one is running, and for itself where none is.
//!
//! The cases run the binary, because what is under test is the process a
//! supervisor starts and the socket it leaves on the machine.

mod terminal;

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
#[cfg(target_os = "linux")]
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[cfg(target_os = "linux")]
use terminal::descriptors::{
    descriptors_held, limit_open_files, lowest_free_descriptor, open_files, past_its_spare,
    until_it_holds_its_spare,
};
use terminal::driver::{Driven, GIVING_UP as THE_SCREEN_GIVING_UP};
use terminal::shims::{shims_first_with_nothing_called, ShimmedTracker};
use terminal::web::{bdi_web, get, until_it_has_read};
use terminal::{
    a_home_naming_one_project_settled, a_socket_of_its_own, die_with, the_socket_under, Producer,
    ENTER_ALTERNATE_SCREEN, THE_DESCRIBED_SUBTREE,
};

/// `a`, which shows every tree rather than only those with a live agent. No
/// pane sits in the temp `HOME`, so without it the one tree here sits behind
/// its project's *no live agent* line and draws no row of its own.
const SHOW_EVERY_TREE: &[u8] = b"a";

/// The call that reads a tracker in full.
const READ_IN_FULL: &str = "list --all --include-gates --limit 0 --json";

/// Long enough for a read that is coming to have come, and short enough
/// that one that is not is a failure rather than a hang.
const GIVING_UP: Duration = Duration::from_secs(10);

/// A project that never polls, so every read after the first is one a
/// producer asked for.
const NOT_POLLED: &str = "poll = false\n";

/// A deadline on each `bd` call short enough that a tracker which never
/// answers is told well inside a test's wait, and long enough that one which
/// answers at once is never cut off.
const A_SHORT_DEADLINE: &str = "[bd]\ndeadline_seconds = 3\n";

fn watching_at(home: &Path) -> PathBuf {
    home.join("watcher.sock")
}

fn bdi_watch(home: &Path, tracker: &ShimmedTracker) -> Command {
    let spawned_by = std::process::id();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bdi"));
    command
        .args(["watch", "--socket"])
        .arg(watching_at(home))
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .env("XDG_RUNTIME_DIR", home)
        .envs(tracker.environment())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Dropping a `Child` leaves its process running, and a test binary that
    // is killed runs no `Drop`, so the kernel is asked to end the watcher
    // with its spawner.
    unsafe { command.pre_exec(move || die_with(spawned_by)) };
    command
}

/// A running `bdi watch` that is killed and reaped if the test ends without
/// stopping it, which a panic does.
struct Watcher(Option<Child>);

impl Watcher {
    fn stopping(mut self) -> Child {
        self.0.take().expect("the watcher is still held")
    }

    fn pid(&self) -> u32 {
        self.0.as_ref().expect("the watcher is still held").id()
    }

    /// Each line the watcher says on stderr from here on, as it says it.
    /// [`stopped`] then hands back none of them.
    #[cfg(target_os = "linux")]
    fn saying(&mut self) -> Receiver<String> {
        let stderr = self
            .0
            .as_mut()
            .and_then(|child| child.stderr.take())
            .expect("the watcher's stderr is still ours to read");
        let (saying, said) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let line = line.expect("the watcher says text");
                if saying.send(line).is_err() {
                    return;
                }
            }
        });
        said
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A watcher started over a tracker holding the described subtree, once its
/// first read of the tracker is in.
fn a_watcher(named: &str) -> (PathBuf, ShimmedTracker, Watcher) {
    a_watcher_over(named, NOT_POLLED, |_| {})
}

/// The same, with `settings` on the project's entry and the tracker staged by
/// `staging` before the watcher starts.
fn a_watcher_over(
    named: &str,
    settings: &str,
    staging: impl FnOnce(&ShimmedTracker),
) -> (PathBuf, ShimmedTracker, Watcher) {
    a_watcher_saying_into(named, settings, staging, Stdio::piped())
}

/// The same, with the watcher's stderr going to `stderr`.
fn a_watcher_saying_into(
    named: &str,
    settings: &str,
    staging: impl FnOnce(&ShimmedTracker),
    stderr: Stdio,
) -> (PathBuf, ShimmedTracker, Watcher) {
    let home = a_home_naming_one_project_settled(named, settings);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    staging(&tracker);
    let watcher = Watcher(Some(
        bdi_watch(&home, &tracker)
            .stderr(stderr)
            .spawn()
            .expect("bdi watch starts"),
    ));
    until(|| reads_in_full(&tracker) == 1, "the first read");
    until(|| watching_at(&home).exists(), "the socket");
    (home, tracker, watcher)
}

fn reads_in_full(tracker: &ShimmedTracker) -> usize {
    tracker
        .calls()
        .iter()
        .filter(|call| *call == READ_IN_FULL)
        .count()
}

fn until(holds: impl Fn() -> bool, awaited: &str) {
    let giving_up = Instant::now() + GIVING_UP;
    while !holds() {
        assert!(Instant::now() < giving_up, "{awaited} never came");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Ask `watcher` to stop as a supervisor does, and take what it said.
fn stopped(watcher: Watcher) -> Output {
    let signalled = Command::new("kill")
        .args(["-TERM", &watcher.pid().to_string()])
        .status()
        .expect("kill runs");
    assert!(signalled.success());
    watcher
        .stopping()
        .wait_with_output()
        .expect("bdi watch exits")
}

#[test]
fn a_project_a_producer_reports_is_read_again() {
    let (home, tracker, watcher) = a_watcher("watch-reads-again");

    let answer = Producer::connected_to(&watching_at(&home)).says("arkham");
    until(
        || reads_in_full(&tracker) == 2,
        "the read the report asked for",
    );

    let out = stopped(watcher);
    assert_eq!(answer, "ok arkham");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    assert!(
        !watching_at(&home).exists(),
        "the socket goes with the watcher"
    );
}

#[test]
fn a_second_watcher_on_the_same_socket_will_not_start_and_says_where() {
    let (home, tracker, watcher) = a_watcher("watch-twice");

    let second = bdi_watch(&home, &tracker).output().expect("bdi watch runs");

    stopped(watcher);
    let said = String::from_utf8_lossy(&second.stderr);
    assert!(!second.status.success());
    assert!(
        said.contains(&watching_at(&home).display().to_string()),
        "the socket is named: {said}"
    );
    assert_eq!(reads_in_full(&tracker), 1, "the second read nothing");
}

/// Above what a watcher of one project holds open.
#[cfg(target_os = "linux")]
const A_LOW_OPEN_FILES_LIMIT: libc::rlim_t = 128;

#[cfg(target_os = "linux")]
fn open_files_limit_of(pid: u32) -> libc::rlimit {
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

/// Linux only, because no other system answers for another process's limits.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_started_under_a_low_open_files_limit_raises_it_to_the_hard_one() {
    let home = a_home_naming_one_project_settled("watch-open-files", NOT_POLLED);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    let mut command = bdi_watch(&home, &tracker);
    let mut inherited = open_files_limit_of(std::process::id());
    inherited.rlim_cur = A_LOW_OPEN_FILES_LIMIT.min(inherited.rlim_max / 2);
    unsafe {
        command.pre_exec(
            move || match libc::setrlimit(libc::RLIMIT_NOFILE, &inherited) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            },
        )
    };

    let watcher = Watcher(Some(command.spawn().expect("bdi watch starts")));
    until(|| watching_at(&home).exists(), "the socket");
    let limit = open_files_limit_of(watcher.pid());

    let out = stopped(watcher);
    assert_eq!(limit.rlim_cur, inherited.rlim_max);
    assert_eq!(limit.rlim_max, inherited.rlim_max);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

/// Something outside `bdi` watching beads on the watcher's socket.
struct Consumer {
    speaking: UnixStream,
    watching: BufReader<UnixStream>,
}

/// What a watcher did with a connection a consumer made.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
enum Taken {
    /// It sent a line.
    Answered,
    /// It closed the connection unanswered.
    Dropped,
    /// It has done nothing with it yet.
    Waiting,
}

impl Consumer {
    /// Connected once the watcher takes connections, which is a moment
    /// after its socket appears: `bind` names it before `listen`.
    fn connected_to(at: &Path) -> Self {
        let giving_up = Instant::now() + GIVING_UP;
        let speaking = loop {
            match UnixStream::connect(at) {
                Err(why)
                    if why.kind() == ErrorKind::ConnectionRefused && Instant::now() < giving_up =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                connected => {
                    break connected
                        .unwrap_or_else(|why| panic!("bdi watch is on {} ({why})", at.display()));
                }
            }
        };
        let watching = speaking
            .try_clone()
            .expect("the connection is ours to read");
        watching
            .set_read_timeout(Some(GIVING_UP))
            .expect("a read nothing answers is ours to give up on");
        Self {
            speaking,
            watching: BufReader::new(watching),
        }
    }

    fn sends(&mut self, line: &str) -> &mut Self {
        writeln!(self.speaking, "{line}").expect("the line is ours to send");
        self
    }

    /// The next line the watcher sends, or nothing where it closed the
    /// connection.
    fn hears(&mut self) -> Option<Value> {
        let mut line = String::new();
        match self.watching.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(
                serde_json::from_str(&line)
                    .unwrap_or_else(|why| panic!("the watcher sends JSON lines ({why}): {line}")),
            ),
            Err(why) if why.kind() == ErrorKind::ConnectionReset => None,
            Err(why) => panic!("the watcher said nothing in time ({why})"),
        }
    }

    /// What the watcher did within `quiet` with `line`, sent on this
    /// connection.
    #[cfg(target_os = "linux")]
    fn taken_within(&mut self, line: &str, quiet: Duration) -> Taken {
        match writeln!(self.speaking, "{line}") {
            Ok(()) => {}
            Err(why)
                if matches!(
                    why.kind(),
                    ErrorKind::BrokenPipe | ErrorKind::ConnectionReset
                ) =>
            {
                return Taken::Dropped;
            }
            Err(why) => panic!("the line is ours to send ({why})"),
        }
        self.watching
            .get_ref()
            .set_read_timeout(Some(quiet))
            .expect("a read nothing answers is ours to give up on");
        let mut line = String::new();
        let taken = match self.watching.read_line(&mut line) {
            Ok(0) => Taken::Dropped,
            Ok(_) => Taken::Answered,
            Err(why) if why.kind() == ErrorKind::ConnectionReset => Taken::Dropped,
            Err(why) if why.kind() == ErrorKind::WouldBlock => Taken::Waiting,
            Err(why) => panic!("the connection is ours to read ({why})"),
        };
        self.watching
            .get_ref()
            .set_read_timeout(Some(GIVING_UP))
            .expect("a read nothing answers is ours to give up on");
        taken
    }

    /// Every line up to and including the next freshness line: one answer
    /// for one project.
    fn hears_an_answer(&mut self) -> Vec<Value> {
        let mut answer = Vec::new();
        loop {
            let line = self.hears().expect("the watcher stays up");
            let done = line["line"] == "freshness";
            answer.push(line);
            if done {
                return answer;
            }
        }
    }
}

/// The ids an answer sends bead lines for, in the order it sent them.
fn beads_in(answer: &[Value]) -> Vec<&str> {
    answer
        .iter()
        .filter(|line| line["line"] == "bead")
        .map(|line| line["row"]["id"].as_str().expect("a row names its bead"))
        .collect()
}

/// The described subtree with `change` made to its rows.
fn the_described_subtree_with(change: impl FnOnce(&mut Vec<Value>)) -> String {
    let mut rows: Vec<Value> =
        serde_json::from_str(THE_DESCRIBED_SUBTREE).expect("the capture is bd's JSON");
    change(&mut rows);
    serde_json::to_string(&rows).expect("rows serialise")
}

fn closing(rows: &mut [Value], id: &str) {
    let row = rows
        .iter_mut()
        .find(|row| row["id"] == id)
        .expect("the capture holds the bead");
    row["status"] = json!("closed");
}

/// Change what `tracker` holds and have a producer report it, so the
/// watcher reads it again.
fn the_tracker_now_holds(home: &Path, tracker: &ShimmedTracker, capture: &str) {
    let before = reads_in_full(tracker);
    tracker.holds(capture);
    Producer::connected_to(&watching_at(home)).says("arkham");
    until(
        || reads_in_full(tracker) > before,
        "the read the report asked for",
    );
}

const EVERY_DESCRIBED_BEAD: [&str; 5] = [
    "dun-0tp",
    "dun-0tp.6",
    "dun-0tp.7",
    "dun-0tp.8",
    "dun-0tp.9",
];

#[test]
fn a_watch_is_sent_the_projects_beads_then_how_current_they_are() {
    let (home, _tracker, watcher) = a_watcher("watch-watch");

    let answer = Consumer::connected_to(&watching_at(&home))
        .sends("watch arkham")
        .hears_an_answer();

    stopped(watcher);
    assert_eq!(beads_in(&answer), EVERY_DESCRIBED_BEAD);
    let bead = &answer[0];
    assert_eq!(bead["project"], "arkham");
    assert_eq!(bead["ready"], false);
    assert_eq!(bead["blocked_by"], json!([]));
    assert_eq!(bead["bd"], json!({ "ready": false, "blocked_by": [] }));
    assert_eq!(
        bead["row"]["description"]
            .as_str()
            .map(|text| !text.is_empty()),
        Some(true),
        "the row is bd's whole: {bead}"
    );
    let freshness = answer.last().expect("an answer ends");
    assert_eq!(freshness["project"], "arkham");
    assert_eq!(freshness["tracker"], "ok");
    assert_eq!(freshness["events"], "off");
    assert_eq!(freshness["protocol"], 1);
    assert!(freshness["as_of"].is_string(), "{freshness}");
    assert!(freshness["reach"]["path"].is_string(), "{freshness}");
}

/// The password every watcher in the tests below is handed for bd.
const PASSWORD: &str = "hunter2";

/// What a watch of arkham is told, and what the watcher has logged, once a
/// watcher over `tracker` in `home` has logged its first word on a tracker.
/// The watcher is handed [`PASSWORD`], and runs on `path` where one is given.
fn told_and_logged(
    home: &Path,
    tracker: &ShimmedTracker,
    path: Option<&str>,
) -> (Vec<Value>, String) {
    let log = home.join("watcher.log");
    let mut command = bdi_watch(home, tracker);
    command
        .env("BEADS_DOLT_PASSWORD", PASSWORD)
        .stderr(std::fs::File::create(&log).expect("the log is ours to make"));
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let watcher = Watcher(Some(command.spawn().expect("bdi watch starts")));
    let logged = || std::fs::read_to_string(&log).expect("the log is ours to read");
    until(|| logged().ends_with('\n'), "the log line");
    until(|| watching_at(home).exists(), "the socket");

    let answer = Consumer::connected_to(&watching_at(home))
        .sends("watch arkham")
        .hears_an_answer();
    stopped(watcher);
    (answer, logged())
}

/// Why arkham's tracker could not be read, as the last line of `answer`
/// tells a watch.
fn unreachable(answer: &[Value]) -> &Value {
    &answer.last().expect("an answer ends")["tracker"]["unreachable"]
}

fn never_the_password<'a>(told: impl IntoIterator<Item = &'a str>) {
    for told in told {
        assert!(
            !told.contains(PASSWORD),
            "the password survived into: {told}"
        );
    }
}

/// A tracker bd fails to read for a reason `bdi` cannot place is told to a
/// watch with the command that failed and what bd said, and written where
/// whoever supervises the watcher reads it. The password bd was handed
/// reaches neither.
#[test]
fn a_tracker_failing_for_a_reason_bdi_cannot_place_says_what_bd_said_and_never_the_password() {
    let home = a_home_naming_one_project_settled("watch-unplaced", NOT_POLLED);
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    tracker.refuses_with(
        READ_IN_FULL,
        &format!("Error: the ledger is sealed\n(asked as arkham with {PASSWORD})\n"),
    );

    let (answer, logged) = told_and_logged(&home, &tracker, None);

    let unreachable = unreachable(&answer);
    assert_eq!(unreachable["reason"], "unavailable", "{unreachable}");
    let command = unreachable["command"]
        .as_str()
        .unwrap_or_else(|| panic!("the command is told: {unreachable}"));
    assert!(command.ends_with(READ_IN_FULL), "{command}");
    assert_eq!(
        unreachable["said"],
        "Error: the ledger is sealed\n(asked as arkham with <redacted>)"
    );
    assert!(
        logged.contains(command)
            && logged.contains("Error: the ledger is sealed (asked as arkham with <redacted>)"),
        "the log says what bd said: {logged}"
    );
    let told: Vec<String> = answer.iter().map(Value::to_string).collect();
    never_the_password(told.iter().map(String::as_str).chain([logged.as_str()]));
}

/// A tracker bd could not reach is told to a watch and written to the log
/// as not answering, with the command bd failed on and what bd said, which
/// is the only thing that says how it was not reached. The password bd was
/// handed reaches neither.
#[test]
fn a_tracker_bd_could_not_reach_says_the_command_bd_failed_on_and_what_bd_said() {
    let home = a_home_naming_one_project_settled(
        "watch-placed",
        &format!("{NOT_POLLED}{A_SHORT_DEADLINE}"),
    );
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    tracker.refuses_with(
        READ_IN_FULL,
        &format!("Error: dial tcp 192.0.2.7:3306: i/o timeout as {PASSWORD}\n"),
    );
    const SAID: &str = "Error: dial tcp 192.0.2.7:3306: i/o timeout as <redacted>";

    let (answer, logged) = told_and_logged(&home, &tracker, None);

    let unreachable = unreachable(&answer);
    assert_eq!(unreachable["reason"], "unavailable", "{unreachable}");
    let command = unreachable["command"]
        .as_str()
        .unwrap_or_else(|| panic!("the command is told: {unreachable}"));
    assert!(command.ends_with(READ_IN_FULL), "{command}");
    assert_eq!(unreachable["said"], SAID, "{unreachable}");
    assert_eq!(unreachable["unanswered"], true, "{unreachable}");
    assert!(
        logged.contains(&format!(
            "the tracker did not answer · bd {command} · {SAID}"
        )),
        "the log names the command and what bd said: {logged}"
    );
    let told: Vec<String> = answer.iter().map(Value::to_string).collect();
    never_the_password(told.iter().map(String::as_str).chain([logged.as_str()]));
}

/// A `bd` the operating system will not start is told to a watch, written to
/// the log and written by `bdi --beads` with the command `bdi` asked it to
/// run and the system's error. A file with no execute bit is one a test can
/// make, and it is refused the way a watcher out of file descriptors is.
/// The password bdi would have handed bd reaches none of them.
#[test]
fn a_bd_that_could_not_be_started_says_its_command_and_the_systems_error() {
    let home = a_home_naming_one_project_settled("watch-unstarted", NOT_POLLED);
    let tracker = ShimmedTracker::beside(&home);
    let unrunnable = home.join("unrunnable");
    std::fs::create_dir(&unrunnable).expect("the directory is ours to make");
    std::fs::write(unrunnable.join("bd"), "#!/bin/sh\nexit 0\n").expect("bd is ours to write");
    const REFUSED: &str = "Permission denied (os error 13)";

    let (_, elsewhere) = shims_first_with_nothing_called("bd", &home);
    let path = format!("{}:{elsewhere}", unrunnable.display());
    let (answer, logged) = told_and_logged(&home, &tracker, Some(&path));

    let unreachable = unreachable(&answer);
    assert_eq!(
        unreachable["reason"], "installed-unstartable",
        "{unreachable}"
    );
    assert_eq!(unreachable["error"], REFUSED, "{unreachable}");
    let command = unreachable["command"]
        .as_str()
        .unwrap_or_else(|| panic!("the command is told: {unreachable}"));
    assert!(command.ends_with(READ_IN_FULL), "{unreachable}");
    assert!(
        logged.contains(&format!(
            "bd is installed but could not be started · bd {command} · {REFUSED}"
        )),
        "the log names the command and the error: {logged}"
    );

    let out = Command::new(env!("CARGO_BIN_EXE_bdi"))
        .arg("--beads")
        .current_dir(&home)
        .env("HOME", &home)
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .env("BEADS_DOLT_PASSWORD", PASSWORD)
        .envs(tracker.environment())
        .env("PATH", &path)
        .output()
        .expect("bdi runs");
    let written = String::from_utf8_lossy(&out.stdout).into_owned();
    let listing: Value = serde_json::from_str(&written).expect("bdi --beads writes JSON");
    let failed = &listing["failed_projects"][0]["tracker"];
    assert_eq!(failed["reason"], "installed-unstartable", "{listing}");
    let read = "--readonly list --all --include-gates";
    assert!(
        failed["command"]
            .as_str()
            .is_some_and(|told| told.contains(read)),
        "{listing}"
    );
    assert_eq!(failed["error"], REFUSED, "{listing}");

    let told: Vec<String> = answer.iter().map(Value::to_string).collect();
    never_the_password(
        told.iter()
            .map(String::as_str)
            .chain([logged.as_str(), written.as_str()]),
    );
}

/// What a consumer that acts only on what it is told relies on: a watcher
/// that goes closes the connection, and the next connect is refused.
#[test]
fn a_watcher_that_stops_closes_its_consumers_and_takes_no_more() {
    let (home, _tracker, watcher) = a_watcher("watch-gone");
    let mut consumer = Consumer::connected_to(&watching_at(&home));
    consumer.sends("watch arkham").hears_an_answer();

    stopped(watcher);

    assert_eq!(consumer.hears(), None);
    assert!(UnixStream::connect(watching_at(&home)).is_err());
}

/// What a session whose connection dropped relies on: a watcher that runs
/// out of descriptors answers it again once it has room, without a restart.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_out_of_descriptors_answers_a_new_watch_once_it_has_room_again() {
    let (home, _tracker, mut watcher) = a_watcher("watch-out-of-descriptors");
    let room = open_files(watcher.pid()).rlim_cur;
    let _untaken = a_watch_out_of_descriptors(&home, &mut watcher);

    limit_open_files(watcher.pid(), room);
    let answer = a_new_watch_answered(&home);

    stopped(watcher);
    assert_eq!(beads_in(&answer), EVERY_DESCRIBED_BEAD);
}

/// The same once the watcher has a single descriptor free: the one it takes
/// the connection on is all it needs to answer it, while the views' socket
/// beside it has nothing waiting.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_out_of_descriptors_answers_a_new_watch_once_it_has_one_free() {
    let (home, tracker) = a_home_with_a_watcher_configured("watch-out-of-descriptors-one-free");
    let mut watcher = watching_in(&home, &tracker);
    let _untaken = a_watch_out_of_descriptors(&home, &mut watcher);

    until_it_holds_its_spare(watcher.pid(), GIVING_UP);
    limit_open_files(watcher.pid(), lowest_free_descriptor(watcher.pid()) + 1);
    let answer = a_new_watch_answered(&home);

    stopped(watcher);
    assert_eq!(beads_in(&answer), EVERY_DESCRIBED_BEAD);
}

/// The same for a watcher whose stderr cannot be written, so that saying it
/// cannot take connections fails too.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_out_of_descriptors_that_cannot_say_so_answers_once_it_has_room_again() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .expect("a device every write to fails");
    a_watcher_out_of_descriptors_saying_into_answers_once_it_has_room_again(
        "watch-out-of-descriptors-unsaid",
        Stdio::from(full),
    );
}

/// The same for a watcher whose stderr is a pipe nobody reads, so that
/// saying it cannot take connections waits for ever.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_out_of_descriptors_that_nobody_hears_answers_once_it_has_room_again() {
    let (_unread, full) = a_full_pipe();
    a_watcher_out_of_descriptors_saying_into_answers_once_it_has_room_again(
        "watch-out-of-descriptors-unheard",
        Stdio::from(full),
    );
}

/// A pipe with no room left in it, whose next write waits until its reader
/// reads.
#[cfg(target_os = "linux")]
fn a_full_pipe() -> (std::io::PipeReader, std::io::PipeWriter) {
    use std::os::fd::AsRawFd;
    let (reader, mut writer) = std::io::pipe().expect("a pipe");
    let fd = writer.as_raw_fd();
    let blocking = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    assert!(blocking >= 0, "{}", std::io::Error::last_os_error());
    let set = unsafe { libc::fcntl(fd, libc::F_SETFL, blocking | libc::O_NONBLOCK) };
    assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    loop {
        match writer.write(&[b'x'; 4096]) {
            Ok(_) => {}
            Err(why) if why.kind() == ErrorKind::WouldBlock => break,
            Err(why) => panic!("the pipe takes writes until it is full: {why}"),
        }
    }
    let set = unsafe { libc::fcntl(fd, libc::F_SETFL, blocking) };
    assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    (reader, writer)
}

#[cfg(target_os = "linux")]
fn a_watcher_out_of_descriptors_saying_into_answers_once_it_has_room_again(
    named: &str,
    stderr: Stdio,
) {
    let (home, _tracker, watcher) = a_watcher_saying_into(named, NOT_POLLED, |_| {}, stderr);
    let room = open_files(watcher.pid()).rlim_cur;
    let _answered = a_watch_past_the_limit(&home, &watcher);

    limit_open_files(watcher.pid(), room);
    let answer = a_new_watch_answered(&home);

    stopped(watcher);
    assert_eq!(beads_in(&answer), EVERY_DESCRIBED_BEAD);
}

/// What an operator relies on to learn why sessions cannot reach the
/// watcher: it says so with the error, once however many watches it turns
/// away.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_out_of_descriptors_says_so_once() {
    let (home, _tracker, mut watcher) = a_watcher("watch-out-of-descriptors-says");
    let room = open_files(watcher.pid()).rlim_cur;
    let untaken = a_watch_out_of_descriptors(&home, &mut watcher);
    for _ in 0..3 {
        a_watch_turned_away(&home);
    }

    limit_open_files(watcher.pid(), room);
    a_new_watch_answered(&home);

    stopped(watcher);
    assert_eq!(
        untaken.told,
        format!(
            "bdi watch cannot take connections on {}, and keeps trying: {}",
            watching_at(&home).display(),
            std::io::Error::from_raw_os_error(libc::EMFILE)
        )
    );
    assert_eq!(
        untaken.saying.iter().collect::<Vec<_>>(),
        Vec::<String>::new()
    );
}

/// What the rest of the machine relies on while a watcher cannot open a
/// descriptor at all, not even to turn a watch away: the watch waits, the
/// watcher waits with it rather than spinning a core, and answers it once it
/// has room.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_with_no_descriptor_to_spare_leaves_a_watch_waiting_without_spinning() {
    let (home, _tracker, watcher) = a_watcher("watch-out-of-descriptors-idles");
    let room = open_files(watcher.pid()).rlim_cur;
    let mut answered = Consumer::connected_to(&watching_at(&home));
    answered.sends("watch arkham").hears_an_answer();

    limit_open_files(watcher.pid(), NONE_AT_ALL);
    let mut waiting = Consumer::connected_to(&watching_at(&home));
    let before = processor_time(watcher.pid());
    let taken = waiting.taken_within("watch arkham", UNTAKEN_AFTER);
    let spent_waiting = processor_time(watcher.pid()) - before;
    limit_open_files(watcher.pid(), room);
    let answer = waiting.hears_an_answer();

    stopped(watcher);
    assert_eq!(taken, Taken::Waiting);
    assert!(
        spent_waiting < UNTAKEN_AFTER / 5,
        "the watcher spent {spent_waiting:?} of {UNTAKEN_AFTER:?} on the processor"
    );
    assert_eq!(beads_in(&answer), EVERY_DESCRIBED_BEAD);
}

/// A limit no descriptor is under, so the watcher can open none, however
/// many it closes.
#[cfg(target_os = "linux")]
const NONE_AT_ALL: libc::rlim_t = 0;

/// What a watcher out of descriptors has said of it, and the watches it
/// answered before it had none.
#[cfg(target_os = "linux")]
struct Untaken {
    /// What the watcher said on finding it could not take a watch.
    told: String,
    /// Every line the watcher says on stderr after that.
    saying: Receiver<String>,
    _answered: Vec<Consumer>,
}

/// A watcher whose soft limit is lowered to the lowest descriptor it has
/// free, as reaching its limit does, and what it said of the watch it turned
/// away.
#[cfg(target_os = "linux")]
fn a_watch_out_of_descriptors(home: &Path, watcher: &mut Watcher) -> Untaken {
    let saying = watcher.saying();
    let _answered = a_watch_past_the_limit(home, watcher);
    let told = saying
        .recv_timeout(GIVING_UP)
        .expect("the watcher says it cannot take the watch");
    Untaken {
        told,
        saying,
        _answered,
    }
}

/// The watches `watcher` answered once its soft limit was lowered past its
/// spare, sent one at a time until it turned one away.
///
/// A read of the tracker can hold a descriptor for a moment as the limit is
/// lowered, and a descriptor below the spare can be free, so the watcher can
/// take a watch past the limit and answer it before it turns one away.
#[cfg(target_os = "linux")]
fn a_watch_past_the_limit(home: &Path, watcher: &Watcher) -> Vec<Consumer> {
    let mut answered = Consumer::connected_to(&watching_at(home));
    answered.sends("watch arkham").hears_an_answer();

    limit_open_files(watcher.pid(), past_its_spare(watcher.pid()));
    let mut taken_past_the_limit = vec![answered];
    loop {
        let mut consumer = Consumer::connected_to(&watching_at(home));
        match consumer.taken_within("watch arkham", UNTAKEN_AFTER) {
            Taken::Dropped => return taken_past_the_limit,
            Taken::Answered => taken_past_the_limit.push(consumer),
            Taken::Waiting => panic!("the watcher left a watch waiting rather than turn it away"),
        }
        assert!(
            taken_past_the_limit.len() <= TAKEN_PAST_THE_LIMIT_AT_MOST,
            "the watcher kept taking connections past its limit"
        );
    }
}

/// A watch sent to a watcher with no descriptor free, which it closes
/// unanswered rather than leave waiting.
#[cfg(target_os = "linux")]
fn a_watch_turned_away(home: &Path) {
    let mut consumer = Consumer::connected_to(&watching_at(home));
    assert_eq!(
        consumer.taken_within("watch arkham", UNTAKEN_AFTER),
        Taken::Dropped
    );
}

/// The answer to a watch sent on a new connection.
#[cfg(target_os = "linux")]
fn a_new_watch_answered(home: &Path) -> Vec<Value> {
    Consumer::connected_to(&watching_at(home))
        .sends("watch arkham")
        .hears_an_answer()
}

/// The processor time `pid` has spent, in user and system time together.
#[cfg(target_os = "linux")]
fn processor_time(pid: u32) -> Duration {
    let stat =
        std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("the watcher is ours to read");
    // The command name comes in parentheses and may hold spaces, so the
    // fields are counted from after it: utime and stime are the 12th and
    // 13th there.
    let (_, fields) = stat.rsplit_once(')').expect("stat names the command");
    let ticks: u64 = fields
        .split_whitespace()
        .skip(11)
        .take(2)
        .map(|field| field.parse::<u64>().expect("a time is a count of ticks"))
        .sum();
    let per_second = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    assert!(per_second > 0, "{}", std::io::Error::last_os_error());
    Duration::from_secs_f64(ticks as f64 / per_second as f64)
}

/// Long enough for a watcher that is going to take a connection to have
/// taken it.
#[cfg(target_os = "linux")]
const UNTAKEN_AFTER: Duration = Duration::from_millis(500);

/// More connections than a watcher with no descriptor free takes before an
/// accept fails. It takes one on each descriptor a read lets go of as the
/// limit is lowered.
#[cfg(target_os = "linux")]
const TAKEN_PAST_THE_LIMIT_AT_MOST: usize = 4;

/// What a consumer waiting on a deferred bead relies on: nothing is written
/// when its date passes, and the watcher still sends it again, marked as
/// having reached it.
#[test]
fn a_bead_whose_defer_until_passes_is_sent_again_marked_reached() {
    let until = chrono::Utc::now() + chrono::Duration::seconds(2);
    let deferred = the_described_subtree_with(|rows| {
        let row = rows
            .iter_mut()
            .find(|row| row["id"] == "dun-0tp.9")
            .expect("the capture holds the bead");
        row["defer_until"] = json!(until);
    });
    let (home, _tracker, watcher) = a_watcher_over("watch-defer", NOT_POLLED, |tracker| {
        tracker.holds(&deferred)
    });
    let mut consumer = Consumer::connected_to(&watching_at(&home));
    consumer.sends("watch arkham dun-0tp.9");
    let before = consumer.hears_an_answer();

    let after = consumer.hears_an_answer();

    stopped(watcher);
    let reached = |answer: &[Value]| -> Vec<Value> {
        answer
            .iter()
            .filter(|line| line["line"] == "bead")
            .map(|line| line["defer_until_reached"].clone())
            .collect()
    };
    assert_eq!(reached(&before), [json!(false)]);
    assert_eq!(beads_in(&after), ["dun-0tp.9"]);
    assert_eq!(reached(&after), [json!(true)]);
}

/// The journal's read past where it ended when the watcher first read it.
const THE_JOURNAL_SINCE_IT_STARTED: &str = "events tail --since 0";

/// Where the journal ends, spelled out rather than taken from the constant
/// in `collect::bd`, so a change to the statement has to be made here too.
const WHERE_THE_JOURNAL_ENDS: &str =
    "sql --csv SELECT next_seq AS head FROM bd_events_seq WHERE id = 0";

/// bd's answer for where a journal ends, with the head row where bd has
/// journalled anything.
fn the_journal_ends_at(head: u64) -> String {
    if head == 0 {
        "head\n".to_string()
    } else {
        format!("head\n{head}\n")
    }
}

/// Every read of the journal's records the watcher made.
fn records_read(tracker: &ShimmedTracker) -> Vec<String> {
    tracker
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("events tail"))
        .collect()
}

/// A comment on, a dependency added to and a close of `dun-0tp.7`, and an
/// update to `dun-0tp.8`, written after the record `after`: the shape bd
/// 1.3.0 writes, onto the described subtree's beads.
fn the_journal_of_dun_0tp_7(after: u64) -> String {
    let ids = ["dun-0tp.7", "dun-0tp.7", "dun-0tp.8", "dun-0tp.7"];
    include_str!("fixtures/bd_1.3.0_events_tail.jsonl")
        .lines()
        .zip(ids)
        .enumerate()
        .map(|(at, (line, id))| {
            let mut record: Value = serde_json::from_str(line).expect("the capture is bd's JSON");
            record["seq"] = json!(after + at as u64 + 1);
            record["issue_id"] = json!(id);
            record["issue"]["id"] = json!(id);
            format!("{record}\n")
        })
        .collect()
}

fn events_in(answer: &[Value]) -> Vec<&str> {
    answer
        .iter()
        .filter(|line| line["line"] == "event")
        .map(|line| line["event"]["op"].as_str().expect("a record names its op"))
        .collect()
}

#[test]
fn a_watch_on_a_bead_in_a_project_keeping_a_journal_is_sent_its_records_before_the_answer_closes() {
    let (home, tracker, watcher) = a_watcher_over(
        "watch-journal",
        &format!("{NOT_POLLED}events_journal = true\n"),
        |tracker| {
            tracker.answers_with(WHERE_THE_JOURNAL_ENDS, &the_journal_ends_at(0));
            tracker.answers_with(THE_JOURNAL_SINCE_IT_STARTED, "");
        },
    );
    let mut consumer = Consumer::connected_to(&watching_at(&home));
    let first = consumer.sends("watch arkham dun-0tp.7").hears_an_answer();

    tracker.answers_with(THE_JOURNAL_SINCE_IT_STARTED, &the_journal_of_dun_0tp_7(0));
    the_tracker_now_holds(
        &home,
        &tracker,
        &the_described_subtree_with(|rows| closing(rows, "dun-0tp.7")),
    );
    let answer = consumer.hears_an_answer();

    stopped(watcher);
    assert_eq!(first.last().expect("an answer ends")["events"], "ok");
    assert_eq!(events_in(&answer), ["comment", "dep_add", "close"]);
    assert_eq!(answer[0]["project"], "arkham");
    assert_eq!(
        answer[0]["event"]["comment"]["text"],
        "Guard it in the parser."
    );
    let kinds: Vec<&str> = answer
        .iter()
        .map(|line| line["line"].as_str().expect("every line says its kind"))
        .collect();
    assert_eq!(kinds, ["event", "event", "event", "bead", "freshness"]);
}

/// A restarted watcher is sent the records written from when it watches, so
/// it asks bd where the journal ends rather than reading what it held, which
/// on a long journal held up every project's first answer.
#[test]
fn a_watcher_started_on_a_journal_holding_records_reads_none_of_them() {
    let (home, tracker, watcher) = a_watcher_over(
        "watch-journal-held",
        &format!("{NOT_POLLED}events_journal = true\n"),
        |tracker| {
            tracker.answers_with(WHERE_THE_JOURNAL_ENDS, &the_journal_ends_at(9_120));
            tracker.answers_with("events tail --since 9120", "");
        },
    );
    let mut consumer = Consumer::connected_to(&watching_at(&home));
    let first = consumer.sends("watch arkham dun-0tp.7").hears_an_answer();
    let read_at_start = records_read(&tracker);

    tracker.answers_with("events tail --since 9120", &the_journal_of_dun_0tp_7(9_120));
    the_tracker_now_holds(
        &home,
        &tracker,
        &the_described_subtree_with(|rows| closing(rows, "dun-0tp.7")),
    );
    let answer = consumer.hears_an_answer();

    stopped(watcher);
    assert_eq!(first.last().expect("an answer ends")["events"], "ok");
    assert_eq!(read_at_start, Vec::<String>::new());
    assert_eq!(events_in(&answer), ["comment", "dep_add", "close"]);
    assert_eq!(answer[0]["event"]["seq"], 9_121);
}

/// A bd that keeps no counter has changed what a journal is, which a read
/// of the whole journal in its place would hide.
#[test]
fn a_tracker_without_bds_journal_counter_is_said_to_have_a_journal_bdi_cannot_read() {
    let (home, tracker, watcher) = a_watcher_over(
        "watch-journal-uncounted",
        &format!("{NOT_POLLED}events_journal = true\n"),
        |tracker| {
            tracker.refuses_with(
                WHERE_THE_JOURNAL_ENDS,
                "Error: query error: Error 1146 (HY000): table not found: bd_events_seq\n",
            );
            tracker.answers_with(THE_JOURNAL_SINCE_IT_STARTED, "");
        },
    );
    let mut consumer = Consumer::connected_to(&watching_at(&home));

    let first = consumer.sends("watch arkham dun-0tp.7").hears_an_answer();

    stopped(watcher);
    let events = &first.last().expect("an answer ends")["events"];
    let said = events["unreadable"]["said"]
        .as_str()
        .unwrap_or_else(|| panic!("the journal is unreadable: {events}"));
    assert!(said.contains("table not found: bd_events_seq"), "{said}");
    assert_eq!(records_read(&tracker), Vec::<String>::new());
}

/// A home whose config tells every run where the watcher is, as a setup
/// that starts one says it, holding the described subtree.
fn a_home_with_a_watcher_configured(named: &str) -> (PathBuf, ShimmedTracker) {
    a_home_with_a_watcher_configured_over(named, NOT_POLLED)
}

/// The same, with `settings` on the project's entry.
fn a_home_with_a_watcher_configured_over(named: &str, settings: &str) -> (PathBuf, ShimmedTracker) {
    let home = a_home_naming_one_project_settled(named, settings);
    let config = home.join(".config/beady-eye/config.toml");
    let mut text = std::fs::read_to_string(&config).expect("the config was just written");
    text.push_str(&format!(
        "\n[watcher]\nsocket = \"{}\"\n",
        watching_at(&home).display()
    ));
    std::fs::write(&config, text).expect("the config is ours to write");
    let tracker = ShimmedTracker::beside(&home);
    tracker.holds(THE_DESCRIBED_SUBTREE);
    (home, tracker)
}

/// `home`'s config naming the watcher's own socket for the views' as well.
fn the_views_socket_is_the_watchers_own(home: &Path) {
    let config = home.join(".config/beady-eye/config.toml");
    let mut text = std::fs::read_to_string(&config).expect("the config was just written");
    text.push_str(&format!(
        "\n[changes]\nsocket = \"{}\"\n",
        watching_at(home).display()
    ));
    std::fs::write(&config, text).expect("the config is ours to write");
}

/// A watcher started in `home`, once it has answered for its first read of
/// the tracker, which is when every call of that read has been made.
fn watching_in(home: &Path, tracker: &ShimmedTracker) -> Watcher {
    let watcher = Watcher(Some(
        bdi_watch(home, tracker).spawn().expect("bdi watch starts"),
    ));
    until(|| watching_at(home).exists(), "the socket");
    Consumer::connected_to(&watching_at(home))
        .sends("watch arkham")
        .hears_an_answer();
    watcher
}

/// A one-shot `bdi` to be run in `home` with `args`.
fn a_one_shot(home: &Path, tracker: &ShimmedTracker, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bdi"));
    command
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .envs(tracker.environment());
    command
}

/// What a one-shot `bdi` run in `home` with `args` wrote, read as JSON, with
/// the instant it is dated to taken out to be looked at on its own.
fn one_shot(home: &Path, tracker: &ShimmedTracker, args: &[&str]) -> (Value, Value) {
    let out = a_one_shot(home, tracker, args).output().expect("bdi runs");
    assert!(
        out.status.success(),
        "bdi exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let mut written: Value = serde_json::from_slice(&out.stdout).expect("bdi writes JSON");
    let dated = written["generated_at"].take();
    (written, dated)
}

/// Who `written` says watches its beads, taken out of it: the projects it
/// does not know of, and each bead's `watched_by`, wherever a bead is written.
fn who_watches_taken_out(written: &mut Value) -> (Value, Vec<Value>) {
    fn each_watched_by(value: &mut Value, found: &mut Vec<Value>) {
        match value {
            Value::Object(fields) => {
                found.extend(fields.remove("watched_by"));
                fields
                    .values_mut()
                    .for_each(|field| each_watched_by(field, found));
            }
            Value::Array(items) => items
                .iter_mut()
                .for_each(|item| each_watched_by(item, found)),
            _ => {}
        }
    }
    let unknown = written["watched_by_unknown"].take();
    written
        .as_object_mut()
        .expect("bdi writes an object")
        .remove("watched_by_unknown");
    let mut watched_by = Vec::new();
    each_watched_by(written, &mut watched_by);
    (unknown, watched_by)
}

/// Both one-shots, each beside a watcher and then with none, so the two
/// answers can be set side by side. Only the watcher can say that nobody
/// watches a bead, so that is where they differ.
#[test]
fn a_one_shot_beside_a_watcher_reads_no_tracker_and_says_what_its_own_read_says() {
    for (named, args) in [
        ("watched-json", &["--json", "--all"][..]),
        ("watched-beads", &["--beads"][..]),
    ] {
        let (home, tracker) = a_home_with_a_watcher_configured(named);
        let watcher = watching_in(&home, &tracker);
        let asked_before = tracker.calls();

        let (mut through_the_watcher, dated) = one_shot(&home, &tracker, args);

        let asked_after = tracker.calls();
        stopped(watcher);
        let (mut read_for_itself, _) = one_shot(&home, &tracker, args);
        assert_eq!(asked_after, asked_before, "{args:?} asked bd nothing");
        let (known_of, watched_by) = who_watches_taken_out(&mut through_the_watcher);
        let (unknown_of, unknown_by) = who_watches_taken_out(&mut read_for_itself);
        assert_eq!(known_of, json!([]), "{args:?}");
        assert!(!watched_by.is_empty(), "{args:?} writes beads");
        assert!(
            watched_by.iter().all(|by| by == &json!([])),
            "{args:?}: {watched_by:?}"
        );
        assert_eq!(unknown_of, json!(["arkham"]), "{args:?}");
        assert_eq!(unknown_by.len(), watched_by.len(), "{args:?}");
        assert!(
            unknown_by.iter().all(Value::is_null),
            "{args:?}: {unknown_by:?}"
        );
        assert_eq!(through_the_watcher, read_for_itself, "{args:?}");
        assert!(dated.is_string(), "{args:?} is dated: {dated}");
    }
}

/// How long a run waits on a watcher to answer, which is as long as a view
/// holds what a watcher that has gone last said.
const A_WATCHERS_MINUTE: Duration = Duration::from_secs(60);

/// A view or a web under a refresh interval of a second, which is what the
/// end of its hold is staggered over.
const REFRESHED_EVERY_SECOND: &str = "\n[tui]\nrefresh_seconds = 1\n";

/// The word the foot's notice for a watcher that has gone says in its full
/// form and its brief one alike, and the fixture's tree never does.
const WATCHER_DOWN: &[u8] = b"watcher";

/// A watcher configured in `home`, under a refresh interval of a second.
fn a_home_with_a_watcher_refreshed_every_second(named: &str) -> (PathBuf, ShimmedTracker) {
    let (home, tracker) = a_home_with_a_watcher_configured(named);
    let config = home.join(".config/beady-eye/config.toml");
    let mut text = std::fs::read_to_string(&config).expect("the config was just written");
    text.push_str(REFRESHED_EVERY_SECOND);
    std::fs::write(&config, text).expect("the config is ours to write");
    (home, tracker)
}

/// Wait for `tracker` to be read in full once more than `read_before`, and
/// say how long after `went` that was. The wait outlasts the hold and the
/// whole of its stagger.
fn read_again_after(tracker: &ShimmedTracker, read_before: usize, went: Instant) -> Duration {
    let giving_up = went + A_WATCHERS_MINUTE + GIVING_UP;
    while reads_in_full(tracker) <= read_before {
        assert!(Instant::now() < giving_up, "the run never read for itself");
        std::thread::sleep(Duration::from_millis(50));
    }
    went.elapsed()
}

/// A view beside a watcher draws what the watcher holds and asks bd
/// nothing. Once the watcher goes, the view says so and goes on asking bd
/// nothing until the watcher has been gone a minute. Then it reads the
/// tracker itself.
#[test]
fn a_view_beside_a_watcher_reads_no_tracker_until_the_watcher_has_been_gone_a_minute() {
    let (home, tracker) = a_home_with_a_watcher_refreshed_every_second("watched-view");
    let watcher = watching_in(&home, &tracker);
    let asked_before = tracker.calls();

    let mut bdi = Driven::bdi(40, 120, home.clone(), &tracker.environment());
    bdi.read_until(ENTER_ALTERNATE_SCREEN, THE_SCREEN_GIVING_UP);
    bdi.send(SHOW_EVERY_TREE);
    bdi.read_until(b"dun-0tp", THE_SCREEN_GIVING_UP);
    bdi.settle(Duration::from_millis(300), THE_SCREEN_GIVING_UP);
    let asked_while_watching = tracker.calls();
    let read_by_the_watcher = reads_in_full(&tracker);
    let went = Instant::now();
    stopped(watcher);
    bdi.read_until(WATCHER_DOWN, THE_SCREEN_GIVING_UP);
    let asked_once_it_went = tracker.calls();

    let read_after = read_again_after(&tracker, read_by_the_watcher, went);

    assert_eq!(
        asked_while_watching, asked_before,
        "the view asked bd nothing"
    );
    assert_eq!(
        asked_once_it_went, asked_before,
        "the view asked bd nothing once the watcher went"
    );
    assert!(
        read_after >= A_WATCHERS_MINUTE,
        "the view read for itself {read_after:?} after the watcher went"
    );
}

/// A running `bdi web` that is killed and reaped when the test ends.
struct Web(Child);

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `bdi web` beside a watcher in `home`, and the address it answers on.
fn a_web_beside(home: &Path, tracker: &ShimmedTracker) -> (Web, String) {
    let spawned_by = std::process::id();
    let mut command = Command::new(env!("CARGO_BIN_EXE_bdi"));
    command
        .args(["web", "--listen", "127.0.0.1:0"])
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .env("XDG_RUNTIME_DIR", home)
        .envs(tracker.environment())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe { command.pre_exec(move || die_with(spawned_by)) };
    let mut web = command.spawn().expect("bdi web starts");
    let mut said = String::new();
    BufReader::new(web.stdout.take().expect("its stdout"))
        .read_line(&mut said)
        .expect("bdi web says where it answers");
    let address = said
        .trim_end()
        .rsplit_once("http://")
        .map(|(_, address)| address.to_string())
        .unwrap_or_else(|| panic!("bdi web said where it answers: {said:?}"));
    (Web(web), address)
}

/// The page `bdi web` at `address` answers `/` with.
fn the_page_at(address: &str) -> String {
    let mut stream = TcpStream::connect(address).expect("bdi web takes the connection");
    stream
        .set_read_timeout(Some(GIVING_UP))
        .expect("a read timeout");
    write!(stream, "GET / HTTP/1.1\r\nHost: {address}\r\n\r\n").expect("the request is sent");
    let mut answer = String::new();
    std::io::Read::read_to_string(&mut stream, &mut answer).expect("bdi web answers and closes");
    answer
}

/// `bdi web` holds what a watcher that has gone last said as a view does,
/// and says so on its page.
#[test]
fn a_web_beside_a_watcher_reads_no_tracker_until_the_watcher_has_been_gone_a_minute() {
    let (home, tracker) = a_home_with_a_watcher_refreshed_every_second("watched-web");
    let watcher = watching_in(&home, &tracker);
    let asked_before = tracker.calls();
    let read_by_the_watcher = reads_in_full(&tracker);

    let (_web, address) = a_web_beside(&home, &tracker);
    until(|| the_page_at(&address).contains("dun-0tp"), "the page");
    let went = Instant::now();
    stopped(watcher);
    until(
        || the_page_at(&address).contains("the watcher is down"),
        "the page saying the watcher is down",
    );
    let asked_once_it_went = tracker.calls();

    let read_after = read_again_after(&tracker, read_by_the_watcher, went);

    assert_eq!(
        asked_once_it_went, asked_before,
        "the web asked bd nothing while the watcher answered, nor once it went"
    );
    assert!(
        read_after >= A_WATCHERS_MINUTE,
        "the web read for itself {read_after:?} after the watcher went"
    );
}

/// The word the foot's notice for a project the watcher does not answer for
/// says in its full form and its brief one alike. One word, because a repaint
/// reaches the wire a word at a time.
const READ_HERE: &[u8] = b"itself";

/// A view under a config that reaches a project another way than the
/// watcher's reads that project with bd itself, and says so at the foot.
#[test]
fn a_view_the_watcher_does_not_answer_for_says_it_reads_the_project_itself() {
    let (home, tracker) = a_home_with_a_watcher_configured("watched-view-elsewhere");
    let watcher = watching_in(&home, &tracker);
    let config = home.join(".config/beady-eye/config.toml");
    let text = std::fs::read_to_string(&config).expect("the config was just written");
    std::fs::write(
        &config,
        text.replacen(
            NOT_POLLED,
            &format!("{NOT_POLLED}environment_command = \"env\"\n"),
            1,
        ),
    )
    .expect("the config is ours to write");
    let read_by_the_watcher = reads_in_full(&tracker);
    let mut environment = tracker.environment();
    environment.push(a_socket_of_its_own(&home));

    let mut bdi = Driven::bdi(40, 120, home.clone(), &environment);
    bdi.read_until(ENTER_ALTERNATE_SCREEN, THE_SCREEN_GIVING_UP);
    bdi.read_until(READ_HERE, THE_SCREEN_GIVING_UP);
    stopped(watcher);

    assert!(
        reads_in_full(&tracker) > read_by_the_watcher,
        "the view read arkham itself"
    );
}

/// `^R`, which asks every project for itself again.
const REFRESH: &[u8] = b"\x12";

/// A view draws what the watcher holds, so asking for a read is asking
/// the watcher for one.
#[test]
fn the_refresh_key_has_the_watcher_a_view_reads_through_read_again() {
    let (home, tracker) = a_home_with_a_watcher_configured("watched-view-refresh");
    let watcher = watching_in(&home, &tracker);
    let mut bdi = Driven::bdi(40, 120, home.clone(), &tracker.environment());
    bdi.read_until(ENTER_ALTERNATE_SCREEN, THE_SCREEN_GIVING_UP);
    bdi.send(SHOW_EVERY_TREE);
    bdi.read_until(b"dun-0tp", THE_SCREEN_GIVING_UP);
    bdi.settle(Duration::from_millis(300), THE_SCREEN_GIVING_UP);
    let asked_before = tracker.calls().len();

    bdi.send(REFRESH);

    until(
        || tracker.calls().len() > asked_before,
        "the watcher asking its tracker",
    );
    stopped(watcher);
}

/// `bdi bd` run in `home` with `write` as its words.
fn bdi_bd(home: &Path, tracker: &ShimmedTracker, write: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(["bd", "arkham"])
        .args(write.split_whitespace())
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .envs(tracker.environment())
        .output()
        .expect("bdi runs")
}

/// A write `bdi bd` makes has the watcher read the project again at once,
/// rather than at its next poll, so whatever reads through it sees the write.
/// With the watcher gone, the write is made as it always was, and nothing is
/// said of the watcher.
#[test]
fn a_write_through_bdi_bd_has_the_watcher_read_its_project_again() {
    const COMMENTED: &str = "comments add dun-0tp noted";
    let (home, tracker) = a_home_with_a_watcher_configured("watched-write");
    tracker.answers_with(COMMENTED, "✓\n");
    let watcher = watching_in(&home, &tracker);
    let read_before = reads_in_full(&tracker);

    let watched = bdi_bd(&home, &tracker, COMMENTED);
    until(
        || reads_in_full(&tracker) > read_before,
        "the read the write asked for",
    );
    stopped(watcher);
    let unwatched = bdi_bd(&home, &tracker, COMMENTED);

    for out in [watched, unwatched] {
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "✓\n");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    }
}

/// The status a one-shot's `--json` answer gives bead `id`.
fn status_in(written: &Value, id: &str) -> Option<String> {
    let mut found = None;
    let mut looking = vec![written];
    while let Some(value) = looking.pop() {
        match value {
            Value::Object(fields) if fields.get("id") == Some(&json!(id)) => {
                found = fields
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_string);
            }
            Value::Object(fields) => looking.extend(fields.values()),
            Value::Array(values) => looking.extend(values),
            _ => {}
        }
    }
    found
}

/// A read through the watcher made straight after `bdi bd` writes shows the
/// write, though the read the write asked for is still coming. The watcher
/// holds the answer until that read is in, rather than answering with the
/// beads as they were before the write.
#[test]
fn a_one_shot_straight_after_a_write_through_bdi_bd_shows_the_write_while_its_read_is_slow() {
    const CLOSED: &str = "close dun-0tp.7";
    let (home, tracker) = a_home_with_a_watcher_configured("written-slowly");
    tracker.answers_with(CLOSED, "✓\n");
    let watcher = watching_in(&home, &tracker);
    tracker.hang_on(READ_IN_FULL);
    tracker.holds(&the_described_subtree_with(|rows| {
        closing(rows, "dun-0tp.7")
    }));

    let wrote = bdi_bd(&home, &tracker, CLOSED);
    assert!(
        wrote.status.success(),
        "{}",
        String::from_utf8_lossy(&wrote.stderr)
    );
    tracker.wait_until_holding(GIVING_UP);
    let read_by_the_watcher = reads_in_full(&tracker);
    let mut reading = a_one_shot(&home, &tracker, &["--json", "--all"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("bdi runs");
    let answered_early = Instant::now() + Duration::from_secs(2);
    while reading.try_wait().expect("the one-shot is ours").is_none()
        && Instant::now() < answered_early
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    tracker.let_go();
    let read = reading.wait_with_output().expect("the one-shot finishes");
    stopped(watcher);

    assert!(
        read.status.success(),
        "{}",
        String::from_utf8_lossy(&read.stderr)
    );
    let written: Value = serde_json::from_slice(&read.stdout).expect("bdi writes JSON");
    assert_eq!(status_in(&written, "dun-0tp.7").as_deref(), Some("closed"));
    assert_eq!(
        reads_in_full(&tracker),
        read_by_the_watcher,
        "the one-shot read the tracker itself"
    );
}

/// A board started before the watcher holds the changes socket, and the
/// watcher takes it from the board: a push there reaches every board reading
/// through the watcher, without waiting for this one to find the watcher.
#[test]
fn a_change_pushed_after_a_board_started_first_reaches_the_watchers_boards() {
    let (home, tracker) = a_home_with_a_watcher_configured("watch-takes-changes");
    let mut environment = tracker.environment();
    environment.push(a_socket_of_its_own(&home));
    let mut board = Driven::bdi(40, 120, home.clone(), &environment);
    board.read_until(ENTER_ALTERNATE_SCREEN, THE_SCREEN_GIVING_UP);
    until(|| the_socket_under(&home).exists(), "the board's socket");
    let watcher = watching_in(&home, &tracker);
    let mut another_board = Consumer::connected_to(&watching_at(&home));
    another_board.sends("watch arkham").hears_an_answer();

    let answer = Producer::connected_to(&the_socket_under(&home)).says("arkham");
    let heard = another_board.hears_an_answer();

    stopped(watcher);
    assert_eq!(answer, "ok arkham");
    assert_eq!(heard.len(), 1, "{heard:?}");
}

/// A config naming the watcher's own socket for the views' as well leaves
/// the watcher one socket, which hears producers and serves views alike.
#[test]
fn a_views_socket_named_as_the_watchers_own_stays_the_watchers() {
    let (home, tracker) = a_home_with_a_watcher_configured("watch-one-socket");
    the_views_socket_is_the_watchers_own(&home);
    let watcher = watching_in(&home, &tracker);

    let answer = Producer::connected_to(&watching_at(&home)).says("arkham");
    let watched = Consumer::connected_to(&watching_at(&home))
        .sends("watch arkham")
        .hears_an_answer();

    let out = stopped(watcher);
    assert_eq!(answer, "ok arkham");
    assert!(!watched.is_empty());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!said.contains("hears producers only"), "{said}");
}

/// A test that panics before it stops its watcher must not leave it behind.
#[test]
fn a_watcher_a_test_abandons_is_killed() {
    let (_home, _tracker, watcher) = a_watcher("watch-abandoned");
    let pid = watcher.pid();

    drop(watcher);

    let still_there = Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .expect("kill runs");
    assert!(!still_there.success(), "watcher {pid} outlived its test");
}

/// A tracker's `bd serve`, which the test speaks for.
struct BdServe {
    listener: TcpListener,
    streaming: Option<TcpStream>,
}

impl BdServe {
    fn listening() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port is ours to take");
        listener
            .set_nonblocking(true)
            .expect("an accept is ours to give up on");
        Self {
            listener,
            streaming: None,
        }
    }

    /// The project entry's line naming where this listens.
    fn named(&self) -> String {
        let at = self.listener.local_addr().expect("the port is bound");
        format!("serve = \"{at}\"\n")
    }

    /// The path the watcher's next request asks for, and the connection to
    /// answer it on.
    fn asked(&self) -> (String, TcpStream) {
        let giving_up = Instant::now() + GIVING_UP;
        let connection = loop {
            match self.listener.accept() {
                Ok((connection, _)) => break connection,
                Err(why) if why.kind() == ErrorKind::WouldBlock => {
                    assert!(Instant::now() < giving_up, "the watcher asked nothing");
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(why) => panic!("the watcher's connection is accepted ({why})"),
            }
        };
        connection
            .set_nonblocking(false)
            .expect("the connection is ours to block on");
        let mut request = BufReader::new(
            connection
                .try_clone()
                .expect("the connection is ours to read"),
        );
        let mut asked = String::new();
        request.read_line(&mut asked).expect("the request comes");
        let mut header = String::new();
        while header != "\r\n" {
            header.clear();
            request.read_line(&mut header).expect("the request ends");
        }
        let path = asked
            .split(' ')
            .nth(1)
            .expect("a request line names its path")
            .to_string();
        (path, connection)
    }

    fn answers_the_head(&self, head: u64) {
        let (path, mut connection) = self.asked();
        assert_eq!(path, "/v0/beads/events?since=0&limit=1");
        write!(
            connection,
            "HTTP/1.0 200 OK\r\n\r\n{{\"head\":{head},\"records\":[]}}"
        )
        .expect("the watcher reads the head");
    }

    fn opens_the_stream_after(&mut self, since: u64) {
        let (path, mut connection) = self.asked();
        assert_eq!(path, format!("/v0/beads/events:watch?since={since}"));
        write!(
            connection,
            "HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\n\r\nretry: 3000\n\n"
        )
        .expect("the watcher reads the stream");
        self.streaming = Some(connection);
    }

    fn sends(&mut self, frame: &str) {
        self.streaming
            .as_mut()
            .expect("a stream is open")
            .write_all(frame.as_bytes())
            .expect("the watcher reads the stream");
    }

    fn hangs_up(&mut self) {
        self.streaming = None;
    }

    /// Hang up with a reset rather than an orderly close, as a `bd serve`
    /// that dies does.
    #[cfg(target_os = "linux")]
    fn resets(&mut self) {
        use std::os::fd::AsRawFd;
        let streaming = self.streaming.take().expect("a stream is open");
        let at_once = libc::linger {
            l_onoff: 1,
            l_linger: 0,
        };
        let set = unsafe {
            libc::setsockopt(
                streaming.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                std::ptr::from_ref(&at_once).cast(),
                std::mem::size_of_val(&at_once) as libc::socklen_t,
            )
        };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    }
}

/// A watcher following arkham's stream from the journal's head at 7, and a
/// consumer watching arkham. The project trusts the stream alone, so nothing
/// reads it on a clock.
fn a_watcher_following_a_stream(named: &str) -> (BdServe, ShimmedTracker, Watcher, Consumer) {
    let mut serve = BdServe::listening();
    let settings = format!("{}{NOT_POLLED}", serve.named());
    let (home, tracker, watcher) = a_watcher_over(named, &settings, |_| {});
    serve.answers_the_head(7);
    serve.opens_the_stream_after(7);
    let mut consumer = Consumer::connected_to(&watching_at(&home));
    consumer.sends("watch arkham").hears_an_answer();
    (serve, tracker, watcher, consumer)
}

/// Every answer `consumer` hears until one sends `id` closed.
fn until_told_closed(consumer: &mut Consumer, id: &str) {
    loop {
        let answer = consumer.hears_an_answer();
        if answer.iter().any(|line| sends_closed(line, id)) {
            return;
        }
    }
}

/// Whether `line` sends `id` closed.
fn sends_closed(line: &Value, id: &str) -> bool {
    line["line"] == "bead" && line["row"]["id"] == id && line["row"]["status"] == "closed"
}

/// The record stands for a journalled write by any bd client, on this
/// machine or another: the stream is the tracker's journal, whoever wrote to
/// it.
#[test]
fn a_write_on_a_projects_stream_reaches_a_consumer_with_no_poll_behind_it() {
    let (mut serve, tracker, watcher, mut consumer) = a_watcher_following_a_stream("watch-stream");

    tracker.holds(&the_described_subtree_with(|rows| {
        closing(rows, "dun-0tp.9")
    }));
    serve.sends("id: 8\ndata: {\"seq\":8}\n\n");

    until_told_closed(&mut consumer, "dun-0tp.9");
    let out = stopped(watcher);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

#[test]
fn a_dropped_stream_is_resumed_after_the_last_record_the_watcher_read() {
    let (mut serve, tracker, watcher, mut consumer) =
        a_watcher_following_a_stream("watch-stream-dropped");
    serve.sends("id: 8\ndata: {\"seq\":8}\n\n");

    serve.hangs_up();
    serve.opens_the_stream_after(8);
    tracker.holds(&the_described_subtree_with(|rows| {
        closing(rows, "dun-0tp.9")
    }));
    serve.sends("id: 9\ndata: {\"seq\":9}\n\n");

    until_told_closed(&mut consumer, "dun-0tp.9");
    stopped(watcher);
}

/// Nothing polls a project that trusts its stream alone, so while the
/// stream is down only the watcher can tell a consumer that the beads it
/// holds are no longer vouched for.
#[test]
fn a_stream_down_past_covered_for_seconds_has_its_consumers_told_the_project_lapsed() {
    let mut serve = BdServe::listening();
    let settings = format!(
        "{}{NOT_POLLED}[changes]\ncovered_for_seconds = 1\n",
        serve.named()
    );
    let (home, _tracker, watcher) = a_watcher_over("watch-stream-lapsed", &settings, |_| {});
    serve.answers_the_head(7);
    serve.opens_the_stream_after(7);
    let mut consumer = Consumer::connected_to(&watching_at(&home));
    let first = consumer.sends("watch arkham").hears_an_answer();
    assert_eq!(first.last().expect("a freshness line")["lapsed"], false);

    serve.hangs_up();
    let lapsed = loop {
        let line = consumer.hears().expect("the watcher stays up");
        if line["line"] == "freshness" && line["lapsed"] == true {
            break line;
        }
    };
    serve.opens_the_stream_after(7);
    let resumed = loop {
        let line = consumer.hears().expect("the watcher stays up");
        if line["line"] == "freshness" {
            break line;
        }
    };

    assert_eq!(resumed["lapsed"], false);
    assert!(resumed["as_of"].as_str() > lapsed["as_of"].as_str());
    stopped(watcher);
}

/// No record says what was written while the stream could not reach it, so
/// the project is read in full, and the consumer is sent what that read finds.
#[test]
fn a_stream_the_journal_was_pruned_under_is_read_in_full_and_followed_from_its_head() {
    let (mut serve, tracker, watcher, mut consumer) =
        a_watcher_following_a_stream("watch-stream-pruned");

    tracker.holds(&the_described_subtree_with(|rows| {
        closing(rows, "dun-0tp.9")
    }));
    serve.sends("event: truncated\ndata: {\"code\":\"events_journal_truncated\",\"head\":31}\n\n");
    serve.hangs_up();
    serve.answers_the_head(31);

    until_told_closed(&mut consumer, "dun-0tp.9");
    serve.opens_the_stream_after(31);
    stopped(watcher);
}

/// A bead a write deletes, and one it creates, in a tracker whose stream
/// carries no record of the write. bd journals a write only where the
/// process making it asks bd to, so a stream can miss the writes of a client
/// that does not.
const DELETED: &str = "dun-0tp.8";
const CREATED: &str = "dun-0tp.10";

/// A project that reads its tracker every second where it polls at all.
const EVERY_SECOND: &str = "[tui]\nrefresh_seconds = 1\n";

/// The described subtree once `DELETED` has gone and `CREATED` has been filed
/// beneath its root.
fn the_described_subtree_after_a_delete_and_a_create() -> String {
    the_described_subtree_with(|rows| {
        rows.retain(|row| row["id"] != DELETED);
        creating(rows);
    })
}

/// File `CREATED` beneath the subtree's root.
fn creating(rows: &mut Vec<Value>) {
    let mut created = rows
        .iter()
        .find(|row| row["id"] == "dun-0tp.9")
        .expect("the capture holds the bead")
        .clone();
    created["id"] = json!(CREATED);
    created["title"] = json!("Filed after the watcher last read the tracker");
    created["dependencies"][0]["issue_id"] = json!(CREATED);
    rows.push(created);
}

/// Which of `DELETED` and `CREATED` a one-shot `bdi --beads` run in `home`
/// cannot find. Each is read or not found, and any other unread tree fails
/// the test.
fn not_found_by_beads(home: &Path, tracker: &ShimmedTracker) -> Vec<String> {
    let deleted = format!("arkham:{DELETED}");
    let created = format!("arkham:{CREATED}");
    let (listing, _) = one_shot(home, tracker, &["--beads", "--brief", &deleted, &created]);
    not_found_in(&listing)
}

/// The beads the `--beads` document `listing` could not find. Any other
/// unread tree fails the test.
fn not_found_in(listing: &Value) -> Vec<String> {
    listing["unread_trees"]
        .as_array()
        .expect("--beads says which trees it could not read")
        .iter()
        .inspect(|unread| assert_eq!(unread["tracker"], "root-not-found", "{unread}"))
        .map(|unread| {
            unread["root"]
                .as_str()
                .expect("a tree names its root")
                .to_string()
        })
        .collect()
}

/// Which of `DELETED` and `CREATED` the `bdi web` at `address` has no page
/// for. Each has a page or is not found, and any other answer fails the test.
fn not_found_by_web(address: &str) -> Vec<String> {
    [DELETED, CREATED]
        .into_iter()
        .filter(
            |id| match get(address, &format!("/arkham/{id}")).0.as_str() {
                "HTTP/1.1 404 Not Found" => true,
                "HTTP/1.1 200 OK" => false,
                status => panic!("the page for {id} answered {status}"),
            },
        )
        .map(str::to_string)
        .collect()
}

/// Wait until `not_found` names `CREATED` alone, as it does before the write,
/// have the tracker take the write, and wait until `not_found` names
/// `DELETED` alone. Each `not_found` reads the tracker afresh.
fn the_write_is_read(tracker: &ShimmedTracker, not_found: impl Fn() -> Vec<String>) {
    the_write_is_read_once(tracker, not_found, |_| true);
}

/// The same where `not_found` asks a process that reads the tracker in full
/// on its own clock, and so waits for one of those reads begun since the
/// write. A read already under way when the write lands can find it too, so
/// only a read begun since shows the tracker is read again after a write the
/// stream never carries.
fn the_write_is_read_in_full(tracker: &ShimmedTracker, not_found: impl Fn() -> Vec<String>) {
    the_write_is_read_once(tracker, not_found, |begun_before_the_write| {
        reads_in_full(tracker) > begun_before_the_write
    });
}

fn the_write_is_read_once(
    tracker: &ShimmedTracker,
    not_found: impl Fn() -> Vec<String>,
    read_since: impl Fn(usize) -> bool,
) {
    until(|| not_found() == [CREATED], "the read before the write");
    tracker.holds(&the_described_subtree_after_a_delete_and_a_create());
    let begun_before_the_write = reads_in_full(tracker);
    until(
        || read_since(begun_before_the_write) && not_found() == [DELETED],
        "the read of the write",
    );
}

/// A home whose config names the watcher, and a watcher following arkham's
/// stream from the journal's head at 7, which then carries nothing, once the
/// read the head asked for is in. The project names `serve` and says nothing
/// about `poll`, as a setup that runs bd serve does.
fn a_watcher_following_a_silent_stream(named: &str) -> (PathBuf, ShimmedTracker, BdServe, Watcher) {
    let mut serve = BdServe::listening();
    let settings = format!("{}{EVERY_SECOND}", serve.named());
    let (home, tracker) = a_home_with_a_watcher_configured_over(named, &settings);
    let watcher = watching_in(&home, &tracker);
    serve.answers_the_head(7);
    serve.opens_the_stream_after(7);
    until(
        || reads_in_full(&tracker) >= 2,
        "the read the journal's head asked for",
    );
    (home, tracker, serve, watcher)
}

/// A shim that answers no call, for a client that should read the tracker
/// only through the watcher, so a read of its own fails rather than stands in
/// for the watcher's.
fn a_tracker_answering_nothing_beside(home: &Path) -> ShimmedTracker {
    let beside = home.join("answering-nothing");
    std::fs::create_dir_all(&beside).expect("a directory for the shim");
    ShimmedTracker::beside(&beside)
}

#[test]
fn a_write_the_stream_never_carries_reaches_a_one_shot_through_the_watcher() {
    let (home, tracker, _serve, watcher) =
        a_watcher_following_a_silent_stream("stream-misses-beads");
    let answering_nothing = a_tracker_answering_nothing_beside(&home);

    the_write_is_read_in_full(&tracker, || not_found_by_beads(&home, &answering_nothing));

    stopped(watcher);
    assert!(
        !answering_nothing.read_the_tracker(),
        "{:?}",
        answering_nothing.calls()
    );
}

#[test]
fn a_write_the_stream_never_carries_reaches_a_web_through_the_watcher() {
    let (home, tracker, _serve, watcher) = a_watcher_following_a_silent_stream("stream-misses-web");
    let answering_nothing = a_tracker_answering_nothing_beside(&home);
    let (_web, address) = bdi_web(&home, &answering_nothing, &[], Some(&home), &[]);
    until_it_has_read(&address);

    the_write_is_read_in_full(&tracker, || not_found_by_web(&address));

    stopped(watcher);
    assert!(
        !answering_nothing.read_the_tracker(),
        "{:?}",
        answering_nothing.calls()
    );
}

/// One of each document a one-shot writes, asked for together.
const EACH_ONE_SHOT: [&[&str]; 5] = [
    &["--json", "--all"],
    &["--beads"],
    &["--beads", "--ready"],
    &["--beads", "--brief", "arkham:dun-0tp"],
    &["--beads", "--brief", "arkham:dun-0tp.10"],
];

/// A deadline on each `bd` call longer than either wait a one-shot makes on
/// the watcher, so a read held up outlasts both.
const A_LONG_DEADLINE: &str = "[bd]\ndeadline_seconds = 300\n";

/// Each of [`EACH_ONE_SHOT`] started at once in `home`, with `tracker` for
/// any read it makes itself.
fn one_shots_at_once(home: &Path, tracker: &ShimmedTracker) -> Vec<Child> {
    EACH_ONE_SHOT
        .iter()
        .map(|args| {
            a_one_shot(home, tracker, args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("bdi runs")
        })
        .collect()
}

/// The document each of `running` wrote, and what it said on stderr.
fn each_document(running: Vec<Child>) -> Vec<(Value, String)> {
    running
        .into_iter()
        .map(|run| {
            let out = run.wait_with_output().expect("the one-shot finishes");
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(out.status.success(), "bdi exited {}: {said}", out.status);
            let written = serde_json::from_slice(&out.stdout).expect("bdi writes JSON");
            (written, said)
        })
        .collect()
}

/// One bead closes and another is created after the watcher's last read, and
/// the watcher's next read outlasts the wait for it. Every one-shot gives the
/// first as it was before the close, does not find the second, says the
/// project is behind, and leaves the tracker alone.
#[test]
fn one_shots_beside_a_watcher_slow_to_read_a_write_say_the_project_is_behind() {
    let mut serve = BdServe::listening();
    let settings = format!(
        "{}{NOT_POLLED}events_journal = true\n{A_LONG_DEADLINE}",
        serve.named()
    );
    let (home, tracker) = a_home_with_a_watcher_configured_over("behind-the-journal", &settings);
    tracker.answers_with(WHERE_THE_JOURNAL_ENDS, &the_journal_ends_at(7));
    tracker.answers_with("events tail --since 7", "");
    let watcher = watching_in(&home, &tracker);
    serve.answers_the_head(7);
    serve.opens_the_stream_after(7);
    tracker.hang_on(READ_IN_FULL);
    tracker.holds(&the_described_subtree_with(|rows| {
        closing(rows, "dun-0tp.7");
        creating(rows);
    }));
    serve.sends("id: 8\ndata: {\"seq\":8}\n\n");
    tracker.wait_until_holding(GIVING_UP);
    let answering_nothing = a_tracker_answering_nothing_beside(&home);

    let running = one_shots_at_once(&home, &answering_nothing);
    for _ in &running {
        serve.answers_the_head(8);
    }
    let documents = each_document(running);

    tracker.let_go();
    stopped(watcher);
    for ((written, said), args) in documents.iter().zip(EACH_ONE_SHOT) {
        assert_eq!(written["behind_the_journal"], json!(["arkham"]), "{args:?}");
        assert_eq!(written["failed_projects"], json!([]), "{args:?}");
        assert_eq!(
            said,
            "bdi: the watcher has not read the latest writes to arkham, \
             so what is said of it may be out of date\n",
            "{args:?}"
        );
    }
    let (whole, _) = &documents[0];
    let before_the_close = status_in(whole, "dun-0tp.7").expect("the bead is still given");
    assert_ne!(before_the_close, "closed");
    let (naming_the_created, _) = documents.last().expect("the last names the created bead");
    assert_eq!(
        not_found_in(naming_the_created),
        [CREATED],
        "said beside the project being behind"
    );
    assert!(
        !answering_nothing.read_the_tracker(),
        "{:?}",
        answering_nothing.calls()
    );
}

/// The watcher's first read outlasts the minute a one-shot waits for it.
#[test]
fn one_shots_beside_a_watcher_slow_to_make_its_first_read_say_it_is_still_reading() {
    let settings = format!("{NOT_POLLED}{A_LONG_DEADLINE}");
    let (home, tracker) = a_home_with_a_watcher_configured_over("still-reading", &settings);
    tracker.hang_on(READ_IN_FULL);
    let watcher = Watcher(Some(
        bdi_watch(&home, &tracker)
            .spawn()
            .expect("bdi watch starts"),
    ));
    until(|| watching_at(&home).exists(), "the socket");
    tracker.wait_until_holding(GIVING_UP);
    let answering_nothing = a_tracker_answering_nothing_beside(&home);

    let documents = each_document(one_shots_at_once(&home, &answering_nothing));

    tracker.let_go();
    stopped(watcher);
    for ((written, said), args) in documents.iter().zip(EACH_ONE_SHOT) {
        assert_eq!(
            written["failed_projects"],
            json!([{ "project": "arkham", "tracker": { "reason": "still-reading" } }]),
            "{args:?}"
        );
        assert_eq!(written["behind_the_journal"], json!([]), "{args:?}");
        assert_eq!(said, "", "{args:?}");
    }
    assert!(
        !answering_nothing.read_the_tracker(),
        "{:?}",
        answering_nothing.calls()
    );
}

/// The config names a watcher that is not running, so each run reads the
/// tracker itself.
fn a_home_with_no_watcher_running(named: &str) -> (PathBuf, ShimmedTracker) {
    a_home_with_a_watcher_configured_over(named, EVERY_SECOND)
}

#[test]
fn a_write_reaches_a_one_shot_with_no_watcher() {
    let (home, tracker) = a_home_with_no_watcher_running("unwatched-beads");

    the_write_is_read(&tracker, || not_found_by_beads(&home, &tracker));
}

#[test]
fn a_write_reaches_a_web_with_no_watcher() {
    let (home, tracker) = a_home_with_no_watcher_running("unwatched-web");
    let (_web, address) = bdi_web(&home, &tracker, &[], Some(&home), &[]);
    until_it_has_read(&address);

    the_write_is_read_in_full(&tracker, || not_found_by_web(&address));
}

/// How many times each kind of client comes and goes: enough that a
/// descriptor kept for any one kind stands well clear of the few a read holds
/// for a moment.
#[cfg(target_os = "linux")]
const COMINGS_AND_GOINGS: usize = 20;

/// Consumers, producers and a tracker's stream coming and going, each again
/// and again, cleanly and abruptly. The consumer watching from the
/// start stays connected, so the count it is held to includes its own
/// connection and nothing else that came and went, beside the tracker's
/// stream. A change sent on that stream after the last count reaches that
/// consumer, which shows both were still connected.
///
/// Linux only, because the descriptors a run holds are read off `/proc`.
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_holds_no_more_descriptors_once_consumers_reads_and_streams_have_come_and_gone() {
    let mut serve = BdServe::listening();
    let (home, tracker, watcher) = a_watcher_over("watch-descriptors", &serve.named(), |_| {});
    serve.answers_the_head(7);
    serve.opens_the_stream_after(7);
    let at = watching_at(&home);
    let mut staying = Consumer::connected_to(&at);
    staying.sends("watch arkham").hears_an_answer();
    until(
        || reads_in_full(&tracker) == 2,
        "the read the journal's head asked for",
    );
    let at_rest = descriptors_held_reading_nothing(watcher.pid(), &tracker);
    staying
        .watching
        .get_ref()
        .set_read_timeout(None)
        .expect("a consumer may wait on the watcher for as long as it likes");
    let (passing_on, staying_heard) = mpsc::channel();
    let staying = std::thread::spawn(move || {
        while let Some(line) = staying.hears() {
            let _ = passing_on.send(line);
        }
    });

    for round in 0..COMINGS_AND_GOINGS {
        Consumer::connected_to(&at)
            .sends("watch arkham")
            .hears_an_answer();
        let mut hanging_up_mid_answer = Consumer::connected_to(&at);
        hanging_up_mid_answer.sends("watch arkham").hears();
        drop(hanging_up_mid_answer);
        Consumer::connected_to(&at)
            .sends(&format!("watch arkham dun-0tp.9 session-{round}"))
            .hears_an_answer();
        let mut half_closed = Consumer::connected_to(&at);
        half_closed.sends("watch arkham");
        half_closed
            .speaking
            .shutdown(std::net::Shutdown::Write)
            .expect("the connection is ours to half-close");
        half_closed.hears_an_answer();
        a_consumer_killed_mid_answer(&at);
        drop(UnixStream::connect(&at).expect("the watcher takes connections"));
        let before = reads_in_full(&tracker);
        Producer::connected_to(&at).says("arkham");
        until(
            || reads_in_full(&tracker) > before,
            "the read the report asked for",
        );
    }
    let crowded = the_described_subtree_and_a_crowd();
    the_tracker_now_holds(&home, &tracker, &crowded);
    let mut told_of_the_crowd = Consumer::connected_to(&at);
    told_of_the_crowd.sends("watch arkham");
    while !beads_in(&told_of_the_crowd.hears_an_answer()).contains(&"dun-crowd-0") {}
    drop(told_of_the_crowd);
    a_consumer_killed_while_the_watcher_writes_to_it(&at, watcher.pid(), crowded.len());

    let before = reads_in_full(&tracker);
    serve.sends("id: 8\ndata: {\"seq\":8}\n\n");
    until(
        || reads_in_full(&tracker) > before,
        "the read the event asked for",
    );
    serve.hangs_up();
    serve.opens_the_stream_after(8);
    serve.sends("id: 9\ndata: {\"se");
    serve.hangs_up();
    serve.opens_the_stream_after(8);
    let before = reads_in_full(&tracker);
    serve.sends("id: 9\ndata: {\"seq\":9}\n\n");
    until(
        || reads_in_full(&tracker) > before,
        "the read the event asked for",
    );
    serve.resets();
    serve.opens_the_stream_after(9);

    let mut held = descriptors_held(watcher.pid());
    let giving_up = Instant::now() + GIVING_UP;
    while held > at_rest && Instant::now() < giving_up {
        std::thread::sleep(Duration::from_millis(20));
        held = descriptors_held(watcher.pid());
    }
    let still_open = descriptors_open(watcher.pid());
    tracker.holds(&the_described_subtree_with(|rows| {
        closing(rows, "dun-0tp.9")
    }));
    serve.sends("id: 10\ndata: {\"seq\":10}\n\n");
    until_passed_on_closed(&staying_heard, "dun-0tp.9");
    let out = stopped(watcher);
    staying
        .join()
        .expect("the staying consumer hears the watcher out");
    assert!(
        held <= at_rest,
        "the watcher held {at_rest} descriptors at rest and {held} once everything had gone: {still_open:#?}"
    );
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
}

/// Every line `heard` passes on from a consumer until one sends `id` closed.
#[cfg(target_os = "linux")]
fn until_passed_on_closed(heard: &Receiver<Value>, id: &str) {
    loop {
        let line = heard
            .recv_timeout(GIVING_UP)
            .expect("the consumer is still told of changes");
        if sends_closed(&line, id) {
            return;
        }
    }
}

/// How many descriptors `pid` holds while it runs no `bd`. A read holds its
/// pipes until the `bd` it ran is reaped, so the count is taken between two
/// moments when `pid` has no child, with no call to `tracker` made in between.
#[cfg(target_os = "linux")]
fn descriptors_held_reading_nothing(pid: u32, tracker: &ShimmedTracker) -> usize {
    let giving_up = Instant::now() + GIVING_UP;
    loop {
        let calls = tracker.calls().len();
        if !has_a_child(pid) {
            let held = descriptors_held(pid);
            if !has_a_child(pid) && tracker.calls().len() == calls {
                return held;
            }
        }
        assert!(
            Instant::now() < giving_up,
            "the watcher never stopped reading"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether any process running now is `pid`'s child.
#[cfg(target_os = "linux")]
fn has_a_child(pid: u32) -> bool {
    let parent = format!("PPid:\t{pid}");
    std::fs::read_dir("/proc")
        .expect("the processes are ours to list")
        .filter_map(|entry| std::fs::read_to_string(entry.ok()?.path().join("status")).ok())
        .any(|status| status.lines().any(|line| line == parent))
}

/// What each descriptor `pid` holds is open on.
#[cfg(target_os = "linux")]
fn descriptors_open(pid: u32) -> Vec<PathBuf> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .expect("the run is ours to read")
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .collect()
}

/// A consumer in a process of its own, killed with the rest of an answer
/// still unread, so its end of the connection is closed by the kernel rather
/// than by anything it does.
#[cfg(target_os = "linux")]
fn a_consumer_killed_mid_answer(at: &Path) {
    let mut killed = Consumer::connected_to(at);
    killed.sends("watch arkham").hears();
    let Consumer { speaking, watching } = killed;
    drop(watching);
    let mut holding = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(speaking)))
        .spawn()
        .expect("sleep runs");
    holding.kill().expect("the consumer is ours to kill");
    holding.wait().expect("the consumer is reaped");
}

/// How many open beads a crowd adds to the described subtree: enough that an
/// answer holding them is several times what a connection's buffer holds.
#[cfg(target_os = "linux")]
const A_CROWD: usize = 500;

/// The described subtree with a crowd of open beads beside it.
#[cfg(target_os = "linux")]
fn the_described_subtree_and_a_crowd() -> String {
    the_described_subtree_with(|rows| {
        let open = rows
            .iter()
            .find(|row| row["status"] == "open")
            .expect("the capture holds an open bead")
            .clone();
        rows.extend((0..A_CROWD).map(|n| {
            let mut row = open.clone();
            row["id"] = json!(format!("dun-crowd-{n}"));
            row
        }));
    })
}

/// A consumer in a process of its own that reads nothing, killed while the
/// watcher is blocked writing an answer far larger than the connection's
/// buffer, so the watcher's write is the thing the kill interrupts.
#[cfg(target_os = "linux")]
fn a_consumer_killed_while_the_watcher_writes_to_it(
    at: &Path,
    watcher: u32,
    answer_at_least: usize,
) {
    let mut killed = UnixStream::connect(at).expect("the watcher takes connections");
    writeln!(killed, "watch arkham").expect("the watch is ours to send");
    let unread = unread_once_the_watcher_is_blocked_writing(&killed, watcher);
    assert!(
        unread < answer_at_least / 2,
        "the watcher finished writing an answer of at least {answer_at_least} bytes, with {unread} unread"
    );
    let mut holding = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(killed)))
        .spawn()
        .expect("sleep runs");
    holding.kill().expect("the consumer is ours to kill");
    holding.wait().expect("the consumer is reaped");
}

/// How many bytes wait unread on `connection` once `watcher` is blocked
/// writing to it: some have come, two counts a moment apart agree, and a
/// thread of `watcher` is in a write to a socket at both.
#[cfg(target_os = "linux")]
fn unread_once_the_watcher_is_blocked_writing(connection: &UnixStream, watcher: u32) -> usize {
    use std::os::fd::AsRawFd;
    let unread = || {
        let mut waiting: libc::c_int = 0;
        let asked = unsafe { libc::ioctl(connection.as_raw_fd(), libc::FIONREAD, &mut waiting) };
        assert_eq!(asked, 0, "{}", std::io::Error::last_os_error());
        usize::try_from(waiting).expect("a count of bytes is not negative")
    };
    let giving_up = Instant::now() + GIVING_UP;
    let mut was = (unread(), writing_to_a_socket(watcher));
    loop {
        assert!(
            Instant::now() < giving_up,
            "the watcher never blocked writing to the consumer"
        );
        std::thread::sleep(Duration::from_millis(100));
        let now = (unread(), writing_to_a_socket(watcher));
        if now.0 > 0 && now.1 && now == was {
            return now.0;
        }
        was = now;
    }
}

/// How many consumers come and go while a watcher's threads are asked what
/// call each is in. Each starts two threads in the watcher and ends them, so
/// some are always exiting as they are asked.
#[cfg(target_os = "linux")]
const CONSUMERS_COMING_AND_GOING: usize = 1200;

/// How many of those consumers are connected at once: enough that a helper
/// failing on a thread exiting as it is asked fails this test.
#[cfg(target_os = "linux")]
const CONSUMERS_AT_ONCE: usize = 4;

#[cfg(target_os = "linux")]
#[test]
fn a_watcher_says_whether_it_writes_to_a_socket_while_its_threads_come_and_go() {
    let (home, _tracker, watcher) = a_watcher("watch-threads-going");
    let at = watching_at(&home);
    let coming_and_going: Vec<_> = (0..CONSUMERS_AT_ONCE)
        .map(|_| {
            let at = at.clone();
            std::thread::spawn(move || {
                for _ in 0..CONSUMERS_COMING_AND_GOING / CONSUMERS_AT_ONCE {
                    Consumer::connected_to(&at)
                        .sends("watch arkham")
                        .hears_an_answer();
                }
            })
        })
        .collect();

    while !coming_and_going
        .iter()
        .all(|consumers| consumers.is_finished())
    {
        writing_to_a_socket(watcher.pid());
    }

    for consumers in coming_and_going {
        consumers.join().expect("every consumer is answered");
    }
}

/// Whether a thread of `pid` is in a write to a socket, as its `syscall`
/// file under `/proc` gives the call it is in and the descriptor it is on.
///
/// A thread on its way out can refuse the read as well as vanish from it.
/// Linux 6.11 owns an exiting thread's `syscall` file by root once the
/// thread has let go of its memory, and Linux 7.3 refuses to trace a thread
/// reaped after its file was opened. So only a refusal from `pid`'s first
/// thread, which lasts as long as the run does, says the test has no leave to
/// trace it.
#[cfg(target_os = "linux")]
fn writing_to_a_socket(pid: u32) -> bool {
    const WRITES: [libc::c_long; 4] = [
        libc::SYS_write,
        libc::SYS_writev,
        libc::SYS_sendto,
        libc::SYS_sendmsg,
    ];
    let on_a_socket = |descriptor: &str| {
        u64::from_str_radix(descriptor.trim_start_matches("0x"), 16).is_ok_and(|descriptor| {
            std::fs::read_link(format!("/proc/{pid}/fd/{descriptor}"))
                .is_ok_and(|open_on| open_on.to_string_lossy().starts_with("socket:"))
        })
    };
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .expect("the run is ours to read")
        .filter_map(|task| {
            let task = task.ok()?.path();
            match std::fs::read_to_string(task.join("syscall")) {
                Ok(syscall) => Some(syscall),
                Err(why)
                    if why.kind() == ErrorKind::PermissionDenied
                        && task.ends_with(pid.to_string()) =>
                {
                    panic!("reading the call {pid} is in needs leave to trace it ({why})")
                }
                Err(_) => None,
            }
        })
        .any(|syscall| {
            let mut call = syscall.split_whitespace();
            call.next()
                .and_then(|number| number.parse().ok())
                .is_some_and(|number| WRITES.contains(&number))
                && call.next().is_some_and(on_a_socket)
        })
}
