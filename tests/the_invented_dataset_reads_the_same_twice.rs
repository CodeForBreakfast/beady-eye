//! `bdi` run against the invented dataset, at each of its sizes, with nothing
//! of the machine's own tracker, agents or clock in what it writes.
//!
//! Every run here goes through the dataset's own `run` script, because that
//! is what anybody running another executable against it uses.

mod invented;
mod terminal;

use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use beady_eye::collect::changes::testing::socket_temp_dir;
use chrono::{DateTime, Utc};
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
    Size::ALL
        .into_iter()
        .map(|size| (size, published(size, &datasets)))
        .collect()
});

/// The dataset at `size` in a directory named for what it holds, so that an
/// earlier run's is used again while it is still the same.
///
/// A runner may give each test a process of its own, and those start
/// together. Each writes the dataset aside and renames it into place, so none
/// sees one half written, and all but the first to arrive drop theirs.
fn published(size: Size, datasets: &Path) -> PathBuf {
    let holds = hashed(&invented::files(size, "/invented"));
    let name = format!("invented-{}-{}", size.name(), &holds[..16]);
    let place = datasets.join(&name);
    if place.exists() {
        return place;
    }
    let aside = datasets.join(format!("{name}-{}", std::process::id()));
    if aside.exists() {
        std::fs::remove_dir_all(&aside).expect("what an earlier process left is ours to clear");
    }
    std::fs::create_dir(&aside).expect("the directory is ours to make");
    invented::fill(size, &aside, &place).expect("the dataset is ours to write");
    if let Err(refused) = std::fs::rename(&aside, &place) {
        assert!(place.exists(), "publishing the dataset: {refused}");
        std::fs::remove_dir_all(&aside).expect("what this process wrote is its own to clear");
    }
    place
}

fn hashed(files: &[invented::File]) -> String {
    let mut hash = Sha256::new();
    for file in files {
        hash.update(format!("{}\0{}\0", file.path, file.contents.len()));
        hash.update(&file.contents);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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

/// The screen once every project is read, and again after folding, moving and
/// searching.
fn screens(size: Size) -> [Vec<u8>; 2] {
    let mut bdi = Driven::started_by(bdi_against(size, &[]), ROWS, COLS);
    bdi.read_until("✓".as_bytes(), PATIENCE);
    bdi.settle(Duration::from_millis(500), PATIENCE);
    let resized = bdi.resize(ROWS - 1, COLS);
    let read = bdi.answer_to(resized, PATIENCE);

    // Each of these draws a frame at every size: the first tree has beads
    // beneath it to fold away and open again.
    for keys in ["j", "h", "l", "jj", "/lantern\r"] {
        let typed = bdi.send(keys.as_bytes());
        bdi.answer_to(typed, PATIENCE);
    }
    bdi.settle(Duration::from_millis(500), PATIENCE);
    let resized = bdi.resize(ROWS, COLS);
    [read, bdi.answer_to(resized, PATIENCE)]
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
    assert_ne!(drawn(&read), drawn(&moved), "the keys moved something");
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

/// What a figure taken against a size was taken against. A change to any of
/// these makes every earlier figure and recorded output one of a different
/// dataset.
#[test]
fn each_size_holds_the_same_bytes_it_always_has() {
    let recorded = [
        (
            Size::Small,
            "93438ba347f39d18573bd316a6c98de320765df54a7ecad8f79a460bd7467db2",
        ),
        (
            Size::Typical,
            "b28634a14d0563afe9610cb4e6e8d5d31c632476584f974dc90db2598fc08149",
        ),
        (
            Size::Large,
            "afdfba7d5b145e550ece6728b825cfa620c001f6949690c0cb9efddea864b00c",
        ),
    ];
    assert_eq!(
        recorded.map(|(size, _)| (size, hashed(&invented::data(size, "/invented")))),
        recorded.map(|(size, hash)| (size, hash.to_string()))
    );
}

#[test]
fn every_project_is_read_and_every_call_is_answered() {
    for size in Size::ALL {
        for (asked, holding) in [("--json", "trees"), ("--beads", "beads")] {
            let unanswered = a_file_not_there_yet("unanswered");
            let mut run = run_against(size);
            run.arg("env")
                .arg(format!("BDI_SHIM_BD_UNANSWERED={}", unanswered.display()))
                .args([env!("CARGO_BIN_EXE_bdi"), asked]);
            let written: Value = serde_json::from_slice(&written_by(run)).expect("bdi writes JSON");
            let at = format!("{asked} at {}", size.name());
            assert_eq!(written["failed_projects"], json!([]), "{at}");
            assert_ne!(written[holding], json!([]), "{at}");
            assert!(!unanswered.exists(), "{at}: {}", unanswered.display());
        }
    }
}

/// A path for a file of this process's own, with nothing at it.
fn a_file_not_there_yet(named: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("invented-{named}-{}", std::process::id()));
    if path.exists() {
        std::fs::remove_file(&path).expect("what an earlier process left is ours to clear");
    }
    path
}

/// A program that is killed and reaped when the test is done with it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_watcher_reads_its_trackers_by_a_clock_that_stands_still() {
    let called = a_file_not_there_yet("called");
    let spawned_by = std::process::id();
    let mut run = run_against(Size::Small);
    run.arg("env")
        .arg(format!("BDI_SHIM_BD_CALLED={}", called.display()))
        .args([env!("CARGO_BIN_EXE_bdi"), "watch", "--socket"])
        .arg(socket_temp_dir().join(format!("bdi-invented-{spawned_by}.sock")));
    unsafe { run.pre_exec(move || die_with(spawned_by)) };
    let watcher = Running(run.spawn().expect("the watcher starts"));

    let giving_up = Instant::now() + PATIENCE;
    while !std::fs::read_to_string(&called).is_ok_and(|calls| calls.contains("list --all")) {
        assert!(Instant::now() < giving_up, "the watcher read no tracker");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(watcher);
    std::fs::remove_file(&called).expect("the file is ours to clear");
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
    let mut told = run_against(Size::Small);
    told.args(["env", "BDI_CLOCK_STANDS_AT=teatime"])
        .arg(env!("CARGO_BIN_EXE_bdi"))
        .arg("--json");
    let Output {
        status,
        stdout,
        stderr,
    } = told.output().expect("the run starts");
    assert!(!status.success());
    assert_eq!(stdout, b"");
    let said = String::from_utf8_lossy(&stderr);
    assert!(
        said.contains("BDI_CLOCK_STANDS_AT") && said.contains("teatime"),
        "bdi said {said:?}"
    );
}
