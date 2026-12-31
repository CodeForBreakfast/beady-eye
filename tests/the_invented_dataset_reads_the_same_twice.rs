//! `bdi` run against the invented dataset, at each of its sizes, with nothing
//! of the machine's own tracker, agents or clock in what it writes.
//!
//! Every run here goes through the dataset's own `run` script, because that
//! is what anybody running another executable against it uses.

mod invented;
mod terminal;

use std::collections::{BTreeSet, HashMap};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use beady_eye::collect::changes::testing::socket_temp_dir;
use chrono::{DateTime, DurationRound, Utc};
use invented::{Size, CLOCK};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use terminal::die_with;
use terminal::driver::Driven;

const ROWS: u16 = 50;
const COLS: u16 = 160;

/// Long enough for a debug build to read the large size on a busy machine.
const PATIENCE: Duration = Duration::from_secs(120);

/// Every size, written before anything is run. A script still open for
/// writing refuses to run, and a process another test starts meanwhile would
/// hold it open.
static WRITTEN: LazyLock<HashMap<Size, PathBuf>> = LazyLock::new(|| {
    let datasets = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .canonicalize()
        .expect("cargo made the directory");
    let _writing = held_alone(&datasets.join("invented.lock"));
    Size::ALL
        .into_iter()
        .map(|size| (size, published(size, &datasets)))
        .collect()
});

/// The hash of what each size holds. A change to any of these makes every
/// earlier figure and recorded output one of a different dataset.
fn recorded(size: Size) -> &'static str {
    match size {
        Size::Small => "beee34444ee3f2b3b1dfa53625fab2e3431f9fcb0c83858b765c04f8bab14fab",
        Size::Typical => "8a3010292b82775c29e6ebeeebf196e0377731d76d92f48137585aa927b6db27",
        Size::Large => "1abf7688d453ab6d2c9303ad0acc8fbe57d308570c8f16ed961cfad5d2efe6bb",
    }
}

/// The lock at `path`, once no other process holds it. It is let go when the
/// file is closed, however the process holding it ends.
fn held_alone(path: &Path) -> std::fs::File {
    let lock = std::fs::File::create(path).expect("the lock is ours to make");
    let held = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
    assert_eq!(held, 0, "{}", std::io::Error::last_os_error());
    lock
}

/// The dataset at `size` in a directory named for what it holds and where it
/// is, which its own files name, so that an earlier run's is used again while
/// it is still the same.
///
/// A runner may give each test a process of its own, and those start
/// together, so this is called under a lock and the first of them writes for
/// them all. It is written aside and renamed into place, so that a run
/// stopped partway leaves nothing that looks whole.
fn published(size: Size, datasets: &Path) -> PathBuf {
    let sits_in = Sha256::digest(datasets.as_os_str().as_bytes());
    let name = format!(
        "invented-{}-{}-{}-{}",
        size.name(),
        &recorded(size)[..12],
        &hashed(&invented::programs())[..12],
        &in_hex(&sits_in)[..12]
    );
    let place = datasets.join(&name);
    if place.exists() {
        return place;
    }
    assert_eq!(
        hashed(&invented::data(size, "/invented")),
        recorded(size),
        "the {} size has changed, so record its new hash",
        size.name()
    );
    let aside = datasets.join(format!("{name}-unfinished"));
    cleared(&aside);
    std::fs::create_dir(&aside).expect("the directory is ours to make");
    invented::fill(size, &aside, &place).expect("the dataset is ours to write");
    std::fs::rename(&aside, &place).expect("the dataset is ours to publish");
    place
}

/// Clear what this process, or an earlier one of the same id, left at `path`.
fn cleared(path: &Path) {
    if path.is_dir() {
        std::fs::remove_dir_all(path).expect("the directory is ours to clear");
    } else if path.exists() {
        std::fs::remove_file(path).expect("the file is ours to clear");
    }
}

fn hashed(files: &[invented::File]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        hash.update(format!("{}\0{}\0", file.path, file.contents.len()));
        hash.update(&file.contents);
    }
    in_hex(&hash.finalize())
}

fn in_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn dataset(size: Size) -> &'static Path {
    &WRITTEN[&size]
}

fn run_against(size: Size) -> Command {
    let mut run = Command::new("sh");
    run.arg(dataset(size).join("run"));
    run
}

fn bdi_against(size: Size, arguments: &[&str]) -> Command {
    let mut run = run_against(size);
    run.arg(env!("CARGO_BIN_EXE_bdi")).args(arguments);
    run
}

fn written_by(mut command: Command) -> Vec<u8> {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().expect("the run starts");
    let said = String::from_utf8_lossy(&stderr);
    assert!(status.success(), "bdi exited {status}: {said}");
    assert_eq!(said, "", "bdi has nothing to complain of");
    stdout
}

fn snapshot(size: Size) -> Value {
    let written = written_by(bdi_against(size, &["--json"]));
    serde_json::from_slice(&written).expect("bdi writes JSON")
}

fn nodes(snapshot: &Value) -> impl Iterator<Item = &Value> {
    snapshot["trees"]
        .as_array()
        .expect("a snapshot lists its trees")
        .iter()
        .flat_map(|tree| tree["nodes"].as_array().expect("a tree lists its nodes"))
}

fn assert_two_runs_write_the_same(size: Size, asked: &str) {
    let first = written_by(bdi_against(size, &[asked]));
    let second = written_by(bdi_against(size, &[asked]));
    assert!(first == second, "two runs of {asked} wrote differently");
}

/// The mark of a project whose read is on its way. It turns by the clock, so
/// one that stands still on the hour leaves it at this.
const BEING_READ: &str = "⠋";

/// What `bdi` writes to draw a frame that changes nothing, which is also how
/// every other frame here ends.
const NOTHING_CHANGED: &[u8] = b"\x1b[39m\x1b[49m\x1b[59m\x1b[0m\x1b[?25l";

/// `screen` without the frames after it that change nothing. A frame `bdi`
/// was about to draw takes the terminal's new size with it, so the one it
/// then draws for the resize can be empty.
fn as_first_drawn(screen: &[u8]) -> Vec<u8> {
    let mut drawn = screen;
    while let Some(before) = drawn.strip_suffix(NOTHING_CHANGED) {
        drawn = before;
    }
    drawn.to_vec()
}

/// The whole screen, once `ready` says a drawing of it shows what was waited
/// for and `bdi` has drawn the last of what followed.
///
/// `bdi` draws a frame for each key, and a loaded machine can hold it between
/// two of them for longer than any quiet waited for, so quiet alone does not
/// say that the keys typed have all been answered.
fn drawn_once(bdi: &mut Driven, waited_for: &str, ready: impl Fn(&[u8]) -> bool) -> Vec<u8> {
    let mut drawn_at = |rows| {
        bdi.settle(Duration::from_millis(500), PATIENCE);
        let resized = bdi.resize(rows, COLS);
        bdi.answer_to(resized, PATIENCE)
    };
    let giving_up = Instant::now() + PATIENCE;
    loop {
        let drawn = drawn_at(ROWS - 2);
        let screen = drawn_at(ROWS - 1);
        if ready(&drawn) {
            return as_first_drawn(&screen);
        }
        assert!(
            Instant::now() < giving_up,
            "never {waited_for}: {}",
            terminal::rows_drawn(&drawn).join("\n")
        );
    }
}

fn drawn_once_all_is_read(bdi: &mut Driven) -> Vec<u8> {
    bdi.read_until(BEING_READ.as_bytes(), PATIENCE);
    drawn_once(bdi, "read every project", |screen| {
        !terminal::rows_drawn(screen).join("\n").contains(BEING_READ)
    })
}

/// The screen once every project is read, and again after folding, moving,
/// searching and opening a bead.
fn screens(size: Size) -> [Vec<u8>; 2] {
    let mut bdi = Driven::started_by(bdi_against(size, &[]), ROWS, COLS);
    let read = drawn_once_all_is_read(&mut bdi);

    // Each of these draws a frame at every size: the first tree has beads
    // beneath it to fold away and open again. The last opens the bead found.
    for keys in ["j", "h", "l", "jj", "/lantern\r", "\r"] {
        let typed = bdi.send(keys.as_bytes());
        bdi.answer_to(typed, PATIENCE);
    }
    let moved = drawn_once(&mut bdi, "opened the bead found", |screen| {
        terminal::window_over(screen).is_some()
    });
    [read, moved]
}

fn assert_two_trees_are_drawn_the_same(size: Size) {
    let [read, moved] = screens(size);
    let [read_again, moved_again] = screens(size);
    let drawn = |screen: &[u8]| terminal::rows_drawn(screen).join("\n");
    assert_eq!(drawn(&read), drawn(&read_again));
    assert_eq!(drawn(&moved), drawn(&moved_again));
    assert!(
        read == read_again,
        "the first screens differ in their colours"
    );
    assert!(
        moved == moved_again,
        "the later screens differ in their colours"
    );
    assert_eq!(terminal::window_over(&read), None);
    assert!(
        terminal::window_over(&moved).is_some(),
        "no bead is open in {}",
        drawn(&moved)
    );
}

macro_rules! at_each_size {
    ($($name:ident: $size:expr,)*) => {
        $(mod $name {
            use super::*;

            #[test]
            fn two_runs_write_the_same_snapshot() {
                assert_two_runs_write_the_same($size, "--json");
            }

            #[test]
            fn two_runs_list_the_same_beads() {
                assert_two_runs_write_the_same($size, "--beads");
            }

            #[test]
            fn two_runs_draw_the_same_tree() {
                assert_two_trees_are_drawn_the_same($size);
            }
        })*
    };
}

at_each_size! {
    small: Size::Small,
    typical: Size::Typical,
    large: Size::Large,
}

#[test]
fn each_size_holds_the_same_bytes_it_always_has() {
    assert_eq!(
        Size::ALL.map(|size| hashed(&invented::data(size, "/invented"))),
        Size::ALL.map(recorded)
    );
}

#[test]
fn every_project_is_read_and_every_call_is_answered() {
    for size in Size::ALL {
        let projects = names_in(&dataset(size).join("bd"));
        for (asked, holding) in [("--json", "trees"), ("--beads", "beads")] {
            let unanswered = a_path_of_our_own("unanswered");
            let called_for = a_path_of_our_own("called-for");
            let mut run = run_against(size);
            run.arg("env")
                .arg(format!("BDI_SHIM_BD_UNANSWERED={}", unanswered.display()))
                .arg(format!("BDI_SHIM_BD_CALLED_FOR={}", called_for.display()))
                .args([env!("CARGO_BIN_EXE_bdi"), asked]);
            let written: Value = serde_json::from_slice(&written_by(run)).expect("bdi writes JSON");
            let at = format!("{asked} at {}", size.name());
            assert_eq!(names_in(&called_for), projects, "{at}");
            assert_eq!(written["failed_projects"], json!([]), "{at}");
            assert_ne!(written[holding], json!([]), "{at}");
            assert!(!unanswered.exists(), "{at}: {}", unanswered.display());
            cleared(&called_for);
        }
    }
}

fn names_in(directory: &Path) -> BTreeSet<String> {
    std::fs::read_dir(directory)
        .expect("the directory is there")
        .map(|entry| entry.expect("an entry").file_name())
        .map(|name| name.into_string().expect("a name is text"))
        .collect()
}

/// A path for this process alone, with nothing at it.
fn a_path_of_our_own(named: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("invented-{named}-{}", std::process::id()));
    cleared(&path);
    path
}

/// What bd says of each project's beads, whole.
fn listings(size: Size) -> Vec<(String, Vec<Value>)> {
    names_in(&dataset(size).join("bd"))
        .into_iter()
        .map(|project| {
            let listed = answer(
                size,
                &project,
                "list --all --include-gates --limit 0 --json",
            );
            (project, listed.expect("every project is listed"))
        })
        .collect()
}

fn answer(size: Size, project: &str, asked: &str) -> Option<Vec<Value>> {
    let said = std::fs::read(dataset(size).join("bd").join(project).join(asked)).ok()?;
    Some(serde_json::from_slice(&said).expect("bd says rows of JSON"))
}

#[test]
fn a_bead_counted_as_commented_on_has_that_many_comments() {
    for size in Size::ALL {
        for (project, beads) in listings(size) {
            for bead in beads {
                let id = bead["id"].as_str().expect("a bead has an id");
                let comments = answer(size, &project, &format!("comments {id} --json"));
                assert_eq!(
                    bead["comment_count"],
                    json!(comments.map_or(0, |comments| comments.len())),
                    "{id}"
                );
            }
        }
    }
}

#[test]
fn nothing_happens_to_a_bead_before_it_is_created() {
    for size in Size::ALL {
        for (_, beads) in listings(size) {
            for bead in beads {
                let at = |key: &str| bead[key].as_str().map(str::to_string);
                for later in ["started_at", "updated_at", "closed_at"] {
                    assert!(
                        at(later).is_none_or(|later| Some(later) >= at("created_at")),
                        "{later} in {bead}"
                    );
                }
            }
        }
    }
}

#[test]
fn nothing_happens_to_a_bead_after_it_was_last_updated() {
    for size in Size::ALL {
        for (project, beads) in listings(size) {
            for bead in beads {
                let id = bead["id"].as_str().expect("a bead has an id");
                let comments = answer(size, &project, &format!("comments {id} --json"));
                let happened = ["started_at", "closed_at"]
                    .map(|key| bead[key].clone())
                    .into_iter()
                    .chain(
                        comments
                            .into_iter()
                            .flatten()
                            .map(|comment| comment["created_at"].clone()),
                    );
                for at in happened {
                    assert!(
                        at.as_str() <= bead["updated_at"].as_str(),
                        "something happened at {at} to {bead}"
                    );
                }
            }
        }
    }
}

#[test]
fn ready_beads_are_listed_by_priority_and_then_oldest_first() {
    for size in Size::ALL {
        for project in names_in(&dataset(size).join("bd")) {
            for asked in ["ready", "ready --type gate"] {
                let ready = answer(size, &project, &format!("{asked} --brief --limit 0 --json"))
                    .expect("what is ready is listed");
                let order = |bead: &Value| {
                    (
                        bead["priority"].as_u64(),
                        bead["created_at"].as_str().map(str::to_string),
                    )
                };
                assert!(ready.is_sorted_by_key(order), "{asked} in {project}");
            }
        }
    }
}

#[test]
fn a_dependency_is_made_once_both_of_its_beads_are() {
    for size in Size::ALL {
        let beads: Vec<Value> = listings(size)
            .into_iter()
            .flat_map(|(_, beads)| beads)
            .collect();
        let created: HashMap<&str, &str> = beads
            .iter()
            .filter_map(|bead| Some((bead["id"].as_str()?, bead["created_at"].as_str()?)))
            .collect();
        let dependencies = beads
            .iter()
            .filter_map(|bead| bead["dependencies"].as_array())
            .flatten();
        for dependency in dependencies {
            let made = dependency["created_at"].as_str().expect("it is dated");
            for end in ["issue_id", "depends_on_id"] {
                let end = dependency[end].as_str().expect("it has two ends");
                assert!(
                    created.get(end).is_none_or(|created| made >= *created),
                    "{end} is newer than {dependency}"
                );
            }
        }
    }
}

/// A program that is killed and reaped when the test is done with it.
struct Running(Child);

impl Running {
    fn started_by(mut command: Command) -> Self {
        let spawned_by = std::process::id();
        unsafe { command.pre_exec(move || die_with(spawned_by)) };
        Self(command.spawn().expect("the run starts"))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The shortest interval a config can name is none at all, which by a clock
/// that stands still would be over as soon as it began.
#[test]
fn nothing_is_polled_by_a_clock_that_stands_still_however_short_the_interval() {
    let directory = a_path_of_our_own("polling");
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    invented::fill(Size::Small, &directory, &directory).expect("the dataset is ours to write");
    let config = directory.join("home/.config/beady-eye/config.toml");
    let named = std::fs::read_to_string(&config).expect("the dataset has a config");
    std::fs::write(
        &config,
        format!("{named}\n[tui]\nrefresh_seconds = 0\nagent_refresh_seconds = 0\n"),
    )
    .expect("the config is ours to write");

    let called = directory.join("called");
    let mut run = Command::new("sh");
    run.arg(directory.join("run"))
        .arg("env")
        .arg(format!("BDI_SHIM_BD_CALLED={}", called.display()))
        .arg(env!("CARGO_BIN_EXE_bdi"));
    let mut tree = Driven::started_by(run, ROWS, COLS);
    drawn_once_all_is_read(&mut tree);
    std::thread::sleep(Duration::from_millis(1500));
    let resized = tree.resize(ROWS, COLS);
    tree.answer_to(resized, PATIENCE);
    drop(tree);
    let calls = std::fs::read_to_string(&called).expect("the calls are kept");
    cleared(&directory);
    assert_eq!(
        calls.matches("list --all").count(),
        1,
        "bd was asked {calls}"
    );
}

/// A project that never polls is vouched for only by the watcher, which runs
/// by the machine's clock. The tree's here stands a day and a half ahead of it.
#[test]
fn what_lapsed_before_the_clock_was_stopped_is_drawn_as_lapsed() {
    let directory = a_path_of_our_own("lapsed");
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    invented::fill(Size::Small, &directory, &directory).expect("the dataset is ours to write");
    let sockets = ["watcher", "changes"]
        .map(|heard| socket_temp_dir().join(format!("bdi-{heard}-{}.sock", std::process::id())));
    let config = directory.join("home/.config/beady-eye/config.toml");
    let named = std::fs::read_to_string(&config).expect("the dataset has a config");
    let unpolled = named.replacen("prefix = ", "poll = false\nprefix = ", 1);
    assert_ne!(unpolled, named, "the project is told not to poll");
    let watched = format!(
        "{unpolled}\n[watcher]\nsocket = {:?}\n\n[changes]\nsocket = {:?}\n",
        sockets[0], sockets[1]
    );
    std::fs::write(&config, watched).expect("the config is ours to write");

    let bdi_by = |clock: &[&str], arguments: &[&str]| {
        let mut run = Command::new("sh");
        run.arg(directory.join("run"))
            .arg("env")
            .args(clock)
            .arg(env!("CARGO_BIN_EXE_bdi"))
            .args(arguments);
        run
    };
    let watcher = Running::started_by(bdi_by(&["-u", "BDI_CLOCK_STANDS_AT"], &["watch"]));
    let ahead = (Utc::now() + chrono::TimeDelta::hours(36))
        .duration_trunc(chrono::TimeDelta::hours(1))
        .expect("the hour is an instant");
    let held = format!("BDI_CLOCK_STANDS_AT={}", ahead.to_rfc3339());
    // A snapshot the watcher made carries the watcher's time.
    let giving_up = Instant::now() + PATIENCE;
    let made_at = || {
        let written = written_by(bdi_by(&[&held], &["--json"]));
        generated_at(&serde_json::from_slice(&written).expect("bdi writes JSON"))
    };
    while made_at() == ahead {
        assert!(Instant::now() < giving_up, "the watcher never answered");
    }

    let mut tree = Driven::started_by(bdi_by(&[&held], &[]), ROWS, COLS);
    let drawn = terminal::rows_drawn(&drawn_once_all_is_read(&mut tree)).join("\n");
    drop(tree);
    drop(watcher);
    cleared(&directory);
    sockets.iter().for_each(|socket| cleared(socket));
    assert!(
        drawn.lines().any(|row| row.contains("kadath  ? 1d")),
        "{drawn}"
    );
}

/// A deferral a millisecond ahead of the clock is always a millisecond ahead,
/// so a wait for it would never be the last.
#[cfg(target_os = "linux")]
mod asleep {
    use super::*;

    const WATCHED_FOR: Duration = Duration::from_secs(3);

    /// A tree whose clock stands just short of the next deferral or lease to
    /// run out.
    fn just_short_of_an_expiry() -> Command {
        let next = listings(Size::Small)
            .into_iter()
            .flat_map(|(_, beads)| beads)
            .flat_map(|bead| {
                [
                    bead["defer_until"].clone(),
                    bead["lease_expires_at"].clone(),
                ]
            })
            .filter_map(|until| until.as_str()?.parse::<DateTime<Utc>>().ok())
            .filter(|until| *until > CLOCK.parse::<DateTime<Utc>>().expect("it is an instant"))
            .min()
            .expect("a bead is held back");
        let just_short = next - chrono::TimeDelta::milliseconds(1);
        let mut run = run_against(Size::Small);
        run.arg("env")
            .arg(format!("BDI_CLOCK_STANDS_AT={}", just_short.to_rfc3339()))
            .arg(env!("CARGO_BIN_EXE_bdi"));
        run
    }

    /// How often every thread of `pid` has given up the processor to wait.
    fn times_it_has_slept(pid: u32) -> u64 {
        std::fs::read_dir(format!("/proc/{pid}/task"))
            .expect("bdi is running")
            .filter_map(|thread| std::fs::read_to_string(thread.ok()?.path().join("status")).ok())
            .filter_map(|status| {
                status
                    .lines()
                    .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
                    .and_then(|count| count.trim().parse::<u64>().ok())
            })
            .sum()
    }

    /// The kernel keeps the count of a process that has exited until its
    /// parent asks after it, and that count stands still too.
    fn assert_it_is_running(pid: u32) {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status"))
            .expect("bdi has not been waited for");
        assert!(!status.contains("State:\tZ"), "bdi has exited: {status}");
    }

    fn assert_it_sleeps(pid: u32) {
        std::thread::sleep(Duration::from_secs(2));
        let before = times_it_has_slept(pid);
        std::thread::sleep(WATCHED_FOR);
        let woken = times_it_has_slept(pid) - before;
        assert_it_is_running(pid);
        assert!(woken < 60, "bdi woke {woken} times in {WATCHED_FOR:?}");
    }

    #[test]
    fn a_tree_does_not_wait_for_an_expiry_its_clock_never_reaches() {
        let mut bdi = Driven::started_by(just_short_of_an_expiry(), ROWS, COLS);
        bdi.read_until("✓".as_bytes(), PATIENCE);
        assert_it_sleeps(bdi.pid() as u32);
    }
}

#[test]
fn the_large_size_reaches_one_bead_by_tens_of_thousands_of_ways_down() {
    let snapshot = snapshot(Size::Large);
    let ways_down = nodes(&snapshot)
        .filter(|node| node["title"] == "Weigh the anchor")
        .count();
    assert_eq!(ways_down, 3usize.pow(10));
}

#[test]
fn a_run_reaches_no_program_of_the_machines_own() {
    for program in ["bd", "herdr", "direnv", "gh"] {
        let mut which = run_against(Size::Small);
        which.args(["sh", "-c", &format!("command -v {program}")]);
        let found = String::from_utf8(written_by(which)).expect("a path is text");
        assert_eq!(
            Path::new(found.trim_end()),
            dataset(Size::Small).join("bin").join(program)
        );
    }
}

/// A shell answers for some names itself, and `time` is one people put before
/// what they run.
#[test]
fn a_program_is_run_from_the_path_where_the_shell_has_one_of_the_same_name() {
    let directory = a_path_of_our_own("path");
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    let path = std::env::var("PATH").expect("the tests have a PATH");
    for name in ["time", "printf"] {
        let program = directory.join(name);
        std::fs::write(&program, format!("#!/bin/sh\necho our own {name}\n"))
            .expect("the program is ours to write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
            .expect("the program is ours to change");
        let mut run = run_against(Size::Small);
        run.arg(name)
            .env("PATH", format!("{}:{path}", directory.display()));
        assert_eq!(written_by(run), format!("our own {name}\n").into_bytes());
    }
    cleared(&directory);
}

/// A shell told where else to look for a directory says which one it found.
#[test]
fn a_dataset_named_from_where_it_sits_runs_whatever_the_shell_searches() {
    let dataset = dataset(Size::Small);
    let named = dataset.file_name().expect("the dataset has a name");
    let mut run = Command::new("sh");
    run.arg(Path::new(named).join("run"))
        .args(["sh", "-c", "echo started"])
        .current_dir(dataset.parent().expect("the dataset is in a directory"))
        .env("CDPATH", ".");
    assert_eq!(written_by(run), b"started\n");
}

#[test]
fn a_stand_in_run_by_name_is_the_datasets_and_not_the_machines_own() {
    let directory = a_path_of_our_own("stand-ins");
    let (invented, machine) = (directory.join("invented"), directory.join("machine"));
    std::fs::create_dir_all(&invented).expect("the directory is ours to make");
    std::fs::create_dir(&machine).expect("the directory is ours to make");
    invented::fill(Size::Small, &invented, &invented).expect("the dataset is ours to write");
    let path = std::env::var("PATH").expect("the tests have a PATH");
    let ran = directory.join("ran");
    for name in ["bd", "herdr", "direnv", "gh"] {
        let program = machine.join(name);
        std::fs::write(&program, format!("#!/bin/sh\n: >'{}'\n", ran.display()))
            .expect("the program is ours to write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
            .expect("the program is ours to change");
        Command::new("sh")
            .arg(invented.join("run"))
            .arg(name)
            .env("PATH", format!("{}:{path}", machine.display()))
            .output()
            .expect("the run starts");
        assert!(!ran.exists(), "run started the machine's own {name}");
    }
    cleared(&directory);
}

/// An executable started on a dataset whose stand-ins no `PATH` finds would
/// reach the machine's own tracker.
fn assert_nothing_is_run_on(directory: &Path) {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new("sh")
        .arg(directory.join("run"))
        .args(["echo", "started"])
        .output()
        .expect("the run starts");
    assert_eq!(status.code(), Some(126));
    assert_eq!(stdout, b"");
    let said = String::from_utf8_lossy(&stderr);
    assert!(said.contains("bin/bd"), "run said {said:?}");
}

#[test]
fn a_dataset_whose_stand_ins_cannot_be_found_runs_nothing() {
    let directory = a_path_of_our_own("in:two");
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    invented::fill(Size::Small, &directory, &directory).expect("the dataset is ours to write");
    assert_nothing_is_run_on(&directory);
    cleared(&directory);
}

/// Some shells answer `command -v` with a file they cannot run, BusyBox's
/// among them.
#[test]
fn a_dataset_whose_stand_ins_cannot_be_run_runs_nothing() {
    let directory = a_path_of_our_own("not-to-be-run");
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    invented::fill(Size::Small, &directory, &directory).expect("the dataset is ours to write");
    std::fs::set_permissions(
        directory.join("bin/bd"),
        std::fs::Permissions::from_mode(0o644),
    )
    .expect("the stand-in is ours to change");
    assert_nothing_is_run_on(&directory);
    cleared(&directory);
}

/// `env` reads such a path as a variable to set, and then runs something else.
#[test]
fn an_executable_whose_path_reads_as_a_variable_is_refused() {
    let directory = a_path_of_our_own("a=b");
    std::fs::create_dir(&directory).expect("the directory is ours to make");
    let program = directory.join("program");
    std::fs::write(&program, "#!/bin/sh\necho started\n").expect("the program is ours to write");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("the program is ours to change");
    let Output {
        status,
        stdout,
        stderr,
    } = run_against(Size::Small)
        .arg(&program)
        .output()
        .expect("the run starts");
    cleared(&directory);
    assert_eq!(status.code(), Some(126));
    assert_eq!(stdout, b"");
    let said = String::from_utf8_lossy(&stderr);
    assert!(
        said.contains(program.to_str().expect("the path is text")),
        "run said {said:?}"
    );
}

fn generated_at(snapshot: &Value) -> DateTime<Utc> {
    snapshot["generated_at"]
        .as_str()
        .expect("a snapshot says when it was made")
        .parse()
        .expect("as an instant")
}

#[test]
fn a_clock_told_to_stand_still_is_the_time_a_snapshot_is_made() {
    let held: DateTime<Utc> = CLOCK.parse().expect("the clock is an instant");
    assert_eq!(generated_at(&snapshot(Size::Small)), held);
}

#[test]
fn a_clock_told_nothing_is_the_machines_own() {
    let mut untold = run_against(Size::Small);
    untold
        .args(["env", "-u", "BDI_CLOCK_STANDS_AT"])
        .arg(env!("CARGO_BIN_EXE_bdi"))
        .arg("--json");
    let before = Utc::now();
    let snapshot = serde_json::from_slice(&written_by(untold)).expect("bdi writes JSON");
    let made = generated_at(&snapshot);
    assert!(before <= made && made <= Utc::now(), "made at {made}");
}

#[test]
fn a_clock_told_to_stand_at_no_instant_stops_the_run() {
    for told in ["teatime", "2026-06-01", "+262142-12-31T23:59:59Z"] {
        let mut run = run_against(Size::Small);
        run.args(["env", &format!("BDI_CLOCK_STANDS_AT={told}")])
            .arg(env!("CARGO_BIN_EXE_bdi"))
            .arg("--json");
        let Output {
            status,
            stdout,
            stderr,
        } = run.output().expect("the run starts");
        assert!(!status.success(), "bdi ran at {told}");
        assert_eq!(stdout, b"");
        let said = String::from_utf8_lossy(&stderr);
        assert!(
            said.contains("BDI_CLOCK_STANDS_AT") && said.contains(told),
            "bdi said {said:?}"
        );
    }
}

/// None of these reads the config it is given, so one that was not refused
/// would stop on that rather than run on.
#[test]
fn a_command_that_goes_on_running_refuses_a_clock_that_stands_still() {
    for command in ["watch", "web", "gates"] {
        let Output {
            status,
            stdout,
            stderr,
        } = bdi_against(Size::Small, &[command, "--config", "/nowhere"])
            .output()
            .expect("the run starts");
        assert!(!status.success(), "bdi {command} ran");
        assert_eq!(stdout, b"");
        let said = String::from_utf8_lossy(&stderr);
        assert!(
            said.contains("BDI_CLOCK_STANDS_AT") && said.contains(&format!("bdi {command}")),
            "bdi said {said:?}"
        );
    }
}
