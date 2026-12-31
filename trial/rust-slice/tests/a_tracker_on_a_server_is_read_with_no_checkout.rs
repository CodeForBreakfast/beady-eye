//! A host holding none of a project's checkouts reads its tracker from the
//! server it sits on, and draws what a host reading it through a checkout
//! draws. A gate naming no repository waits in its project's: the one gh
//! picks from the checkout, or the one the config names for a project on a
//! server.
//!
//! The binary runs, because what is under test crosses every layer: the
//! config naming a database, the directory `bdi` keeps for it under `HOME`,
//! and bd asked there.

mod terminal;

use std::path::Path;
use std::process::Command;

use terminal::shims::ShimmedTracker;

/// What `bd list --all --json` said about this repository's own tracker.
const THE_TRACKER: &str = include_str!("fixtures/bd_list.json");

fn a_home_configured_with(named: &str, config: &str) -> std::path::PathBuf {
    let home = std::env::temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".config/beady-eye")).expect("the directory is ours to make");
    std::fs::write(home.join(".config/beady-eye/config.toml"), config)
        .expect("the config is ours to write");
    home
}

/// What a run started in `home` writes with `--json`.
fn bdi_json(home: &Path, environment: &[(String, String)]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(["--json", "--all"])
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .envs(environment.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .output()
        .expect("bdi runs");
    assert!(
        out.status.success(),
        "bdi exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("bdi wrote a snapshot")
}

#[test]
fn a_tracker_named_by_its_database_draws_what_its_checkout_draws() {
    let checked_out = a_home_configured_with("server-checkout", "");
    std::fs::create_dir_all(checked_out.join("arkham")).expect("the checkout is ours to make");
    std::fs::write(
        checked_out.join(".config/beady-eye/config.toml"),
        format!(
            "[[projects]]\nname = \"arkham\"\npath = \"{}\"\n",
            checked_out.join("arkham").display()
        ),
    )
    .expect("the config is ours to write");
    let on_a_server = a_home_configured_with(
        "server-database",
        "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\nuser = \"reader\"\n\n[[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\n",
    );
    let read = |home: &Path| {
        let bd = ShimmedTracker::beside(home);
        bd.holds_for("arkham", THE_TRACKER);
        bdi_json(home, &bd.environment())["trees"].clone()
    };

    let through_the_checkout = read(&checked_out);
    let through_the_server = read(&on_a_server);

    assert!(
        through_the_checkout
            .as_array()
            .is_some_and(|trees| !trees.is_empty()),
        "the checkout drew nothing to compare with: {through_the_checkout}"
    );
    assert_eq!(through_the_server, through_the_checkout);
    let metadata = on_a_server.join(".cache/beady-eye/trackers/arkham/.beads/metadata.json");
    assert!(
        metadata.exists(),
        "bd was asked where bdi keeps no tracker: {}",
        metadata.display()
    );

    std::fs::remove_dir_all(checked_out).expect("the home is ours to remove");
    std::fs::remove_dir_all(on_a_server).expect("the home is ours to remove");
}

/// The ledgers wait on a gate made by hand, which names its pull request
/// and no repository.
const A_GATE_NAMING_NO_REPOSITORY: &str = r#"[
  {"id":"ark-1","title":"bind the ledgers","status":"open","priority":2,"issue_type":"task",
   "dependencies":[{"depends_on_id":"ark-2","type":"blocks"}]},
  {"id":"ark-2","title":"the ledgers' pull request has merged","status":"open","priority":2,
   "issue_type":"gate","await_type":"gh:pr","await_id":"9"}
]"#;

/// A badge linking a gate to its pull request, as the README has one.
const LINKED_TO_ITS_PULL_REQUEST: &str = r#"
[[badges]]
key      = "metadata.repo"
when     = { await_type = "gh:pr", await_id = "[0-9]+" }
match    = "(?<owner>[A-Za-z0-9_.-]+)/(?<name>[A-Za-z0-9_.-]+)"
render   = "⇢ {name} #{await_id}"
link     = "https://github.com/{owner}/{name}/pull/{await_id}"
drawn_on = "blocked"
"#;

/// What `bdi` writes of the ledgers and the gate they wait on.
fn the_ledgers(home: &Path) -> serde_json::Value {
    let bd = ShimmedTracker::beside(home);
    bd.holds_for("arkham", A_GATE_NAMING_NO_REPOSITORY);
    bdi_json(home, &bd.environment())
}

/// The gate's badge links to example/ark's pull request #9, whichever way
/// its project gave the repository.
fn waits_in_example_ark(snapshot: &serde_json::Value) {
    let nodes = snapshot["trees"][0]["nodes"]
        .as_array()
        .unwrap_or_else(|| panic!("the ledgers are drawn: {snapshot}"));
    let gate = nodes
        .iter()
        .find(|node| node["id"] == "ark-2")
        .unwrap_or_else(|| panic!("the gate is drawn: {snapshot}"));
    let links: Vec<&serde_json::Value> = gate["badges"]
        .as_array()
        .expect("the gate's badges")
        .iter()
        .map(|badge| &badge["link"])
        .collect();
    assert_eq!(
        links,
        [&serde_json::json!("https://github.com/example/ark/pull/9")],
        "{gate}"
    );
}

#[test]
fn a_gate_naming_no_repository_waits_in_the_one_gh_picks_from_its_checkout() {
    let home = a_home_configured_with("gate-in-a-checkout", "");
    let checkout = home.join("arkham");
    std::fs::create_dir_all(&checkout).expect("the checkout is ours to make");
    for args in [
        &["init", "--quiet"][..],
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:pilot/ark-fork.git",
        ],
        &[
            "remote",
            "add",
            "upstream",
            "https://github.com/example/ark.git",
        ],
    ] {
        let ran = Command::new("git")
            .args(args)
            .current_dir(&checkout)
            .env("HOME", &home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git runs");
        assert!(ran.success(), "git {args:?}");
    }
    std::fs::write(
        home.join(".config/beady-eye/config.toml"),
        format!(
            "[[projects]]\nname = \"arkham\"\npath = \"{}\"\n{LINKED_TO_ITS_PULL_REQUEST}",
            checkout.display()
        ),
    )
    .expect("the config is ours to write");

    waits_in_example_ark(&the_ledgers(&home));

    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

#[test]
fn a_gate_naming_no_repository_waits_in_the_one_a_project_on_a_server_names() {
    let home = a_home_configured_with(
        "gate-on-a-server",
        &format!(
            "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\nuser = \"reader\"\n\n\
             [[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\nrepo = \"example/ark\"\n\
             {LINKED_TO_ITS_PULL_REQUEST}"
        ),
    );

    waits_in_example_ark(&the_ledgers(&home));

    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}
