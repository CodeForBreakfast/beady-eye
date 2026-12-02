//! Detection: where `bdi` can see how a project's directory would be entered
//! and the machine can enter it, that is how the project's tracker is read,
//! with nothing in the config saying so.
//!
//! It is the rung below `environment_command`, and it is what makes the
//! common case cost a reader nothing. The mechanism detected is direnv,
//! because an `.envrc` is a file `bdi` can see and the others are not: nix
//! and mise are entered by a command a person types, and nothing in a
//! directory says which. Those stay named in config, which is the rung above.
//!
//! Every case runs the binary, because what is under test is a `PATH` — which
//! program the machine holds — and a `PATH` belongs to a process rather than
//! to a call. One run cannot be a machine with direnv and a machine without
//! one, so a unit test cannot ask this question at all.

mod terminal;

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use terminal::shims::{shims_first_with_nothing_called, ShimmedTracker};

/// A directory of this test's own, named for the case that wants it, so the
/// cases can run at once without treading on each other's trackers.
fn a_project(named: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bdi-detect-{named}-{}", std::process::id()));
    std::fs::create_dir_all(&path).expect("the directory is ours to make");
    path
}

/// What makes a directory one direnv would enter. Its contents are read by
/// nothing: `bdi` looks for the file, and the shim answers from what the test
/// wrote down rather than evaluating anything.
fn entered_by_direnv(project: &Path) {
    std::fs::write(project.join(".envrc"), "use flake\n").expect("the .envrc is ours to write");
}

/// `bdi` as someone with no config runs it, in a directory bd tracks.
fn bdi(cwd: &Path, environment: &[(String, String)]) -> Output {
    let runtime = runtime_directory(cwd);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&runtime)
        .expect("the runtime directory is ours to make");
    Command::new(env!("CARGO_BIN_EXE_bdi"))
        .arg("--json")
        .current_dir(cwd)
        .env("HOME", cwd)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("TMPDIR", &runtime)
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .envs(environment.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .output()
        .expect("bdi runs")
}

/// The directory only this user may enter that the session `bdi` runs in
/// owns, where it keeps what entering a directory produced.
fn runtime_directory(cwd: &Path) -> PathBuf {
    cwd.join("run")
}

/// What `bd list --all --json` said about this repository's own tracker: the
/// capture the shimmed `bd` serves, and here the one the *launching shell*
/// reaches.
const THE_LAUNCHING_SHELLS: &str = include_str!("fixtures/bd_list.json");

/// The one root in that capture.
const THE_LAUNCHING_SHELLS_ROOT: &str = "bdi-2bb";

/// The same capture under another prefix, standing for the tracker a
/// project's own directory reaches. Every field but the ids is the wire shape
/// the fixture captured, because that is what it is.
const ANOTHER_PREFIX: &str = "own-";
const THE_PROJECTS_OWN_ROOT: &str = "own-2bb";

/// What a config that names a project calls it, which is also what the
/// snapshot calls it back.
const THE_CONFIGURED_PROJECT: &str = "arkham";

fn the_projects_own() -> String {
    THE_LAUNCHING_SHELLS.replace("bdi-", ANOTHER_PREFIX)
}

/// The bead: a project whose directory holds an `.envrc`, on a machine that
/// has direnv, is read by entering it — with nothing in the config.
///
/// What says the environment was *used* rather than merely captured is which
/// tracker answers. The shimmed `bd` reads its answers from a directory named
/// in its environment, so an entered directory naming a different one is a
/// project read with the `bd` its own directory yields rather than the one
/// the launching shell holds. That is what this strand is for, and the
/// project's own beads coming back is the reading of it.
#[test]
fn a_project_whose_directory_direnv_would_enter_is_read_by_entering_it() {
    let cwd = a_project("entered");
    entered_by_direnv(&cwd);
    let launching_shell = ShimmedTracker::beside(&cwd);
    launching_shell.tracks(&cwd);
    launching_shell.holds(THE_LAUNCHING_SHELLS);

    let inside = cwd.join("what-entering-produces");
    std::fs::create_dir_all(&inside).expect("the directory is ours to make");
    let projects_own = ShimmedTracker::beside(&inside);
    projects_own.holds(&the_projects_own());
    launching_shell.enters_with(&[(
        "BDI_SHIM_BD_ANSWERS",
        &inside.join("bd-answers").display().to_string(),
    )]);

    let out = bdi(&cwd, &launching_shell.environment());
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    assert_eq!(
        launching_shell.direnv_runs(),
        vec!["exec . env -0".to_string(), "status --json".to_string()],
        "a directory holding an .envrc was not entered, on a machine whose \
         PATH holds a direnv"
    );
    assert!(
        snapshot.contains(&format!("\"{THE_PROJECTS_OWN_ROOT}\"")),
        "the tracker the entered directory reaches was not the one read: {snapshot}"
    );
    assert!(
        !snapshot.contains(&format!("\"{THE_LAUNCHING_SHELLS_ROOT}\"")),
        "the launching shell's tracker was read for a project whose own \
         directory names another: {snapshot}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// A machine with no direnv reads the project ambient, and runs nothing to
/// find that out.
///
/// Whatever stops `bdi` entering a directory stops a person entering it too —
/// their own shell there gets the ambient `bd` as well — so this is the rule
/// of thumb's answer rather than a fallback that has given something up.
#[test]
fn a_machine_with_no_direnv_reads_the_project_ambient() {
    let cwd = a_project("no-direnv");
    entered_by_direnv(&cwd);
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_LAUNCHING_SHELLS);
    let mut environment = tracker.environment();
    environment[0] = shims_first_with_nothing_called("direnv", &cwd);

    let out = bdi(&cwd, &environment);
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    assert_eq!(
        tracker.direnv_runs(),
        Vec::<String>::new(),
        "a direnv was run on a machine that has none"
    );
    assert!(
        snapshot.contains(&format!("\"{THE_LAUNCHING_SHELLS_ROOT}\"")),
        "a project with an .envrc was not read at all on a machine with no \
         direnv: {snapshot}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// A config that names an `environment_command` is obeyed, and the detection
/// underneath it never runs. The reader said how this project is entered, and
/// a guess that overrode them would make the setting unable to express the
/// case it exists for.
///
/// The two spellings are told apart by the argv the shim writes down, which
/// is what keeps this from passing on a machine where detection could not
/// have fired anyway: detection asks for `exec .`, and this config asks for
/// somewhere else, so the recorded line says which of them was obeyed rather
/// than only that direnv ran once.
#[test]
fn a_configured_environment_command_wins_over_what_the_directory_implies() {
    let cwd = a_project("configured");
    entered_by_direnv(&cwd);
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.holds(THE_LAUNCHING_SHELLS);
    tracker.enters_with(&[]);
    let asked_for = cwd.join("what-the-config-named");
    configured(
        &cwd,
        &format!(
            "[[projects]]\nname = \"{THE_CONFIGURED_PROJECT}\"\npath = \"{}\"\nenvironment_command = \"direnv exec {}\"\n",
            cwd.display(),
            asked_for.display()
        ),
    );

    let out = bdi(&cwd, &tracker.environment());
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    assert_eq!(
        tracker.direnv_runs(),
        vec![format!("exec {} env -0", asked_for.display())],
        "the directory the config named was not the one entered"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// An environment command the system would not start leaves the project
/// unread, and the system's refusal is the reader's only lead on why, so it
/// travels with the failure.
#[test]
fn an_environment_command_that_would_not_start_is_reported_with_the_systems_error() {
    let cwd = a_project("unstarted");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.holds(THE_LAUNCHING_SHELLS);
    an_environment_command(&cwd, "#!/bin/sh\nexit 0\n", 0o644);

    assert_eq!(
        failed_projects(&cwd, &tracker),
        serde_json::json!([{
            "project": THE_CONFIGURED_PROJECT,
            "tracker": {
                "reason": "no-environment",
                "error": "Permission denied (os error 13)",
            },
        }])
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// An environment command that is not there is refused by the system too,
/// and says so the same way.
#[test]
fn an_environment_command_that_is_not_there_is_reported_with_the_systems_error() {
    let cwd = a_project("missing");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.holds(THE_LAUNCHING_SHELLS);
    an_environment_command(&cwd, "#!/bin/sh\nexit 0\n", 0o755);
    std::fs::remove_file(cwd.join(THE_ENVIRONMENT_COMMAND)).expect("the script is ours to remove");

    assert_eq!(
        failed_projects(&cwd, &tracker),
        serde_json::json!([{
            "project": THE_CONFIGURED_PROJECT,
            "tracker": {
                "reason": "no-environment",
                "error": "No such file or directory (os error 2)",
            },
        }])
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// What an environment command wrote stays off the screen and out of the
/// JSON. The command may produce the tracker's password itself, which `bdi`
/// was never handed and so cannot take out.
#[test]
fn what_a_failed_environment_command_wrote_is_not_reported() {
    let cwd = a_project("refused");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.holds(THE_LAUNCHING_SHELLS);
    an_environment_command(
        &cwd,
        "#!/bin/sh\necho 'loaded the tracker as tekeli-li' >&2\nexit 1\n",
        0o755,
    );

    assert_eq!(
        failed_projects(&cwd, &tracker),
        serde_json::json!([{
            "project": THE_CONFIGURED_PROJECT,
            "tracker": {"reason": "no-environment"},
        }])
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// What the script a config names as the project's environment command is
/// called, in the project's own directory.
const THE_ENVIRONMENT_COMMAND: &str = "enter-the-project";

/// A script in `cwd` holding `body` with `mode`, which the config names as
/// the project's environment command.
fn an_environment_command(cwd: &Path, body: &str, mode: u32) {
    let command = cwd.join(THE_ENVIRONMENT_COMMAND);
    std::fs::write(&command, body).expect("the script is ours to write");
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(mode))
        .expect("the mode is ours to set");
    configured(
        cwd,
        &format!(
            "[[projects]]\nname = \"{THE_CONFIGURED_PROJECT}\"\npath = \"{}\"\nenvironment_command = \"{}\"\n",
            cwd.display(),
            command.display()
        ),
    );
}

/// The projects a run from `cwd` names as unread, read from its JSON.
fn failed_projects(cwd: &Path, tracker: &ShimmedTracker) -> serde_json::Value {
    let out = bdi(cwd, &tracker.environment());
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    let snapshot: serde_json::Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {said}"));
    snapshot["failed_projects"].clone()
}

/// The search that decides whether to enter a directory is made from that
/// directory, because the spawn it decides on is.
///
/// POSIX gives an empty `PATH` entry the working directory, and the working
/// directory of the child that runs the wrapper is the project's own — so a
/// `direnv` a project supplies for itself is one `bdi` would successfully
/// run, and a search made from wherever `bdi` happens to have been started
/// answers about a different machine. The two have to agree, because one of
/// them decides whether the other happens at all.
///
/// `bdi` is run somewhere else entirely, which is the whole of what makes
/// this readable: run from inside the project, both searches look in the same
/// place and the question cannot be asked.
#[test]
fn a_direnv_the_project_supplies_is_found_from_the_projects_own_directory() {
    let elsewhere = a_project("elsewhere");
    let project = elsewhere.join("the-project");
    std::fs::create_dir_all(&project).expect("the directory is ours to make");
    entered_by_direnv(&project);
    std::os::unix::fs::symlink(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("shims")
            .join("direnv"),
        project.join("direnv"),
    )
    .expect("the link is ours to make");

    let tracker = ShimmedTracker::beside(&elsewhere);
    tracker.holds(THE_LAUNCHING_SHELLS);
    tracker.enters_with(&[]);
    configured(
        &elsewhere,
        &format!(
            "[[projects]]\nname = \"{THE_CONFIGURED_PROJECT}\"\npath = \"{}\"\n",
            project.display()
        ),
    );

    let mut environment = tracker.environment();
    let (_, without_direnv) = shims_first_with_nothing_called("direnv", &elsewhere);
    environment[0] = ("PATH".to_string(), format!(":{without_direnv}"));

    let out = bdi(&elsewhere, &environment);
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    assert_eq!(
        tracker.direnv_runs(),
        ["exec . env -0", "status --json"],
        "a direnv the project's own directory supplies was not found, because \
         the search was made from wherever bdi was started rather than from \
         the directory the wrapper would have run in. The snapshot is {snapshot}"
    );

    std::fs::remove_dir_all(&elsewhere).expect("the directory is ours to remove");
}

/// What entering a directory produces is kept between runs, and a variable
/// `bdi` merely inherited is not part of that: a secret the launching shell
/// carries reaches no file under the cache.
///
/// The variable the directory itself sets is the control. It being found says
/// the cache was written and read here, so the sentinel's absence is not a
/// cache that was never written.
#[test]
fn a_variable_bdi_inherited_is_written_to_no_file_under_the_cache() {
    const SENTINEL: &str = "an-inherited-secret-nobody-may-keep";
    const SET_BY_THE_DIRECTORY: &str = "a-value-the-envrc-sets";
    let cwd = a_project("inherited");
    entered_by_direnv(&cwd);
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_LAUNCHING_SHELLS);
    tracker.enters_with(&[("BDI_SET_BY_THE_DIRECTORY", SET_BY_THE_DIRECTORY)]);
    let mut environment = tracker.environment();
    environment.push(("BDI_INHERITED_SECRET".to_string(), SENTINEL.to_string()));

    let out = bdi(&cwd, &environment);
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    let kept = everything_under(&runtime_directory(&cwd).join("beady-eye/environments"));
    assert!(
        kept.iter()
            .any(|(_, text)| text.contains(SET_BY_THE_DIRECTORY)),
        "nothing under the cache holds what entering the directory produced: {kept:?}"
    );
    for (file, text) in &kept {
        assert!(
            !text.contains(SENTINEL),
            "{} holds a variable bdi inherited",
            file.display()
        );
    }

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// Every file under `dir`, with what it holds.
fn everything_under(dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.expect("the cache is ours to read").path())
        .flat_map(|path| {
            if path.is_dir() {
                everything_under(&path)
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap()).into_owned();
                vec![(path, text)]
            }
        })
        .collect()
}

/// A config under the `HOME` the run is given, which is where `bdi` looks for
/// one.
fn configured(home: &Path, toml: &str) {
    let at = home.join(".config").join("beady-eye");
    std::fs::create_dir_all(&at).expect("the directory is ours to make");
    std::fs::write(at.join("config.toml"), toml).expect("the config is ours to write");
}
