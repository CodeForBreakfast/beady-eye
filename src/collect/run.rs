//! The boundary every subprocess crosses: what a child is told, what it
//! answers with, and why a run that gave nothing usable did not.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
#[cfg(target_os = "linux")]
use std::{
    ffi::CString,
    fs::File,
    os::fd::{FromRawFd, RawFd},
    os::unix::ffi::OsStrExt,
};

use regex_lite::Regex;

use crate::collect::environment::{CREDENTIAL_VAR, NEVER_INHERITED};
use crate::model::types::Unreadable;

/// The variables a child process is given on top of the environment `bdi`
/// itself runs in; a set value replaces whatever the parent holds.
///
/// A working directory does not carry a credential. A child inherits the
/// parent's environment whatever its cwd, so reading a second tracker means
/// changing this, not only the directory.
///
/// `environment::NEVER_INHERITED` is the exception to the inheritance: a
/// subprocess holds one of those only if this names it.
pub type Env = BTreeMap<String, String>;

/// Why a command did not yield usable output. Each kind wants a different
/// response from the caller, so they stay apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    /// The tracker refused the credential it was given.
    Auth,
    /// The tracker did not answer, or answered in a way we cannot place.
    Unavailable,
    /// What the command was asked about is not there: a pane, something on
    /// GitHub, or what a query of the tracker's store names.
    Gone,
    /// It is there, but too busy to answer; the same command may work later.
    Busy,
    /// Nothing is installed under that name for the command to run.
    NotInstalled,
    /// The run could not be started, and whether anything is installed under
    /// that name was not established: an unsearchable directory on `PATH`
    /// refuses the search and the spawn on the same permission, and a
    /// working directory that was never there explains the error on its own.
    /// It is the weaker of the two, and the one a caller that cannot tell
    /// falls to, so what it says of the machine stays true either way.
    Unstartable,
    /// Something was found under that name and the run could not be started:
    /// a symlink whose target has gone, no execute bit, a directory under
    /// the name. This is the one that earns the word installed.
    InstalledUnstartable,
    /// The command ran and returned something we cannot read.
    Parse,
    /// The tracker cannot run what it was asked at all, so asking it again
    /// answers the same.
    Unsupported,
    /// The program does not know a flag or subcommand on its command line
    /// and refused the whole of it before running: a bd older than the flag,
    /// or newer than it and without it.
    UnknownFlag,
    /// bd's events journal no longer holds the record a read started from.
    Pruned(Retained),
    /// GitHub refused gh for the rate limit of the login it runs as, so the
    /// same call answers only once the limit resets.
    RateLimited,
    /// The herdr app has no window open to show a terminal in.
    NoWindow,
    /// The herdr app's window is open, and no pane in it shows the terminal.
    NoPane,
}

/// The seqs a pruned events journal still holds, from `floor` to `head`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retained {
    pub floor: u64,
    pub head: u64,
}

/// A command that did not yield usable output, classified.
///
/// `detail` is written here and never copied from the command's own stderr:
/// bd names the database and the user it authenticated as when it fails, and
/// text that is never kept cannot leak into the output.
///
/// `ran` is the exception, and says which command failed. It holds the
/// command's own words where no phrase places the failure, and where the
/// tracker did not answer: a placed failure is acted on by its kind, the
/// reader of an unplaced one has nothing to act on but those words, and only
/// the words say which of the ways not to answer a tracker took. They are
/// kept with the tracker's password taken out, so the database and the user
/// can reach the person running `bdi` and the password cannot.
///
/// `unreadable` is the one thing a failure carries past its classification,
/// and only a `Parse` has it. Nothing was on stderr for it to have come from:
/// a command whose output would not parse is a command that succeeded, so
/// what is described is its stdout and `bdi`'s reading of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFailure {
    pub kind: FailureKind,
    pub program: String,
    pub detail: String,
    pub unreadable: Option<Box<Unreadable>>,
    pub ran: Option<Box<Ran>>,
}

/// The command a failure came from, with no password left in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    /// The arguments `bdi` gave the program, quoted as a shell would need
    /// them, on one line: `--readonly list --json --limit 0`.
    pub command: String,
    /// Why it failed, beyond the failure's kind. That is what the program
    /// wrote to stderr where no phrase places the failure or the tracker did
    /// not answer, and the operating system's error where the program was
    /// never started.
    pub why: Option<String>,
    /// The failure was placed as the tracker not answering, so `why` says
    /// how it did not answer rather than standing for a failure `bdi`
    /// cannot place.
    pub unanswered: bool,
    /// The server said it is at its cap, so a dial straight after is
    /// turned away the same.
    pub at_cap: bool,
}

/// What bd's client says when the server refuses the credential. Measured
/// against this repo's own tracker on 2026-08-30:
/// `Error 1045 (28000): Access denied for user '<user>'`. The server says
/// "access denied" under other codes to a credential it accepted, such as
/// 1044 for a database the user may not use, so the code alone places it.
const REFUSAL: &str = "error 1045";

/// What it says when the server is not there. Measured the same day:
/// `Dolt server unreachable at <host>: dial tcp: lookup <host>: no such host`.
/// A server at its cap also drops a connection it has just taken, and bd's
/// driver says `invalid connection` after `unexpected EOF`. Measured
/// 2026-11-28 against a server at its 200 connections. The rest are what bd
/// itself takes for a lost connection, in its `isConnectionError`, and what
/// Go says of a call that ran out of time.
const NO_ANSWER: [&str; 11] = [
    "unreachable",
    "dial tcp",
    "connection refused",
    "i/o timeout",
    "invalid connection",
    "bad connection",
    "connection reset",
    "lost connection",
    "broken pipe",
    "gone away",
    "deadline exceeded",
];

/// What a server at its cap says when it turns a connection away rather
/// than dropping it: `Error 1040 (08004): Too many connections`. A pooling
/// proxy in front of the server says the same once its queue has waited,
/// in the words its design fixes for it, unmeasured until the proxy exists.
/// bd's driver leaves the state out, as `Error 1040: Too many connections`,
/// where the server sent none, as a server refusing before its handshake may.
const AT_CAP: [&str; 2] = [
    "error 1040 (08004): too many connections",
    "error 1040: too many connections",
];

/// Whether `said`, lowercased, ends a line with the server's words for being
/// at its cap. bd ends its line with the server's error, and names the
/// database earlier in it, so a database named in the same words is not
/// taken for them.
fn says_at_cap(said: &str) -> bool {
    said.lines()
        .any(|line| AT_CAP.iter().any(|words| line.trim_end().ends_with(words)))
}

/// What bd says to a statement its store cannot run: `bd sql` against its
/// embedded Dolt, which has no server for the statement to reach. Measured
/// 2026-09-02 on bd 1.2.2: `Error: 'bd sql' is not yet supported in embedded
/// mode`, exit 1, nothing on stdout; the same words from 1.0.4, 1.1.0, 1.1.2
/// and, on 2026-09-23, 1.3.0.
const CANNOT_RUN: &str = "not yet supported";

/// What cobra, bd's command-line parser, says to a flag or subcommand it does
/// not have, before bd itself runs. Measured 2026-09-02 on bd 0.42.0 through
/// 1.0.3, none of which has `-C`: `Error: unknown shorthand flag: 'C' in -C`
/// then the usage text, exit 1, plain text with `--json` given. A long flag
/// gets `unknown flag: --readonly` and a subcommand `unknown command "sql"
/// for "bd"`. The prefix is cobra's own, and keeps the same words quoted
/// inside another failure from reading as this one.
const NOT_KNOWN: [&str; 3] = [
    "error: unknown flag",
    "error: unknown shorthand flag",
    "error: unknown command",
];

/// The one program whose refusal of its command line is a bd to replace. A
/// credential command or direnv says the same words to a flag it lacks, and
/// neither is answered by a newer bd.
const BD: &str = "bd";

/// The one program a rate limit is reported by.
const GH: &str = "gh";

/// What GitHub says for its primary rate limit, `API rate limit exceeded` or
/// `API rate limit already exceeded`, and for a secondary one, `You have
/// exceeded a secondary rate limit`. gh 2.102.0 prints the message inside
/// `GraphQL: …` or `HTTP 403: … (<url>)`, exit 1.
const RATE_LIMIT: &str = "rate limit";

/// What bd 1.3.0 says to `bd events tail --since <seq>` below what it still
/// holds, exit 1: `Error: events journal truncated: checkpoint 0 is below the
/// retained window [5..6]; records 1..4 were pruned`, plain text with
/// `--json` absent.
const TRUNCATED: &str = "events journal truncated";
const WINDOW: &str = "retained window [";

/// What `bd sql` says before the server's own error for a query it refused,
/// and how that error ends for a query naming a table, a column, a function
/// or a commit the store has not got. Measured 2026-12-22 on bd 1.3.4, exit
/// 1: `Error: query error: Error 1105 (HY000): target commit not found`.
const REFUSED_QUERY: &str = "query error:";
const NOT_IN_THE_STORE: [&str; 2] = ["not found", "could not be found"];

/// Whether `said`, lowercased, is a query refused for naming something the
/// store has not got. Only the server's error is read, because bd prints
/// warnings beside it.
fn says_not_in_the_store(said: &str) -> bool {
    said.lines()
        .filter_map(|line| line.split_once(REFUSED_QUERY))
        .any(|(_, error)| NOT_IN_THE_STORE.iter().any(|words| error.contains(words)))
}

fn retained(said: &str) -> Option<Retained> {
    let window = &said[said.find(WINDOW)? + WINDOW.len()..];
    let (floor, head) = window[..window.find(']')?].split_once("..")?;
    Some(Retained {
        floor: floor.parse().ok()?,
        head: head.parse().ok()?,
    })
}

/// What a search for the program found: something under that name, nothing
/// under it, or a directory that refused the search, which settles neither.
///
/// The third answer is the whole of what keeps this the same on both libcs.
/// A `PATH` entry nothing may search refuses the search and the `execve`
/// alike, on the one missing permission, and the libc chooses which of them
/// to report: glibc carries the `EACCES` across the whole search and answers
/// with it, where Darwin's answers `ENOENT` — the error a name nothing holds
/// gets — for the identical search. Both of its mechanisms do, measured
/// 2026-09-04 on Darwin 25.6.0 against glibc 2.42 with one C program:
/// `posix_spawnp` and `execvp` agree within each platform and disagree
/// across them, so this is the libc's answer rather than the call shape's.
/// What they agree on is the `EACCES` from the `lstat`, so the search says
/// what the spawn's error cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnderThatName {
    Something,
    Nothing,
    /// A directory the search had to look inside would not be searched, so
    /// nothing about an installation was established.
    Unestablished,
}

impl UnderThatName {
    /// One `PATH` entry's answer against everything the entries before it
    /// gave. Something found anywhere is the search's answer; short of that,
    /// one directory that refused it leaves the whole search unestablished,
    /// wherever on `PATH` that directory sits.
    fn or(self, next: Self) -> Self {
        match (self, next) {
            (Self::Something, _) | (_, Self::Something) => Self::Something,
            (Self::Unestablished, _) | (_, Self::Unestablished) => Self::Unestablished,
            (Self::Nothing, Self::Nothing) => Self::Nothing,
        }
    }
}

/// Whether anything is installed under that name for the child to have run,
/// asked the way the kernel asked: a name holding no separator is looked for
/// on `PATH`, and anything else is a path, resolved where the child would
/// have resolved it.
///
/// The `PATH` is the child's rather than this process's. `environment`
/// captures whatever entering a project's directory produces, `PATH`
/// included, and that overlay is what the child was given — so a `bd` direnv
/// supplies and `bdi`'s own shell does not is installed as far as this
/// question goes.
///
/// A relative name is resolved against the child's working directory for the
/// same reason, whether it is the program's or a `PATH` entry's. The child
/// searched its `PATH` after entering that directory, so a relative entry
/// there names somewhere `bdi`'s own directory says nothing about.
fn installed(program: &str, cwd: Option<&Path>, env: &Env) -> UnderThatName {
    paths_a_child_tries(program, env)
        .iter()
        .map(|tried| under_that_name(&as_a_child_reads(tried, cwd)))
        .fold(UnderThatName::Nothing, UnderThatName::or)
}

/// Every path a child given `env` tries for `program`, in the order it tries
/// them and spelled as it spells them, since a script is told the path it was
/// started by. A relative one is read from the child's own directory.
fn paths_a_child_tries(program: &str, env: &Env) -> Vec<PathBuf> {
    let named = Path::new(program);
    if program.contains(std::path::MAIN_SEPARATOR) {
        return vec![named.to_path_buf()];
    }
    env.get(PATH)
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os(PATH))
        .map(|path| {
            std::env::split_paths(&path)
                .map(|at| {
                    if at.as_os_str().is_empty() {
                        return named.to_path_buf();
                    }
                    let mut tried = at.into_os_string();
                    tried.push(std::path::MAIN_SEPARATOR_STR);
                    tried.push(named);
                    PathBuf::from(tried)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn as_a_child_reads(tried: &Path, cwd: Option<&Path>) -> PathBuf {
    cwd.map_or_else(|| tried.to_path_buf(), |directory| directory.join(tried))
}

/// The path of the first file of that name a child would come to, where that
/// path is absolute. One found by a relative path is left for the child to
/// find, and so is everything from the first path only the child can follow.
fn found_for_a_child(program: &str, cwd: Option<&Path>, env: &Env) -> Option<PathBuf> {
    for tried in paths_a_child_tries(program, env) {
        match held_there(&as_a_child_reads(&tried, cwd)) {
            Ok(held) if held.is_file() => return tried.is_absolute().then_some(tried),
            Ok(_) => {}
            Err(e) if passed_over(e.kind()) => {}
            Err(_) => return None,
        }
    }
    None
}

/// What `path` leads to. A path through a link that `/proc` keeps for each
/// process, such as `/proc/self/cwd`, is refused, since it leads a child
/// somewhere else. A kernel older than `openat2` refuses every path.
#[cfg(target_os = "linux")]
fn held_there(path: &Path) -> std::io::Result<std::fs::Metadata> {
    let named = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: an all-zero `open_how` is a valid one.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_MAGICLINKS;
    // SAFETY: `named` is a C string and `how` a whole `open_how`, and both
    // outlive the call, which writes to neither.
    let opened = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
            named.as_ptr(),
            &raw const how,
            size_of::<libc::open_how>(),
        )
    };
    let Ok(opened @ 0..) = RawFd::try_from(opened) else {
        return Err(std::io::Error::last_os_error());
    };
    // SAFETY: the call has just opened it, and nothing else holds it.
    unsafe { File::from_raw_fd(opened) }.metadata()
}

#[cfg(not(target_os = "linux"))]
fn held_there(path: &Path) -> std::io::Result<std::fs::Metadata> {
    std::fs::metadata(path)
}

/// Whether a child searching its `PATH` goes on to the next entry after this.
fn passed_over(refusal: ErrorKind) -> bool {
    matches!(
        refusal,
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::PermissionDenied
    )
}

/// Whether the machine holds a program of that name, asked before anything is
/// run, from where the child that would run it is going to look.
///
/// The two callers of the search ask it for opposite reasons and want
/// opposite answers to its third one. `RunFailure` asks after a spawn already
/// failed, so it wants the weakest claim that stays true — a directory that
/// refused the search leaves the machine unestablished and the failure says
/// so. This asks *before*, to decide whether to run anything at all, and a
/// search that established nothing is no ground to act on: only something
/// actually found is a yes.
///
/// `cwd` is the working directory that spawn would be given, and passing it
/// is what keeps the two agreeing: POSIX makes an empty `PATH` entry the
/// working directory, so a search made from somewhere else answers about a
/// program the child would not have found, or misses one it would. A decision
/// to run something has to be taken about the run that would actually happen.
///
/// The `PATH` is `bdi`'s own, because the question is asked to decide what a
/// child would be and a project's environment is the thing not captured yet.
pub fn found_on_path(program: &str, cwd: Option<&Path>) -> bool {
    installed(program, cwd, &Env::new()) == UnderThatName::Something
}

/// What the filesystem holds there, which is a different question from
/// whether it resolves, and a different one again from whether we were
/// allowed to ask.
///
/// A symlink whose target has gone — a profile collected out from under it,
/// a build deleted — is something installed and broken, and it is the state
/// this whole distinction is drawn for. `Path::exists` follows the link and
/// so answers `false` for one, which is the answer reserved for a name
/// nothing holds. `symlink_metadata` is the `lstat` that stops at the entry.
///
/// That `lstat` wants the same search permission on the directory `execve`
/// was refused, so a refusal is not an absence and is kept apart from one.
/// Nor is any other error it can fail with: a name too long to exist, a link
/// that loops, a process out of file descriptors. Only the two the kernel
/// gives for *no entry here* answer the question — nothing under that name,
/// and nothing under a `PATH` entry that is not a directory to hold it. The
/// rest are the search failing rather than succeeding at nothing, and they
/// are the same two the child kept searching past.
fn under_that_name(path: &Path) -> UnderThatName {
    match std::fs::symlink_metadata(path) {
        Ok(_) => UnderThatName::Something,
        Err(absent)
            if absent.kind() == std::io::ErrorKind::NotFound
                || absent.kind() == std::io::ErrorKind::NotADirectory =>
        {
            UnderThatName::Nothing
        }
        Err(_) => UnderThatName::Unestablished,
    }
}

/// Whether the child could have entered the working directory it was given.
///
/// A directory that is not there, and one that will not be searched, each
/// refused the child on its own account, and a `PATH` it never searched from
/// there is no evidence about the machine. `lstat` through the directory
/// wants the search permission `chdir` wanted, and fails where the directory
/// is missing or is not one, so the single call settles all three. Where no
/// directory was given the child stayed where `bdi` is, which it plainly
/// entered.
///
/// An empty path is not that case and is asked separately, because joining
/// `.` onto it gives `.` — bdi's own directory, which answers that the child
/// entered somewhere it was never sent. `chdir` refuses an empty path
/// outright: measured through `Command` on 2026-09-04, `current_dir("")`
/// answers `ENOENT`. It is the opposite of the rule for a `PATH` entry,
/// where POSIX makes the empty one mean the working directory.
fn the_child_entered(cwd: Option<&Path>) -> bool {
    cwd.is_none_or(|directory| {
        !directory.as_os_str().is_empty()
            && under_that_name(&directory.join(std::path::Component::CurDir))
                == UnderThatName::Something
    })
}

/// Whether bdi's own call carries a fault of its own to report, which is a
/// different question from anything the machine answered.
///
/// Each member is about bdi's own side of the call. None is a list of the
/// errors a `PATH` search can come back with: that list belongs to the
/// platform, it is unspecified, and it was measured answering three
/// different ways across two libcs.
///
/// `std` refuses a `Command` carrying a NUL byte — in the program, an
/// argument, an environment key or value, or the working directory — before
/// it reaches the kernel, so the refusal has no errno at all. That is
/// structural rather than enumerated, and holds for members of the family
/// nobody has thought of yet. Measured through `Command` on glibc 2.42 on
/// 2026-09-04: every NUL case answers `raw_os_error() == None`, and every
/// other refusal measured carries a number.
///
/// A working directory the child could not enter refused it after the fork
/// and before the `execve`, and no errno separates that from a search. A
/// directory that is gone answers `ENOENT`, as an absent program does; one
/// that is a file answers `ENOTDIR`, as a file-shaped `PATH` entry does on
/// glibc; one nothing may enter answers `EACCES`, as a program without its
/// execute bit does. Measured in the same run. `lstat` tells those apart and
/// the error cannot.
///
/// `EMFILE` and `ENFILE` are the one place the errno is read, because POSIX
/// gives them one meaning everywhere: the process, or the system, has no
/// descriptor left. That is bdi's own limit, met making the pipes before bd
/// could run, and never a verdict on the program it was starting.
fn ours_to_report(cause: &std::io::Error, cwd: Option<&Path>) -> bool {
    match cause.raw_os_error() {
        None => true,
        Some(libc::EMFILE | libc::ENFILE) => true,
        Some(_) => !the_child_entered(cwd),
    }
}

/// Where a child looks for a program it was named without a path.
pub const PATH: &str = "PATH";

/// What herdr says when the pane a command names is not there, and when a
/// pane is in the alternate screen and working so its history cannot be
/// scrolled. Measured against herdr 0.8.2 on 2026-08-30. One phrase each,
/// where bd takes several: herdr answers with a machine-readable code and bd
/// with prose.
const NO_SUCH_PANE: &str = "agent_not_found";
const PANE_BUSY: &str = "agent_not_idle";

/// The herdr app's own command line, which drives its window.
pub(crate) const HERDR_APP: &str = "herdr-app";

/// What `herdr-app` says on stderr where no window answers its socket, and
/// what the window answers on stdout for a terminal no pane shows. Measured
/// against herdr-app 0.1.18 on 2026-12-22.
const NO_WINDOW: &str = "no herdr window";
const NO_PANE: &str = "no such pane";

/// What gh says when GitHub has no repository or pull request by the name
/// asked. Measured against gh 2.102.0 on `gh api graphql`: `gh: Could not
/// resolve to a PullRequest with the number of <n>.` and `gh: Could not
/// resolve to a Repository with the name '<repo>'.`
const NOT_ON_GITHUB: &str = "could not resolve to a";

impl RunFailure {
    pub fn not_installed(program: &str, cause: impl fmt::Display) -> Self {
        Self {
            kind: FailureKind::NotInstalled,
            program: program.to_string(),
            detail: format!("{program} is not installed: {cause}"),
            unreadable: None,
            ran: None,
        }
    }

    pub fn pruned(retained: Retained) -> Self {
        Self {
            kind: FailureKind::Pruned(retained),
            program: BD.to_string(),
            detail: format!("{BD} has pruned its events journal past where bdi read to"),
            unreadable: None,
            ran: None,
        }
    }

    pub fn unstartable(program: &str, cause: impl fmt::Display) -> Self {
        Self::could_not_be_started(FailureKind::Unstartable, program, cause)
    }

    /// The detail is the same sentence for both: it reports the kernel's
    /// refusal, which is all either kind knows, and the claim the two are
    /// told apart by is made in the phrase rather than here.
    fn could_not_be_started(kind: FailureKind, program: &str, cause: impl fmt::Display) -> Self {
        Self {
            kind,
            program: program.to_string(),
            detail: format!("{program} could not be started: {cause}"),
            unreadable: None,
            ran: None,
        }
    }

    /// Which of the three a refused spawn was.
    ///
    /// Both of the answers that say something about the machine have to be
    /// earned, and the same probe earns them. `NotInstalled` is the one that
    /// costs the reader their notice; `InstalledUnstartable` is the one that
    /// sends them looking for a program to repair. Neither may be defaulted
    /// to, and what is left when neither is earned is `Unstartable`, which
    /// claims nothing beyond the refusal itself.
    ///
    /// The spawn's error earns none of them, and which failure it was is not
    /// read here at all.
    /// `ENOENT` is what the kernel answers to a working directory that is
    /// not there, and to a program whose own interpreter or loader is
    /// missing, as readily as to a name nothing holds — it reports the
    /// interpreter's absence as the program's. `EACCES` is what it answers
    /// for a whole family: an unsearchable directory on `PATH`, which one
    /// entry produces on a machine that has no such program anywhere,
    /// alongside a program that is plainly there without its execute bit.
    /// And which of those two a refused search comes back as is the libc's
    /// to choose — glibc `EACCES`, Darwin `ENOENT` — so an answer read off
    /// the error is an answer that inverts between platforms.
    ///
    /// The search is asked instead, on every refusal. It tells apart what
    /// the error conflates, its own refusal included: `lstat` wants the
    /// search permission `execve` wanted, so a directory nothing may search
    /// stops the search where it stopped the spawn — and that is reported as
    /// the third answer rather than as an absence, which is the case where
    /// nothing is established and so nothing is claimed.
    ///
    /// The working directory is asked the same way and for the same reason.
    /// One the child could not enter refused the spawn on its own account,
    /// so nothing a search made from anywhere else is evidence about the
    /// machine.
    ///
    /// The question the error is asked is not whether the child got far
    /// enough to search — nothing in the answer can say, and every predicate
    /// built to ask it is a list of that platform's errors under another
    /// name. It is whether anything is wrong on bdi's own side that the
    /// reader has to be told about. `NotInstalled` is the only verdict that
    /// reports nothing, so it is the only one that has to be earned.
    ///
    /// What that leaves is a refusal carrying an errno that could have come
    /// from the search or from a fork the system would not give, which
    /// nothing here can separate. It is answered from the probe, so a
    /// machine holding no `bd` is told so rather than told that a `bd` it
    /// does not have would not start. The cost is named in
    /// `a_refusal_nothing_can_place_is_answered_by_the_search_that_completed`.
    ///
    /// Each keeps the command line `args` and the system's error, with no
    /// password left in either.
    fn could_not_start(
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
        cause: &std::io::Error,
    ) -> Self {
        let failure = match installed(program, cwd, env) {
            _ if ours_to_report(cause, cwd) => Self::unstartable(program, cause),
            UnderThatName::Something => {
                Self::could_not_be_started(FailureKind::InstalledUnstartable, program, cause)
            }
            UnderThatName::Nothing => Self::not_installed(program, cause),
            UnderThatName::Unestablished => Self::unstartable(program, cause),
        };
        failure.ran_as(args, env, Some(&cause.to_string()))
    }

    /// `program` asked to be left running of a runner that starts nothing.
    fn nothing_left_running(program: &str, args: &[&str]) -> Self {
        let nothing = std::io::Error::from(ErrorKind::Unsupported);
        Self::could_not_start(program, args, None, &Env::new(), &nothing)
    }

    /// This failure, naming the command line `args` it came from and why it
    /// failed, with no password left in either.
    fn ran_as(self, args: &[&str], env: &Env, why: Option<&str>) -> Self {
        Self {
            ran: Some(Box::new(Ran {
                command: the_command(args, env),
                why: why.map(|why| cut_short(&printable(&without_password(why, env)))),
                unanswered: false,
                at_cap: false,
            })),
            ..self
        }
    }

    /// This failure, marked as the tracker not answering.
    fn unanswered(mut self) -> Self {
        if let Some(ran) = self.ran.as_mut() {
            ran.unanswered = true;
        }
        self
    }

    /// Whether the tracker did not answer, as opposed to answering in a way
    /// `bdi` cannot place.
    pub fn went_unanswered(&self) -> bool {
        self.ran.as_ref().is_some_and(|ran| ran.unanswered)
    }

    /// The read is left blank here and named by `reading`, because the two
    /// places a parse failure arises know different halves of it. A caller
    /// deserialising an answer it asked for knows both; the runner decoding
    /// that answer's bytes was handed a command line rather than the question
    /// that composed it, and cannot tell which of its arguments was the
    /// subcommand.
    pub fn parse(program: &str, cause: impl fmt::Display) -> Self {
        Self {
            kind: FailureKind::Parse,
            program: program.to_string(),
            detail: format!("{program} returned output bdi cannot read: {cause}"),
            unreadable: Some(Box::new(Unreadable {
                read: String::new(),
                cause: cause.to_string(),
            })),
            ran: None,
        }
    }

    /// Name the read this failure came from. A no-op on every kind but
    /// `Parse`: nothing else carries anything for it to name.
    pub fn reading(mut self, read: &str) -> Self {
        if let Some(unreadable) = self.unreadable.as_mut() {
            unreadable.read = read.to_string();
        }
        self
    }

    /// Classify a non-zero exit from what the command wrote to stderr, then
    /// drop that text.
    pub(crate) fn from_exit(program: &str, code: Option<i32>, stderr: &str) -> Self {
        Self::placed(program, stderr).unwrap_or_else(|| Self::unplaced(program, code))
    }

    /// As [`from_exit`](Self::from_exit), but the failure keeps the command
    /// line `args`, and one no phrase places or placed as the tracker not
    /// answering keeps what the command said, each with no password left in
    /// it.
    fn exited(program: &str, args: &[&str], env: &Env, code: Option<i32>, stderr: &str) -> Self {
        match Self::placed(program, stderr) {
            Some(placed) if placed.kind == FailureKind::Unavailable => {
                let mut failure = placed.ran_as(args, env, Some(stderr)).unanswered();
                if let Some(ran) = failure.ran.as_mut() {
                    ran.at_cap = says_at_cap(&stderr.to_lowercase());
                }
                failure
            }
            Some(placed) if program == BD && placed.kind == FailureKind::Gone => {
                placed.ran_as(args, env, Some(stderr))
            }
            Some(placed) => placed.ran_as(args, env, None),
            None if stderr.trim().is_empty() => {
                Self::unplaced(program, code).ran_as(args, env, Some(&said_nothing(code)))
            }
            None => Self::unplaced(program, code).ran_as(args, env, Some(stderr)),
        }
    }

    /// A run of `args` stopped at its deadline, `within`, while still
    /// running: the tracker did not answer in time.
    pub(crate) fn did_not_finish(
        program: &str,
        args: &[&str],
        env: &Env,
        within: Duration,
    ) -> Self {
        Self {
            kind: FailureKind::Unavailable,
            program: program.to_string(),
            detail: format!("{program} did not finish within {within:?}"),
            unreadable: None,
            ran: None,
        }
        .ran_as(
            args,
            env,
            Some(&format!("{program} was stopped after {within:?}")),
        )
        .unanswered()
    }

    fn unplaced(program: &str, code: Option<i32>) -> Self {
        let detail = match code {
            Some(code) => format!("{program} exited {code} for a reason bdi cannot place"),
            None => format!("{program} was killed by a signal"),
        };
        Self {
            kind: FailureKind::Unavailable,
            program: program.to_string(),
            detail,
            unreadable: None,
            ran: None,
        }
    }

    /// The failure a phrase on stderr places, where one does. The tracker not
    /// answering is the one it places as `Unavailable`.
    fn placed(program: &str, stderr: &str) -> Option<Self> {
        let said = stderr.to_lowercase();
        let (kind, detail) = if program == HERDR_APP && said.contains(NO_WINDOW) {
            (
                FailureKind::NoWindow,
                format!("{program} found no window open"),
            )
        } else if program == HERDR_APP && said.contains(NO_PANE) {
            (
                FailureKind::NoPane,
                format!("{program} has no pane showing that terminal"),
            )
        } else if said.contains(REFUSAL) {
            (
                FailureKind::Auth,
                format!("{program} was refused the tracker's credential"),
            )
        } else if NO_ANSWER.iter().any(|phrase| said.contains(phrase)) || says_at_cap(&said) {
            (
                FailureKind::Unavailable,
                format!("{program} could not reach the tracker"),
            )
        } else if said.contains(CANNOT_RUN) {
            (
                FailureKind::Unsupported,
                format!("{program} cannot run that against this tracker"),
            )
        } else if program == BD && NOT_KNOWN.iter().any(|phrase| said.contains(phrase)) {
            (
                FailureKind::UnknownFlag,
                format!("{program} does not know a flag bdi uses"),
            )
        } else if let Some(window) = (program == BD && said.contains(TRUNCATED))
            .then(|| retained(&said))
            .flatten()
        {
            return Some(Self::pruned(window));
        } else if program == BD && says_not_in_the_store(&said) {
            (
                FailureKind::Gone,
                format!("{program} was asked for something the tracker's store does not hold"),
            )
        } else if program == GH && said.contains(NOT_ON_GITHUB) {
            (
                FailureKind::Gone,
                format!("{program} found no such repository, pull request or issue on GitHub"),
            )
        } else if program == GH && said.contains(RATE_LIMIT) {
            (
                FailureKind::RateLimited,
                format!("{program} was refused for GitHub's rate limit"),
            )
        } else if said.contains(NO_SUCH_PANE) {
            (
                FailureKind::Gone,
                format!("{program} no longer has that pane"),
            )
        } else if said.contains(PANE_BUSY) {
            (
                FailureKind::Busy,
                format!("{program} cannot read that pane while it is busy"),
            )
        } else {
            return None;
        };

        Some(Self {
            kind,
            program: program.to_string(),
            detail,
            unreadable: None,
            ran: None,
        })
    }
}

/// The most of what a command said that an unplaced failure keeps, in
/// characters. A bd error is a line or two, and past this it is usage text
/// or a trace, whose start says enough to go and look.
const SAID_AT_MOST: usize = 1000;

fn cut_short(said: &str) -> String {
    match said.char_indices().nth(SAID_AT_MOST) {
        Some((cut, _)) => format!("{}…", &said[..cut]),
        None => said.to_string(),
    }
}

/// `said` with each control character but a line break written as its
/// escape, so it cannot move the terminal or the log it is shown in. The
/// characters that break a line or turn text round without being control
/// characters are escaped too, so what a reader sees is what bd wrote, in
/// the order it wrote it.
fn printable(said: &str) -> String {
    let mut out = String::with_capacity(said.len());
    for glyph in said.chars() {
        if glyph != '\n' && moves_the_text(glyph) {
            out.extend(glyph.escape_default());
        } else {
            out.push(glyph);
        }
    }
    out
}

/// Whether `glyph` breaks a line, moves a terminal or turns text round.
fn moves_the_text(glyph: char) -> bool {
    glyph.is_control()
        || matches!(
            glyph,
            '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// The command line `args` as a failure keeps it: with the handed password
/// taken out of each argument, and quoted as a shell needs it.
fn the_command(args: &[&str], env: &Env) -> String {
    let args: Vec<String> = args
        .iter()
        .map(|arg| without_the_handed_password(arg, env))
        .collect();
    spelled(&args)
}

/// `args` as a shell needs them typed, so the command runs again when pasted
/// after the program's name. It is one line, and moves no terminal it is
/// shown in, because an argument holding a character that would is written
/// with that character's escape, inside the `$'…'` quotes bash and zsh read
/// escapes in.
fn spelled(args: &[String]) -> String {
    let plain = |arg: &str| {
        !arg.is_empty()
            && arg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-./=:,@%+".contains(c))
    };
    args.iter()
        .map(|arg| {
            if plain(arg) {
                arg.clone()
            } else if arg.chars().any(moves_the_text) {
                with_escapes(arg)
            } else {
                format!("'{}'", arg.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `arg` in `$'…'` quotes, with each character that moves the text written
/// as the escape of each byte it is made of, which reads back the same
/// whatever the shell's locale.
fn with_escapes(arg: &str) -> String {
    let mut out = String::from("$'");
    for glyph in arg.chars() {
        match glyph {
            '\\' => out.push_str(r"\\"),
            '\'' => out.push_str(r"\'"),
            '\n' => out.push_str(r"\n"),
            '\t' => out.push_str(r"\t"),
            '\r' => out.push_str(r"\r"),
            glyph if moves_the_text(glyph) => {
                for byte in glyph.to_string().bytes() {
                    out.push_str(&format!(r"\x{byte:02x}"));
                }
            }
            glyph => out.push(glyph),
        }
    }
    out.push('\'');
    out
}

/// What stands in for what a command said where it said nothing: how it
/// ended, which is all there is to go on.
fn said_nothing(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("<nothing, and exited {code}>"),
        None => "<nothing, and was killed by a signal>".to_string(),
    }
}

/// What stands in for the password the child was handed.
const TAKEN_OUT: &str = "<redacted>";

/// What stands in for everything a command said that may hold a password
/// `bdi` cannot see.
const WITHHELD: &str = "<withheld, because it may hold a password>";

/// `text` with the password the child was handed taken out, wherever it
/// appears.
fn without_the_handed_password(text: &str, env: &Env) -> String {
    match env.get(CREDENTIAL_VAR) {
        Some(password) if !password.is_empty() => text.replace(password.as_str(), TAKEN_OUT),
        _ => text.to_string(),
    }
}

/// `said`, trimmed, with no password left in it.
///
/// The password the child was handed is taken out wherever it appears,
/// before anything trims it. bd can also find one `bdi` never sees, in its
/// credentials file, and nothing can say where such a password ends once it
/// is quoted, escaped, holds a space or runs over a line. So where `said`
/// names a password anywhere, or holds an `@` as a connection string's
/// `user:secret@` does, all of it is withheld. That costs the reader bd's
/// words and never the password, and the command line is still kept.
///
/// The tests read `said` as bd wrote it, because the handed password can
/// itself be a word that names one. The `@` in MySQL's `'user'@'host'` is
/// passed over, because it names an account and holds no password.
///
/// bd can write the handed password with some of its characters encoded,
/// which taking it out as handed would not find, so words that may hold it
/// encoded are withheld too.
fn without_password(said: &str, env: &Env) -> String {
    static NAMES_A_PASSWORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)passw|pwd").expect("the pattern compiles"));
    static AN_ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(^|\s)'[A-Za-z0-9_.$-]+'@'[A-Za-z0-9_.%:-]+'($|[\s,.;)])")
            .expect("the pattern compiles")
    });
    let kept = without_the_handed_password(said, env);
    let may_hold_it_encoded = env
        .get(CREDENTIAL_VAR)
        .is_some_and(|password| may_hold_encoded(&kept, password));
    if NAMES_A_PASSWORD.is_match(said)
        || AN_ACCOUNT.replace_all(said, "${1}${2}").contains('@')
        || may_hold_it_encoded
    {
        WITHHELD.to_string()
    } else {
        kept.trim().to_string()
    }
}

/// Whether `said` may hold `password` with some of its characters encoded,
/// as a quoted string, JSON, SQL, a URL or HTML would write them. Each of
/// those keeps the password's runs of ASCII letters and digits as they
/// stand, so `said` may hold it where it holds a long run, and a password
/// with no long run cannot be told from what is around it.
fn may_hold_encoded(said: &str, password: &str) -> bool {
    const LONG_RUN: usize = 4;
    if password.chars().all(|glyph| glyph.is_ascii_alphanumeric()) {
        return false;
    }
    let mut runs = password
        .split(|glyph: char| !glyph.is_ascii_alphanumeric())
        .filter(|run| run.len() >= LONG_RUN)
        .peekable();
    runs.peek().is_none() || runs.any(|run| said.contains(run))
}

impl fmt::Display for RunFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for RunFailure {}

/// Runs one command and hands back its stdout. A trait so every call site is
/// testable without spawning anything.
///
/// `Sync` because a collection reads its projects' trackers together, each
/// on a thread of its own, through the one runner it was given.
pub trait Runner: Sync {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
    ) -> Result<String, RunFailure>;

    /// As [`run`](Runner::run), but a command that fails hands back what it
    /// wrote to stdout beside the failure. gh prints GitHub's whole answer
    /// before it exits 1 for the errors in it, and some of that answer may be
    /// worth reading.
    fn run_keeping_stdout(
        &self,
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
    ) -> Result<String, Box<Printed>> {
        self.run(program, args, cwd, env).map_err(Printed::nothing)
    }

    /// As [`run`](Runner::run), but a program still running `within` of
    /// starting is stopped, and the run fails as the tracker not answering.
    ///
    /// A runner that starts nothing has nothing to stop, which is what the
    /// default is for.
    fn run_within(
        &self,
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
        _within: Duration,
    ) -> Result<String, RunFailure> {
        self.run(program, args, cwd, env)
    }

    /// As [`run`](Runner::run) with nothing laid over the environment, and
    /// `input` written to the program's stdin, which is then closed.
    ///
    /// A runner that answers by command line alone has nothing to do with the
    /// input, which is what the default is for.
    fn run_feeding(
        &self,
        program: &str,
        args: &[&str],
        _input: &str,
    ) -> Result<String, RunFailure> {
        self.run(program, args, None, &Env::new())
    }

    /// Start a command and leave it running for what it goes on printing.
    ///
    /// A runner that starts nothing has nothing to leave, which is what the
    /// default is for.
    fn leave_running(&self, program: &str, args: &[&str]) -> Result<LeftRunning, RunFailure> {
        Err(RunFailure::nothing_left_running(program, args))
    }

    /// As [`leave_running`](Runner::leave_running), with the command's stdin
    /// left open, for a command that answers what it is told.
    ///
    /// A runner that starts nothing has nothing to leave, which is what the
    /// default is for.
    fn leave_answering(&self, program: &str, args: &[&str]) -> Result<LeftRunning, RunFailure> {
        Err(RunFailure::nothing_left_running(program, args))
    }
}

/// A command left running, which is stopped when this is dropped.
pub struct LeftRunning {
    /// What it prints, taken by whoever reads it. Ends when the command does.
    pub prints: Option<Box<dyn BufRead + Send>>,
    /// Its stdin, taken by whoever writes to it. None where it was given none.
    pub hears: Option<Box<dyn Write + Send>>,
    _stopped_when_dropped: Box<dyn Send>,
}

impl LeftRunning {
    /// Something printing `prints`, and stopped by dropping `stops`.
    pub fn printing(prints: impl BufRead + Send + 'static, stops: impl Send + 'static) -> Self {
        Self {
            prints: Some(Box::new(prints)),
            hears: None,
            _stopped_when_dropped: Box::new(stops),
        }
    }

    /// The same, told whatever is written to `hears`.
    pub fn hearing(self, hears: impl Write + Send + 'static) -> Self {
        Self {
            hears: Some(Box::new(hears)),
            ..self
        }
    }
}

/// A child killed when this is dropped, and reaped on a thread of its own:
/// whoever drops it may be the thread that answers the keyboard.
struct Stopped(Option<Child>);

impl Drop for Stopped {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = std::thread::Builder::new().spawn(move || child.wait());
        }
    }
}

/// A command that failed, and what it wrote to stdout first: empty where it
/// wrote nothing or never started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printed {
    pub failure: RunFailure,
    pub stdout: String,
}

impl Printed {
    fn nothing(failure: RunFailure) -> Box<Self> {
        Box::new(Self {
            failure,
            stdout: String::new(),
        })
    }
}

/// Both answers, with `second` asked on a thread of its own while `first`
/// is asked on this one, so two round trips that need nothing from each
/// other cost the slower of them rather than the two together. A call that
/// panics is resumed here, as it would have been had they been made in turn.
pub fn together<A, B>(first: impl FnOnce() -> A, second: impl FnOnce() -> B + Send) -> (A, B)
where
    B: Send,
{
    std::thread::scope(|asking| {
        let second = asking.spawn(second);
        let first = first();
        let second = second
            .join()
            .unwrap_or_else(|panicked| std::panic::resume_unwind(panicked));
        (first, second)
    })
}

pub struct RealRunner;

impl Runner for RealRunner {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
    ) -> Result<String, RunFailure> {
        self.run_keeping_stdout(program, args, cwd, env)
            .map_err(|printed| printed.failure)
    }

    fn run_keeping_stdout(
        &self,
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
    ) -> Result<String, Box<Printed>> {
        let out = start(program, args, cwd, env, with_its_output_kept)
            .and_then(Child::wait_with_output)
            .map_err(|e| {
                Printed::nothing(RunFailure::could_not_start(program, args, cwd, env, &e))
            })?;
        answered(program, args, env, out)
    }

    fn run_within(
        &self,
        program: &str,
        args: &[&str],
        cwd: Option<&Path>,
        env: &Env,
        within: Duration,
    ) -> Result<String, RunFailure> {
        let started = Instant::now();
        let mut child = start(program, args, cwd, env, with_its_output_kept)
            .map_err(|e| RunFailure::could_not_start(program, args, cwd, env, &e))?;
        let (mut stdout, mut stderr) = match (
            Unread::of(child.stdout.take()),
            Unread::of(child.stderr.take()),
        ) {
            (Ok(stdout), Ok(stderr)) => (stdout, stderr),
            (Err(e), _) | (_, Err(e)) => {
                let _ = child.kill();
                std::thread::spawn(move || child.wait());
                return Err(RunFailure::could_not_start(program, args, cwd, env, &e));
            }
        };
        let mut poll = FIRST_POLL;
        // The child is reaped only once its output has closed or it has been
        // killed. Until then its id names it and no other process, however
        // long ago it exited, so the kill is safe. A killed child is reaped
        // on a thread of its own, because one stuck in uninterruptible I/O
        // dies only once that I/O returns, and the call ends at its deadline
        // regardless. A helper it started that still holds its output is left
        // running, but nothing reads that output once the call has ended.
        let status = loop {
            stdout.read_what_is_there();
            stderr.read_what_is_there();
            let waited = if stdout.closed() && stderr.closed() {
                child.try_wait()
            } else {
                Ok(None)
            };
            let left = within.saturating_sub(started.elapsed());
            match waited {
                Ok(Some(status)) => break status,
                Ok(None) if !left.is_zero() => {
                    until_either_speaks(&stdout, &stderr, poll.min(left));
                    poll = (poll * 2).min(LONGEST_POLL);
                }
                waited => {
                    let _ = child.kill();
                    std::thread::spawn(move || child.wait());
                    return Err(match waited {
                        Err(e) => RunFailure::could_not_start(program, args, cwd, env, &e),
                        _ => RunFailure::did_not_finish(program, args, env, within),
                    });
                }
            }
        };
        let out = Output {
            status,
            stdout: stdout.said,
            stderr: stderr.said,
        };
        answered(program, args, env, out).map_err(|printed| printed.failure)
    }

    fn run_feeding(&self, program: &str, args: &[&str], input: &str) -> Result<String, RunFailure> {
        let env = Env::new();
        let mut child = start(program, args, None, &env, |cmd| {
            with_its_output_kept(cmd).stdin(Stdio::piped())
        })
        .map_err(|e| RunFailure::could_not_start(program, args, None, &env, &e))?;
        // A program that exits without reading its input refuses the write.
        // What it answered is still what says how the run went.
        let _ = child
            .stdin
            .take()
            .expect("stdin was piped")
            .write_all(input.as_bytes());
        let out = child
            .wait_with_output()
            .map_err(|e| RunFailure::could_not_start(program, args, None, &env, &e))?;
        answered(program, args, &env, out).map_err(|printed| printed.failure)
    }

    fn leave_running(&self, program: &str, args: &[&str]) -> Result<LeftRunning, RunFailure> {
        left_running(program, args, Stdio::null)
    }

    fn leave_answering(&self, program: &str, args: &[&str]) -> Result<LeftRunning, RunFailure> {
        left_running(program, args, Stdio::piped)
    }
}

/// `program` started and left running, with `stdin` for its stdin.
fn left_running(
    program: &str,
    args: &[&str],
    stdin: fn() -> Stdio,
) -> Result<LeftRunning, RunFailure> {
    let env = Env::new();
    let mut child = start(program, args, None, &env, |cmd| {
        with_its_output_kept(cmd)
            .stdin(stdin())
            .stderr(Stdio::null())
    })
    .map_err(|e| RunFailure::could_not_start(program, args, None, &env, &e))?;
    let prints = child.stdout.take().expect("stdout was piped");
    let hears = child.stdin.take();
    let running = LeftRunning::printing(BufReader::new(prints), Stopped(Some(child)));
    Ok(match hears {
        Some(hears) => running.hearing(hears),
        None => running,
    })
}

/// What a finished run of `program` with `args` and `env` hands back: its
/// stdout where it succeeded, and why it did not where it failed, beside
/// whatever it printed first.
fn answered(program: &str, args: &[&str], env: &Env, out: Output) -> Result<String, Box<Printed>> {
    if !out.status.success() {
        let mut said = String::from_utf8_lossy(&out.stderr).into_owned();
        if let Some(error) = [BD, HERDR_APP]
            .contains(&program)
            .then(|| error_on_stdout(&out.stdout))
            .flatten()
        {
            said.push_str(&error);
        }
        return Err(Box::new(Printed {
            failure: RunFailure::exited(program, args, env, out.status.code(), &said),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        }));
    }
    String::from_utf8(out.stdout).map_err(|e| Printed::nothing(RunFailure::parse(program, e)))
}

/// The error printed as an object on stdout, and not on stderr: bd's where a
/// query run with `--json` fails, and the herdr app's window's for a command
/// it refused.
fn error_on_stdout(stdout: &[u8]) -> Option<String> {
    let printed: serde_json::Value = serde_json::from_slice(stdout).ok()?;
    printed["error"].as_str().map(str::to_string)
}

/// Runs one command and hands back all it printed, stderr included, for the
/// one caller whose reader is owed the command's own words: a write the
/// person made, refused.
pub fn captured(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &Env,
) -> Result<Output, RunFailure> {
    start(program, args, cwd, env, with_its_output_kept)
        .and_then(Child::wait_with_output)
        .map_err(|e| RunFailure::could_not_start(program, args, cwd, env, &e))
}

/// Runs one command on `bdi`'s own stdin, stdout and stderr, and hands back
/// how it exited.
pub fn handed_over(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &Env,
) -> Result<ExitStatus, RunFailure> {
    start(program, args, cwd, env, |cmd| cmd)
        .and_then(|mut child| child.wait())
        .map_err(|e| RunFailure::could_not_start(program, args, cwd, env, &e))
}

/// How soon a command run with a deadline is first looked at to see whether
/// it has finished, and the longest it goes unlooked at after that.
const FIRST_POLL: Duration = Duration::from_millis(1);
const LONGEST_POLL: Duration = Duration::from_millis(20);
/// What Linux holds in a pipe by default.
const PIPE_WORTH: usize = 64 * 1024;

/// What a command has said on one pipe, read without ever blocking, so that
/// one thread reads both of its pipes and can still stop at a deadline.
/// Dropping it closes the pipe.
struct Unread<P> {
    pipe: Option<P>,
    said: Vec<u8>,
}

impl<P: Read + AsRawFd> Unread<P> {
    /// Refused where the pipe cannot be made nonblocking, because a read of
    /// it could then outlast any deadline.
    fn of(pipe: Option<P>) -> std::io::Result<Self> {
        if let Some(pipe) = &pipe {
            let fd = pipe.as_raw_fd();
            // SAFETY: fcntl(2) on a pipe this owns, reading its flags and
            // adding to them.
            let set = unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags < 0 {
                    flags
                } else {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK)
                }
            };
            if set < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(Self {
            pipe,
            said: Vec::new(),
        })
    }

    /// What has been written, up to one pipe's worth, so that a command
    /// that never stops writing still leaves room to look at the clock. The
    /// pipe is let go once it has closed.
    fn read_what_is_there(&mut self) {
        if let Some(pipe) = &mut self.pipe {
            let mut read = [0; PIPE_WORTH];
            match pipe.read(&mut read) {
                Ok(0) => self.pipe = None,
                Ok(n) => self.said.extend_from_slice(&read[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(_) => self.pipe = None,
            }
        }
    }

    fn closed(&self) -> bool {
        self.pipe.is_none()
    }

    fn listened_for(&self) -> Option<libc::pollfd> {
        self.pipe.as_ref().map(|pipe| libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
    }
}

/// Waits up to `at_most` for either pipe to have more to say or to close.
fn until_either_speaks(
    stdout: &Unread<impl Read + AsRawFd>,
    stderr: &Unread<impl Read + AsRawFd>,
    at_most: Duration,
) {
    let mut open: Vec<libc::pollfd> = [stdout.listened_for(), stderr.listened_for()]
        .into_iter()
        .flatten()
        .collect();
    let at_most = libc::c_int::try_from(at_most.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: poll(2) on pipes these own, with the length of the slice given.
    unsafe { libc::poll(open.as_mut_ptr(), open.len() as libc::nfds_t, at_most) };
}

/// Starts `program`, with its streams as `streams` sets them.
///
/// It is started by the absolute path it is found at, where it has one. std
/// forks to search a `PATH` the child is given, and a fork copies the page
/// tables of everything `bdi` holds. A path the system refuses to start
/// leaves the search to the child, which may pass over a program it cannot
/// run, or hand one without a `#!` line to a shell.
fn start(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &Env,
    streams: impl Fn(&mut Command) -> &mut Command,
) -> std::io::Result<Child> {
    let by_its_path = found_for_a_child(program, cwd, env).and_then(|found| {
        let mut cmd = Command::new(found);
        cmd.arg0(program);
        streams(told(&mut cmd, args, cwd, env)).spawn().ok()
    });
    match by_its_path {
        Some(child) => Ok(child),
        None => streams(told(&mut Command::new(program), args, cwd, env)).spawn(),
    }
}

fn with_its_output_kept(cmd: &mut Command) -> &mut Command {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
}

/// `cmd` as every child is told it: the environment `bdi` runs in, less what
/// is never inherited, with `env` laid over it.
fn told<'a>(cmd: &'a mut Command, args: &[&str], cwd: Option<&Path>, env: &Env) -> &'a mut Command {
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
        // macOS's posix_spawn starts a program found through a relative
        // `PATH` entry in a new working directory, then answers ENOENT and
        // leaves it running unwaited. A `PATH` the child is told steers std
        // off posix_spawn, to a search made from the directory it was given.
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
    }
    for inherited in NEVER_INHERITED {
        cmd.env_remove(inherited);
    }
    cmd.envs(env)
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::collections::{BTreeSet, HashMap, VecDeque};
    use std::path::PathBuf;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    /// How long a caller at a rendezvous waits for the others before it is
    /// let go and its wait is written down as spent alone. Calls made
    /// together arrive within a thread spawn of each other, so only calls
    /// made one after the other ever reach this.
    const ALONE: Duration = Duration::from_secs(5);

    /// A place where each of a set of named calls waits until every one of
    /// them has arrived, remembering each wait that was let go by the clock
    /// rather than by the last arrival.
    ///
    /// It is what tells calls made together from calls made in turn without
    /// asserting against a clock: calls in flight together meet, and one made
    /// after another has returned waits alone. The deadline is only what a
    /// wait that would never end is reported in. A name it was not set up
    /// with passes straight through.
    #[derive(Default)]
    pub struct Rendezvous {
        expected: BTreeSet<String>,
        arrived: Mutex<BTreeSet<String>>,
        someone_arrived: Condvar,
        waited_alone: Mutex<Vec<String>>,
    }

    impl Rendezvous {
        pub fn of<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
            Self {
                expected: names.into_iter().map(str::to_string).collect(),
                ..Self::default()
            }
        }

        /// `name` has been called; wait here for the rest of the set.
        pub fn arrive(&self, name: &str) {
            if !self.expected.contains(name) {
                return;
            }
            let mut arrived = self.arrived.lock().unwrap();
            arrived.insert(name.to_string());
            self.someone_arrived.notify_all();
            let (_arrived, waited) = self
                .someone_arrived
                .wait_timeout_while(arrived, ALONE, |arrived| !self.expected.is_subset(arrived))
                .unwrap();
            if waited.timed_out() {
                self.waited_alone.lock().unwrap().push(name.to_string());
            }
        }

        /// Every call that waited out the clock, in the order they gave up.
        pub fn waited_alone(&self) -> Vec<String> {
            self.waited_alone.lock().unwrap().clone()
        }
    }

    /// One invocation as the fake saw it, including the directory and the
    /// environment — the two a fake that ignored them would let a wrong
    /// implementation pass.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Call {
        pub argv: String,
        pub cwd: Option<PathBuf>,
        pub env: Env,
        /// What was written to its stdin, where anything was.
        pub input: Option<String>,
    }

    /// A Runner that replays canned output keyed by the joined argv.
    #[derive(Default)]
    pub struct FakeRunner {
        responses: HashMap<String, Result<String, Box<Printed>>>,
        /// Answers given one per call, ahead of `responses`, for a call
        /// answered differently each time it is made.
        in_turn: Mutex<HashMap<String, VecDeque<Result<String, RunFailure>>>>,
        /// Calls that never finish, for as long as they are waited for.
        stalling: BTreeSet<String>,
        calls: Mutex<Vec<Call>>,
        meeting: Rendezvous,
    }

    /// What bd says when its dial of the tracker's server timed out, as a
    /// run of `argv` reports it.
    pub fn a_failed_dial(argv: &str) -> RunFailure {
        exited_saying(
            argv,
            "Error: failed to open database: dial tcp 192.0.2.7:3306: i/o timeout\n",
        )
    }

    /// `argv` run against a server at its cap that took the connection and
    /// dropped it, in the words of the driver bd reaches the server through.
    pub fn a_dropped_connection(argv: &str) -> RunFailure {
        exited_saying(
            argv,
            "[mysql] 2026/01/01 00:00:00 packets.go:58 unexpected EOF\n\
             Error: failed to open database: invalid connection\n",
        )
    }

    /// `argv` run against a server at its cap that said so rather than
    /// dropping the connection.
    pub fn a_server_at_its_cap(argv: &str) -> RunFailure {
        exited_saying(
            argv,
            "Error: failed to open database: Error 1040 (08004): Too many connections\n",
        )
    }

    fn exited_saying(argv: &str, stderr: &str) -> RunFailure {
        let mut words = argv.split(' ');
        let program = words.next().unwrap_or_default();
        let args: Vec<&str> = words.collect();
        RunFailure::exited(program, &args, &Env::new(), Some(1), stderr)
    }

    impl FakeRunner {
        /// Each of `argvs` waits, once called, until every one of them has
        /// been.
        pub fn meeting(mut self, argvs: &[&str]) -> Self {
            self.meeting = Rendezvous::of(argvs.iter().copied());
            self
        }

        /// Every call `meeting` named that waited for the others alone.
        pub fn waited_alone(&self) -> Vec<String> {
            self.meeting.waited_alone()
        }

        pub fn with(mut self, argv: &str, out: &str) -> Self {
            self.responses.insert(argv.to_string(), Ok(out.to_string()));
            self
        }

        /// Add rows to an answer already staged for `argv`, which is how a
        /// test stages a tracker holding more than one root: bd answers for
        /// the whole tracker in one array, not one array per root.
        pub fn merging(mut self, argv: &str, rows: &str) -> Self {
            let standing = match self.responses.get(argv) {
                Some(Ok(out)) => out.clone(),
                _ => return self.with(argv, rows),
            };
            let joined = format!(
                "[{},{}]",
                standing
                    .trim()
                    .trim_start_matches('[')
                    .trim_end_matches(']'),
                rows.trim().trim_start_matches('[').trim_end_matches(']')
            );
            self.responses.insert(argv.to_string(), Ok(joined));
            self
        }

        /// `argv` answered with each of `answers` in turn, one per call,
        /// and with whatever else it is staged with once they run out.
        pub fn in_turn(self, argv: &str, answers: Vec<Result<String, RunFailure>>) -> Self {
            self.in_turn
                .lock()
                .unwrap()
                .insert(argv.to_string(), answers.into());
            self
        }

        /// `argv` never finishes, so a run with a deadline is stopped at it.
        pub fn stalling(mut self, argv: &str) -> Self {
            self.stalling.insert(argv.to_string());
            self
        }

        pub fn failing(mut self, argv: &str, failure: RunFailure) -> Self {
            self.responses
                .insert(argv.to_string(), Err(Printed::nothing(failure)));
            self
        }

        /// `argv` writes `out` to stdout, then fails with `failure`.
        pub fn failing_having_printed(
            mut self,
            argv: &str,
            out: &str,
            failure: RunFailure,
        ) -> Self {
            self.responses.insert(
                argv.to_string(),
                Err(Box::new(Printed {
                    failure,
                    stdout: out.to_string(),
                })),
            );
            self
        }

        pub fn calls(&self) -> Vec<Call> {
            self.calls.lock().unwrap().clone()
        }

        /// The single call matching `argv`, or a panic naming what did happen.
        pub fn call(&self, argv: &str) -> Call {
            let calls = self.calls();
            let mut matching = calls.iter().filter(|c| c.argv == argv);
            let found = matching.next().unwrap_or_else(|| {
                let seen: Vec<&str> = calls.iter().map(|c| c.argv.as_str()).collect();
                panic!("no call to `{argv}`; saw {seen:?}")
            });
            assert!(
                matching.next().is_none(),
                "`{argv}` was called more than once"
            );
            found.clone()
        }
    }

    impl Runner for FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            cwd: Option<&Path>,
            env: &Env,
        ) -> Result<String, RunFailure> {
            self.run_keeping_stdout(program, args, cwd, env)
                .map_err(|printed| printed.failure)
        }

        /// Prints the answer staged for the call, and ends.
        fn leave_running(&self, program: &str, args: &[&str]) -> Result<LeftRunning, RunFailure> {
            let printed = self.run(program, args, None, &Env::new())?;
            Ok(LeftRunning::printing(std::io::Cursor::new(printed), ()))
        }

        fn run_keeping_stdout(
            &self,
            program: &str,
            args: &[&str],
            cwd: Option<&Path>,
            env: &Env,
        ) -> Result<String, Box<Printed>> {
            self.answer(Call {
                argv: format!("{program} {}", args.join(" ")),
                cwd: cwd.map(Path::to_path_buf),
                env: env.clone(),
                input: None,
            })
        }

        fn run_within(
            &self,
            program: &str,
            args: &[&str],
            cwd: Option<&Path>,
            env: &Env,
            within: Duration,
        ) -> Result<String, RunFailure> {
            let argv = format!("{program} {}", args.join(" "));
            if !self.stalling.contains(&argv) {
                return self.run(program, args, cwd, env);
            }
            self.calls.lock().unwrap().push(Call {
                argv,
                cwd: cwd.map(Path::to_path_buf),
                env: env.clone(),
                input: None,
            });
            std::thread::sleep(within);
            Err(RunFailure::did_not_finish(program, args, env, within))
        }

        fn run_feeding(
            &self,
            program: &str,
            args: &[&str],
            input: &str,
        ) -> Result<String, RunFailure> {
            self.answer(Call {
                argv: format!("{program} {}", args.join(" ")),
                cwd: None,
                env: Env::new(),
                input: Some(input.to_string()),
            })
            .map_err(|printed| printed.failure)
        }
    }

    impl FakeRunner {
        fn answer(&self, call: Call) -> Result<String, Box<Printed>> {
            let argv = call.argv.clone();
            self.calls.lock().unwrap().push(call);
            self.meeting.arrive(&argv);
            if let Some(next) = self
                .in_turn
                .lock()
                .unwrap()
                .get_mut(&argv)
                .and_then(VecDeque::pop_front)
            {
                return next.map_err(Printed::nothing);
            }
            match self.responses.get(&argv) {
                Some(Ok(out)) => Ok(out.clone()),
                Some(Err(failure)) => Err(failure.clone()),
                None => panic!("FakeRunner has no response for: {argv}"),
            }
        }
    }

    /// Every kind a run can fail with. The match is what makes it every one:
    /// a kind added above and not to this chain does not compile.
    pub fn every_failure_kind() -> impl Iterator<Item = FailureKind> {
        std::iter::successors(Some(FailureKind::Auth), |kind| match kind {
            FailureKind::Auth => Some(FailureKind::Unavailable),
            FailureKind::Unavailable => Some(FailureKind::Gone),
            FailureKind::Gone => Some(FailureKind::Busy),
            FailureKind::Busy => Some(FailureKind::NotInstalled),
            FailureKind::NotInstalled => Some(FailureKind::Unstartable),
            FailureKind::Unstartable => Some(FailureKind::InstalledUnstartable),
            FailureKind::InstalledUnstartable => Some(FailureKind::Parse),
            FailureKind::Parse => Some(FailureKind::Unsupported),
            FailureKind::Unsupported => Some(FailureKind::UnknownFlag),
            FailureKind::UnknownFlag => Some(FailureKind::Pruned(Retained { floor: 1, head: 1 })),
            FailureKind::Pruned(_) => Some(FailureKind::RateLimited),
            FailureKind::RateLimited => Some(FailureKind::NoWindow),
            FailureKind::NoWindow => Some(FailureKind::NoPane),
            FailureKind::NoPane => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeRunner;
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;

    #[test]
    fn a_command_left_running_is_read_as_it_prints_and_stopped_when_let_go() {
        let mut running = RealRunner
            .leave_running("sh", &["-c", "echo $$; exec sleep 600"])
            .expect("sh is on the PATH");
        let mut prints = running.prints.take().expect("nobody else has taken it");
        let mut said = String::new();
        prints.read_line(&mut said).expect("it prints its pid");
        let pid: libc::pid_t = said.trim().parse().expect("a pid");
        // SAFETY: signal 0 only asks whether the process is there.
        let there = || unsafe { libc::kill(pid, 0) } == 0;
        assert!(there(), "it is still running");

        drop(running);

        let giving_up = Instant::now() + Duration::from_secs(5);
        while there() {
            assert!(Instant::now() < giving_up, "it was stopped, and reaped");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(prints.read_line(&mut said).expect("the pipe closed"), 0);
    }

    #[test]
    fn a_command_left_answering_answers_each_thing_it_is_told() {
        let mut running = RealRunner
            .leave_answering("cat", &[])
            .expect("cat is on the PATH");
        let mut prints = running.prints.take().expect("nobody else has taken it");
        let mut hears = running.hears.take().expect("its stdin is open");

        for told in ["one\n", "two\n"] {
            hears.write_all(told.as_bytes()).expect("it is listening");
            let mut said = String::new();
            prints.read_line(&mut said).expect("it answers");
            assert_eq!(said, told);
        }
    }

    /// A `bdi` that is killed drops nothing, and the system closes its pipes.
    #[test]
    fn a_command_left_answering_is_told_when_nothing_more_is_coming() {
        let mut running = RealRunner
            .leave_answering("sh", &["-c", "cat; echo ended"])
            .expect("sh is on the PATH");
        let mut prints = running.prints.take().expect("nobody else has taken it");

        drop(running.hears.take());

        let mut said = String::new();
        prints.read_line(&mut said).expect("it says it ended");
        assert_eq!(said, "ended\n");
    }

    #[test]
    fn a_command_that_cannot_be_started_is_not_left_running() {
        let refused = RealRunner.leave_running("bdi-no-such-program", &[]);

        assert_eq!(
            refused.err().map(|failure| failure.kind),
            Some(FailureKind::NotInstalled)
        );
    }

    /// The two shapes bd writes when it cannot open a tracker: a credential
    /// the server refuses, and a server that does not answer. Both name a
    /// database, a host and a user the output must never carry.
    const REFUSED: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server db.example.invalid:3306: Error 1045 (28000): Access denied for user 'arkham'"#;
    const UNREACHABLE: &str = "Error: failed to open database: Dolt server unreachable at nosuchhost.invalid:3306: dial tcp: lookup nosuchhost.invalid: no such host";
    /// A server that is there and too slow to take the connection.
    const DIAL_TIMEOUT: &str =
        "Error: failed to open database: dial tcp 192.0.2.7:3306: i/o timeout\n";

    /// What bd writes when a pooling proxy in front of the server turns its
    /// connection away, in the words the proxy's design fixes: at its cap
    /// once its queue has waited, with the server not answering it, and
    /// with the credential refused.
    const PROXY_AT_CAP: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server 127.0.0.1:3310: Error 1040 (08004): Too many connections"#;
    const PROXY_UNREACHABLE: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server 127.0.0.1:3310: Error 2003 (HY000): Dolt server unreachable through the pooling proxy: dial tcp 192.0.2.7:3306: i/o timeout"#;
    /// A server at its cap that refuses before its handshake, with no
    /// state, in the words bd's driver gives such an error.
    const SERVER_AT_CAP_BEFORE_ITS_HANDSHAKE: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server db.example.invalid:3306: Error 1040: Too many connections"#;
    const PROXY_REFUSED: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server 127.0.0.1:3310: Error 1045 (28000): Access denied for user 'arkham'"#;

    /// A proxy at its cap and a proxy whose server did not answer are each
    /// the tracker not answering, and only the second is a dial the next
    /// try may get through.
    #[test]
    fn a_pooling_proxy_turning_a_connection_away_reads_as_the_tracker_not_answering() {
        for (said, at_cap) in [
            (PROXY_AT_CAP, true),
            (SERVER_AT_CAP_BEFORE_ITS_HANDSHAKE, true),
            (PROXY_UNREACHABLE, false),
        ] {
            let failure = RunFailure::exited("bd", &["list"], &Env::new(), Some(1), said);

            assert_eq!(failure.kind, FailureKind::Unavailable, "on {said:?}");
            let ran = failure.ran.expect("the command it ran");
            assert!(ran.unanswered, "on {said:?}");
            assert_eq!(ran.at_cap, at_cap, "on {said:?}");
        }
    }

    /// bd names the database it could not open, and a database may be named
    /// in the server's words for being at its cap. Only the server's error
    /// says it is.
    #[test]
    fn a_database_named_for_the_cap_is_not_a_server_at_its_cap() {
        let said = r#"Error: failed to open database: failed to check if database "Error 1040 (08004): Too many connections" exists on server db.example.invalid:3306: dial tcp 192.0.2.7:3306: i/o timeout"#;

        let failure = RunFailure::exited("bd", &["list"], &Env::new(), Some(1), said);

        assert!(!failure.ran.expect("the command it ran").at_cap);
    }

    #[test]
    fn a_pooling_proxy_refusing_the_credential_reads_as_a_refused_credential() {
        let failure = RunFailure::exited("bd", &["list"], &Env::new(), Some(1), PROXY_REFUSED);

        assert_eq!(failure.kind, FailureKind::Auth);
    }

    /// bd's refusal of `bd sql` on its embedded Dolt, as `CANNOT_RUN` was
    /// measured from.
    const EMBEDDED: &str = "Error: 'bd sql' is not yet supported in embedded mode";

    /// What a bd with no `-C` says to bdi's first tracker call, measured
    /// 2026-09-02 on bd 0.42.0 through 1.0.3 in an empty directory: cobra
    /// refuses the command line before bd runs, so it is plain text with
    /// `--json` given, exit 1. The usage text after these lines was not kept
    /// by the measurement.
    const NO_SUCH_FLAG: &str =
        "Error: unknown shorthand flag: 'C' in -C\nUsage:\n  bd list [flags]\n";
    /// The same refusal of a long flag and of a subcommand, in cobra's words
    /// for each, measured the same day.
    const NO_SUCH_LONG_FLAG: &str = "Error: unknown flag: --readonly";
    const NO_SUCH_COMMAND: &str = r#"Error: unknown command "sql" for "bd""#;

    /// A stderr no phrase places.
    const UNPLACED: &str = "Error: something neither bd nor herdr has been measured saying";

    /// bd 1.3.0 refusing `bd events tail --since 0` on a journal it has
    /// pruned below record 5, captured 2026-10-05 from a throwaway tracker.
    const PRUNED: &str = "Error: events journal truncated: checkpoint 0 is below the retained window [5..6]; records 1..4 were pruned\nHint: resume with --since 4 to continue from the oldest retained record (accepting the gap), or re-import from scratch";

    /// The window's two numbers are all that is kept of what bd said, and a
    /// reader resumes from them.
    #[test]
    fn a_journal_pruned_past_the_record_asked_for_says_what_it_still_holds() {
        assert_eq!(
            RunFailure::from_exit("bd", Some(1), PRUNED).kind,
            FailureKind::Pruned(Retained { floor: 5, head: 6 })
        );
        assert_eq!(
            RunFailure::from_exit("bd", Some(1), "Error: events journal truncated").kind,
            FailureKind::Unavailable,
            "a refusal naming no window is one bdi cannot place"
        );
    }

    /// The two shapes herdr writes when it cannot read a pane, measured
    /// against herdr 0.8.2 on 2026-08-30. Both name the pane and the command,
    /// and `focus` answers the first of them the same way bar its `id`.
    const NO_SUCH_PANE: &str = r#"{"error":{"code":"agent_not_found","message":"agent target wCW:nosuchpane not found"},"id":"cli:agent:read"}"#;
    const PANE_BUSY: &str = r#"{"error":{"code":"agent_not_idle","message":"cannot read 8 lines while wCW:pM is working: its alternate-screen history can only be captured by scrolling while idle. Wait and retry, or use --source visible"},"id":"cli:agent:read"}"#;

    /// The failure of a command that wrote `stderr` and exited non-zero,
    /// without running one. `RealRunner` classifies the command's stderr as
    /// lossy UTF-8, the same way.
    fn classified(stderr: &str) -> RunFailure {
        RunFailure::from_exit("sh", Some(1), stderr)
    }

    /// A path in this process's own scratch space that nothing holds.
    ///
    /// A test naming something absent has to establish that rather than
    /// borrow it from the machine it runs on: a name that happens to be free
    /// here is a premise the host grants, and the day something holds it the
    /// test measures a case it was never written for.
    fn nothing_holds(named: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        let _ = std::fs::remove_file(&path);
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "{} is held by something, so a test naming it absent proves nothing",
            path.display()
        );
        path
    }

    #[test]
    fn stdout_comes_back_from_a_command_that_succeeds() {
        let out = RealRunner
            .run("sh", &["-c", "printf 'hello'"], None, &Env::new())
            .expect("sh runs");

        assert_eq!(out, "hello");
    }

    /// As gh does for an answer from GitHub holding an error.
    #[test]
    fn stdout_comes_back_beside_the_failure_of_a_command_that_prints_then_fails() {
        let args = ["-c", "printf 'partly'; echo 'gh: refused' >&2; exit 1"];
        let printed = RealRunner
            .run_keeping_stdout("sh", &args, None, &Env::new())
            .expect_err("sh exits 1");

        assert_eq!(printed.stdout, "partly");
        assert_eq!(
            printed.failure,
            RunFailure::exited("sh", &args, &Env::new(), Some(1), "gh: refused\n")
        );
    }

    /// Long enough for `sh` to start, run a builtin and exit on a loaded
    /// machine.
    const ROOM_TO_FINISH: Duration = Duration::from_secs(10);

    #[test]
    fn a_command_that_finishes_inside_its_deadline_answers_as_it_would_without_one() {
        let out = RealRunner
            .run_within(
                "sh",
                &["-c", "printf 'hello'"],
                None,
                &Env::new(),
                ROOM_TO_FINISH,
            )
            .expect("sh runs");

        assert_eq!(out, "hello");
    }

    #[test]
    fn a_command_that_fails_inside_its_deadline_fails_as_it_would_without_one() {
        let args = [
            "-c",
            "printf 'dial tcp 192.0.2.7:3306: i/o timeout' >&2; exit 1",
        ];
        let failure = RealRunner
            .run_within("sh", &args, None, &Env::new(), ROOM_TO_FINISH)
            .expect_err("sh exits 1");

        assert_eq!(
            failure,
            RunFailure::exited(
                "sh",
                &args,
                &Env::new(),
                Some(1),
                "dial tcp 192.0.2.7:3306: i/o timeout"
            )
        );
    }

    /// A tracker that never answers holds its call for as long as it is
    /// waited for. Stopped at the deadline, it reads as not answering, and
    /// the call is over then rather than when the program would have ended.
    #[test]
    fn a_command_still_running_at_its_deadline_is_stopped_and_reads_as_not_answering() {
        let args = ["-c", "exec sleep 60"];
        let deadline = Duration::from_millis(200);
        let started = std::time::Instant::now();

        let failure = RealRunner
            .run_within("sh", &args, None, &Env::new(), deadline)
            .expect_err("sh is stopped before it finishes");

        assert!(
            started.elapsed() < ROOM_TO_FINISH,
            "the call lasted {:?}, past its deadline of {deadline:?}",
            started.elapsed()
        );
        assert_eq!(
            failure,
            RunFailure::did_not_finish("sh", &args, &Env::new(), deadline)
        );
        assert_eq!(failure.kind, FailureKind::Unavailable);
        assert!(failure.ran.is_some_and(|ran| ran.unanswered));
    }

    /// A command stopped at its deadline is gone, rather than left running
    /// with the connections it holds.
    #[test]
    fn a_command_stopped_at_its_deadline_is_no_longer_running() {
        let said = std::env::temp_dir().join(format!("bdi-stopped-{}", std::process::id()));
        let marker = said.to_str().expect("the temporary path is text");

        RealRunner
            .run_within(
                "sh",
                &["-c", r#"echo $$ > "$1"; exec sleep 60"#, "sh", marker],
                None,
                &Env::new(),
                Duration::from_millis(200),
            )
            .expect_err("sh is stopped before it finishes");

        let pid: i32 = std::fs::read_to_string(&said)
            .expect("sh said who it was")
            .trim()
            .parse()
            .expect("a process id");
        let _ = std::fs::remove_file(&said);
        let started = std::time::Instant::now();
        // Signal 0 asks only whether the process is there to be signalled.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(
                started.elapsed() < ROOM_TO_FINISH,
                "the command was still running {ROOM_TO_FINISH:?} after its deadline"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A command run with a deadline is in `bdi`'s own process group, so an
    /// interrupt typed at `bdi`'s terminal reaches it too.
    #[test]
    fn a_command_run_with_a_deadline_is_interrupted_with_bdi() {
        let said = std::env::temp_dir().join(format!("bdi-grouped-{}", std::process::id()));
        let _ = std::fs::remove_file(&said);
        let marker = said
            .to_str()
            .expect("the temporary path is text")
            .to_string();
        std::thread::spawn(move || {
            RealRunner.run_within(
                "sh",
                &["-c", r#"echo $$ > "$1"; exec sleep 60"#, "sh", &marker],
                None,
                &Env::new(),
                ROOM_TO_FINISH,
            )
        });

        let started = std::time::Instant::now();
        let pid: i32 = loop {
            if let Some(pid) = std::fs::read_to_string(&said)
                .ok()
                .and_then(|said| said.trim().parse().ok())
            {
                break pid;
            }
            assert!(
                started.elapsed() < ROOM_TO_FINISH,
                "sh never said who it was"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = std::fs::remove_file(&said);

        // SAFETY: getpgid(2) reads; 0 names this process.
        let (its, ours) = unsafe { (libc::getpgid(pid), libc::getpgid(0)) };
        // SAFETY: kill(2) on the id sh still holds, its deadline not yet up.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        assert_eq!(its, ours, "the command is in a process group of its own");
    }

    /// A command that exits while a helper it started still holds its output
    /// open has not finished, so the call ends at its deadline rather than
    /// waiting for as long as the helper runs.
    #[test]
    fn a_command_whose_helper_holds_its_output_after_it_exits_is_given_up_at_its_deadline() {
        let said = std::env::temp_dir().join(format!("bdi-outliving-{}", std::process::id()));
        let marker = said.to_str().expect("the temporary path is text");
        let started = std::time::Instant::now();

        let failure = RealRunner
            .run_within(
                "sh",
                &["-c", r#"sleep 60 & echo $! > "$1"; exit 0"#, "sh", marker],
                None,
                &Env::new(),
                Duration::from_millis(200),
            )
            .expect_err("the output never closes");

        let lasted = started.elapsed();
        if let Some(helper) = std::fs::read_to_string(&said)
            .ok()
            .and_then(|said| said.trim().parse::<i32>().ok())
        {
            // SAFETY: kill(2) on the helper's id, which it holds for a minute.
            unsafe { libc::kill(helper, libc::SIGKILL) };
        }
        let _ = std::fs::remove_file(&said);
        assert!(lasted < ROOM_TO_FINISH, "the call lasted {lasted:?}");
        assert!(failure.ran.is_some_and(|ran| ran.unanswered));
    }

    /// A command given up at its deadline is read no longer, so a helper
    /// still holding its output finds nobody reading it, rather than keeping
    /// a reader and the pipe alive for as long as the helper runs.
    #[test]
    fn a_command_given_up_at_its_deadline_leaves_nothing_reading_its_output() {
        let said = std::env::temp_dir().join(format!("bdi-unread-{}", std::process::id()));
        let _ = std::fs::remove_file(&said);
        let marker = said.to_str().expect("the temporary path is text");
        let script = r#"(trap '' PIPE; sleep 1; if echo still-there; then w=read; else w=unread; fi; echo $w > "$1") & exit 0"#;

        RealRunner
            .run_within(
                "sh",
                &["-c", script, "sh", marker],
                None,
                &Env::new(),
                Duration::from_millis(200),
            )
            .expect_err("the output never closes");

        let started = std::time::Instant::now();
        let heard = loop {
            match std::fs::read_to_string(&said) {
                Ok(heard) if heard.ends_with('\n') => break heard,
                _ => {
                    assert!(started.elapsed() < ROOM_TO_FINISH, "the helper never wrote");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        };
        let _ = std::fs::remove_file(&said);
        assert_eq!(heard, "unread\n");
    }

    /// A command that never stops writing keeps its output open and busy,
    /// and is still given up at its deadline. It writes at a shell's pace,
    /// so what the call keeps is small however fast the machine.
    #[test]
    fn a_command_that_never_stops_writing_is_given_up_at_its_deadline() {
        let started = std::time::Instant::now();

        let failure = RealRunner
            .run_within(
                "sh",
                &["-c", "while :; do echo still-talking; done"],
                None,
                &Env::new(),
                Duration::from_millis(200),
            )
            .expect_err("the loop never finishes");

        let lasted = started.elapsed();
        assert!(
            lasted < Duration::from_secs(2),
            "the call lasted {lasted:?}"
        );
        assert!(failure.ran.is_some_and(|ran| ran.unanswered));
    }

    /// The leading risk in the design: a child inherits the parent's
    /// environment whatever its directory, so a per-tracker credential has to
    /// travel in the overlay. What the overlay does not name is still
    /// inherited, bar the credential itself; `tests/credential.rs` holds that.
    #[test]
    fn an_overlaid_variable_replaces_the_parents_and_the_rest_is_inherited() {
        let mut env = Env::new();
        env.insert("HOME".to_string(), "/nowhere-in-particular".to_string());

        let out = RealRunner
            .run(
                "sh",
                &["-c", "printf '%s|%s' \"$HOME\" \"${PATH:+set}\""],
                None,
                &env,
            )
            .expect("sh runs");

        assert_eq!(out, "/nowhere-in-particular|set");
    }

    /// The input is written whole and then closed, so a program that reads
    /// to the end of its stdin, as `hc connect` does, finishes.
    #[test]
    fn a_command_fed_input_reads_it_to_the_end() {
        let out = RealRunner
            .run_feeding("sh", &["-c", "cat; printf 'done'"], "one\ntwo\n")
            .expect("sh runs");

        assert_eq!(out, "one\ntwo\ndone");
    }

    #[test]
    fn a_command_fed_input_that_fails_is_a_failure() {
        let args = ["-c", "cat >/dev/null; echo 'gh: refused' >&2; exit 1"];
        let failure = RealRunner
            .run_feeding("sh", &args, "x")
            .expect_err("sh exits 1");

        assert_eq!(
            failure,
            RunFailure::exited("sh", &args, &Env::new(), Some(1), "gh: refused\n")
        );
    }

    #[test]
    fn a_command_runs_in_the_directory_it_is_given() {
        let out = RealRunner
            .run("sh", &["-c", "pwd"], Some(Path::new("/")), &Env::new())
            .expect("sh runs");

        assert_eq!(out.trim(), "/");
    }

    /// What gh 2.102.0 printed, exit 1, for GitHub's primary rate limit on
    /// GraphQL, on REST, and for a secondary rate limit. gh's framing is
    /// measured against a stand-in for GitHub's API; the words inside it are
    /// GitHub's documented responses, with an invented user and request id.
    const RATE_LIMITED: [&str; 3] = [
        "GraphQL: API rate limit already exceeded for user ID 1234567.\n",
        "HTTP 403: API rate limit exceeded for user ID 1234567. If you reach out to GitHub \
         Support for help, please include the request ID 0000:0000:0000000:0000000:00000000. \
         (https://api.github.com/graphql)\n",
        "HTTP 403: You have exceeded a secondary rate limit. Please wait a few minutes before \
         you try again. If you reach out to GitHub Support for help, please include the request \
         ID 0000:0000:0000000:0000000:00000000. (https://api.github.com/graphql)\n",
    ];

    /// A rate limit is a wait, which no other refusal of gh's is: the same
    /// call answers once the limit resets.
    #[test]
    fn a_gh_refused_for_a_rate_limit_is_told_apart_from_one_refused_for_anything_else() {
        for said in RATE_LIMITED {
            assert_eq!(
                RunFailure::from_exit("gh", Some(1), said).kind,
                FailureKind::RateLimited,
                "on {said:?}"
            );
        }
        assert_eq!(
            RunFailure::from_exit("gh", Some(1), "HTTP 404: Not Found\n").kind,
            FailureKind::Unavailable
        );
        assert_eq!(
            RunFailure::from_exit("bd", Some(1), RATE_LIMITED[0]).kind,
            FailureKind::Unavailable,
            "only GitHub's rate limit is gh's to report"
        );
    }

    /// A bd that does not know a flag or subcommand bdi uses refuses the
    /// command line before it runs, which is not a tracker that did not
    /// answer: the reader wants a newer bd, not a look at the network.
    #[test]
    fn a_bd_that_does_not_know_a_flag_bdi_uses_is_told_apart_from_an_unanswered_tracker() {
        for said in [NO_SUCH_FLAG, NO_SUCH_LONG_FLAG, NO_SUCH_COMMAND] {
            assert_eq!(
                RunFailure::from_exit("bd", Some(1), said).kind,
                FailureKind::UnknownFlag,
                "on {said:?}"
            );
        }
        assert_eq!(
            RunFailure::from_exit("bd", Some(1), UNREACHABLE).kind,
            FailureKind::Unavailable
        );
    }

    /// The bd this build runs against still refuses a flag it does not have
    /// in the words the classifier reads, which is the whole of what the
    /// classification rests on. cobra refuses before bd runs, so no tracker
    /// is touched.
    #[test]
    fn the_bd_on_path_refuses_a_flag_it_lacks_in_the_words_the_classifier_reads() {
        let failure = RealRunner
            .run(
                "bd",
                &[
                    "--readonly",
                    "list",
                    "--json",
                    "--no-such-flag-bdi-never-uses",
                ],
                None,
                &Env::new(),
            )
            .expect_err("cobra refuses the command line");

        assert_eq!(failure.kind, FailureKind::UnknownFlag);
    }

    /// cobra's refusal is an error line of its own, `Error: unknown …`. The
    /// same words inside another failure — a path or a statement bd was
    /// quoting back — are not bd refusing its command line.
    #[test]
    fn cobras_words_inside_another_failure_do_not_make_it_a_bd_to_replace() {
        let quoting =
            r#"Error: failed to open database: no such directory "/srv/unknown command/tracker""#;

        assert_eq!(
            RunFailure::from_exit("bd", Some(1), quoting).kind,
            FailureKind::Unavailable
        );
    }

    /// A credential command or direnv refusing its own command line is a
    /// configured command that failed, which is what it always was: only bd
    /// refusing a flag is a bd to replace, and the screen must not send the
    /// reader to upgrade the wrong program.
    #[test]
    fn only_bds_refusal_of_its_command_line_is_a_bd_to_replace() {
        for program in ["sh", "direnv"] {
            assert_eq!(
                RunFailure::from_exit(program, Some(1), NO_SUCH_COMMAND).kind,
                FailureKind::Unavailable,
                "from {program}"
            );
        }
    }

    /// What `herdr-app do` prints where it moves nothing, measured against
    /// 0.1.18 on 2026-12-22: no window, exit 2, and a window that went
    /// without taking its socket with it, both on stderr; then a terminal no
    /// pane shows and a command the app lacks, exit 1, both on stdout.
    #[test]
    fn what_the_herdr_apps_window_refuses_is_placed_by_its_words() {
        let stderr = |said: &str| (String::new(), format!("herdr-app: {said}\n"));
        let stdout = |said: &str| (format!("{{\n  \"error\": \"{said}\"\n}}\n"), String::new());
        for ((printed, said), kind) in [
            (
                stderr("no Herdr window at /tmp/innsmouth/herdr-app.sock: No such file or directory (os error 2)"),
                FailureKind::NoWindow,
            ),
            (
                stderr("no Herdr window at /tmp/innsmouth/herdr-app.sock: Connection refused (os error 111)"),
                FailureKind::NoWindow,
            ),
            (stdout("no such pane"), FailureKind::NoPane),
            (stdout("unknown command pane.focus"), FailureKind::Unavailable),
        ] {
            let out = Output {
                status: ExitStatus::from_raw(1 << 8),
                stdout: printed.clone().into_bytes(),
                stderr: said.clone().into_bytes(),
            };

            let failure = answered("herdr-app", &["do"], &Env::new(), out)
                .expect_err("it exited 1")
                .failure;

            assert_eq!(failure.kind, kind, "{printed}{said}");
        }
    }

    #[test]
    fn the_herdr_apps_words_from_another_program_are_not_its_window() {
        for said in ["no Herdr window at /tmp", "no such pane"] {
            assert_eq!(
                RunFailure::from_exit("herdr", Some(1), said).kind,
                FailureKind::Unavailable
            );
        }
    }

    /// Placing cobra's refusal moves no other failure: each stderr bd or
    /// herdr is known to write still lands where it did.
    #[test]
    fn placing_cobras_refusal_moves_no_other_failure() {
        let placed = [
            (REFUSED, FailureKind::Auth),
            (UNREACHABLE, FailureKind::Unavailable),
            (EMBEDDED, FailureKind::Unsupported),
            (NO_SUCH_PANE, FailureKind::Gone),
            (PANE_BUSY, FailureKind::Busy),
            (UNPLACED, FailureKind::Unavailable),
        ];

        for (said, expected) in placed {
            assert_eq!(classified(said).kind, expected, "on {said:?}");
        }
    }

    /// Measured 2026-12-22 on bd 1.3.4: under `--json` a query's error is an
    /// object on stdout and not on stderr, where bd still prints its warnings.
    /// Without it the same words are on stderr.
    fn a_failed_query(says: &str) -> [Output; 3] {
        let output = |stdout: String, stderr: String| Output {
            status: ExitStatus::from_raw(1 << 8),
            stdout: stdout.into_bytes(),
            stderr: stderr.into_bytes(),
        };
        let object = format!("{{\n  \"error\": \"{says}\",\n  \"schema_version\": 1\n}}\n");
        [
            output(object.clone(), String::new()),
            output(object, "Warning: a hook was not found\n".to_string()),
            output(String::new(), format!("Error: {says}\n")),
        ]
    }

    #[test]
    fn a_failed_query_is_placed_by_its_words_whichever_stream_they_are_on() {
        let gone = "query error: Error 1105 (HY000): target commit not found";
        let dropped = [
            "invalid connection",
            "driver: bad connection",
            "read tcp 192.0.2.7:3306: connection reset by peer",
            "write tcp 192.0.2.7:3306: broken pipe",
            "Lost connection to MySQL server during query",
            "MySQL server has gone away",
            "context deadline exceeded",
        ]
        .map(|words| format!("query error: {words}"));
        let placed = [
            (gone, FailureKind::Gone, false),
            ("query error: killed", FailureKind::Unavailable, false),
        ];
        for (says, kind, unanswered) in placed.into_iter().chain(
            dropped
                .iter()
                .map(|says| (says.as_str(), FailureKind::Unavailable, true)),
        ) {
            for out in a_failed_query(says) {
                let failure = answered("bd", &["sql"], &Env::new(), out)
                    .expect_err("bd exited 1")
                    .failure;

                assert_eq!(failure.kind, kind, "{says}");
                assert_eq!(failure.went_unanswered(), unanswered, "{says}");
                let why = failure.ran.and_then(|ran| ran.why).expect("bd's words");
                assert!(why.ends_with(says), "{why}");
            }
        }
    }

    /// What a statement names that the store has not got, measured on bd
    /// 1.3.4, against words that only say something else was not found.
    #[test]
    fn only_a_query_naming_what_the_store_lacks_is_placed_as_gone() {
        let placed = |said| RunFailure::from_exit("bd", Some(1), said).kind;
        for lacking in [
            "Error: query error: Error 1146 (HY000): table not found: leases",
            r#"Error: query error: Error 1105 (HY000): column "to_id" could not be found in any table in scope"#,
            "Error: query error: Error 1105 (HY000): function: 'dolt_hashof_table' not found",
        ] {
            assert_eq!(placed(lacking), FailureKind::Gone, "{lacking}");
        }
        for said in ["Error: issue not found", "Error: query error: killed"] {
            assert_eq!(placed(said), FailureKind::Unavailable, "{said}");
        }
    }

    /// The server's refusal of a credential it accepted for a database the
    /// user may not use, in the MySQL wire format bd passes through. The
    /// credential was good, so nothing about it is placed.
    const NO_SUCH_GRANT: &str = r#"Error: failed to open database: failed to check if database "arkham" exists on server db.example.invalid:3306: Error 1044 (42000): Access denied for user 'arkham'@'%' to database 'arkham'"#;

    /// Only error 1045 is the server refusing the credential. Every other
    /// error bd says "access denied" for came from a server that accepted
    /// it, so placing one as a refused credential names the wrong error.
    #[test]
    fn only_a_refused_credential_is_placed_as_one() {
        for denied in [
            NO_SUCH_GRANT,
            "Error 1142 (42000): SELECT command denied to user 'arkham'@'%' for table 'issues'",
            "Error 1143 (42000): SELECT command denied to user 'arkham'@'%' for column 'id' in table 'issues'",
            "Error 1227 (42000): Access denied; you need (at least one of) the SUPER privilege(s) for this operation",
        ] {
            assert_ne!(classified(denied).kind, FailureKind::Auth, "on {denied:?}");
        }
        assert_eq!(classified(REFUSED).kind, FailureKind::Auth);
    }

    /// A credential accepted for a database it may not use is a failure the
    /// reader can act on only with bd's own words, so the failure keeps them.
    #[test]
    fn a_database_refused_to_a_good_credential_keeps_what_bd_said() {
        let failure = RunFailure::exited("bd", &["list"], &Env::new(), Some(1), NO_SUCH_GRANT);

        assert_eq!(
            failure.ran.and_then(|ran| ran.why).as_deref(),
            Some(NO_SUCH_GRANT)
        );
    }

    /// A retry that met no server and then a refusal the credential did not
    /// cause is placed by the server that did not answer.
    #[test]
    fn a_retry_that_met_no_server_and_a_database_refusal_could_not_reach_the_tracker() {
        let mixed = format!("{UNREACHABLE}\n{NO_SUCH_GRANT}");

        assert_eq!(classified(&mixed).kind, FailureKind::Unavailable);
    }

    /// bd's failures name the database and the user it authenticated as.
    #[test]
    fn bds_error_text_never_survives_into_the_failure() {
        let failure = classified(REFUSED);
        let shown = format!("{failure} {failure:?}");

        for secret in ["arkham", "db.example.invalid", "Access denied", "1045"] {
            assert!(!shown.contains(secret), "{secret:?} survived into: {shown}");
        }
    }

    /// And no failure classified from that text carries anything out of it.
    ///
    /// `unreadable` is the one thing a failure holds beyond its kind, so it
    /// is the one place text could reach the screen from. Every failure that
    /// reads stderr has to arrive without one, whatever was on it — which is
    /// what makes an answer that would not parse a bounded exception rather
    /// than a hole in the rule above. That failure never read stderr: the run
    /// succeeded.
    #[test]
    fn no_failure_classified_from_stderr_carries_anything_out_of_it() {
        for said in [
            REFUSED,
            UNREACHABLE,
            EMBEDDED,
            NO_SUCH_PANE,
            PANE_BUSY,
            UNPLACED,
            PRUNED,
        ] {
            assert!(
                classified(said).unreadable.is_none(),
                "text on stderr reached a failure's own field: {said:?}"
            );
        }
    }

    /// A failure no phrase places is one the reader can do nothing about
    /// without the command's own words, so it keeps them, beside the command
    /// line `bdi` gave it, quoted so it can be run again by hand.
    #[test]
    fn a_failure_bdi_cannot_place_keeps_the_command_and_what_it_said() {
        let failure = RealRunner
            .run(
                "sh",
                &["-c", "echo '  Error: the ledger is sealed  ' >&2; exit 3"],
                None,
                &Env::new(),
            )
            .expect_err("the command exits non-zero");

        assert_eq!(failure.kind, FailureKind::Unavailable);
        assert_eq!(
            failure.ran,
            Some(Box::new(Ran {
                command: r#"-c 'echo '\''  Error: the ledger is sealed  '\'' >&2; exit 3'"#
                    .to_string(),
                why: Some("Error: the ledger is sealed".to_string()),
                unanswered: false,
                at_cap: false,
            }))
        );
    }

    /// A command that wrote nothing still says which command it was, and
    /// how it ended stands in for what it said.
    #[test]
    fn a_silent_failure_bdi_cannot_place_still_names_its_command_and_how_it_ended() {
        let ran = |script: &str| {
            RealRunner
                .run("sh", &["-c", script], None, &Env::new())
                .expect_err("the command fails")
                .ran
                .map(|ran| *ran)
        };

        assert_eq!(
            ran("exit 3"),
            Some(Ran {
                command: "-c 'exit 3'".to_string(),
                why: Some("<nothing, and exited 3>".to_string()),
                unanswered: false,
                at_cap: false,
            })
        );
        assert_eq!(
            ran("kill -9 $$").and_then(|ran| ran.why),
            Some("<nothing, and was killed by a signal>".to_string())
        );
    }

    /// Every failure a phrase places but the tracker not answering is acted
    /// on by its kind, and keeps the command it failed on but nothing of
    /// what was said: a refused credential is the one whose words name the
    /// database and the user.
    #[test]
    fn a_failure_bdi_places_keeps_its_command_and_none_of_what_it_said() {
        for said in [REFUSED, EMBEDDED, NO_SUCH_FLAG, PRUNED] {
            let failure = RunFailure::exited("bd", &["list"], &Env::new(), Some(1), said);

            assert_eq!(
                failure.ran,
                Some(Box::new(Ran {
                    command: "list".to_string(),
                    why: None,
                    unanswered: false,
                    at_cap: false,
                })),
                "on {said:?}"
            );
        }
    }

    /// A tracker can fail to answer four ways, and only bd's words say
    /// which. A failure placed as not answering keeps them beside its
    /// command, as an unplaced one does.
    #[test]
    fn a_tracker_that_did_not_answer_keeps_what_bd_said() {
        for said in [UNREACHABLE, DIAL_TIMEOUT] {
            let failure = RunFailure::exited("bd", &["list"], &Env::new(), Some(1), said);

            assert_eq!(failure.kind, FailureKind::Unavailable, "on {said:?}");
            assert_eq!(
                failure.ran.and_then(|ran| ran.why).as_deref(),
                Some(said.trim_end()),
                "on {said:?}"
            );
        }
    }

    /// What a tracker that did not answer said is kept under the rules an
    /// unplaced failure's words are: the handed password is taken out where
    /// it stands, and words that may hold another are withheld.
    #[test]
    fn no_password_survives_into_what_a_tracker_that_did_not_answer_said() {
        let env = Env::from([(CREDENTIAL_VAR.to_string(), "hunter2".to_string())]);
        let why = |said: &str| {
            RunFailure::exited("bd", &["list"], &env, Some(1), said)
                .ran
                .and_then(|ran| ran.why)
        };

        assert_eq!(
            why("Error: dial tcp 192.0.2.7:3306: i/o timeout as hunter2\n").as_deref(),
            Some("Error: dial tcp 192.0.2.7:3306: i/o timeout as <redacted>")
        );
        assert_eq!(
            why("Error: dial tcp arkham:s3s4me@tcp(db.example.invalid:3306): i/o timeout\n")
                .as_deref(),
            Some(WITHHELD)
        );
    }

    /// A program the operating system would not start keeps the command it
    /// was asked to run and the system's error, with the handed password
    /// taken out of both. A file with no execute bit is one bdi can make
    /// here, and it is refused the way a `bdi` out of file descriptors is.
    #[test]
    fn a_program_that_never_started_keeps_its_command_and_the_systems_error() {
        let held = nothing_holds("unstarted");
        std::fs::create_dir(&held).expect("the directory is ours to make");
        let program = held.join("bd");
        std::fs::write(&program, "#!/bin/sh\n").expect("the program is ours to write");
        let env = Env::from([(CREDENTIAL_VAR.to_string(), "hunter2".to_string())]);

        let failure = RealRunner
            .run(
                &program.display().to_string(),
                &["--readonly", "list", "--as", "hunter2"],
                None,
                &env,
            )
            .expect_err("the program cannot run");
        let _ = std::fs::remove_dir_all(&held);

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
        assert_eq!(
            failure.ran,
            Some(Box::new(Ran {
                command: "--readonly list --as '<redacted>'".to_string(),
                why: Some("Permission denied (os error 13)".to_string()),
                unanswered: false,
                at_cap: false,
            }))
        );
    }

    /// The handed password can itself be a word that marks a password, and
    /// taking it out leaves the mark that shows another may be there.
    #[test]
    fn a_handed_password_that_marks_a_password_still_withholds_the_words() {
        let env = Env::from([(CREDENTIAL_VAR.to_string(), "pwd".to_string())]);
        assert_eq!(without_password("Error: bad pwd=s3cret\n", &env), WITHHELD);
    }

    /// bd can write the handed password with its other characters encoded,
    /// where taking out the password as it was handed finds nothing. Every
    /// encoding keeps the password's runs of letters and digits, so words
    /// holding a long one are withheld, and a password with no long one
    /// withholds them all. A password of letters and digits alone is
    /// written as handed, and leaves the words be.
    #[test]
    fn a_handed_password_bd_may_write_encoded_withholds_words_holding_part_of_it() {
        let handed =
            |password: &str| Env::from([(CREDENTIAL_VAR.to_string(), password.to_string())]);
        for (password, said) in [
            ("tab\there", "Error: bad value \"tab\\there\""),
            ("quo\"te4", "Error: bad value \"quo\\\"te4\""),
            ("ledger's4fe", "Error: near 'ledger''s4fe'"),
            ("ledger's4fe", "Error: bad query ledger%27s4fe"),
            ("ledger's4fe", "Error: bad value ledger&#39;s4fe"),
            ("a!b?c", "Error: the ledger is sealed"),
        ] {
            assert_eq!(
                without_password(&format!("{said}\n"), &handed(password)),
                WITHHELD,
                "on {said:?} with {password:?}"
            );
        }
        let sealed = "Error: the ledger is sealed in C:\\ledger";
        assert_eq!(without_password(sealed, &handed("hunter2")), sealed);
        assert_eq!(
            without_password(
                "Error: ping failed as ledger's4fe\n",
                &handed("ledger's4fe")
            ),
            "Error: ping failed as <redacted>"
        );
    }

    /// MySQL names an account as `'user'@'host'`, which holds no password,
    /// and a privilege error that names one keeps its words. A connection
    /// string beside it still withholds them, and so does one quoted to look
    /// like an account.
    #[test]
    fn an_account_named_as_mysql_names_it_keeps_the_words() {
        let denied = "Error 1142 (42000): SELECT command denied to user 'arkham'@'192.0.2.7' for table 'issues'";
        assert_eq!(
            without_password(&format!("{denied}\n"), &Env::new()),
            denied
        );
        for unseen in [
            "over arkham:s3s4me@tcp(db.example.invalid:3306)",
            "over mysql://arkham:'s3s4me'@'db.example.invalid'",
            "over 'arkham s3s4me'@'db.example.invalid'",
            "over 'open\nsesame'@'db.example.invalid'",
            "over 'arkham'@'s3s4me@db.example.invalid'",
            "over 'arkham_pwd_s3s4me'@'db.example.invalid'",
            "over secret='s3s4me'@'db.example.invalid'",
            "over 'arkham'@'db.example.invalid'/s3s4me",
        ] {
            let said = format!("{denied} {unseen}\n");
            assert_eq!(
                without_password(&said, &Env::new()),
                WITHHELD,
                "on {said:?}"
            );
        }
    }

    /// bd is handed the tracker's password in its environment, and can find
    /// one in its credentials file that `bdi` never sees. Neither reaches what
    /// an unplaced failure keeps, from the words or from the command line,
    /// whatever form the password takes there. The handed one is taken out
    /// where it stands, even where it ends in a space bd's words would lose.
    /// Words that may hold the other are withheld, all of them, however the
    /// password is spaced or split over lines.
    #[test]
    fn no_password_survives_into_what_an_unplaced_failure_keeps() {
        let handed = "hunter'2 ";
        let env = Env::from([(CREDENTIAL_VAR.to_string(), handed.to_string())]);
        let kept = |said: &str| {
            let words = nothing_holds("unplaced-words");
            std::fs::write(&words, said).expect("the words are ours to write");
            let failure = RealRunner
                .run(
                    "sh",
                    &[
                        "-c",
                        r#"cat "$1" >&2; exit 1"#,
                        handed,
                        &words.display().to_string(),
                    ],
                    None,
                    &env,
                )
                .expect_err("the command exits non-zero");
            let _ = std::fs::remove_file(&words);
            *failure.ran.expect("the failure names its command")
        };

        let handed_back = kept("Error: ping failed as hunter'2 \n");
        assert_eq!(
            handed_back.why.as_deref(),
            Some("Error: ping failed as <redacted>")
        );
        assert!(
            handed_back
                .command
                .contains(r#"'cat "$1" >&2; exit 1' '<redacted>' "#),
            "the command line is kept around the password: {handed_back:?}"
        );

        for unseen in [
            "dsn arkham:tr0ub4dor@tcp(db.example.invalid:3306)/arkham",
            "url mysql://arkham:s3s4me@db.example.invalid/arkham",
            "url mysql://arkham:open sesame@db.example.invalid/arkham",
            "dsn arkham:correct\nhorse@tcp(db.example.invalid:3306)/arkham",
            "password=batterystaple",
            "pwd = \"w0rd\" and passwd: 'swordfish fortune'",
            "{\"Password\":\n  \"esc\\\"aped value\"}",
        ] {
            let said = format!("Error: the ledger is sealed\n{unseen}\n");
            assert_eq!(kept(&said).why.as_deref(), Some(WITHHELD), "on {said:?}");
        }
    }

    /// A command line is shown on one line, in a terminal row and in the
    /// watcher's log, and pasted into a shell it runs with the arguments the
    /// program was given, even where one holds a line break, a quote or a
    /// character that moves the terminal or turns text round.
    #[test]
    fn an_unplaced_failure_keeps_its_command_on_one_line_as_a_shell_reads_it() {
        let args = [
            "-c",
            "exit 1",
            "the\nledger",
            "it's\tan\u{1b}[2J",
            "\u{202e}gnp.exe",
            r"\x41",
        ];
        let failure = RealRunner
            .run("sh", &args, None, &Env::new())
            .expect_err("the command exits non-zero");
        let command = failure.ran.expect("the failure names its command").command;

        assert_eq!(
            command,
            r"-c 'exit 1' $'the\nledger' $'it\'s\tan\x1b[2J' $'\xe2\x80\xaegnp.exe' '\x41'"
        );
        let pasted = std::process::Command::new("bash")
            .args(["-c", &format!(r"printf '%s\0' {command}")])
            .output()
            .expect("bash runs");
        let read = String::from_utf8(pasted.stdout).expect("bash wrote the arguments back");
        assert_eq!(read.split_terminator('\0').collect::<Vec<_>>(), args);
    }

    /// What bd said reaches a terminal row and two logs, and could quote a
    /// tracker's own text back. A control character in it is kept as its
    /// escape, so it cannot move a terminal or start a log line of its own.
    /// The lines it said on stay lines.
    #[test]
    fn an_unplaced_failure_keeps_a_control_character_as_its_escape() {
        let failure = RealRunner
            .run(
                "sh",
                &[
                    "-c",
                    r"printf 'Error: \033[31mseal\red\n\tat the \342\200\256ledger\342\200\250kept' >&2; exit 1",
                ],
                None,
                &Env::new(),
            )
            .expect_err("the command exits non-zero");

        assert_eq!(
            failure
                .ran
                .and_then(|ran| ran.why)
                .expect("the failure keeps what was said"),
            "Error: \\u{1b}[31mseal\\red\n\\tat the \\u{202e}ledger\\u{2028}kept"
        );
    }

    /// A command that writes pages of stderr keeps the start of it, and says
    /// it was cut.
    #[test]
    fn an_unplaced_failure_keeps_only_the_start_of_a_long_answer() {
        let failure = RealRunner
            .run(
                "sh",
                &["-c", "printf 'é%.0s' $(seq 5000) >&2; exit 1"],
                None,
                &Env::new(),
            )
            .expect_err("the command exits non-zero");

        let said = failure
            .ran
            .and_then(|ran| ran.why)
            .expect("the failure keeps what was said");
        assert_eq!(said.chars().count(), SAID_AT_MOST + 1);
        assert!(said.ends_with('…'), "the cut is marked: {said}");
    }

    #[test]
    fn a_pull_request_or_repository_github_does_not_have_is_gone() {
        for said in [
            "GraphQL: Could not resolve to a PullRequest with the number of 99. \
             (repository.pullRequest)",
            "gh: Could not resolve to a Repository with the name 'example/arc'.",
        ] {
            let failure = RunFailure::from_exit("gh", Some(1), said);
            assert_eq!(failure.kind, FailureKind::Gone, "{said}");
            assert!(!failure.detail.contains("arc"), "{}", failure.detail);
        }
    }

    /// GitHub echoes the name it could not find, and a gate's writer chose
    /// that name, so its words are not GitHub's own: read as a rate limit,
    /// they would stop every look at that gate.
    #[test]
    fn a_name_github_does_not_have_is_gone_whatever_it_says() {
        let said = "gh: Could not resolve to a Repository with the name 'example/rate limit'.\n";

        assert_eq!(
            RunFailure::from_exit("gh", Some(1), said).kind,
            FailureKind::Gone
        );
        assert_eq!(
            RunFailure::from_exit("bd", Some(1), said).kind,
            FailureKind::Unavailable,
            "only GitHub's answer is gh's to report"
        );
    }

    /// herdr's failures name the pane, its workspace and the command asked of
    /// it, so its JSON is classified and then dropped like bd's text.
    #[test]
    fn herdrs_error_json_never_survives_into_the_failure() {
        for said in [NO_SUCH_PANE, PANE_BUSY] {
            let failure = classified(said);
            let shown = format!("{failure} {failure:?}");

            for leaked in ["agent_not", "wCW", "cli:agent", "\"error\""] {
                assert!(!shown.contains(leaked), "{leaked:?} survived into: {shown}");
            }
        }
    }

    /// The `PATH` is the fixture's rather than this machine's, because the
    /// assertion is an absence: something found anywhere settles the search
    /// wherever it sits, so a test asserting a program is *there* may
    /// inherit a `PATH` safely, and one asserting nothing is there may not.
    /// An inherited entry nothing may search would leave the search
    /// unestablished and turn this red for a reason nothing in it names.
    #[test]
    fn a_program_that_is_not_installed_says_nothing_is_installed() {
        let empty = a_directory_holding_nothing("with-no-program-in-it");
        let mut env = Env::new();
        env.insert(PATH.to_string(), empty.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], None, &env)
            .expect_err("nothing by that name is on PATH");
        std::fs::remove_dir_all(&empty).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::NotInstalled);
        assert_eq!(failure.program, "bdi-no-such-program");
    }

    /// A program on `PATH` that the kernel will not start is not a program
    /// nobody installed, and the reader's answer to the two is different:
    /// one is a machine that never had the thing, the other a machine that
    /// had it and lost it.
    #[test]
    fn a_program_that_is_there_and_will_not_start_is_told_apart_from_a_missing_one() {
        let program =
            std::env::temp_dir().join(format!("bdi-not-executable-{}", std::process::id()));
        std::fs::write(&program, "#!/bin/sh\nexit 0\n").expect("the file is ours to write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644))
            .expect("the mode is ours to set");

        let failure = RealRunner
            .run(&program.to_string_lossy(), &[], None, &Env::new())
            .expect_err("the file has no execute bit");
        std::fs::remove_file(&program).expect("the file is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// The empty working directory is the one a path join answers wrongly
    /// for: `"".join(".")` is `"."`, which is bdi's own directory and
    /// plainly there, so a probe that only joined would report the child
    /// entering somewhere it was never sent. `chdir` refuses it — measured
    /// `ENOENT` — and with the program absent as well, the reader would be
    /// told the machine has no `bd` and never told the directory was
    /// unusable.
    #[test]
    fn an_empty_working_directory_is_not_one_the_child_entered() {
        let empty = a_directory_holding_nothing("nothing-to-find-from-nowhere");
        let mut env = Env::new();
        env.insert(PATH.to_string(), empty.display().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], Some(Path::new("")), &env)
            .expect_err("an empty working directory is refused");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// A working directory that is not there raises the same `ENOENT` as a
    /// program that is not there, so the directory is asked after and it
    /// decides: a project whose path has gone is something the reader had
    /// and lost, and the silence `Absent` earns belongs to neither.
    ///
    /// It is not the program's failure either. `sh` is installed and fine,
    /// and the directory it was told to run in is bdi's own call, so the
    /// answer names the refusal and stops there rather than sending the
    /// reader to repair an `sh` that would have run anywhere else.
    #[test]
    fn a_directory_that_is_not_there_is_not_a_program_that_was_never_installed() {
        let gone = nothing_holds("no-such-directory");
        let failure = RealRunner
            .run("sh", &["-c", "true"], Some(&gone), &Env::new())
            .expect_err("the directory is not there");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// A program is installed and its interpreter is not. The kernel reports
    /// the interpreter's absence as the program's — `ENOENT`, the same as a
    /// name nothing holds — so the error alone would have called an
    /// installed provider one nobody installed, and given the reader the
    /// silence instead of the notice.
    #[test]
    fn a_program_whose_interpreter_is_missing_is_not_a_program_nobody_installed() {
        let (dir, program) = a_script_whose_interpreter_is_missing("by-its-path");

        let failure = RealRunner
            .run(&program.to_string_lossy(), &[], None, &Env::new())
            .expect_err("the interpreter is not there");
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// The `PATH` searched is the child's own. `environment` hands over
    /// whatever entering a project's directory produced, `PATH` included, so
    /// a program installed only where direnv puts it is installed — and
    /// asking the `PATH` `bdi` itself runs under would answer about a
    /// different set of binaries entirely.
    #[test]
    fn a_program_installed_only_on_the_childs_own_path_is_found_there() {
        let (dir, _) = a_script_whose_interpreter_is_missing("by-its-name");
        let mut env = Env::new();
        env.insert("PATH".to_string(), dir.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-broken-interpreter", &[], None, &env)
            .expect_err("the interpreter is not there");
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// A `PATH` entry that is relative names a directory under the child's
    /// own, because the child searched its `PATH` after entering that
    /// directory. Resolving one against `bdi`'s directory instead asks about
    /// somewhere nothing was ever installed, and answers `NotInstalled` for
    /// a program the child found and could not start.
    #[test]
    fn a_relative_path_entry_is_read_from_the_directory_the_child_entered() {
        let (dir, _) = a_script_whose_interpreter_is_missing("by-a-relative-entry");
        let under = dir.join("bin");
        std::fs::create_dir_all(&under).expect("the directory is ours to make");
        std::fs::rename(
            dir.join("bdi-broken-interpreter"),
            under.join("bdi-broken-interpreter"),
        )
        .expect("the file is ours to move");
        let mut env = Env::new();
        env.insert("PATH".to_string(), "bin".to_string());

        let failure = RealRunner
            .run("bdi-broken-interpreter", &[], Some(&dir), &env)
            .expect_err("the interpreter is not there");
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// A child that is forked shares every page `bdi` holds until one of them
    /// writes to it, so each page written afterwards costs a fault, and the
    /// fork itself copies the page tables. In a watcher holding hundreds of
    /// megabytes that is most of what it costs to start a child. The fixture
    /// runs in a process of its own, since a child that any other test forks
    /// shares the same pages.
    #[cfg(target_os = "linux")]
    #[test]
    fn starting_a_child_costs_nothing_for_the_memory_already_held() {
        let ran = Command::new(std::env::current_exe().expect("this binary has a path"))
            .args([
                "--exact",
                "--ignored",
                "--nocapture",
                "collect::run::tests::writing_to_memory_held_while_a_child_was_started",
            ])
            .output()
            .expect("this binary runs");

        let said = String::from_utf8_lossy(&ran.stdout);
        assert!(
            ran.status.success() && said.contains("1 passed"),
            "{said}{}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "the subject of starting_a_child_costs_nothing_for_the_memory_already_held, which runs it"]
    fn writing_to_memory_held_while_a_child_was_started() {
        const PAGE: usize = 4096;
        const PAGES: usize = 16 * 1024;
        let mut held = vec![1_u8; PAGES * PAGE];
        let path = std::env::var(PATH).expect("the tests run with a PATH");
        let env = Env::from([(PATH.to_string(), path)]);

        RealRunner
            .run("true", &[], Some(&std::env::temp_dir()), &env)
            .expect("true is on the PATH");
        let before = faults_on_this_thread();
        for page in held.chunks_mut(PAGE) {
            page[0] = std::hint::black_box(2);
        }
        let faulted = faults_on_this_thread() - before;

        assert!(
            faulted < PAGES / 10,
            "writing {PAGES} pages after starting a child took {faulted} faults"
        );
    }

    #[cfg(target_os = "linux")]
    fn faults_on_this_thread() -> usize {
        // SAFETY: `getrusage` writes only the struct it is handed, and an
        // all-zero `rusage` is a valid one.
        let used = unsafe {
            let mut used: libc::rusage = std::mem::zeroed();
            assert_eq!(libc::getrusage(libc::RUSAGE_THREAD, &mut used), 0);
            used
        };
        usize::try_from(used.ru_minflt).expect("a count of faults is not negative")
    }

    /// Neither a file that may not be run nor a script whose interpreter has
    /// gone ends the child's search, and each is passed over for one further
    /// along that runs.
    #[test]
    fn a_program_that_cannot_run_is_passed_over_for_one_further_along_the_path() {
        let not_runnable = a_program_without_its_execute_bit("ahead-on-the-path");
        let (interpreter_gone, _) = a_script_whose_interpreter_is_missing("ahead-on-the-path");
        let bash = RealRunner
            .run("bash", &["-c", "printf %s \"$BASH\""], None, &Env::new())
            .expect("bash is on the PATH");

        for (ahead, named) in [
            (&not_runnable, "bdi-without-its-execute-bit"),
            (&interpreter_gone, "bdi-broken-interpreter"),
        ] {
            let further_along = a_directory_holding_nothing("further-along-the-path");
            std::os::unix::fs::symlink(&bash, further_along.join(named))
                .expect("the link is ours to make");
            let path = std::env::join_paths([ahead, &further_along])
                .expect("neither directory holds a colon");
            let env = Env::from([(PATH.to_string(), path.to_string_lossy().into_owned())]);

            let said = RealRunner.run(named, &["-c", "echo further along"], None, &env);
            std::fs::remove_dir_all(ahead).expect("the directory is ours to remove");
            std::fs::remove_dir_all(&further_along).expect("the directory is ours to remove");

            assert_eq!(said.expect("the one further along runs"), "further along\n");
        }
    }

    /// Linux ends a child's search at a loop of links, rather than passing
    /// over it, so nothing further along is run in its place.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_loop_of_links_ends_the_search_for_a_program() {
        let bash = RealRunner
            .run("bash", &["-c", "printf %s \"$BASH\""], None, &Env::new())
            .expect("bash is on the PATH");
        let looping = a_directory_holding_nothing("a-loop-of-links");
        let further_along = a_directory_holding_nothing("beyond-a-loop-of-links");
        let named = "bdi-loop-of-links";
        std::os::unix::fs::symlink(named, looping.join(named)).expect("the link is ours to make");
        std::os::unix::fs::symlink(&bash, further_along.join(named))
            .expect("the link is ours to make");
        let path = std::env::join_paths([&looping, &further_along]).expect("neither holds a colon");
        let env = Env::from([(PATH.to_string(), path.to_string_lossy().into_owned())]);

        let said = RealRunner.run(named, &["-c", "echo further along"], None, &env);
        std::fs::remove_dir_all(&looping).expect("the directory is ours to remove");
        std::fs::remove_dir_all(&further_along).expect("the directory is ours to remove");

        said.expect_err("the search ends at the loop");
    }

    #[test]
    fn a_script_on_a_relative_path_entry_is_told_the_path_that_entry_gives_it() {
        let env = Env::from([(PATH.to_string(), "tests/shims".to_string())]);

        let said = RealRunner.run(
            "bdi-says-its-path",
            &[],
            Some(Path::new(env!("CARGO_MANIFEST_DIR"))),
            &env,
        );

        assert_eq!(
            said.expect("the script is there"),
            "tests/shims/bdi-says-its-path\n"
        );
    }

    #[test]
    fn a_script_is_told_the_slash_its_path_entry_ends_in() {
        let shims = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shims/");
        let env = Env::from([(PATH.to_string(), shims.to_string())]);

        let said = RealRunner.run("bdi-says-its-path", &[], None, &env);

        assert_eq!(
            said.expect("the script is there"),
            format!("{shims}/bdi-says-its-path\n")
        );
    }

    /// `/proc/self/cwd` is another directory to the child than to `bdi`,
    /// whether an entry names it or is a link to it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_path_entry_leading_to_the_childs_own_directory_is_read_as_the_child_reads_it() {
        let shims = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shims");
        let linked = a_directory_holding_nothing("a-link-into-proc");
        let link = linked.join("where-the-child-is");
        std::os::unix::fs::symlink("/proc/self/cwd", &link).expect("the link is ours to make");

        let said = [Path::new("/proc/self/cwd"), &link].map(|entry| {
            let entry = entry.display();
            let env = Env::from([(PATH.to_string(), format!("{entry}:{shims}"))]);
            (
                format!("{entry}/bdi-says-its-path\n"),
                RealRunner.run("bdi-says-its-path", &[], Some(Path::new(shims)), &env),
            )
        });
        std::fs::remove_dir_all(&linked).expect("the directory is ours to remove");

        for (expected, said) in said {
            assert_eq!(said.expect("the script is there"), expected);
        }
    }

    /// musl's search never hands a script to a shell.
    #[cfg(not(target_env = "musl"))]
    #[test]
    fn a_script_without_an_interpreter_line_is_run_by_a_shell() {
        let shims = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/shims");
        let env = Env::from([(PATH.to_string(), shims.to_string())]);

        let said = RealRunner.run(
            "bdi-no-interpreter-line",
            &[],
            Some(&std::env::temp_dir()),
            &env,
        );

        assert_eq!(said.expect("a shell runs it"), "a shell ran this\n");
    }

    #[test]
    fn a_program_is_told_the_name_it_was_asked_for_and_not_where_it_was_found() {
        let said = RealRunner
            .run("bash", &["-c", "echo \"$0\""], None, &Env::new())
            .expect("bash is on the PATH");

        assert_eq!(said, "bash\n");
    }

    /// A symlink whose target has gone is the plainest case of a program
    /// that is installed and broken: something put it there and something
    /// else took away what it points at. The spawn fails `ENOENT` like a
    /// name nothing holds, and asking whether the path resolves agrees with
    /// the error rather than correcting it.
    #[test]
    fn a_program_whose_symlink_dangles_is_installed_and_broken() {
        let program = std::env::temp_dir().join(format!("bdi-dangling-{}", std::process::id()));
        let _ = std::fs::remove_file(&program);
        std::os::unix::fs::symlink(nothing_holds("dangling-target"), &program)
            .expect("the link is ours to make");

        let failure = RealRunner
            .run(&program.to_string_lossy(), &[], None, &Env::new())
            .expect_err("the target is not there");
        std::fs::remove_file(&program).expect("the link is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// One `PATH` entry nothing may search is enough to refuse the spawn,
    /// on a machine holding no such program anywhere. The entry need not be
    /// the only one or the first: the child tries every entry, and the
    /// refusal it comes back with is whichever of `EACCES` and `ENOENT` the
    /// libc chose to carry out of the search.
    ///
    /// The probe cannot see past that entry either — `lstat` wants the same
    /// search permission `execve` was refused — and that is the point rather
    /// than a gap: nothing here establishes an installation, so nothing may
    /// be said of one. The reader who is told bd is installed goes hunting a
    /// bd that was never on the machine.
    #[test]
    fn a_spawn_no_search_could_reach_says_nothing_about_an_installation() {
        let locked = an_unsearchable_directory("nothing-inside-it");
        let mut env = Env::new();
        env.insert(PATH.to_string(), locked.display().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], None, &env)
            .expect_err("the one directory on PATH cannot be searched");
        make_searchable_again(&locked);

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// A call the child was refused before it looked anywhere, on a machine
    /// where the program is genuinely absent. The search answers, truthfully
    /// and about something else, and answering with it would report a
    /// malformed call as an absent installation — the one failure that is
    /// not a finding, so the reader would lose the notice as well as the
    /// reason. A NUL byte in an argument is the refusal bdi can be handed.
    #[test]
    fn a_call_refused_before_the_child_looked_is_not_an_absent_installation() {
        let empty = a_directory_holding_nothing("nothing-to-find");
        let mut env = Env::new();
        env.insert(PATH.to_string(), empty.display().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &["a\0b"], None, &env)
            .expect_err("a NUL byte in an argument is refused before the search");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// The argument is not the only place a NUL byte reaches, and the cut is
    /// not a list of the places: `std` builds the environment into the call
    /// too, and refuses the whole call the same way and with the same
    /// absent errno. A cut that named the argument would pass this.
    #[test]
    fn a_nul_byte_in_the_environment_is_refused_before_the_child_looked_too() {
        let empty = a_directory_holding_nothing("nothing-to-find-either");
        let mut env = Env::new();
        env.insert(PATH.to_string(), empty.display().to_string());
        env.insert("BDI_NUL".to_string(), "a\0b".to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], None, &env)
            .expect_err("a NUL byte in the environment is refused before the search");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// A call bdi could not build says nothing about the machine whatever
    /// the search found, so the arm that finds the program answers it the
    /// same way as the arm that does not. Told otherwise, a reader is sent
    /// to repair a bd that is installed and fine.
    #[test]
    fn a_call_refused_before_the_child_looked_is_not_an_installation_that_refused() {
        let dir = a_program_without_its_execute_bit("beside-a-call-we-broke");
        let mut env = Env::new();
        env.insert(PATH.to_string(), dir.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-without-its-execute-bit", &["a\0b"], None, &env)
            .expect_err("a NUL byte in an argument is refused before the search");
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// The errors a search can end on are the platform's and unspecified, so
    /// nothing here reads the number: a refusal carrying one nobody has
    /// placed is answered by the search, which completed and found nothing.
    /// An argument list too long for the kernel is such a refusal — it is
    /// `E2BIG`, which no `PATH` search produces and no list here names.
    ///
    /// The limit this states is real. A fork the system will not give
    /// carries an errno too, and is answered the same way, so a machine out
    /// of processes and genuinely without `bd` is told `bd` is absent —
    /// which is true, and silent about the exhaustion. Nothing in a spawn's
    /// answer separates that from a search, and the alternative is to
    /// default to `Unstartable`, which tells a machine holding no `bd` that
    /// a `bd` it does not have would not start.
    #[test]
    fn a_refusal_nothing_can_place_is_answered_by_the_search_that_completed() {
        let empty = a_directory_holding_nothing("nothing-to-find-at-all");
        let mut env = Env::new();
        env.insert(PATH.to_string(), empty.display().to_string());
        let far_too_long = "x".repeat(128 * 1024);
        let arguments: Vec<&str> = (0..256).map(|_| far_too_long.as_str()).collect();

        let failure = RealRunner
            .run("bdi-no-such-program", &arguments, None, &env)
            .expect_err("nothing on PATH holds it and the arguments are too long anyway");

        assert_eq!(
            failure.kind,
            FailureKind::NotInstalled,
            "the spawn answered {:?}",
            failure.detail
        );
    }

    /// A process out of descriptors cannot make the pipes a child's output
    /// comes back on, so the spawn fails in bdi before bd runs. The program
    /// installed under the name is fine, and a reader told otherwise goes
    /// looking for a bd to repair while the cause is bdi's own limit.
    #[test]
    fn a_spawn_refused_for_want_of_descriptors_says_nothing_of_the_program() {
        for exhausted in [libc::EMFILE, libc::ENFILE] {
            let refusal = std::io::Error::from_raw_os_error(exhausted);

            let failure = RunFailure::could_not_start("sh", &[], None, &Env::new(), &refusal);

            assert_eq!(failure.kind, FailureKind::Unstartable, "{refusal}");
        }
    }

    /// The other half of the same errno, and the reason the probe is asked
    /// on every refusal rather than on `ENOENT` alone: a program that is
    /// plainly there without its execute bit fails `EACCES` too, and there
    /// the search permission the probe needs is the one it has. So `lstat`
    /// answers, the installation is established, and the reader is told the
    /// thing they can act on.
    #[test]
    fn a_program_found_on_path_without_its_execute_bit_is_installed_and_broken() {
        let dir = a_program_without_its_execute_bit("on-its-own");
        let mut env = Env::new();
        env.insert(PATH.to_string(), dir.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-without-its-execute-bit", &[], None, &env)
            .expect_err("the file has no execute bit");
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// A `PATH` entry nothing may search sits beside one holding the program,
    /// and the spawn is refused on the search rather than on the program. The
    /// entry that answered is the one that decides: the child would have
    /// tried every entry, so an installation found at any of them is found,
    /// and one broken entry does not blind the reader to a bd they can see.
    #[test]
    fn an_unsearchable_entry_does_not_hide_a_program_another_entry_holds() {
        let locked = an_unsearchable_directory("beside-one-that-answers");
        let dir = a_program_without_its_execute_bit("beside-one-that-refuses");
        let mut env = Env::new();
        env.insert(
            PATH.to_string(),
            format!("{}:{}", locked.display(), dir.display()),
        );

        let failure = RealRunner
            .run("bdi-without-its-execute-bit", &[], None, &env)
            .expect_err("one entry cannot be searched and the other holds no executable");
        make_searchable_again(&locked);
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// The distinction the libcs do not report the same way, asked of the
    /// search itself. A directory that will not be searched leaves the
    /// question open where one that answers and holds nothing closes it, and
    /// the `lstat` refuses alike on both platforms where the spawn's own
    /// error is `EACCES` on one and `ENOENT` on the other.
    #[test]
    fn a_directory_that_refuses_the_search_is_not_one_that_holds_nothing() {
        let locked = an_unsearchable_directory("which-will-not-say");
        let open = a_directory_holding_nothing("which-says-so");

        let refused = under_that_name(&locked.join("bdi-no-such-program"));
        let answered = under_that_name(&open.join("bdi-no-such-program"));
        make_searchable_again(&locked);
        std::fs::remove_dir_all(&open).expect("the directory is ours to remove");

        assert_eq!(refused, UnderThatName::Unestablished);
        assert_eq!(answered, UnderThatName::Nothing);
    }

    /// A working directory that is there and will not be entered, against a
    /// `PATH` of absolute entries the search can complete without it. The
    /// child never ran from there, so the completeness is `bdi`'s and not
    /// the child's and says nothing about the machine — and the directory
    /// has to be asked after in its own right to keep that so, because
    /// `is_dir` answers yes for a directory nothing may enter and the
    /// `EACCES` that used to catch it is no longer read.
    #[test]
    fn a_working_directory_nothing_may_enter_is_not_a_search_that_found_nothing() {
        let locked = an_unsearchable_directory("with-no-way-in");
        let open = a_directory_holding_nothing("that-the-search-reaches");
        let mut env = Env::new();
        env.insert(PATH.to_string(), open.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], Some(&locked), &env)
            .expect_err("the working directory cannot be entered");
        make_searchable_again(&locked);
        std::fs::remove_dir_all(&open).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// An empty `PATH` entry names the working directory, which is POSIX and
    /// what the child did. The search has to look there as well, or a bd
    /// sitting in the project's own directory is a bd the reader is told
    /// they never installed.
    ///
    /// The overlay sets `PATH` to nothing rather than leaving it out, and
    /// the two are different questions: an overlay without the key falls
    /// through to `bdi`'s own, which under `cargo test` is a dev shell with
    /// a real bd on it, so such a test asks about this machine instead of
    /// about its fixture and passes without reaching the empty entry.
    #[test]
    fn an_empty_path_entry_is_the_directory_the_child_entered() {
        let dir = a_program_without_its_execute_bit("named-by-an-empty-entry");
        let mut env = Env::new();
        env.insert(PATH.to_string(), String::new());

        let failure = RealRunner
            .run("bdi-without-its-execute-bit", &[], Some(&dir), &env)
            .expect_err("the file has no execute bit");
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::InstalledUnstartable);
    }

    /// The refusal reaching the search through the entry rather than through
    /// the directory the child entered: this one it did enter, and a
    /// relative entry under it is what nothing may search. The answer is the
    /// same as for an absolute entry because it is the same refusal, and
    /// scoring it as an absence instead would tell a reader whose bd sits in
    /// that very directory that they never installed one.
    #[test]
    fn a_relative_path_entry_that_refuses_the_search_is_not_an_absence() {
        let dir = std::env::temp_dir().join(format!("bdi-entered-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the directory is ours to make");
        let locked = dir.join("bin");
        std::fs::create_dir_all(&locked).expect("the directory is ours to make");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644))
            .expect("the mode is ours to set");
        let mut env = Env::new();
        env.insert(PATH.to_string(), "bin".to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], Some(&dir), &env)
            .expect_err("the one directory on PATH cannot be searched");
        make_searchable_again(&locked);
        std::fs::remove_dir_all(&dir).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// A `PATH` entry that is a file rather than a directory holds nothing,
    /// and one machine with one absence gets one answer wherever that entry
    /// sits. What the child answers with does turn on where it sat, and is
    /// why this is asked from both sides: measured on glibc 2.42 on
    /// 2026-09-04, the file ahead of a directory leaves the directory's
    /// `ENOENT` to be carried out, and the file behind it carries its own
    /// `ENOTDIR`. Darwin answers `ENOENT` to both. None of that reaches the
    /// verdict, which is the point — the position of a junk entry is not a
    /// fact about whether a program is installed, and neither is the libc.
    #[test]
    fn a_path_entry_that_is_not_a_directory_holds_nothing_wherever_it_sits() {
        let file = std::env::temp_dir().join(format!("bdi-not-a-directory-{}", std::process::id()));
        std::fs::write(&file, "").expect("the file is ours to write");
        let empty = a_directory_holding_nothing("beside-a-file");

        for path in [
            format!("{}:{}", file.display(), empty.display()),
            format!("{}:{}", empty.display(), file.display()),
        ] {
            let mut env = Env::new();
            env.insert(PATH.to_string(), path.clone());

            let failure = RealRunner
                .run("bdi-no-such-program", &[], None, &env)
                .expect_err("neither entry on PATH holds it");

            assert_eq!(failure.kind, FailureKind::NotInstalled, "PATH was {path}");
        }
        std::fs::remove_file(&file).expect("the file is ours to remove");
    }

    /// Every other way the search can fail is the search failing, not the
    /// search finding nothing — a link that loops here, and elsewhere a name
    /// too long to exist or a process with no file descriptors left. The
    /// kernel refuses the spawn on it rather than searching past it, and
    /// nothing about the machine is established either way.
    #[test]
    fn a_path_entry_the_search_cannot_resolve_establishes_nothing() {
        let looping = std::env::temp_dir().join(format!("bdi-loop-a-{}", std::process::id()));
        let back = std::env::temp_dir().join(format!("bdi-loop-b-{}", std::process::id()));
        let _ = std::fs::remove_file(&looping);
        let _ = std::fs::remove_file(&back);
        std::os::unix::fs::symlink(&back, &looping).expect("the link is ours to make");
        std::os::unix::fs::symlink(&looping, &back).expect("the link is ours to make");
        let mut env = Env::new();
        env.insert(PATH.to_string(), looping.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], None, &env)
            .expect_err("the one entry on PATH points at itself");
        std::fs::remove_file(&looping).expect("the link is ours to remove");
        std::fs::remove_file(&back).expect("the link is ours to remove");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    /// A directory holding one file named as a program, without the execute
    /// bit that would let it run.
    fn a_program_without_its_execute_bit(named: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bdi-no-execute-bit-{named}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the directory is ours to make");
        let program = dir.join("bdi-without-its-execute-bit");
        std::fs::write(&program, "#!/bin/sh\nexit 0\n").expect("the file is ours to write");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o644))
            .expect("the mode is ours to set");
        dir
    }

    /// A directory that is there, may be searched, and holds nothing.
    fn a_directory_holding_nothing(named: &str) -> PathBuf {
        let empty = std::env::temp_dir().join(format!("bdi-empty-{named}-{}", std::process::id()));
        std::fs::create_dir_all(&empty).expect("the directory is ours to make");
        empty
    }

    /// A directory nothing may search.
    fn an_unsearchable_directory(named: &str) -> PathBuf {
        let locked =
            std::env::temp_dir().join(format!("bdi-locked-{named}-{}", std::process::id()));
        std::fs::create_dir_all(&locked).expect("the directory is ours to make");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o644))
            .expect("the mode is ours to set");
        locked
    }

    /// Put the mode back before removing it, since nothing may look inside a
    /// directory it cannot search, this test process included.
    fn make_searchable_again(locked: &Path) {
        std::fs::set_permissions(locked, std::fs::Permissions::from_mode(0o755))
            .expect("the mode is ours to set");
        std::fs::remove_dir_all(locked).expect("the directory is ours to remove");
    }

    /// A directory holding one executable script naming an interpreter that
    /// is not there, and the path to it.
    fn a_script_whose_interpreter_is_missing(named: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "bdi-broken-interpreter-{named}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("the directory is ours to make");
        let program = dir.join("bdi-broken-interpreter");
        let _ = std::fs::remove_file(&program);
        std::os::unix::fs::symlink(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/shims/bdi-broken-interpreter"
            ),
            &program,
        )
        .expect("the link is ours to make");
        (dir, program)
    }

    /// Both missing at once. A directory that was never there to look in is
    /// no evidence that nothing is installed, so the answer is the one that
    /// does not cost the reader a notice — and it is no evidence that
    /// anything *is* installed either, so it is the one that claims neither.
    #[test]
    fn a_missing_program_in_a_missing_directory_is_reported_as_the_directory() {
        let gone = nothing_holds("no-such-directory-either");
        let empty = a_directory_holding_nothing("with-no-program-in-it-either");
        let mut env = Env::new();
        env.insert(PATH.to_string(), empty.to_string_lossy().to_string());

        let failure = RealRunner
            .run("bdi-no-such-program", &[], Some(&gone), &env)
            .expect_err("neither the directory nor the program is there");
        std::fs::remove_dir_all(&empty).expect("the directory is ours to remove");

        assert_eq!(failure.kind, FailureKind::Unstartable);
    }

    #[test]
    fn the_fake_records_the_directory_and_environment_it_was_called_with() {
        let runner = FakeRunner::default().with("bd whoami", "someone");
        let mut env = Env::new();
        env.insert("K".to_string(), "v".to_string());

        runner
            .run("bd", &["whoami"], Some(Path::new("/tmp/proj")), &env)
            .unwrap();

        let call = runner.call("bd whoami");
        assert_eq!(call.cwd.as_deref(), Some(Path::new("/tmp/proj")));
        assert_eq!(call.env, env);
    }
}
