//! The environment each project's tracker is read in.
//!
//! One capture per project: `bdi`'s own environment, or what entering the
//! project's directory produces — by a command its config names, or by the
//! one its directory implies — with its credential command replacing the
//! password in any of them. Every question asked with it is in `bd`.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::collect::run::{found_on_path, Env, FailureKind, RunFailure, Runner, PATH};
use crate::collect::tracker::OpenFailure;
use crate::config::{Command, Project, Server};

/// What `bdi` runs inside a project's environment command to read the
/// environment back. NUL-separated, because a value may hold a newline.
///
/// It is appended rather than written by the reader, so a config names the
/// wrapper — `direnv exec .`, `nix develop -c`, `mise exec --` — and every
/// one of those composes with it the same way: each is a program that runs
/// the rest of its own argv, so appending two more words is all it takes.
const PROBE: &str = "env -0";

/// The variable bd authenticates its Dolt server with.
///
/// No subprocess `bdi` launches inherits it — `git`, `herdr` and a project's
/// own `credential_command` are all arbitrary programs that were never given
/// a tracker's password and have no business holding one.
pub const CREDENTIAL_VAR: &str = "BEADS_DOLT_PASSWORD";

/// The variable bd reads to find a tracker. It outranks the working
/// directory, so a project is read from the directory `bdi` chose only where
/// no inherited value overrules it.
pub const TRACKER_VAR: &str = "BEADS_DIR";

/// The variable that tells bd to keep its events journal, which outranks the
/// tracker's own `events-journal` setting.
const EVENTS_JOURNAL_VAR: &str = "BD_EVENTS_JOURNAL";

/// Which tracker is read and what authenticates to it are one identity, and
/// inheriting either half reaches another project's database. So the runner
/// tells every child both or neither, whatever program the child is: a
/// tracker's credential is kept from `herdr`, `direnv` and a project's own
/// `credential_command` as much as from another project's bd.
pub const NEVER_INHERITED: [&str; 2] = [CREDENTIAL_VAR, TRACKER_VAR];

/// The credential the shell `bdi` was launched from holds, which a project
/// configuring none reaches its tracker on.
pub fn ambient_credential() -> Option<String> {
    std::env::var(CREDENTIAL_VAR).ok()
}

/// The variables bd reads as config that say who is writing rather than
/// where: the actor a response is recorded under.
const SAYS_WHO: [&str; 2] = ["BEADS_ACTOR", "BD_ACTOR"];

/// Whether bd could take `name` as a choice of tracker. bd reads its server
/// and database from `BEADS_` variables, and any config key from a `BD_` one,
/// so every one of those counts bar the credential, which only authenticates,
/// and the actor.
fn picks_a_tracker(name: &str) -> bool {
    (name.starts_with("BEADS_") || name.starts_with("BD_"))
        && name != CREDENTIAL_VAR
        && !SAYS_WHO.contains(&name)
}

/// Take the caller's choice of tracker out of `bdi`'s own environment, so no
/// child started after this inherits it: not the command that enters the
/// project's directory, and not bd.
///
/// A permission rule naming a project reads the command line, and a variable
/// the caller exported is not on it. What entering the directory sets still
/// reaches bd, because that is the project's own config.
pub fn forget_the_callers_tracker() {
    let chosen: Vec<_> = std::env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| name.to_str().is_some_and(picks_a_tracker))
        .collect();
    for name in chosen {
        std::env::remove_var(name);
    }
}

/// The environment one project's tracker is read with.
///
/// A shell that has entered the project's directory is already configured for
/// its tracker — the mechanism loads the flake, the bd version, and whatever
/// holds the password — so `bdi` reproduces entering the directory rather
/// than reconstructing what entering it would have produced, and the project
/// entry says nothing about what the secret is called or where it lives.
///
/// How the directory is entered comes from the config where a project names
/// an `environment_command`, and from the directory itself where it does not
/// and [`detected`] can see how. Both arrive here as a [`Command`] and are
/// captured, parsed and failed identically; the config wins, because a reader
/// who has said how a project is entered has said it.
///
/// Which mechanism it is stays the config's to name and not `bdi`'s to know.
/// direnv, nix and mise all run a command in an environment, so all three are
/// reached by naming them and by no code here.
///
/// A project neither names a command for nor implies one is read with `bdi`'s
/// own environment, and nothing is run to find that out: a machine with bd
/// and nothing else reads its tracker. `-C` naming the tracker outright is
/// what makes that safe, because a credential belonging to another tracker
/// can only fail to authenticate against the right database, never open the
/// wrong one.
///
/// Captured once per project rather than by wrapping every call, because
/// `direnv exec` reloads the directory each time it runs. Measured against a
/// worktree of this repository on 2026-09-04: 136 to 177 milliseconds warm,
/// 1557ms on the first load after the `.envrc` was allowed, and 3 to 5ms for
/// a project with no `.envrc` at all. It also confines a project whose
/// `.envrc` writes to stdout to this one call, whose parser tolerates it,
/// rather than to every answer bd gives.
///
/// A `credential_command` answers after the environment command rather than
/// instead of it, so the two compose: one says how to reach the environment,
/// the other replaces one variable in it. Naming both was refused while the
/// environment was a mechanism, because a credential answering instead of
/// direnv or after it was a precedence nothing on the screen said. A command
/// has no such question — the password is whatever the credential command
/// last wrote.
///
/// The ambient credential underneath all three is what lets a single-tracker
/// setup configure nothing at all.
///
/// A project that asked to be entered and could not be gets no environment at
/// all, and no bd is run for it. Falling back to `bdi`'s own would read that
/// project's tracker with a bd it did not ask for, and reading is not free:
/// a bd older than 1.3.0 rewrites `.beads/.local_version` and runs its schema
/// auto-migration on finding itself newer than the bd that last opened a
/// tracker, before the subcommand and whatever the subcommand is, `--readonly`
/// included. What the reader gets instead is the project reported as having
/// asked for an environment `bdi` could not produce, which is a sentence they
/// can act on rather than a tracker they cannot put back.
///
/// The credential command does not run either, and the order is what says so:
/// a project with no environment has nothing to be read, so running an
/// arbitrary command a config named would be a side effect spent on a read
/// that is not going to happen.
///
/// A credential command that will not run fails the project the same way, and
/// loses its kind at the same point and for the same reason: bd is reached
/// after both steps, so a kind read from either would classify a program the
/// reader was never asking about.
pub fn tracker_env(
    runner: &dyn Runner,
    project: &Project,
    ambient: Option<&str>,
    cache: Option<&EnvironmentCache>,
) -> Result<Env, OpenFailure> {
    let mut env = ambient.map_or_else(Env::new, |password| {
        Env::from([(CREDENTIAL_VAR.to_string(), password.to_string())])
    });
    if project.server.is_some() {
        kept_for_a_server(&project.path).map_err(|_| OpenFailure::NoEnvironment { error: None })?;
    }
    if let Some(command) = project
        .environment_command
        .clone()
        .or_else(|| detected(&project.path))
    {
        let entered_by_direnv = command.words() == DIRENV_ENTERING_THE_DIRECTORY;
        let enter = || {
            let captured = entering(&project.path, runner, &command).map_err(no_environment)?;
            if !entered_by_direnv {
                return Ok((captured, None));
            }
            let envrc = captured
                .get(LOADED_FROM)
                .and_then(|envrc| said_in(Path::new(envrc)));
            match direnv_loads_the_envrc(&project.path, runner).map_err(no_environment)? {
                Some(configured) => {
                    Ok((captured, envrc.map(|envrc| Allowed { configured, envrc })))
                }
                None => Err(OpenFailure::NoEnvironment { error: None }),
            }
        };
        let captured = match cache.filter(|_| entered_by_direnv) {
            Some(cache) => cache.recall_or_enter(&project.path, runner, enter)?,
            None => enter()?.0,
        };
        env.extend(captured);
    }
    if let Some(server) = &project.server {
        env.extend(where_it_sits(server));
    }
    if project.events_journal {
        env.insert(EVENTS_JOURNAL_VAR.to_string(), "1".to_string());
    }
    if let Some(command) = &project.credential_command {
        let password = runner
            .run("sh", &["-c", command], Some(&project.path), &lending(&env))
            .map_err(|_| OpenFailure::NoCredential)?;
        env.insert(
            CREDENTIAL_VAR.to_string(),
            password.trim_end_matches(['\r', '\n']).to_string(),
        );
    }
    Ok(env)
}

/// A command run to set up the environment failed, carrying the error the
/// operating system refused to start it with, which is all of a failed
/// command that the reader is shown.
///
/// Nothing the command wrote is kept. An environment command may produce
/// the tracker's password itself, and `bdi` was never handed that password,
/// so it cannot take it out of what the command said.
fn no_environment(failure: RunFailure) -> OpenFailure {
    let never_started = matches!(
        failure.kind,
        FailureKind::NotInstalled | FailureKind::Unstartable | FailureKind::InstalledUnstartable
    );
    OpenFailure::NoEnvironment {
        error: never_started
            .then(|| failure.ran.and_then(|ran| ran.why))
            .flatten(),
    }
}

/// What a tracker with no checkout keeps in the directory `bdi` reads it
/// from. bd finds a tracker only from a `.beads` holding a `metadata.json` or
/// a `config.yaml`, and this one says no more than that the tracker is on a
/// server, so that where on it comes from [`where_it_sits`] alone.
///
/// An empty `config.yaml` would do as much, but bd 1.3.0 then reads a
/// tracker on a server only where its host is not this machine's.
const ON_A_SERVER: &str = r#"{"backend":"dolt","dolt_mode":"server"}"#;

/// Make the directory a tracker on a server is read from, where it is not
/// already made. bd writes its locks there, so it is `bdi`'s own rather than
/// anywhere shared.
fn kept_for_a_server(dir: &Path) -> std::io::Result<()> {
    let beads = dir.join(".beads");
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIRECTORY)
        .create(&beads)?;
    let metadata = beads.join("metadata.json");
    if std::fs::read(&metadata).is_ok_and(|held| held == ON_A_SERVER.as_bytes()) {
        return Ok(());
    }
    written_whole(&metadata, |writing| {
        writing.write_all(ON_A_SERVER.as_bytes())
    })
}

/// Writes `file` under a name no other writer uses and renames it into
/// place, so a reader finds the old contents or the new and never part of
/// either, even while another thread of this process writes the same file.
fn written_whole(
    file: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let partial = file.with_extension(format!(
        "{}.{}",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    write(
        &mut std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(PRIVATE_FILE)
            .open(&partial)?,
    )?;
    std::fs::rename(partial, file)
}

/// Where this user's trackers on a server are read from, one directory per
/// database, beside the environments [`EnvironmentCache`] keeps. Whatever is
/// there `bdi` makes again when it is gone.
pub fn trackers_kept_here() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache/beady-eye/trackers"))
}

/// The variables bd reads where a tracker sits before anything in its
/// `.beads`, so they say it whatever an environment command produced.
fn where_it_sits(server: &Server) -> Env {
    [
        ("BEADS_DOLT_SERVER_HOST", server.host.clone()),
        ("BEADS_DOLT_SERVER_PORT", server.port.to_string()),
        ("BEADS_DOLT_SERVER_DATABASE", server.database.clone()),
        ("BEADS_DOLT_SERVER_USER", server.user.clone()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect()
}

/// What entering each project's directory produced on an earlier run, kept
/// on disk so a one-shot read does not pay for re-sourcing an unchanged
/// `.envrc`.
///
/// A kept environment is used only where it was captured under the same
/// environment `bdi` now hands its children, and only once direnv has brought
/// it up to date. direnv's watches cover the `.envrc`, its allow record, and
/// whatever the `.envrc` watches, which is how a `dotenv` file or a flake lock
/// is noticed.
///
/// Only [`DIRENV_ENTERING_THE_DIRECTORY`] is kept. Nothing else can say
/// when what another command produced stopped being current, and direnv
/// answers about the directory it is asked in, so a command entering any
/// other would be checked against the wrong one.
///
/// Whatever cannot be trusted is captured afresh rather than guessed at: no
/// file, one that will not parse, a direnv that will not answer or answers in
/// words `bdi` cannot read. A cache that cannot be written is one the next run
/// does not find.
///
/// No variable `bdi` merely inherited reaches the disk, because whatever
/// launched it may be carrying a secret no project set. The environment it
/// hands its children is kept as a digest, and a capture as what entering the
/// directory changed in it. A run whose digest matches holds that environment
/// already, so it rebuilds the capture whole.
pub struct EnvironmentCache {
    dir: PathBuf,
    handed: Env,
    /// Whether this run has looked for stale captures yet.
    swept: AtomicBool,
}

/// One project's capture as the cache holds it: the digest of what it was
/// captured under, and what entering the directory set and unset there.
#[derive(Serialize, Deserialize)]
struct Kept {
    path: PathBuf,
    handed: String,
    allowed: Allowed,
    set: Env,
    unset: BTreeSet<String>,
}

impl Kept {
    fn of(path: &Path, handed: &Env, captured: &Env, allowed: Allowed) -> Self {
        Self {
            path: path.to_path_buf(),
            handed: digest_of(handed),
            allowed,
            set: captured
                .iter()
                .filter(|(name, _)| *name != RECORDS_WHAT_IT_OVERRODE)
                .filter(|(name, value)| handed.get(*name) != Some(*value))
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
            unset: handed
                .keys()
                .filter(|name| !captured.contains_key(*name))
                .cloned()
                .collect(),
        }
    }

    fn captured_under(&self, handed: &Env) -> Env {
        let mut captured = handed.clone();
        captured.retain(|name, _| !self.unset.contains(name));
        captured.extend(self.set.clone());
        captured
    }
}

/// What direnv allowing a capture rested on when it was kept: its own
/// configuration, and what the `.envrc` it loaded said, read before direnv
/// was asked whether it loads it.
///
/// direnv allows an `.envrc` for what it says, and judges a kept capture
/// current by modification times to the whole second, so an `.envrc` edited
/// within the second it was captured in is seen only by what it says.
#[derive(Serialize, Deserialize)]
struct Allowed {
    configured: Configured,
    envrc: String,
}

impl Allowed {
    /// Whether direnv still allows `captured` for what it allowed it for.
    fn still_holds(&self, captured: &Env) -> bool {
        self.configured.still_holds()
            && captured
                .get(LOADED_FROM)
                .and_then(|envrc| said_in(Path::new(envrc)))
                .is_some_and(|envrc| envrc == self.envrc)
    }
}

/// A digest of what `file` says, where it can be read.
fn said_in(file: &Path) -> Option<String> {
    let said = std::fs::read(file).ok()?;
    Some(
        Sha256::digest(said)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// direnv's own configuration as it stood when a capture was made: the
/// directory direnv said it reads it from, and what its files there said.
///
/// A whitelist there allows an `.envrc` as `direnv allow` does, and
/// `direnv export json` says nothing to a kept capture when an entry is
/// removed, while `direnv status` reports the `.envrc` no longer allowed.
/// Measured on direnv 2.38.2, 2026-12-02. So a capture made under other
/// configuration is no capture.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Configured {
    dir: Option<PathBuf>,
    said: String,
}

impl Configured {
    fn read_from(dir: Option<PathBuf>) -> Self {
        let said: Env = dir
            .iter()
            .flat_map(|dir| DIRENVS_CONFIG_FILES.map(|name| (name, dir.join(name))))
            .filter_map(|(name, file)| {
                let read = std::fs::read(file).ok()?;
                Some((
                    name.to_string(),
                    String::from_utf8_lossy(&read).into_owned(),
                ))
            })
            .collect();
        Self {
            dir,
            said: digest_of(&said),
        }
    }

    /// Whether direnv's configuration still says what it said. Where direnv
    /// named no directory, nothing can say, so it is taken to have moved.
    fn still_holds(&self) -> bool {
        self.dir.is_some() && Self::read_from(self.dir.clone()) == *self
    }
}

/// The files direnv reads its configuration from, the second its older name.
const DIRENVS_CONFIG_FILES: [&str; 2] = ["direnv.toml", "config.toml"];

/// direnv's record of what each variable its `.envrc` changed held before, so
/// where the `.envrc` overrides a variable `bdi` inherited, it holds the
/// inherited value. It is never kept: direnv, asked about an unchanged
/// directory by a capture without it, still answers with silence.
const RECORDS_WHAT_IT_OVERRODE: &str = "DIRENV_DIFF";

fn digest_of(handed: &Env) -> String {
    let encoded = serde_json::to_vec(handed).expect("a map of strings encodes");
    Sha256::digest(encoded)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl EnvironmentCache {
    /// The cache under this user's home, for a run launched in the
    /// environment `bdi` is running in.
    pub fn here() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(Self {
            dir: home.join(".cache/beady-eye/environments"),
            handed: std::env::vars_os()
                .map(|(name, value)| {
                    (
                        name.to_string_lossy().into_owned(),
                        value.to_string_lossy().into_owned(),
                    )
                })
                .filter(|(name, _)| !NEVER_INHERITED.contains(&name.as_str()))
                .collect(),
            swept: AtomicBool::new(false),
        })
    }

    /// What entering `path` produces: the capture kept for it while that is
    /// still current, and otherwise what `enter` produces, kept for next time
    /// where it says what direnv allowed it for. The first a run asks for
    /// clears away the stale captures.
    fn recall_or_enter(
        &self,
        path: &Path,
        runner: &dyn Runner,
        enter: impl FnOnce() -> Result<(Env, Option<Allowed>), OpenFailure>,
    ) -> Result<Env, OpenFailure> {
        if !self.swept.swap(true, Ordering::Relaxed) {
            self.clear_away_the_stale();
        }
        let handed = digest_of(&self.handed);
        let recalled = self
            .recalled(path, &handed)
            .filter(|kept| kept.path == path && kept.handed == handed)
            .and_then(|kept| {
                let captured = kept.captured_under(&self.handed);
                kept.allowed.still_holds(&captured).then_some(captured)
            });
        if let Some(current) =
            recalled.and_then(|captured| brought_up_to_date(captured, path, runner))
        {
            return Ok(current);
        }
        let (captured, allowed) = enter()?;
        if let Some(allowed) = allowed {
            let _ = self.keep(&Kept::of(path, &self.handed, &captured, allowed));
        }
        Ok(captured)
    }

    fn recalled(&self, path: &Path, handed: &str) -> Option<Kept> {
        serde_json::from_slice(&std::fs::read(self.file_for(path, handed)).ok()?).ok()
    }

    /// Written whole under another name and renamed into place, so a run
    /// reading it as it is written finds the last capture or this one and
    /// never part of either.
    fn keep(&self, kept: &Kept) -> std::io::Result<()> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIRECTORY)
            .create(&self.dir)?;
        written_whole(&self.file_for(&kept.path, &kept.handed), |writing| {
            Ok(serde_json::to_writer(writing, kept)?)
        })
    }

    /// Remove every capture not written for [`KEPT_FOR`]. A `bdi` still
    /// running whose capture goes enters that directory once more.
    fn clear_away_the_stale(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let Some(cutoff) = SystemTime::now().checked_sub(KEPT_FOR) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let written = entry.metadata().and_then(|metadata| metadata.modified());
            if is_a_capture(&path) && written.is_ok_and(|written| written < cutoff) {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// One file per project and environment handed, so neither projects read
    /// side by side nor `bdi`s launched in different environments write the
    /// same file. The path is hashed because it may be longer than a file
    /// name may be; the path and digest kept inside are what say whose it is.
    fn file_for(&self, path: &Path, handed: &str) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        path.hash(&mut hasher);
        handed.hash(&mut hasher);
        self.dir
            .join(format!("{:016x}.{CAPTURE_EXTENSION}", hasher.finish()))
    }
}

/// How long a capture outlives its last write. Each `bdi` launched in a new
/// environment keeps captures of its own, so without a limit every pane
/// ever opened would leave a set behind.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const CAPTURE_EXTENSION: &str = "json";

/// Whether `file` is named as [`EnvironmentCache::file_for`] names one.
fn is_a_capture(file: &Path) -> bool {
    file.extension()
        .is_some_and(|extension| extension == CAPTURE_EXTENSION)
        && file.file_stem().is_some_and(|stem| {
            stem.len() == 16
                && stem
                    .to_str()
                    .is_some_and(|stem| stem.chars().all(|c| c.is_ascii_hexdigit()))
        })
}

/// The kept capture where direnv, asked about it, says nothing it watches has
/// moved, and nothing where it says anything else or cannot say.
///
/// `direnv export json` is what a shell's prompt hook runs: silence where
/// nothing has moved, and otherwise the variables to set and unset. A change
/// is not applied here. direnv works out what the directory stopped setting
/// from the `DIRENV_DIFF` it is handed, and the kept capture has none because
/// that record holds the values `bdi` inherited. Without it, a variable an
/// edited `.envrc` no longer exports would be reported nowhere and survive.
///
/// Without that record direnv is also silent where the `.envrc` the capture
/// was loaded from has been removed, so a capture whose `.envrc` is gone is
/// not current. A deny, an edit and a closer `.envrc` are all reported, so a
/// capture direnv is silent about, under the configuration it was made
/// under, still loads and is not asked about again.
/// Measured on direnv 2.38.2, 2026-12-02.
///
/// direnv is handed the capture without the tracker or its credential, and
/// without the kept `PATH`: a spawn looks its program up on the `PATH` it is
/// given, and the kept one would find whichever direnv the project's devshell
/// puts first rather than the one that captured. It is handed none of the
/// kept settings that say where direnv's configuration and allowances are
/// either, so it judges the capture by those `bdi` inherited, as
/// `direnv status` did when the capture was kept.
fn brought_up_to_date(kept: Env, path: &Path, runner: &dyn Runner) -> Option<Env> {
    let loaded_from = kept.get(LOADED_FROM)?;
    if !Path::new(loaded_from).exists() {
        return None;
    }
    let mut asked = lending(&kept);
    asked.remove(PATH);
    asked.retain(|name, _| !WHERE_DIRENV_KEEPS_ITS_OWN.contains(&name.as_str()));
    let answer = runner
        .run(DIRENV, &["export", "json"], Some(path), &asked)
        .ok()?;
    answer.trim().is_empty().then_some(kept)
}

/// The variable naming the `.envrc` direnv loaded.
const LOADED_FROM: &str = "DIRENV_FILE";

/// The variables direnv finds its configuration and its record of allowed
/// `.envrc` files by.
const WHERE_DIRENV_KEEPS_ITS_OWN: [&str; 4] =
    ["DIRENV_CONFIG", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "HOME"];

/// How direnv is configured, where it finds an `.envrc` from `path` and
/// loads it, and nothing where it does not.
///
/// A capture cannot say. An `.envrc` never allowed makes `direnv exec` exit 1,
/// but one refused with `direnv deny` runs the command anyway and exits 0,
/// with none of what the `.envrc` sets, and `direnv export json` brings a kept
/// capture up to date by unsetting all of it. A directory with no `.envrc`
/// above it is entered the same way. Each would read the tracker with
/// whatever `bdi` was launched with. Measured on direnv 2.37.1, 2026-10-21.
///
/// A direnv that would not answer is the failure it was, because the reader
/// is told why the environment could not be set up from it.
fn direnv_loads_the_envrc(
    path: &Path,
    runner: &dyn Runner,
) -> Result<Option<Configured>, RunFailure> {
    #[derive(Deserialize)]
    struct Status {
        config: Option<Config>,
        state: State,
    }
    #[derive(Deserialize)]
    struct Config {
        #[serde(rename = "ConfigDir")]
        dir: Option<PathBuf>,
    }
    #[derive(Deserialize)]
    struct State {
        #[serde(rename = "foundRC")]
        found: Option<Found>,
    }
    #[derive(Deserialize)]
    struct Found {
        allowed: u8,
    }
    /// direnv's `AllowStatus` for an `.envrc` it will load.
    const ALLOWED: u8 = 0;

    let answer = runner.run(DIRENV, &["status", "--json"], Some(path), &Env::new())?;
    let Ok(status) = serde_json::from_str::<Status>(&answer) else {
        return Ok(None);
    };
    let loads = status
        .state
        .found
        .is_some_and(|found| found.allowed == ALLOWED);
    let dir = status
        .config
        .and_then(|config| config.dir)
        .map(|dir| path.join(dir));
    Ok(loads.then(|| Configured::read_from(dir)))
}

/// A kept environment can hold the tracker's password and anything else a
/// project's `.envrc` exports, so no one else on the machine reads it.
const PRIVATE_DIRECTORY: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

/// The wrapper a project's own directory asks for without its config saying
/// so: `direnv exec .`, where the directory holds an `.envrc` and the machine
/// holds a direnv.
///
/// Both halves are needed and they answer different questions. The `.envrc`
/// is the project saying how it is entered; the direnv is the machine saying
/// it can. A machine without one reads every project ambient, which is also
/// what a person's own shell gives them in that directory, so nothing has
/// been given up — and it is what keeps a detection that could not have
/// worked from failing a project the way a config naming a wrapper does.
/// That difference is the whole of what makes this safe to do unasked:
/// `bdi` acts on a guess only where the guess is known to be available.
///
/// The `.envrc` is asked first, and not only because it is the cheaper
/// question. It is the selective one: a machine with direnv has it for every
/// project alike, so the `PATH` search would run for each of them and settle
/// nothing about any.
///
/// direnv is the one mechanism detected, because an `.envrc` is a file and
/// the others are not. nix and mise are entered by a command a person types,
/// and a `flake.nix` says a directory *has* a shell rather than that entering
/// it is how this project's tracker is reached — the config's rung above is
/// where a reader says that.
///
/// What comes back is an ordinary [`Command`], so a detected environment is
/// captured, parsed and failed exactly as a configured one is. A detection
/// that fires and then cannot produce an environment is a project that could
/// not be read, not a quiet return to ambient: the directory said how it is
/// entered and the machine said it could, so something is wrong that a reader
/// can fix — an `.envrc` wanting `direnv allow` is the usual one.
fn detected(path: &Path) -> Option<Command> {
    (path.join(ENTERED_DIRECTORY).exists() && found_on_path(DIRENV, Some(path)))
        .then(|| Command::Line(DIRENV_ENTERING_THE_DIRECTORY.join(" ")))
}

/// The file whose presence says a directory is one direnv would enter.
///
/// Nothing reads it. What is in an `.envrc` is direnv's to evaluate, and a
/// `bdi` that read it would be reconstructing the environment rather than
/// reproducing entering the directory.
const ENTERED_DIRECTORY: &str = ".envrc";

/// The program that enters it.
const DIRENV: &str = "direnv";

/// What direnv is asked to enter, written relative for the reason a config
/// writes it that way: the command runs in the project's own directory, so
/// this is the directory being asked about rather than one spelled twice.
const THE_DIRECTORY_ITSELF: &str = ".";

/// The command a detected directory is entered with, and the one form whose
/// capture is kept between runs.
const DIRENV_ENTERING_THE_DIRECTORY: [&str; 3] = [DIRENV, "exec", THE_DIRECTORY_ITSELF];

/// What a project's own credential command is run in: the environment its
/// environment command produced, less the two variables nothing inherits.
///
/// The tools a credential command needs are the ones its project's directory
/// supplies — `op`, `secret-tool`, a helper the flake installs — so running it
/// outside the captured environment would leave the two settings composing
/// only on paper, with the password landing in an environment the command
/// that produced it could not have reached.
///
/// It is `NEVER_INHERITED` that must not travel, and the runner cannot strip
/// it here: it removes those variables from what a child *inherits* and then
/// applies what it is handed, so a value passed in this way would arrive.
/// A credential command is an arbitrary program named by a config, and this
/// is the one call where the environment it might be handed holds the very
/// password it is being asked to produce.
fn lending(captured: &Env) -> Env {
    let mut lent = captured.clone();
    for withheld in NEVER_INHERITED {
        lent.remove(withheld);
    }
    lent
}

/// The variables a project's environment command produces.
///
/// The command runs in the project's own directory, which is what lets it be
/// written relative — `direnv exec .` is the directory `bdi` is asking about
/// rather than one the config repeats.
///
/// It is given neither tracker nor credential of `bdi`'s own, so what comes
/// back is what entering that directory produces rather than what the shell
/// `bdi` was launched from was already carrying.
///
/// The wrapper is run directly rather than through `sh -c`, which is what
/// `credential_command` does, and the difference is the diagnosis a reader
/// gets. Under a shell an absent wrapper is the *shell* exiting 127, whose
/// stderr matches none of the phrase lists in `run.rs` and so arrives as
/// `Unavailable` for `sh` — *"sh exited 127 for a reason bdi cannot place"*
/// on a machine whose only problem is that direnv is not installed. Run
/// directly, the spawn fails and the reader is told which program is missing.
/// A wrapper is a program and its arguments, so it loses nothing.
///
/// A command that cannot be run fails this project rather than falling back
/// to the ambient environment, because a mechanism that silently does nothing
/// is indistinguishable from one that worked. Where direnv falls back for
/// itself — a flake that will not evaluate — it exits 0 and this is not the
/// path taken; an `.envrc` never allowed exits 1 with an empty stdout and this
/// is. One refused with `direnv deny` exits 0, and [`direnv_loads_the_envrc`]
/// is what refuses it. Measured on direnv 2.37.1, 2026-09-04 and 2026-10-21.
fn entering(path: &Path, runner: &dyn Runner, command: &Command) -> Result<Env, RunFailure> {
    let mut words = command.words().into_iter().chain(PROBE.split_whitespace());
    let program = words.next().unwrap_or_default();
    let argv: Vec<&str> = words.collect();
    let out = runner.run(program, &argv, Some(path), &Env::new())?;
    Ok(variables(&out))
}

/// The variables in an `env -0` answer, tolerating whatever a project's
/// `.envrc` wrote to stdout before it.
///
/// direnv's own log lines reach stderr, measured, but nothing stops a
/// project's `.envrc` printing to stdout, and only this repository's has had
/// that fixed. Such text arrives ahead of the first variable and would
/// otherwise be read as part of its name, losing it. A variable's name holds
/// no newline, so whatever precedes the last one before the `=` is not part
/// of it.
fn variables(out: &str) -> Env {
    out.split('\0')
        .filter_map(|entry| {
            let (named, value) = entry.split_once('=')?;
            let name = named.rsplit('\n').next().unwrap_or(named);
            (!name.is_empty()).then(|| (name.to_string(), value.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::run::testing::{every_failure_kind, FakeRunner};
    use crate::collect::run::{FailureKind, RealRunner};
    use std::path::PathBuf;

    #[test]
    fn every_beads_and_bd_variable_picks_a_tracker_bar_the_credential_and_the_actor() {
        for name in [
            "BEADS_DOLT_SERVER_DATABASE",
            "BEADS_DOLT_SERVER_HOST",
            "BEADS_DIR",
            "BD_DB",
        ] {
            assert!(picks_a_tracker(name), "{name}");
        }
        for name in [
            "BEADS_DOLT_PASSWORD",
            "BEADS_ACTOR",
            "BD_ACTOR",
            "PATH",
            "BEADSX",
        ] {
            assert!(!picks_a_tracker(name), "{name}");
        }
    }

    /// A project's directory, named so that nothing is ever there.
    ///
    /// It has to be absent rather than merely unused, because detection reads
    /// the filesystem: a directory holding an `.envrc`, on a machine holding
    /// a direnv, is entered without being asked, and one of the readings here
    /// is that nothing was run at all. Under a real path these would answer
    /// one way on a maintainer's machine and another in a build sandbox.
    fn project_dir() -> PathBuf {
        PathBuf::from("/nowhere/a-project")
    }

    /// A project entry as the config takes it by default: a path, and
    /// nothing else.
    fn ambient_project() -> Project {
        Project {
            name: "arkham".to_string(),
            path: project_dir(),
            database: None,
            user: None,
            server: None,
            environment_command: None,
            credential_command: None,
            prefix: None,
            poll: Default::default(),
            events_journal: false,
            serve: None,
            badges: Vec::new(),
            worktrees: Vec::new(),
        }
    }

    /// The wrapper a direnv setup names. Written relative, because the
    /// command runs in the project's own directory.
    const DIRENV: &str = "direnv exec .";

    /// A project that asked to be read with what entering its directory
    /// produces.
    fn entered_with_direnv() -> Project {
        Project {
            environment_command: Some(Command::Line(DIRENV.to_string())),
            ..ambient_project()
        }
    }

    fn credentialled() -> Env {
        Env::from([(CREDENTIAL_VAR.to_string(), "hunter2".to_string())])
    }

    /// The call that reproduces entering a project's directory, spelled as
    /// the runner makes it: the configured wrapper with `bdi`'s own probe
    /// appended.
    fn entering_the_directory() -> String {
        format!("{DIRENV} {PROBE}")
    }

    /// An `env -0` answer: NUL between variables, and no separator after the
    /// last one that would make an empty final entry meaningful.
    fn exported(variables: &[(&str, &str)]) -> String {
        variables
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("\0")
    }

    /// What direnv is for: a shell that has entered the project's directory
    /// is configured for its tracker, so bdi reproduces entering it rather
    /// than restating what it would have produced.
    #[test]
    fn a_project_asking_for_direnv_is_read_by_entering_its_directory() {
        let runner = direnv_allowing().with(
            &entering_the_directory(),
            &exported(&[
                ("BEADS_DIR", "/nowhere/a-project/.beads"),
                ("BEADS_DOLT_PASSWORD", "the-projects-own-password"),
            ]),
        );

        let env = tracker_env(&runner, &entered_with_direnv(), None, None).unwrap();

        assert_eq!(
            env.get("BEADS_DOLT_PASSWORD").map(String::as_str),
            Some("the-projects-own-password"),
            "the credential entering the directory produces did not reach bd"
        );
        assert_eq!(
            env.get("BEADS_DIR").map(String::as_str),
            Some("/nowhere/a-project/.beads"),
            "the tracker entering the directory names did not reach bd"
        );
    }

    /// direnv is asked what entering the directory produces, not what bdi was
    /// already carrying. Handed bdi's own tracker and credential it would
    /// answer with them for every project alike, which is the defect `-C` and
    /// the cleared environment exist to stop.
    #[test]
    fn direnv_is_given_no_tracker_and_no_credential_of_bdis_own() {
        let runner = direnv_allowing().with(&entering_the_directory(), &exported(&[]));

        tracker_env(
            &runner,
            &entered_with_direnv(),
            Some("the-launching-shells-password"),
            None,
        )
        .unwrap();

        assert!(
            runner.call(&entering_the_directory()).env.is_empty(),
            "direnv was handed an environment to reproduce"
        );
    }

    /// A project's `.envrc` may print to stdout, and only this repository's
    /// has been fixed not to. The text lands ahead of the first variable, and
    /// reading it as part of that variable's name loses the variable.
    #[test]
    fn text_a_projects_envrc_wrote_first_does_not_lose_the_variable_behind_it() {
        let noise = "entering the arkham shell\n";
        let runner = direnv_allowing().with(
            &entering_the_directory(),
            &format!(
                "{noise}{}",
                exported(&[("BEADS_DOLT_PASSWORD", "hunter2"), ("PATH", "/nix/bin")])
            ),
        );

        let env = tracker_env(&runner, &entered_with_direnv(), None, None).unwrap();

        assert_eq!(env.get(CREDENTIAL_VAR).map(String::as_str), Some("hunter2"));
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some("/nix/bin"),
            "the first variable was read as part of the text in front of it"
        );
        assert!(
            !env.keys().any(|name| name.contains('\n')),
            "text written before the variables became a variable: {env:?}"
        );
    }

    /// Whichever way the capture fails, and there are two that land on
    /// different names: an absent direnv is `NotInstalled` and one that exists
    /// and refuses is `Unavailable`. The project's failure is the same either
    /// way, because what the reader does about it is the same either way.
    #[test]
    fn every_way_the_capture_can_fail_is_the_same_failure_to_the_project() {
        for kind in every_failure_kind() {
            let runner = FakeRunner::default().failing(
                &entering_the_directory(),
                RunFailure {
                    kind,
                    program: "direnv".to_string(),
                    detail: "direnv did not produce an environment".to_string(),
                    unreadable: None,
                    ran: None,
                },
            );

            let failure = tracker_env(&runner, &entered_with_direnv(), None, None).unwrap_err();

            assert_eq!(
                failure,
                OpenFailure::NoEnvironment { error: None },
                "{kind:?}"
            );
        }
    }

    /// What `bdi` asks direnv to learn whether it may load the directory's
    /// `.envrc`.
    const ALLOWED_OR_NOT: &str = "direnv status --json";

    /// direnv's answer to [`ALLOWED_OR_NOT`] about a project's `.envrc`, as
    /// direnv 2.37.1 spells it: 0 allowed, 1 never allowed, 2 denied.
    fn status_of_the_envrc(allowed: u8) -> String {
        format!(
            r#"{{
              "config": {{"ConfigDir": "/home/someone/.config/direnv"}},
              "state": {{
                "foundRC": {{"allowed": {allowed}, "path": "/nowhere/a-project/.envrc"}},
                "loadedRC": null
              }}
            }}"#
        )
    }

    const ALLOWED: u8 = 0;
    const DENIED: u8 = 2;

    /// A direnv that will load the project's `.envrc`, which every test
    /// entering the directory with direnv needs answered.
    fn direnv_allowing() -> FakeRunner {
        FakeRunner::default().with(ALLOWED_OR_NOT, &status_of_the_envrc(ALLOWED))
    }

    /// `direnv deny` leaves a directory direnv still enters: the command runs,
    /// exits 0, and has none of what the `.envrc` would have set, which is
    /// `bdi`'s own environment by another route. Measured on direnv 2.37.1,
    /// 2026-10-21.
    #[test]
    fn a_directory_whose_envrc_was_denied_fails_the_project_rather_than_reading_it_ambient() {
        let runner = FakeRunner::default()
            .with(
                &entering_the_directory(),
                &exported(&[("PATH", "/usr/bin")]),
            )
            .with(ALLOWED_OR_NOT, &status_of_the_envrc(DENIED));

        let failure =
            tracker_env(&runner, &entered_with_direnv(), Some("hunter2"), None).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
    }

    /// A config can name direnv for a directory with no `.envrc` above it,
    /// which direnv enters by loading nothing.
    #[test]
    fn a_directory_direnv_finds_no_envrc_for_fails_the_project() {
        let runner = FakeRunner::default()
            .with(
                &entering_the_directory(),
                &exported(&[("PATH", "/usr/bin")]),
            )
            .with(
                ALLOWED_OR_NOT,
                r#"{"config": {}, "state": {"foundRC": null, "loadedRC": null}}"#,
            );

        let failure = tracker_env(&runner, &entered_with_direnv(), None, None).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
    }

    /// A direnv that cannot say whether the `.envrc` is allowed has not said
    /// it is.
    #[test]
    fn a_direnv_that_cannot_say_whether_the_envrc_is_allowed_fails_the_project() {
        for answer in [Ok("direnv: something bdi has never seen"), Err(())] {
            let runner = FakeRunner::default().with(&entering_the_directory(), &entered());
            let runner = match answer {
                Ok(text) => runner.with(ALLOWED_OR_NOT, text),
                Err(()) => runner.failing(
                    ALLOWED_OR_NOT,
                    RunFailure::unstartable("direnv", "No such file or directory"),
                ),
            };

            let failure = tracker_env(&runner, &entered_with_direnv(), None, None).unwrap_err();

            assert_eq!(
                failure,
                OpenFailure::NoEnvironment { error: None },
                "{answer:?}"
            );
        }
    }

    /// The question asked after the capture needs descriptors as the capture
    /// did, so a process that ran out between the two is told why rather
    /// than reported as an `.envrc` direnv will not load.
    #[test]
    fn a_direnv_the_system_would_not_start_to_ask_about_the_envrc_says_why() {
        let refusal = "Too many open files (os error 24)";
        let runner = FakeRunner::default()
            .with(&entering_the_directory(), &entered())
            .failing(
                ALLOWED_OR_NOT,
                RunFailure {
                    ran: Some(Box::new(crate::collect::run::Ran {
                        command: ALLOWED_OR_NOT.to_string(),
                        why: Some(refusal.to_string()),
                        unanswered: false,
                        at_cap: false,
                    })),
                    ..RunFailure::unstartable("direnv", refusal)
                },
            );

        let failure = tracker_env(&runner, &entered_with_direnv(), None, None).unwrap_err();

        assert_eq!(
            failure,
            OpenFailure::NoEnvironment {
                error: Some(refusal.to_string())
            }
        );
    }

    /// A project with no environment has nothing to be read, so its
    /// credential command is not run: an arbitrary command a config named is
    /// a side effect, and spending one on a read that is not going to happen
    /// buys nothing. The fake panics on a call nobody staged, so a credential
    /// command reached here fails in the runner before the assertion.
    #[test]
    fn a_project_with_no_environment_does_not_run_its_credential_command() {
        let runner = FakeRunner::default().failing(
            &entering_the_directory(),
            RunFailure::unstartable("direnv", "No such file or directory"),
        );
        let project = Project {
            credential_command: Some("op read the/password".to_string()),
            ..entered_with_direnv()
        };

        assert_eq!(
            tracker_env(&runner, &project, None, None).unwrap_err(),
            OpenFailure::NoEnvironment { error: None }
        );
    }

    /// Naming both settings composes in both directions: the credential
    /// command runs in the environment the environment command produced, so a
    /// helper that only the project's directory supplies is on its `PATH`.
    ///
    /// Not the password, though, and that is the half worth pinning. The
    /// runner strips `NEVER_INHERITED` from what a child inherits and then
    /// applies what it is handed, so a captured environment passed on whole
    /// would put the tracker's own password into an arbitrary program named
    /// by a config — at the one call whose whole purpose is to produce that
    /// password.
    #[test]
    fn a_credential_command_gets_the_captured_tools_but_never_the_captured_password() {
        let runner = direnv_allowing()
            .with(
                &entering_the_directory(),
                &exported(&[
                    ("PATH", "/nix/bin"),
                    ("BEADS_DOLT_PASSWORD", "the-projects-own-password"),
                    ("BEADS_DIR", "/nowhere/a-project/.beads"),
                ]),
            )
            .with("sh -c op read the/password", "hunter2\n");
        let project = Project {
            credential_command: Some("op read the/password".to_string()),
            ..entered_with_direnv()
        };

        let env = tracker_env(&runner, &project, None, None).unwrap();

        let call = runner.call("sh -c op read the/password");
        assert_eq!(
            call.env.get("PATH").map(String::as_str),
            Some("/nix/bin"),
            "the credential command could not reach the tools its own directory installs"
        );
        for withheld in NEVER_INHERITED {
            assert!(
                !call.env.contains_key(withheld),
                "{withheld} reached the credential command"
            );
        }
        assert_eq!(
            env.get(CREDENTIAL_VAR).map(String::as_str),
            Some("hunter2"),
            "the credential command's answer did not win over the captured one"
        );
    }

    /// The default: a project entry that says nothing about how it is entered
    /// is read with the environment `bdi` itself runs in, and nothing is run
    /// to find out what entering its directory would have produced. A fake
    /// with no answer staged panics on any call, so a direnv reached for here
    /// fails this test in the runner before the assertion is read.
    ///
    /// Saying nothing is not the whole of the default any more — a directory
    /// holding an `.envrc` is entered on a machine holding a direnv, without
    /// the config saying so. What this row still says is that a directory
    /// implying nothing runs nothing, which is why `project_dir` names one
    /// that is never there.
    #[test]
    fn a_project_that_says_nothing_about_its_environment_is_read_without_running_anything() {
        let runner = FakeRunner::default();

        let env = tracker_env(&runner, &ambient_project(), Some("hunter2"), None).unwrap();

        assert_eq!(env, credentialled());
        assert_eq!(
            runner.calls(),
            Vec::new(),
            "an ambient project ran a program to find its environment"
        );
    }

    /// A project whose writers all keep the journal has bd keep it too, or the
    /// watcher misses the one write a person made through `bdi bd`.
    #[test]
    fn a_project_keeping_the_journal_has_bd_keep_it() {
        let project = Project {
            events_journal: true,
            serve: None,
            ..ambient_project()
        };

        let env = tracker_env(&FakeRunner::default(), &project, None, None).unwrap();

        assert_eq!(env.get("BD_EVENTS_JOURNAL").map(String::as_str), Some("1"));
    }

    /// A wrapper the machine has not got names *itself* as the missing
    /// program, which is what a reader can act on.
    ///
    /// It has to be a real spawn: what is under test is which of
    /// `RealRunner`'s two failure paths the call takes, and a fake answers
    /// whichever it was told to. Run through `sh -c` this comes back
    /// `Unavailable` for `sh`, because the shell starts, fails to find the
    /// wrapper, and exits 127 with stderr matching none of `run.rs`'s phrase
    /// lists — a machine whose only problem is a missing direnv would be told
    /// `sh` failed for a reason `bdi` could not place.
    ///
    /// Asked of `entering` rather than through `tracker_env`, because the
    /// project's failure is one sentence about the project and names no
    /// program, so the classification is made here and shown nowhere. It is
    /// still what running the wrapper directly buys, and it is what a screen
    /// naming the program would have to read.
    #[test]
    fn a_wrapper_that_is_not_installed_is_named_rather_than_the_shell() {
        let wrapper = Command::Line("no-such-wrapper-anywhere exec .".to_string());

        let failure = entering(Path::new("."), &RealRunner, &wrapper).unwrap_err();

        assert_eq!(failure.kind, FailureKind::NotInstalled);
        assert_eq!(
            failure.program, "no-such-wrapper-anywhere",
            "the wrapper's own absence went on record as the shell's"
        );
    }

    /// The parser reads back what `env` actually writes, rather than what we
    /// believe it writes: a real process, and every variable it exported.
    #[test]
    fn the_variables_read_back_are_the_ones_env_wrote() {
        let out = RealRunner
            .run(
                "env",
                &["-0"],
                None,
                &Env::from([("K".to_string(), "v".to_string())]),
            )
            .expect("env runs");

        let read = variables(&out);

        assert_eq!(read.get("K").map(String::as_str), Some("v"));
        assert_eq!(
            read.len(),
            out.split('\0').filter(|entry| !entry.is_empty()).count(),
            "a variable env wrote was not read back"
        );
    }

    #[test]
    fn a_projects_credential_command_supplies_its_password() {
        let runner = FakeRunner::default().with("sh -c op read the/password", "hunter2\n");
        let project = Project {
            name: "arkham".to_string(),
            path: project_dir(),
            database: None,
            user: None,
            server: None,
            environment_command: None,
            credential_command: Some("op read the/password".to_string()),
            prefix: None,
            poll: Default::default(),
            events_journal: false,
            serve: None,
            badges: Vec::new(),
            worktrees: Vec::new(),
        };

        let env = tracker_env(
            &runner,
            &project,
            Some("the-launching-shells-password"),
            None,
        )
        .unwrap();

        assert_eq!(
            env,
            credentialled(),
            "the trailing newline is not the password"
        );
        let call = runner.call("sh -c op read the/password");
        assert_eq!(call.cwd.as_deref(), Some(project_dir().as_path()));
        assert!(
            call.env.is_empty(),
            "the credential command gets no credential"
        );
    }

    /// A project on a server, read in a directory under `dir`.
    fn on_a_server(dir: &Path) -> Project {
        Project {
            path: dir.join("arkham"),
            server: Some(Server {
                host: "db.example.invalid".to_string(),
                port: 3306,
                database: "arkham".to_string(),
                user: "arkham".to_string(),
            }),
            ..ambient_project()
        }
    }

    fn a_fresh_directory(named: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// bd is told where the tracker sits by the variables it reads first, and
    /// finds a tracker at all only from a `.beads` saying it is on a server,
    /// which `bdi` writes into the directory it keeps for it.
    #[test]
    fn a_project_on_a_server_is_read_with_where_its_tracker_sits() {
        let dir = a_fresh_directory("on-a-server");
        let runner = FakeRunner::default();

        let env = tracker_env(&runner, &on_a_server(&dir), Some("hunter2"), None).unwrap();

        assert_eq!(
            env,
            Env::from([
                (CREDENTIAL_VAR.to_string(), "hunter2".to_string()),
                (
                    "BEADS_DOLT_SERVER_HOST".to_string(),
                    "db.example.invalid".to_string()
                ),
                ("BEADS_DOLT_SERVER_PORT".to_string(), "3306".to_string()),
                (
                    "BEADS_DOLT_SERVER_DATABASE".to_string(),
                    "arkham".to_string()
                ),
                ("BEADS_DOLT_SERVER_USER".to_string(), "arkham".to_string()),
            ])
        );
        let metadata = std::fs::read_to_string(dir.join("arkham/.beads/metadata.json"))
            .expect("bdi wrote the tracker's metadata");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&metadata).unwrap(),
            serde_json::json!({"backend": "dolt", "dolt_mode": "server"})
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The server's word outranks whatever entering an environment produced,
    /// since the config said where this tracker sits.
    #[test]
    fn a_server_projects_environment_cannot_move_its_tracker() {
        let dir = a_fresh_directory("environment-cannot-move");
        let project = Project {
            environment_command: Some(Command::Line("mise exec --".to_string())),
            ..on_a_server(&dir)
        };
        let runner = FakeRunner::default().with(
            "mise exec -- env -0",
            &exported(&[
                ("BEADS_DOLT_SERVER_DATABASE", "dunwich"),
                ("BEADS_DOLT_SERVER_PORT", "3307"),
                ("BEADS_DOLT_SERVER_USER", "dunwich"),
                ("PATH", "/mise/bin"),
            ]),
        );

        let env = tracker_env(&runner, &project, None, None).unwrap();

        for (name, value) in [
            ("BEADS_DOLT_SERVER_DATABASE", "arkham"),
            ("BEADS_DOLT_SERVER_PORT", "3306"),
            ("BEADS_DOLT_SERVER_USER", "arkham"),
        ] {
            assert_eq!(env.get(name).map(String::as_str), Some(value), "{name}");
        }
        assert_eq!(env.get("PATH").map(String::as_str), Some("/mise/bin"));
        assert_eq!(
            runner.call("mise exec -- env -0").cwd.as_deref(),
            Some(dir.join("arkham").as_path()),
            "the environment is entered in the directory kept for the tracker"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two entries naming one database keep one directory, and a collection
    /// reads them at once.
    #[test]
    fn entries_sharing_a_database_are_first_read_together() {
        for attempt in 0..20 {
            let dir = a_fresh_directory(&format!("first-read-together-{attempt}"));
            let readers = 8;
            let start = std::sync::Barrier::new(readers);
            std::thread::scope(|scope| {
                for _ in 0..readers {
                    scope.spawn(|| {
                        start.wait();
                        kept_for_a_server(&dir).expect("the directory is kept");
                    });
                }
            });
            assert_eq!(
                std::fs::read_to_string(dir.join(".beads/metadata.json")).unwrap(),
                ON_A_SERVER
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A directory that cannot be made is a tracker bd cannot find, so the
    /// project is not read and its credential command does not run.
    #[test]
    fn a_server_project_whose_directory_cannot_be_made_is_not_read() {
        let file = std::env::temp_dir().join(format!("bdi-kept-in-a-file-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        let project = Project {
            credential_command: Some("op read the/password".to_string()),
            ..on_a_server(&file)
        };

        let failure = tracker_env(&FakeRunner::default(), &project, None, None).unwrap_err();

        assert!(
            matches!(failure, OpenFailure::NoEnvironment { .. }),
            "got {failure:?}"
        );
        std::fs::remove_file(file).unwrap();
    }

    /// A single-tracker setup configures no credential and reaches its tracker
    /// on the ambient one. It is handed that credential rather than left to
    /// inherit it, because nothing bdi launches inherits it any more.
    #[test]
    fn a_project_with_no_credential_command_is_handed_the_ambient_credential() {
        let runner = direnv_allowing().with(
            &entering_the_directory(),
            &exported(&[("PATH", "/nix/bin")]),
        );

        let env = tracker_env(&runner, &entered_with_direnv(), Some("hunter2"), None).unwrap();

        assert_eq!(env.get(CREDENTIAL_VAR).map(String::as_str), Some("hunter2"));
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some("/nix/bin"),
            "the directory was entered but what it produced did not reach bd"
        );
    }

    /// Nothing to hand on is not an empty password: a tracker that wants one
    /// should refuse the call rather than be told the password is "".
    #[test]
    fn a_project_with_no_credential_command_and_no_ambient_one_is_given_nothing() {
        let runner = direnv_allowing().with(&entering_the_directory(), &exported(&[]));

        assert_eq!(
            tracker_env(&runner, &entered_with_direnv(), None, None).unwrap(),
            Env::new()
        );
    }

    /// A project whose credential command would not run.
    fn credentialled_by(command: &str) -> Project {
        Project {
            name: "arkham".to_string(),
            path: project_dir(),
            database: None,
            user: None,
            server: None,
            environment_command: None,
            credential_command: Some(command.to_string()),
            prefix: None,
            poll: Default::default(),
            events_journal: false,
            serve: None,
            badges: Vec::new(),
            worktrees: Vec::new(),
        }
    }

    /// Whichever way the credential command fails, the project's failure is
    /// the same — and it is its own, rather than anything about a bd that has
    /// not run yet.
    ///
    /// The kinds here are all about `sh` and about a tracker the command never
    /// spoke to, and what the reader does about every one of them is look at
    /// the command they wrote. Two would mislead outright if they got out:
    /// the common failure is a helper `sh` cannot find, whose stderr matches
    /// no phrase list and so arrives as `Unavailable`, and one whose own words
    /// match `REFUSAL` arrives as `Auth`.
    #[test]
    fn every_way_a_credential_command_can_fail_is_the_same_failure_to_the_project() {
        for kind in every_failure_kind() {
            let runner = FakeRunner::default().failing(
                "sh -c op read the/password",
                RunFailure {
                    kind,
                    program: "sh".to_string(),
                    detail: "op: command not found".to_string(),
                    unreadable: None,
                    ran: None,
                },
            );

            let failure = tracker_env(
                &runner,
                &credentialled_by("op read the/password"),
                None,
                None,
            )
            .unwrap_err();

            assert_eq!(failure, OpenFailure::NoCredential, "{kind:?}");
        }
    }

    /// The kind a real machine actually arrives at, measured rather than
    /// assumed: a helper nothing holds, run through a real `sh`.
    ///
    /// It is the fallthrough bucket — `sh` starts, cannot find the helper, and
    /// exits 127 with stderr matching none of `run.rs`'s phrase lists — so a
    /// screen reading the kind would say *the tracker did not answer* about a
    /// tracker nothing had spoken to. That is why the row above drops it, and
    /// this is the reading that says which kind the dropping is protecting a
    /// reader from.
    #[test]
    fn a_credential_helper_this_machine_does_not_hold_arrives_as_the_fallthrough() {
        let failure = RealRunner
            .run(
                "sh",
                &["-c", "no-such-credential-helper-anywhere"],
                Some(Path::new(".")),
                &Env::new(),
            )
            .unwrap_err();

        assert_eq!(failure.kind, FailureKind::Unavailable);
        assert_eq!(failure.program, "sh");
    }

    /// What `bdi` asks direnv to learn whether a kept environment is still
    /// the one entering the directory would produce.
    const STILL_CURRENT: &str = "direnv export json";

    /// The environment `bdi` was launched in on every run below but one.
    const LAUNCHED_IN: &[(&str, &str)] = &[("HOME", "/home/someone"), ("PATH", "/usr/bin")];

    /// A cache under the environment `bdi` hands every child as `handed`
    /// says, in a directory named for the test.
    fn cache_in(named: &str, handed: &[(&str, &str)]) -> EnvironmentCache {
        EnvironmentCache {
            dir: std::env::temp_dir().join(format!(
                "bdi-environment-cache-{named}-{}",
                std::process::id()
            )),
            handed: handed
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            swept: AtomicBool::new(false),
        }
    }

    /// A cache holding nothing, emptied first so an earlier run of the same
    /// test cannot answer for this one.
    fn an_empty_cache(named: &str) -> EnvironmentCache {
        let cache = cache_in(named, LAUNCHED_IN);
        let _ = std::fs::remove_dir_all(&cache.dir);
        cache
    }

    /// What entering the directory produces, as direnv leaves it: the
    /// project's own variables, and the record of what direnv watches.
    fn entered() -> String {
        entered_from(&an_envrc("shared"))
    }

    /// What entering the directory produces where direnv loaded `envrc`.
    fn entered_from(envrc: &Path) -> String {
        exported(&[
            ("BEADS_DIR", "/nowhere/a-project/.beads"),
            ("BEADS_DOLT_PASSWORD", "the-projects-own-password"),
            ("DIRENV_FILE", envrc.to_str().unwrap()),
            ("DIRENV_WATCHES", "the-files-direnv-watches"),
            ("PATH", "/nix/bin:/usr/bin"),
        ])
    }

    /// An `.envrc` that exists, named for the test so that one test removing
    /// its own leaves every other's in place. Nothing reads what is in it.
    fn an_envrc(named: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bdi-envrc-{named}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let envrc = dir.join(ENTERED_DIRECTORY);
        std::fs::write(&envrc, "").unwrap();
        envrc
    }

    /// One run's read of the project, with whatever `runner` has staged.
    fn read(
        runner: &FakeRunner,
        project: &Project,
        cache: &EnvironmentCache,
    ) -> Result<Env, OpenFailure> {
        tracker_env(runner, project, None, Some(cache))
    }

    /// The first run on a machine, which has nothing kept and so enters the
    /// directory.
    fn first_run(cache: &EnvironmentCache) -> Env {
        let runner = direnv_allowing().with(&entering_the_directory(), &entered());
        read(&runner, &entered_with_direnv(), cache).unwrap()
    }

    fn entered_the_directory(runner: &FakeRunner) -> bool {
        runner
            .calls()
            .iter()
            .any(|call| call.argv == entering_the_directory())
    }

    /// What the cache is for: a one-shot read paid for re-sourcing the
    /// `.envrc` on every run. direnv saying nothing it watches has moved is
    /// the rule a shell sitting in the directory uses to decide not to
    /// reload, so it is the rule here. The fake panics on a call nobody
    /// staged, so entering the directory again fails this in the runner.
    #[test]
    fn a_directory_direnv_says_is_unchanged_is_not_entered_on_the_next_run() {
        let cache = an_empty_cache("unchanged");
        let first = first_run(&cache);
        let runner = direnv_allowing().with(STILL_CURRENT, "");

        let next = read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert_eq!(next, first, "the next run was read in another environment");
        assert_eq!(
            runner.call(STILL_CURRENT).cwd.as_deref(),
            Some(project_dir().as_path()),
            "direnv was asked about a directory other than the project's"
        );
    }

    /// direnv reports a deny, an edit and a closer `.envrc` alike as a change
    /// to a kept capture, so one it says nothing about was allowed when it
    /// was kept and is allowed still. Asking again whether it may be loaded
    /// is a second direnv spent on every read. The fake panics on the
    /// question, so asking it fails this in the runner.
    /// Measured on direnv 2.38.2, 2026-12-02.
    #[test]
    fn a_directory_direnv_says_is_unchanged_is_not_asked_whether_it_may_load() {
        let cache = an_empty_cache("not-asked");
        first_run(&cache);
        let runner = FakeRunner::default().with(STILL_CURRENT, "");

        read(&runner, &entered_with_direnv(), &cache).unwrap();
    }

    /// Removing the `.envrc` a capture came from is the one change direnv
    /// says nothing about to a capture without its `DIRENV_DIFF`. So a capture
    /// whose `.envrc` has gone is no capture, and the directory is entered,
    /// and asked about, as on a first run.
    #[test]
    fn a_capture_whose_envrc_has_gone_has_the_directory_entered() {
        let cache = an_empty_cache("envrc-gone");
        let envrc = an_envrc("gone");
        let runner = direnv_allowing().with(&entering_the_directory(), &entered_from(&envrc));
        read(&runner, &entered_with_direnv(), &cache).unwrap();
        std::fs::remove_file(&envrc).unwrap();
        let runner = FakeRunner::default()
            .with(STILL_CURRENT, "")
            .with(
                &entering_the_directory(),
                &exported(&[("PATH", "/usr/bin")]),
            )
            .with(ALLOWED_OR_NOT, r#"{"state": {"foundRC": null}}"#);

        let failure = read(&runner, &entered_with_direnv(), &cache).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
    }

    /// A capture is kept only once direnv has said it loads the `.envrc`, so
    /// one taken in a directory it would not load is never what a later run
    /// recalls.
    #[test]
    fn a_capture_direnv_would_not_load_is_not_kept() {
        let cache = an_empty_cache("not-loaded");
        let runner = FakeRunner::default()
            .with(&entering_the_directory(), &entered())
            .with(ALLOWED_OR_NOT, &status_of_the_envrc(DENIED));
        read(&runner, &entered_with_direnv(), &cache).unwrap_err();
        let runner = direnv_allowing()
            .with(STILL_CURRENT, "")
            .with(&entering_the_directory(), &entered());

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(entered_the_directory(&runner));
    }

    /// An edited `.envrc`, `.env.local` or flake lock is a change direnv
    /// reports, and reading with the environment from before it could mean
    /// another bd or another credential. direnv reports what the directory
    /// stopped setting only from the `DIRENV_DIFF` the kept capture does not
    /// hold, so the directory is entered afresh, and what that produces is
    /// what the next run is checked against.
    #[test]
    fn a_change_direnv_reports_has_the_directory_entered_again() {
        let cache = an_empty_cache("changed");
        first_run(&cache);
        let envrc = an_envrc("shared");
        let edited = exported(&[
            ("BEADS_DIR", "/nowhere/a-project/.beads"),
            ("BEADS_DOLT_PASSWORD", "the-edited-password"),
            ("DIRENV_FILE", envrc.to_str().unwrap()),
            ("DIRENV_WATCHES", "the-files-direnv-watches-now"),
            ("PATH", "/nix/bin:/usr/bin"),
        ]);
        let runner = direnv_allowing()
            .with(
                STILL_CURRENT,
                r#"{"BEADS_DOLT_PASSWORD": "the-edited-password"}"#,
            )
            .with(&entering_the_directory(), &edited);

        let changed = read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(entered_the_directory(&runner));
        assert_eq!(changed, variables(&edited));
        let runner = direnv_allowing().with(STILL_CURRENT, "");
        assert_eq!(
            read(&runner, &entered_with_direnv(), &cache).unwrap(),
            changed,
            "the run after a change was read with what came before it"
        );
    }

    /// direnv's `DIRENV_DIFF` records what each variable the `.envrc` changed
    /// held before, so where the `.envrc` overrides something `bdi` inherited
    /// it carries that inherited value, merely encoded. The next run does not
    /// need it: direnv, asked about a directory it finds unchanged, stays
    /// silent without one.
    #[test]
    fn what_direnv_records_of_the_inherited_values_it_overrode_is_not_kept() {
        const INHERITED: &str = "an-inherited-secret-nobody-may-keep";
        let cache = cache_in("diff", &[("HOME", "/home/someone"), ("TOKEN", INHERITED)]);
        let _ = std::fs::remove_dir_all(&cache.dir);
        let diff = format!(r#"{{"p":{{"TOKEN":"{INHERITED}"}},"n":{{"TOKEN":"the-envrcs"}}}}"#);
        let envrc = an_envrc("shared");
        let entered = exported(&[
            ("BEADS_DIR", "/nowhere/a-project/.beads"),
            ("DIRENV_DIFF", &diff),
            ("DIRENV_FILE", envrc.to_str().unwrap()),
            ("DIRENV_WATCHES", "the-files-direnv-watches"),
            ("TOKEN", "the-envrcs"),
        ]);
        let runner = direnv_allowing().with(&entering_the_directory(), &entered);

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        let kept: Vec<String> = std::fs::read_dir(&cache.dir)
            .unwrap()
            .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
            .collect();
        assert!(
            kept.iter().any(|text| text.contains("the-envrcs")),
            "nothing was kept: {kept:?}"
        );
        for text in &kept {
            assert!(
                !text.contains(INHERITED),
                "an inherited value was kept: {text}"
            );
        }
        let runner = direnv_allowing().with(STILL_CURRENT, "");
        read(&runner, &entered_with_direnv(), &cache).unwrap();
        assert!(!entered_the_directory(&runner));
    }

    /// A variable an edited `.envrc` stopped exporting is the one a capture
    /// brought up to date without direnv's record would keep, so a change has
    /// it entered afresh. That holds for the tracker and its credential too.
    #[test]
    fn a_variable_the_directory_no_longer_sets_is_not_carried_over_from_the_kept_one() {
        let cache = an_empty_cache("stopped-exporting");
        first_run(&cache);
        let runner = direnv_allowing()
            .with(
                STILL_CURRENT,
                r#"{"DIRENV_WATCHES": "the-files-direnv-watches-now"}"#,
            )
            .with(
                &entering_the_directory(),
                &exported(&[("PATH", "/nix/bin:/usr/bin")]),
            );

        let changed = read(&runner, &entered_with_direnv(), &cache).unwrap();

        for stopped in ["BEADS_DIR", "BEADS_DOLT_PASSWORD"] {
            assert!(
                !changed.contains_key(stopped),
                "{stopped} survived a load that no longer set it"
            );
        }
    }

    /// A kept environment is no way round a deny: direnv brings it up to date
    /// by unsetting what the `.envrc` set, and exits 0.
    #[test]
    fn a_directory_denied_since_its_environment_was_kept_fails_the_project() {
        let cache = an_empty_cache("denied");
        first_run(&cache);
        let runner = FakeRunner::default()
            .with(
                STILL_CURRENT,
                r#"{"BEADS_DIR": null, "BEADS_DOLT_PASSWORD": null, "PATH": null}"#,
            )
            .with(
                &entering_the_directory(),
                &exported(&[("PATH", "/usr/bin")]),
            )
            .with(ALLOWED_OR_NOT, &status_of_the_envrc(DENIED));

        let failure = read(&runner, &entered_with_direnv(), &cache).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
    }

    /// An answer that is neither silence nor a change bdi can read is not
    /// one to act on.
    #[test]
    fn an_answer_from_direnv_that_cannot_be_read_has_the_directory_entered() {
        let cache = an_empty_cache("unreadable-answer");
        first_run(&cache);
        let runner = direnv_allowing()
            .with(STILL_CURRENT, "direnv: something bdi has never seen")
            .with(&entering_the_directory(), &entered());

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(entered_the_directory(&runner));
    }

    /// A fresh capture reads `bdi`'s own environment as well as the
    /// directory, so a run launched in another one is a capture direnv's
    /// watches say nothing about.
    #[test]
    fn an_environment_kept_by_a_run_launched_elsewhere_is_not_used() {
        first_run(&an_empty_cache("launched-elsewhere"));
        let cache = cache_in(
            "launched-elsewhere",
            &[("HOME", "/home/someone"), ("PATH", "/opt/other/bin")],
        );
        let runner = direnv_allowing().with(&entering_the_directory(), &entered());

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(entered_the_directory(&runner));
    }

    /// Every `bdi` in a pane is launched in an environment of its own, and
    /// several read the same projects at once. Each keeps what it captured
    /// beside the others' rather than over them, so none enters a directory
    /// again because another `bdi` read it in between.
    #[test]
    fn runs_launched_in_different_environments_each_keep_their_own() {
        let here = an_empty_cache("side-by-side");
        let elsewhere = cache_in(
            "side-by-side",
            &[("HOME", "/home/someone"), ("PATH", "/opt/other/bin")],
        );
        first_run(&here);
        first_run(&elsewhere);

        for cache in [&here, &elsewhere] {
            let runner = direnv_allowing().with(STILL_CURRENT, "");
            read(&runner, &entered_with_direnv(), cache).unwrap();
            assert!(!entered_the_directory(&runner));
        }
    }

    /// Every pane brings an environment of its own, so the captures of a
    /// `bdi` long gone are cleared away when another is kept, and anything
    /// in the directory that is not a capture is left alone.
    #[test]
    fn captures_nobody_has_kept_for_a_while_are_cleared_away() {
        let cache = an_empty_cache("cleared");
        first_run(&cache);
        let stale = cache.dir.join("0123456789abcdef.json");
        let not_a_capture = cache.dir.join("someone-elses.json.bak");
        for file in [&stale, &not_a_capture] {
            std::fs::write(file, "{}").unwrap();
            std::fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - KEPT_FOR - Duration::from_secs(60))
                .unwrap();
        }
        let elsewhere = cache_in("cleared", &[("HOME", "/home/someone")]);

        first_run(&elsewhere);

        assert!(!stale.exists(), "a capture long gone was kept");
        assert!(
            not_a_capture.exists(),
            "a file that is not a capture was removed"
        );
        let runner = direnv_allowing().with(STILL_CURRENT, "");
        read(&runner, &entered_with_direnv(), &cache).unwrap();
        assert!(
            !entered_the_directory(&runner),
            "a current capture was removed"
        );
    }

    /// A run whose every read finds a current capture keeps none, and still
    /// clears away the captures nobody has kept for a while.
    #[test]
    fn a_run_that_only_recalls_captures_clears_away_the_stale() {
        let cache = an_empty_cache("only-recalls");
        first_run(&cache);
        let stale = cache.dir.join("0123456789abcdef.json");
        std::fs::write(&stale, "{}").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - KEPT_FOR - Duration::from_secs(60))
            .unwrap();
        let next_run = cache_in("only-recalls", LAUNCHED_IN);
        let runner = FakeRunner::default().with(STILL_CURRENT, "");

        read(&runner, &entered_with_direnv(), &next_run).unwrap();

        assert!(!entered_the_directory(&runner));
        assert!(!stale.exists(), "a capture long gone was kept");
    }

    /// direnv judges a kept capture by modification times to the whole
    /// second, so an `.envrc` edited in the second it was captured in is
    /// seen by what it says, and the directory is entered and asked about as
    /// on a first run.
    #[test]
    fn a_capture_whose_envrc_says_something_else_has_the_directory_entered() {
        let cache = an_empty_cache("envrc-edited");
        let envrc = an_envrc("edited");
        let runner = direnv_allowing().with(&entering_the_directory(), &entered_from(&envrc));
        read(&runner, &entered_with_direnv(), &cache).unwrap();
        std::fs::write(&envrc, "export SOMETHING=else\n").unwrap();
        let runner = FakeRunner::default()
            .with(STILL_CURRENT, "")
            .with(ALLOWED_OR_NOT, &status_of_the_envrc(DENIED))
            .with(&entering_the_directory(), &entered_from(&envrc));

        let failure = read(&runner, &entered_with_direnv(), &cache).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
    }

    /// A whitelist in direnv's configuration allows an `.envrc` as
    /// `direnv allow` does, and direnv says nothing to a kept capture when an
    /// entry is removed. So a capture made under other configuration has the
    /// directory entered, and asked about, as on a first run.
    #[test]
    fn a_capture_made_under_other_direnv_configuration_has_the_directory_entered() {
        let cache = an_empty_cache("reconfigured");
        let config_dir =
            std::env::temp_dir().join(format!("bdi-direnv-config-{}", std::process::id()));
        std::fs::create_dir_all(&config_dir).unwrap();
        let config = config_dir.join("direnv.toml");
        std::fs::write(&config, "[whitelist]\nprefix = [\"/nowhere\"]\n").unwrap();
        let status = status_of_the_envrc(ALLOWED)
            .replace("/home/someone/.config/direnv", config_dir.to_str().unwrap());
        let runner = FakeRunner::default()
            .with(ALLOWED_OR_NOT, &status)
            .with(&entering_the_directory(), &entered());
        read(&runner, &entered_with_direnv(), &cache).unwrap();
        let unchanged = FakeRunner::default().with(STILL_CURRENT, "");
        read(&unchanged, &entered_with_direnv(), &cache).unwrap();
        std::fs::write(&config, "").unwrap();
        let runner = FakeRunner::default()
            .with(STILL_CURRENT, "")
            .with(ALLOWED_OR_NOT, &status_of_the_envrc(DENIED))
            .with(&entering_the_directory(), &entered());

        let failure = read(&runner, &entered_with_direnv(), &cache).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
        assert!(!entered_the_directory(&unchanged));
    }

    /// direnv names its configuration directory as it was told it, so a
    /// relative one is the project's, where direnv was asked.
    #[test]
    fn a_relative_direnv_configuration_is_read_in_the_project() {
        let cache = an_empty_cache("relative-config");
        let project_dir =
            std::env::temp_dir().join(format!("bdi-relative-config-{}", std::process::id()));
        let config_dir = project_dir.join("its-direnv");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(config_dir.join("direnv.toml"), "[whitelist]\n").unwrap();
        let project = Project {
            path: project_dir,
            ..entered_with_direnv()
        };
        let status =
            status_of_the_envrc(ALLOWED).replace("/home/someone/.config/direnv", "its-direnv");
        let runner = FakeRunner::default()
            .with(ALLOWED_OR_NOT, &status)
            .with(&entering_the_directory(), &entered());
        read(&runner, &project, &cache).unwrap();
        std::fs::write(config_dir.join("direnv.toml"), "").unwrap();
        let runner = FakeRunner::default()
            .with(STILL_CURRENT, "")
            .with(ALLOWED_OR_NOT, &status_of_the_envrc(DENIED))
            .with(&entering_the_directory(), &entered());

        let failure = read(&runner, &project, &cache).unwrap_err();

        assert_eq!(failure, OpenFailure::NoEnvironment { error: None });
    }

    /// An `.envrc` can move where direnv keeps its configuration and its
    /// allowances. A kept capture is judged by where `bdi` was told they are,
    /// as it was when it was kept, so a revocation there is seen.
    #[test]
    fn a_capture_is_judged_by_the_direnv_settings_bdi_inherited() {
        let cache = an_empty_cache("inherited-settings");
        let moved = exported(&[
            ("DIRENV_CONFIG", "/nowhere/its-own-config"),
            (
                "DIRENV_FILE",
                an_envrc("inherited-settings").to_str().unwrap(),
            ),
            ("DIRENV_WATCHES", "the-files-direnv-watches"),
            ("HOME", "/nowhere/its-own-home"),
            ("PATH", "/nix/bin:/usr/bin"),
            ("XDG_CONFIG_HOME", "/nowhere/its-own-config-home"),
            ("XDG_DATA_HOME", "/nowhere/its-own-data"),
        ]);
        let runner = direnv_allowing().with(&entering_the_directory(), &moved);
        read(&runner, &entered_with_direnv(), &cache).unwrap();
        let runner = FakeRunner::default().with(STILL_CURRENT, "");

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        let asked = runner.call(STILL_CURRENT).env;
        for name in WHERE_DIRENV_KEEPS_ITS_OWN {
            assert!(
                !asked.contains_key(name),
                "{name} was handed from the capture"
            );
        }
    }

    /// A `bdi` launched somewhere new keeps a capture for every project on
    /// its first round, and one look for stale captures serves the lot.
    #[test]
    fn stale_captures_are_looked_for_once_a_run() {
        let cache = an_empty_cache("looked-once");
        first_run(&cache);
        let stale = cache.dir.join("0123456789abcdef.json");
        std::fs::write(&stale, "{}").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - KEPT_FOR - Duration::from_secs(60))
            .unwrap();
        let another = Project {
            path: PathBuf::from("/nowhere/another-project"),
            ..entered_with_direnv()
        };
        let runner = direnv_allowing().with(&entering_the_directory(), &entered());

        read(&runner, &another, &cache).unwrap();

        assert!(stale.exists(), "the run looked for stale captures twice");
    }

    /// Only direnv can say whether what it produced is still current, and it
    /// says so about the directory it is asked in. A command it does not run
    /// has no such rule, and one entering somewhere else would be checked
    /// against the project's own directory, which is not what it captured.
    /// Both are run every time, even where the project's own directory has a
    /// capture kept for it.
    #[test]
    fn a_command_other_than_direnv_entering_the_project_is_run_every_time() {
        for (named, command) in [
            ("not-direnv", "nix develop -c"),
            ("elsewhere", "direnv exec ./tracker"),
        ] {
            let cache = an_empty_cache(named);
            first_run(&cache);
            let project = Project {
                environment_command: Some(Command::Line(command.to_string())),
                ..entered_with_direnv()
            };
            for run in ["first", "next"] {
                let runner = FakeRunner::default().with(&format!("{command} {PROBE}"), &entered());

                read(&runner, &project, &cache).unwrap();

                assert_eq!(
                    runner.calls().len(),
                    1,
                    "{command}, the {run} run: {:?}",
                    runner.calls()
                );
            }
        }
    }

    /// direnv is one of the programs a tracker's credential is kept from, and
    /// asking it whether anything moved is no reason to hand it one. The kept
    /// environment still carries the password to bd.
    /// The direnv asked whether anything moved is the one that captured, so
    /// it is found on `bdi`'s own `PATH`. Handed the kept `PATH`, the spawn
    /// would look the program up there and find whichever direnv the
    /// project's devshell puts first. Where the directory still sets a
    /// `PATH`, direnv reports it with everything else that changed.
    #[test]
    fn direnv_is_found_where_the_capture_found_it() {
        let cache = an_empty_cache("same-direnv");
        first_run(&cache);
        let runner = direnv_allowing().with(STILL_CURRENT, "");

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(
            !runner.call(STILL_CURRENT).env.contains_key("PATH"),
            "the kept PATH chose which direnv was asked"
        );
    }

    #[test]
    fn direnv_is_asked_without_the_tracker_or_its_credential() {
        let cache = an_empty_cache("withheld");
        first_run(&cache);
        let runner = direnv_allowing().with(STILL_CURRENT, "");

        let env = read(&runner, &entered_with_direnv(), &cache).unwrap();

        let asked = runner.call(STILL_CURRENT);
        for withheld in NEVER_INHERITED {
            assert!(
                !asked.env.contains_key(withheld),
                "{withheld} reached direnv"
            );
        }
        assert_eq!(
            asked.env.get("DIRENV_WATCHES").map(String::as_str),
            Some("the-files-direnv-watches"),
            "direnv was not shown what it watched"
        );
        assert_eq!(
            env.get(CREDENTIAL_VAR).map(String::as_str),
            Some("the-projects-own-password")
        );
    }

    /// A direnv that cannot answer has not said nothing moved, so the cache
    /// cannot be trusted and the directory is entered as on a first run.
    #[test]
    fn a_direnv_that_cannot_say_whether_anything_moved_has_the_directory_entered() {
        let cache = an_empty_cache("unanswered");
        first_run(&cache);
        let runner = direnv_allowing()
            .failing(
                STILL_CURRENT,
                RunFailure::unstartable("direnv", "No such file or directory"),
            )
            .with(&entering_the_directory(), &entered());

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(entered_the_directory(&runner));
    }

    /// A kept environment that will not parse — truncated by a full disk,
    /// written by another version of `bdi` — is a cache that cannot be
    /// trusted, not a reason to fail the project.
    #[test]
    fn a_kept_environment_that_cannot_be_read_has_the_directory_entered() {
        let cache = an_empty_cache("unreadable");
        first_run(&cache);
        for kept in std::fs::read_dir(&cache.dir).unwrap() {
            std::fs::write(kept.unwrap().path(), "{ not what bdi wrote").unwrap();
        }
        let runner = direnv_allowing().with(&entering_the_directory(), &entered());

        read(&runner, &entered_with_direnv(), &cache).unwrap();

        assert!(entered_the_directory(&runner));
    }

    /// What entering a directory produces can hold the tracker's password and
    /// anything else the `.envrc` exports, so no one else on the machine may
    /// read it.
    #[test]
    fn a_kept_environment_is_readable_by_this_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        let cache = an_empty_cache("private");

        first_run(&cache);

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&cache.dir), 0o700);
        let kept: Vec<PathBuf> = std::fs::read_dir(&cache.dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(mode(&kept[0]), 0o600);
    }

    /// The credential command answers afresh on every run, and what it says
    /// never reaches the disk: it is the escape hatch for a password that
    /// lives outside the directory, and nothing direnv watches says when it
    /// changes.
    #[test]
    fn a_credential_command_answers_afresh_and_is_never_kept() {
        let cache = an_empty_cache("credential");
        let project = Project {
            credential_command: Some("op read the/password".to_string()),
            ..entered_with_direnv()
        };
        let runner = direnv_allowing()
            .with(&entering_the_directory(), &entered())
            .with("sh -c op read the/password", "hunter2\n");
        read(&runner, &project, &cache).unwrap();
        let runner = direnv_allowing()
            .with(STILL_CURRENT, "")
            .with("sh -c op read the/password", "hunter3\n");

        let env = read(&runner, &project, &cache).unwrap();

        assert_eq!(env.get(CREDENTIAL_VAR).map(String::as_str), Some("hunter3"));
        for kept in std::fs::read_dir(&cache.dir).unwrap() {
            let text = std::fs::read_to_string(kept.unwrap().path()).unwrap();
            assert!(
                !text.contains("hunter"),
                "a credential command's answer was kept: {text}"
            );
        }
    }
}
