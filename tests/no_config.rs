//! What `bdi` does about its config before it reads anything. Every case runs
//! the binary itself, because the decision is main's and nothing else sees it.

mod terminal;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use beady_eye::collect::changes::testing::socket_temp_dir;
use terminal::shims::{shims_first_with_nothing_called, ShimmedTracker};
use terminal::web::{bdi_web, bdi_web_saying_into, get, until_it_has_read};

/// A directory in no repository, with no beads workspace and no config under
/// the `HOME` the child is given — so a fallback there has nothing to find.
fn nowhere(named: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
    std::fs::create_dir_all(&path).expect("the directory is ours to make");
    path
}

/// `bdi` as someone on a fresh machine runs it: no `BEADS_DIR` pointing at a
/// tracker, no `BDI_PROJECT` naming a project, and a `HOME` with no config.
fn bdi(cwd: &Path, args: &[&str]) -> Output {
    bdi_in(cwd, args, &[])
}

/// The same, run with `environment` set — the shims' variables, for a run
/// that is to find a tracker.
fn bdi_in(cwd: &Path, args: &[&str], environment: &[(String, String)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(args)
        .current_dir(cwd)
        .env("HOME", cwd)
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        // A real bd's metrics flusher outlives it and writes under HOME, which
        // each test here removes. beads' own test suite turns it off the same way.
        .env("BD_DISABLE_METRICS", "1")
        .env("BD_DISABLE_EVENT_FLUSH", "1")
        .envs(environment.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .output()
        .expect("bdi runs")
}

/// What `bd list --all --json` said about this project's own tracker: the
/// capture the shimmed `bd` serves.
const THE_TRACKER: &str = include_str!("fixtures/bd_list.json");

/// The one root in that capture.
const THE_ROOT: &str = "bdi-2bb";

/// The first run a new user makes: bd on PATH, no config, no direnv, in a
/// directory bd tracks. The project is read in `bdi`'s own environment and
/// its rows come back; direnv is never asked for, on this machine or on one
/// without it.
///
/// git ran, so the name is git's answer and nothing was guessed — and a
/// consumer that saw every run qualified would learn to ignore the key.
#[test]
fn a_directory_bd_tracks_is_read_with_no_config_and_no_direnv() {
    let cwd = nowhere("tracked");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_TRACKER);

    let out = bdi_in(&cwd, &["--json"], &tracker.environment());
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    assert_eq!(
        tracker.direnv_runs(),
        Vec::<String>::new(),
        "the zero-config run entered the directory with direnv, which a \
         machine with bd and nothing else does not have"
    );
    let project = cwd
        .file_name()
        .expect("the directory has a name")
        .to_string_lossy();
    assert!(
        snapshot.contains(&format!("\"project\": \"{project}\"")),
        "the directory bd tracks was not read as a project: {snapshot}"
    );
    assert!(
        snapshot.contains(&format!("\"{THE_ROOT}\"")),
        "the tracker's root was not read: {snapshot}"
    );
    assert_eq!(
        emitted(&out)["projects_named_without_git"],
        serde_json::json!([]),
        "a run whose git answered was published as a guess: {snapshot}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// `BDI_PROJECT` is bdi's own name for the project it finds with no config,
/// and outranks the directory's. It is the one variable read: a name another
/// tool keeps in a variable of its own reaches bdi only by being exported
/// under this one too.
#[test]
fn bdi_project_names_the_project_read_with_no_config() {
    let cwd = nowhere("named-in-the-environment");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_TRACKER);
    let mut environment = tracker.environment();
    environment.push(("BDI_PROJECT".to_string(), "dunwich".to_string()));

    let out = bdi_in(&cwd, &["--json"], &environment);
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    let directory = cwd
        .file_name()
        .expect("the directory has a name")
        .to_string_lossy();
    assert!(
        snapshot.contains("\"project\": \"dunwich\""),
        "the project is not called what BDI_PROJECT says: {snapshot}"
    );
    assert!(
        !snapshot.contains(&format!("\"project\": \"{directory}\"")),
        "the directory's name was used with BDI_PROJECT set: {snapshot}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// The name is read from bdi's own variable and no other tool's: commy's
/// variable for the same thing, set with `BDI_PROJECT` unset, leaves the
/// project called after its directory. A shell that wants both tools to
/// agree exports both names.
#[test]
fn another_tools_project_variable_is_not_read() {
    let cwd = nowhere("named-for-another-tool");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_TRACKER);
    let mut environment = tracker.environment();
    environment.push(("COMMY_PROJECT".to_string(), "dunwich".to_string()));

    let out = bdi_in(&cwd, &["--json"], &environment);
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    let directory = cwd
        .file_name()
        .expect("the directory has a name")
        .to_string_lossy();
    assert!(
        snapshot.contains(&format!("\"project\": \"{directory}\"")),
        "the project is not called after its directory: {snapshot}"
    );
    assert!(
        !snapshot.contains("\"project\": \"dunwich\""),
        "another tool's variable named the project: {snapshot}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// A machine with no git, with the reader standing somewhere inside the tree
/// beads tracks rather than at the top of it. The project is the tree, so it
/// is called the same thing wherever `bdi` was typed — and the seats working
/// elsewhere in that tree are in it.
///
/// Run through the binary rather than against the naming: what the name is
/// half of is the key on the snapshot, and a machine without git is a
/// machine, not a function.
///
/// The name is a guess, and a consumer of `--json` is told so. The
/// qualification is published as the projects it is about rather than as the
/// sentence the foot draws from it, so a consumer tests the project they hold
/// against the list instead of parsing prose.
#[test]
fn a_machine_with_no_git_reads_the_tracked_tree_rather_than_the_directory() {
    let home = nowhere("no-git");
    let standing_in = home.join("crates").join("dish");
    std::fs::create_dir_all(&standing_in).expect("the directory is ours to make");
    let tracker = ShimmedTracker::beside(&home);
    tracker.tracks(&home);
    tracker.holds(THE_TRACKER);

    let mut environment = tracker.environment();
    environment.push(shims_first_with_nothing_called("git", &home));

    let out = bdi_in(&standing_in, &["--json"], &environment);
    let snapshot = String::from_utf8_lossy(&out.stdout).to_string();
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    let tree = home
        .file_name()
        .expect("the tree has a name")
        .to_string_lossy();
    assert!(
        snapshot.contains(&format!("\"project\": \"{tree}\"")),
        "the project is not called after the tree beads tracks: {snapshot}"
    );
    assert!(
        !snapshot.contains("\"project\": \"dish\""),
        "the project was named after the directory the reader stood in: {snapshot}"
    );
    assert!(
        snapshot.contains(&format!("\"{THE_ROOT}\"")),
        "the tracker's root was not read: {snapshot}"
    );
    let published = emitted(&out);
    assert_eq!(
        published["projects_named_without_git"],
        serde_json::json!([tree]),
        "the guessed name was not qualified for a consumer: {published:#}"
    );
    assert_eq!(
        published["trees"][0]["project"], *tree,
        "the qualification names a project the trees were not read from: {published:#}"
    );

    std::fs::remove_dir_all(&home).expect("the directory is ours to remove");
}

/// A repository with no `origin` is the documented answer, and the reader can
/// see it for themselves. Publishing it as a guess is the warning they learn
/// to ignore.
#[test]
fn a_repository_with_no_origin_publishes_no_guess() {
    let home = nowhere("no-origin-json");
    git_in(&home, &["init"]);
    let tracker = ShimmedTracker::beside(&home);
    tracker.tracks(&home);
    tracker.holds(THE_TRACKER);

    let out = bdi_in(&home, &["--json"], &tracker.environment());
    let snapshot = emitted(&out);

    assert_eq!(
        snapshot["projects_named_without_git"],
        serde_json::json!([]),
        "a repository with no origin was published as a guess: {snapshot:#}"
    );

    std::fs::remove_dir_all(&home).expect("the directory is ours to remove");
}

/// git run with an identity and a default branch of our own, and with every
/// config file it would otherwise read shut out — so what it makes is the
/// same repository on a machine whose git is configured differently and on
/// one where it is not configured at all.
fn git_in(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} in {}: {}",
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// What a run wrote to stdout, read as the document a consumer parses.
///
/// Parsed rather than searched for a substring: the key under test is absent
/// from a `bdi` that does not publish it and empty from one that does, and
/// only a parse tells those two apart.
fn emitted(out: &Output) -> serde_json::Value {
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(out.status.success(), "bdi exited {}: {said}", out.status);
    serde_json::from_slice(&out.stdout).expect("bdi emitted a JSON document")
}

#[test]
fn a_directory_with_no_tracker_and_no_config_says_so() {
    let cwd = nowhere("untracked");

    let out = bdi(&cwd, &["--json"]);
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(!out.status.success(), "bdi exited {}: {said}", out.status);
    assert!(said.contains(&cwd.display().to_string()), "got: {said}");
    assert!(said.contains("not inside a beads project"), "got: {said}");
    assert!(
        said.contains(".config/beady-eye/config.toml"),
        "the config it looked for is not named: {said}"
    );
    assert!(
        out.stdout.is_empty(),
        "an empty snapshot was emitted anyway"
    );
    let left: Vec<_> = std::fs::read_dir(&cwd)
        .expect("the directory is ours to read")
        .map(|entry| entry.expect("the entry is readable").file_name())
        .collect();
    assert!(
        left.is_empty(),
        "the run left {left:?} in a directory it may still be writing to as it is removed"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

#[test]
fn a_config_the_user_named_and_has_not_written_is_an_error() {
    let cwd = nowhere("named-config");
    let absent = cwd.join("beady-eye.toml");

    let out = bdi(&cwd, &["--config", &absent.display().to_string(), "--json"]);
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(!out.status.success(), "bdi exited {}: {said}", out.status);
    assert!(said.contains(&absent.display().to_string()), "got: {said}");
    assert!(
        !said.contains("beads tracks"),
        "a path the user named fell back to the current directory: {said}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// Longer than a run that watches its config file leaves between looks at it.
const PAST_A_LOOK_AT_THE_CONFIG: Duration = Duration::from_secs(4);

/// The first page a new user serves: no config, in a directory bd tracks.
/// The missing config is no fault, so nothing is said of it while it serves.
#[test]
fn a_web_with_no_config_serves_the_directory_bd_tracks_and_says_nothing_of_it() {
    // Short enough for the socket the run opens under it, which would be
    // something to say on stderr were it refused.
    let cwd = socket_temp_dir().join(format!("bdi-web-tracked-{}", std::process::id()));
    std::fs::create_dir_all(&cwd).expect("the directory is ours to make");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_TRACKER);
    let stderr = cwd.join("stderr");
    let into = std::fs::File::create(&stderr).expect("the file is ours to make");

    let (web, address) =
        bdi_web_saying_into(&cwd, &tracker, &[], Some(&cwd), &[], Stdio::from(into));
    until_it_has_read(&address);
    std::thread::sleep(PAST_A_LOOK_AT_THE_CONFIG);
    let (status, page) = get(&address, "/");
    drop(web);

    let project = cwd
        .file_name()
        .expect("the directory has a name")
        .to_string_lossy();
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert!(
        page.contains(&format!("/{project}/{THE_ROOT}")),
        "the page does not draw the tracker's root: {page}"
    );
    assert_eq!(
        std::fs::read_to_string(&stderr).expect("its stderr is text"),
        ""
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// The run settled what it reads from the directory, so a config written
/// later waits for the next start, as it does for the view.
#[test]
fn a_web_with_no_config_does_not_take_up_one_written_later() {
    let cwd = nowhere("web-config-later");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_TRACKER);

    let (web, address) = bdi_web(&cwd, &tracker, &[], None, &[]);
    until_it_has_read(&address);
    std::fs::create_dir_all(cwd.join(".config/beady-eye")).expect("the directory is ours to make");
    std::fs::write(
        cwd.join(".config/beady-eye/config.toml"),
        format!(
            "[[projects]]\nname = \"innsmouth\"\npath = \"{}\"\n",
            cwd.display()
        ),
    )
    .expect("the config is ours to write");
    std::thread::sleep(PAST_A_LOOK_AT_THE_CONFIG);
    let (_, page) = get(&address, "/");
    drop(web);

    let project = cwd
        .file_name()
        .expect("the directory has a name")
        .to_string_lossy();
    assert!(
        page.contains(&format!("/{project}/{THE_ROOT}")),
        "the page stopped drawing the directory's project: {page}"
    );
    assert!(
        !page.contains("innsmouth"),
        "the config written later was taken up: {page}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

#[test]
fn a_web_with_no_tracker_and_no_config_says_so_as_the_view_does() {
    let cwd = nowhere("web-untracked");

    let web = bdi(&cwd, &["web", "--listen", "127.0.0.1:0"]);
    let view = bdi(&cwd, &["--json"]);
    let said = String::from_utf8_lossy(&web.stderr).to_string();

    assert!(!web.status.success(), "bdi web exited {}", web.status);
    assert!(said.contains("not inside a beads project"), "got: {said}");
    assert_eq!(said, String::from_utf8_lossy(&view.stderr));

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}

/// Stood in a directory bd tracks, so a fallback would have found a project
/// to serve.
#[test]
fn a_web_given_a_config_the_user_has_not_written_is_an_error() {
    let cwd = nowhere("web-named-config");
    let tracker = ShimmedTracker::beside(&cwd);
    tracker.tracks(&cwd);
    tracker.holds(THE_TRACKER);
    let absent = cwd.join("beady-eye.toml").display().to_string();

    let out = bdi_in(
        &cwd,
        &["web", "--listen", "not-an-address:0", "--config", &absent],
        &tracker.environment(),
    );
    let said = String::from_utf8_lossy(&out.stderr).to_string();

    assert!(!out.status.success(), "bdi web exited {}", out.status);
    assert!(
        said.contains(&format!("reading the config at {absent}")),
        "got: {said}"
    );

    std::fs::remove_dir_all(&cwd).expect("the directory is ours to remove");
}
