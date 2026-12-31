//! What two executables print and exit with, held against each other.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::Value;

use super::{alone, Dataset};
use crate::terminal::die_with;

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
        Printing::by(
            named,
            dataset.run(executable, arguments),
            &printing,
            TOO_MUCH,
        )
    });
    let [bdi, other] = [bdi, other].map(|ran| ran.finished_in(PRINTING));
    let found = differences(&bdi, &other);
    assert!(
        found.count == 0,
        "what {arguments:?} writes differs in {} places:\n  {}",
        found.count,
        found.told.join("\n  ")
    );
}

/// The differences there are, and what the first few of them were.
#[derive(Default)]
struct Found {
    told: Vec<String>,
    count: usize,
}

impl Found {
    fn push(&mut self, difference: impl FnOnce() -> String) {
        if self.told.len() < TOLD {
            self.told.push(difference());
        }
        self.count += 1;
    }
}

/// An executable on its way to printing something and exiting.
///
/// It prints to files rather than to pipes. A pipe is read until everything
/// holding it has let go, which something the executable started and left
/// running may never do.
pub struct Printing {
    named: &'static str,
    ran: Child,
    started: Instant,
    is_stopped: bool,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Printing {
    pub fn by(named: &'static str, mut command: Command, to: &Path, at_most: u64) -> Self {
        let [stdout, stderr] = ["stdout", "stderr"].map(|stream| to.with_extension(stream));
        // A new file each time, because something an earlier run left behind
        // can still be writing to the last one.
        let file = |path: &PathBuf| {
            let _ = std::fs::remove_file(path);
            File::create_new(path).expect("the file is ours to make")
        };
        let spawned_by = std::process::id();
        command
            .stdin(Stdio::null())
            .stdout(file(&stdout))
            .stderr(file(&stderr))
            .process_group(0);
        unsafe {
            command.pre_exec(move || {
                die_with(spawned_by)?;
                print_no_more_than(at_most)
            });
        }
        let _alone = alone();
        let ran = command.spawn().expect("the run starts");
        Self {
            named,
            ran,
            started: Instant::now(),
            is_stopped: false,
            stdout,
            stderr,
        }
    }

    pub fn finished_in(mut self, patience: Duration) -> Output {
        let giving_up = self.started + patience;
        let status = loop {
            if self.has_exited() {
                break self.stopped();
            }
            assert!(
                Instant::now() < giving_up,
                "{} had not finished in {patience:?}",
                self.named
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

    /// Whether it has exited, which is asked without waiting for it. Until it
    /// is waited for its id is no other process's, nor its group's another
    /// group's.
    fn has_exited(&self) -> bool {
        let mut exited: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let asked = unsafe {
            libc::waitid(
                libc::P_PID,
                self.ran.id(),
                &mut exited,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        assert_eq!(asked, 0, "{}", std::io::Error::last_os_error());
        exited.si_signo != 0
    }

    /// How it exited, with whatever it started stopped too.
    fn stopped(&mut self) -> ExitStatus {
        unsafe { libc::kill(-(self.ran.id() as libc::pid_t), libc::SIGKILL) };
        self.is_stopped = true;
        self.ran.wait().expect("it is ours to wait for")
    }
}

/// Have the kernel stop this process once a file it writes is this long.
fn print_no_more_than(bytes: u64) -> std::io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe {
        if libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit) == -1 {
            return Err(std::io::Error::last_os_error());
        }
        limit.rlim_cur = limit.rlim_cur.min(bytes);
        if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == -1 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

impl Drop for Printing {
    fn drop(&mut self) {
        if !self.is_stopped {
            self.stopped();
        }
    }
}

fn differences(bdi: &Output, other: &Output) -> Found {
    let mut found = Found::default();
    if bdi.status != other.status {
        found.push(|| format!("bdi: {}, it: {}", bdi.status, other.status));
    }
    if bdi.stderr != other.stderr {
        let from = first_apart(&bdi.stderr, &other.stderr);
        let [bdi, it] = [bdi, other].map(|ran| {
            let told = ran.stderr[from..].iter().take(TOLD_OF_A_VALUE).copied();
            String::from_utf8_lossy(&told.collect::<Vec<u8>>()).into_owned()
        });
        found.push(|| format!("on stderr from byte {from}, bdi: {bdi:?}, it: {it:?}"));
    }
    let wrote = serde_json::from_slice(&bdi.stdout).expect("bdi writes JSON");
    match serde_json::from_slice(&other.stdout) {
        Ok(it_wrote) => in_values("", wrote, it_wrote, &mut found),
        Err(why) => found.push(|| format!("it wrote no JSON: {why}")),
    }
    found
}

fn first_apart(one: &[u8], other: &[u8]) -> usize {
    let shared = one
        .iter()
        .zip(other)
        .take_while(|(one, other)| one == other);
    shared.count()
}

/// Every place two values differ, by its path from the top.
///
/// Each is read a level at a time, and no further where both are written the
/// same, because a large snapshot takes gigabytes once it is read whole.
fn in_values(at: &str, bdi: &RawValue, other: &RawValue, found: &mut Found) {
    if bdi.get() == other.get() {
        return;
    }
    let differ = |bdi: Option<&RawValue>, other: Option<&RawValue>, at: &str| {
        format!("{at}: bdi: {}, it: {}", told(bdi), told(other))
    };
    match (bdi.get().as_bytes()[0], other.get().as_bytes()[0]) {
        (b'{', b'{') => {
            let [bdi, other]: [Fields; 2] = [bdi, other].map(read);
            for key in &other.repeated {
                found.push(|| format!("{at}.{key}: it writes this more than once"));
            }
            let [bdi, other] = [bdi.held, other.held];
            for (key, value) in &bdi {
                let at = format!("{at}.{key}");
                match other.get(key) {
                    Some(it) => in_values(&at, value, it, found),
                    None => found.push(|| differ(Some(value), None, &at)),
                }
            }
            for (key, value) in other.iter().filter(|(key, _)| !bdi.contains_key(*key)) {
                found.push(|| differ(None, Some(value), &format!("{at}.{key}")));
            }
        }
        (b'[', b'[') => {
            let [bdi, other]: [Vec<&RawValue>; 2] = [bdi, other].map(read);
            if bdi.len() != other.len() {
                let (long, it) = (bdi.len(), other.len());
                found.push(|| format!("{at}: bdi: {long} long, it: {it}"));
            }
            for (index, (value, it)) in bdi.iter().zip(other).enumerate() {
                in_values(&format!("{at}[{index}]"), value, it, found);
            }
        }
        (b'{' | b'[', _) | (_, b'{' | b'[') => found.push(|| differ(Some(bdi), Some(other), at)),
        _ => {
            let [value, it]: [Value; 2] = [bdi, other].map(read);
            if value != it {
                found.push(|| differ(Some(bdi), Some(other), at));
            }
        }
    }
}

/// An object's fields, and the keys it writes more than once, of which a reader
/// may take any.
struct Fields<'a> {
    held: BTreeMap<String, &'a RawValue>,
    repeated: Vec<String>,
}

impl<'de: 'a, 'a> Deserialize<'de> for Fields<'a> {
    fn deserialize<D: Deserializer<'de>>(object: D) -> Result<Self, D::Error> {
        struct EachField;

        impl<'de> Visitor<'de> for EachField {
            type Value = Fields<'de>;

            fn expecting(&self, wanted: &mut std::fmt::Formatter) -> std::fmt::Result {
                wanted.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Fields<'de>, A::Error> {
                let mut fields = Fields {
                    held: BTreeMap::new(),
                    repeated: Vec::new(),
                };
                while let Some((key, value)) = object.next_entry::<String, &RawValue>()? {
                    if fields.held.insert(key.clone(), value).is_some() {
                        fields.repeated.push(key);
                    }
                }
                Ok(fields)
            }
        }

        object.deserialize_map(EachField)
    }
}

fn read<'a, T: Deserialize<'a>>(value: &'a RawValue) -> T {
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
