//! Which of the configured projects a run reads, which is the directory's to
//! say.
//!
//! This runs the binary because the wiring is main's and nothing below it can
//! see whether the wiring is there: the library's tests hand the scope in
//! themselves.
//!
//! `--json` rather than a pty: the question is which projects were read, and
//! the snapshot answers it in a form a test can read off a pipe.

mod terminal;

use std::path::{Path, PathBuf};

use terminal::bdi_on_pipes;

/// Neither directory holds a tracker, so each project bdi reads fails to read,
/// and says so under its own name. That failure is the observation: a project
/// bdi did not read is not in the snapshot at all, and a project it did read is
/// there whether or not its tracker answered.
const TWO_PROJECTS: &str = "\
[[projects]]
name = \"arkham\"
path = \"{}\"

[[projects]]
name = \"kadath\"
path = \"{}\"
";

/// A home whose config names two projects, each in a directory of its own
/// under it, so that a `bdi` started in either is in exactly one of them and
/// one started in the home is in neither.
///
/// Hands back the home and the first project's directory.
fn a_home_naming_two_projects(named: &str) -> (PathBuf, PathBuf) {
    let home = std::env::temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".config/beady-eye")).expect("the directory is ours to make");
    let arkham = home.join("arkham");
    let kadath = home.join("kadath");
    std::fs::create_dir_all(&arkham).expect("the directory is ours to make");
    std::fs::create_dir_all(&kadath).expect("the directory is ours to make");
    let path = home.join(".config/beady-eye/config.toml");
    std::fs::write(
        &path,
        TWO_PROJECTS
            .replacen("{}", &arkham.display().to_string(), 1)
            .replacen("{}", &kadath.display().to_string(), 1),
    )
    .expect("the config is ours to write");
    (home, arkham)
}

/// How the snapshot names a project it read, whether or not the tracker
/// answered. Written as the JSON spells it, so a project that is merely
/// mentioned somewhere in a pane's path is not mistaken for one bdi read.
fn named_in(snapshot: &str, project: &str) -> bool {
    snapshot.contains(&format!("\"project\": \"{project}\""))
}

fn read_from(cwd: &Path, home: &Path) -> String {
    let out = bdi_on_pipes(home)
        .arg("--json")
        .current_dir(cwd)
        .output()
        .expect("bdi runs");
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// The control is the run started in neither project, which reads both, so a
/// `bdi` that had never read `kadath` for some unrelated reason cannot pass
/// the scoped half.
#[test]
fn bdi_started_under_a_project_reads_that_project_alone() {
    let (home, arkham) = a_home_naming_two_projects("scoped-by-directory");

    let whole = read_from(&home, &home);
    assert!(named_in(&whole, "arkham"), "got: {whole}");
    assert!(
        named_in(&whole, "kadath"),
        "started under no configured project, bdi reads every one; got: {whole}"
    );

    let scoped = read_from(&arkham, &home);
    assert!(named_in(&scoped, "arkham"), "got: {scoped}");
    assert!(
        !named_in(&scoped, "kadath"),
        "bdi was started under arkham, so nothing should have gone and read kadath; got: {scoped}"
    );
}
