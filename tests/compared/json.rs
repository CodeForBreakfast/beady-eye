//! What two executables print and exit with, held against each other.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::value::RawValue;
use serde_json::Value;

use super::{alone, Dataset};

/// Long enough for a debug build to read the large size on a busy machine.
const PRINTING: Duration = Duration::from_secs(120);

/// Several times what the large size prints.
const TOO_MUCH: u64 = 1 << 30;

/// How many differences are told before the rest are only counted.
const TOLD: usize = 12;

/// How much of one value is told.
const TOLD_OF_A_VALUE: usize = 200;

/// Run both executables with `arguments`, and fail with how what `other` wrote
/// differs from what `bdi` did.
///
/// The JSON is compared as values, so the order of an object's keys and the
/// space between things say nothing. What goes to stderr is compared as it
/// stands.
#[track_caller]
pub fn assert_the_same(dataset: &Dataset, bdi: &Path, other: &Path, arguments: &[&str]) {
    let [bdi, other] = [("bdi", bdi), ("it", other)].map(|(named, executable)| {
        let printing = dataset.path().join(format!("printed-by-{named}"));
        let _alone = alone();
        Printing::by(named, dataset.run(executable, arguments), &printing)
    });
    let [bdi, other] = [bdi, other].map(|ran| ran.finished_in(PRINTING));
    let found = differences(&bdi, &other);
    let told = found[..found.len().min(TOLD)].join("\n  ");
    assert!(
        found.is_empty(),
        "what {arguments:?} writes differs in {} places:\n  {told}",
        found.len()
    );
}

/// An executable on its way to printing something and exiting.
///
/// It prints to files rather than to pipes. A pipe is read until everything
/// holding it has let go, which something the executable started and left
/// running may never do.
pub struct Printing {
    named: &'static str,
    ran: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Printing {
    pub fn by(named: &'static str, mut command: Command, to: &Path) -> Self {
        let [stdout, stderr] = ["stdout", "stderr"].map(|stream| to.with_extension(stream));
        let file = |path| File::create(path).expect("the file is ours to make");
        let ran = command
            .stdin(Stdio::null())
            .stdout(file(&stdout))
            .stderr(file(&stderr))
            .process_group(0)
            .spawn()
            .expect("the run starts");
        Self {
            named,
            ran,
            stdout,
            stderr,
        }
    }

    pub fn finished_in(mut self, patience: Duration) -> Output {
        let giving_up = Instant::now() + patience;
        let status = loop {
            if let Some(status) = self.ran.try_wait().expect("it is ours to wait for") {
                break status;
            }
            let printed: u64 = [&self.stdout, &self.stderr]
                .map(|path| path.metadata().expect("the file is there").len())
                .iter()
                .sum();
            let named = self.named;
            assert!(
                printed < TOO_MUCH,
                "{named} was still printing at {printed} bytes"
            );
            assert!(
                Instant::now() < giving_up,
                "{named} had not finished in {patience:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        let [stdout, stderr] = [&self.stdout, &self.stderr]
            .map(|path| std::fs::read(path).expect("the file is there"));
        Output {
            status,
            stdout,
            stderr,
        }
    }
}

impl Drop for Printing {
    /// Stop it with whatever it started.
    fn drop(&mut self) {
        unsafe { libc::kill(-(self.ran.id() as libc::pid_t), libc::SIGKILL) };
        let _ = self.ran.wait();
    }
}

fn differences(bdi: &Output, other: &Output) -> Vec<String> {
    let mut found = Vec::new();
    if bdi.status != other.status {
        found.push(format!("bdi: {}, it: {}", bdi.status, other.status));
    }
    let [bdi_said, it_said] = [bdi, other].map(|ran| String::from_utf8_lossy(&ran.stderr));
    if bdi_said != it_said {
        found.push(format!("on stderr, bdi: {bdi_said:?}, it: {it_said:?}"));
    }
    let wrote = serde_json::from_slice(&bdi.stdout).expect("bdi writes JSON");
    match serde_json::from_slice(&other.stdout) {
        Ok(it_wrote) => in_values("", wrote, it_wrote, &mut found),
        Err(why) => found.push(format!("it wrote no JSON: {why}")),
    }
    found
}

/// Every place two values differ, by its path from the top.
///
/// Each is read a level at a time, and no further where both are written the
/// same, because a large snapshot takes gigabytes once it is read whole.
fn in_values(at: &str, bdi: &RawValue, other: &RawValue, found: &mut Vec<String>) {
    if bdi.get() == other.get() {
        return;
    }
    let differ = |bdi: Option<&RawValue>, other: Option<&RawValue>, at: &str| {
        format!("{at}: bdi: {}, it: {}", told(bdi), told(other))
    };
    match (bdi.get().as_bytes()[0], other.get().as_bytes()[0]) {
        (b'{', b'{') => {
            let [bdi, other]: [BTreeMap<String, &RawValue>; 2] = [bdi, other].map(read);
            for (key, value) in &bdi {
                let at = format!("{at}.{key}");
                match other.get(key) {
                    Some(it) => in_values(&at, value, it, found),
                    None => found.push(differ(Some(value), None, &at)),
                }
            }
            for (key, value) in other.iter().filter(|(key, _)| !bdi.contains_key(*key)) {
                found.push(differ(None, Some(value), &format!("{at}.{key}")));
            }
        }
        (b'[', b'[') => {
            let [bdi, other]: [Vec<&RawValue>; 2] = [bdi, other].map(read);
            if bdi.len() != other.len() {
                let (long, it) = (bdi.len(), other.len());
                found.push(format!("{at}: bdi: {long} long, it: {it}"));
            }
            for (index, (value, it)) in bdi.iter().zip(other).enumerate() {
                in_values(&format!("{at}[{index}]"), value, it, found);
            }
        }
        (b'{' | b'[', _) | (_, b'{' | b'[') => found.push(differ(Some(bdi), Some(other), at)),
        _ => {
            let [value, it]: [Value; 2] = [bdi, other].map(read);
            if value != it {
                found.push(differ(Some(bdi), Some(other), at));
            }
        }
    }
}

fn read<'a, T: serde::Deserialize<'a>>(value: &'a RawValue) -> T {
    serde_json::from_str(value.get()).expect("it was read as JSON once")
}

fn told(value: Option<&RawValue>) -> String {
    let Some(value) = value else {
        return "nothing".into();
    };
    let mut told: String = value.get().chars().take(TOLD_OF_A_VALUE).collect();
    if told.len() < value.get().len() {
        told.push('…');
    }
    told
}
