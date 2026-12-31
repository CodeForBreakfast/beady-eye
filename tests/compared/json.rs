//! What two executables print and exit with, held against each other.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::value::RawValue;
use serde_json::Value;

use super::{alone, Dataset};

/// Long enough for a debug build to read the large size on a busy machine.
const PRINTING: Duration = Duration::from_secs(120);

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
    let [bdi, other] = [bdi, other].map(|executable| {
        let _alone = alone();
        dataset
            .run(executable, arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .expect("the run starts")
    });
    // Both are read at once, so that neither waits on a full pipe.
    let [bdi, other] = std::thread::scope(|scope| {
        [("bdi", bdi), ("it", other)]
            .map(|(named, ran)| scope.spawn(move || printed_in_time(named, ran, PRINTING)))
            .map(|printed| {
                printed
                    .join()
                    .unwrap_or_else(|why| std::panic::resume_unwind(why))
            })
    });
    let found = differences(&bdi, &other);
    let told = found[..found.len().min(TOLD)].join("\n  ");
    assert!(
        found.is_empty(),
        "what {arguments:?} writes differs in {} places:\n  {told}",
        found.len()
    );
}

/// All that `ran` prints, or a failure once it has taken too long. It has to
/// lead a process group, because whatever it started can hold its pipes open
/// after it has gone.
pub fn printed_in_time(named: &str, mut ran: Child, patience: Duration) -> Output {
    let mut stdout = ran.stdout.take().expect("stdout is piped");
    let mut stderr = ran.stderr.take().expect("stderr is piped");
    let giving_up = Instant::now() + patience;
    std::thread::scope(|scope| {
        let read = |from: &mut dyn Read| {
            let mut read = Vec::new();
            from.read_to_end(&mut read).expect("a pipe is ours to read");
            read
        };
        let stdout = scope.spawn(move || read(&mut stdout));
        let stderr = scope.spawn(move || read(&mut stderr));
        let mut exited = None;
        let status = loop {
            exited = exited.or_else(|| ran.try_wait().expect("it is ours to wait for"));
            if let Some(status) = exited.filter(|_| stdout.is_finished() && stderr.is_finished()) {
                break status;
            }
            if Instant::now() >= giving_up {
                unsafe { libc::kill(-(ran.id() as libc::pid_t), libc::SIGKILL) };
                ran.wait().expect("it is ours to wait for");
                panic!("{named} had not finished in {patience:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        Output {
            status,
            stdout: stdout.join().expect("stdout is read"),
            stderr: stderr.join().expect("stderr is read"),
        }
    })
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
