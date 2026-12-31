//! A host holding none of a project's checkouts reads its tracker from the
//! server it sits on, and lists what a host reading it through a checkout
//! lists. A gate naming no repository waits in its project's: the one gh
//! picks from the checkout, or the one the config names for a project on a
//! server.
//!
//! The binary runs, because what is under test crosses every layer: the
//! config naming a database, the directory `bdi` keeps for it under `HOME`,
//! and bd asked there.

mod terminal;

use std::path::Path;
use std::process::{Command, Output};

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

fn bdi_beads(home: &Path, environment: &[(String, String)]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(["--beads", "--all-projects"])
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .envs(environment.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .output()
        .expect("bdi runs")
}

fn listed(out: &Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "bdi exited {}: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let mut listing: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("bdi wrote a listing");
    listing
        .as_object_mut()
        .expect("a listing is an object")
        .remove("generated_at")
        .expect("and says when it was made");
    listing
}

#[test]
fn a_tracker_named_by_its_database_lists_what_its_checkout_lists() {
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
        listed(&bdi_beads(home, &bd.environment()))
    };

    let through_the_checkout = read(&checked_out);
    let through_the_server = read(&on_a_server);

    assert!(
        through_the_checkout["beads"]
            .as_array()
            .is_some_and(|beads| !beads.is_empty()),
        "the checkout listed nothing to compare with: {through_the_checkout}"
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

/// The ledgers' dependency tree, listed briefly.
fn the_ledgers(home: &Path) -> serde_json::Value {
    let bd = ShimmedTracker::beside(home);
    bd.holds_for("arkham", A_GATE_NAMING_NO_REPOSITORY);
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(A_GATE_NAMING_NO_REPOSITORY).expect("the rows parse");
    bd.answers_for(
        "arkham",
        "ready --type gate --brief --limit 0 --json",
        &serde_json::to_string(&rows[1..]).expect("the gate serialises"),
    );
    let out = Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(["--beads", "--brief", "arkham:ark-1"])
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .envs(bd.environment())
        .output()
        .expect("bdi runs");
    listed(&out)
}

/// The ledgers wait in example/ark's pull request #9, whichever way their
/// project gave the repository, and the gate's badge links to it.
fn waits_in_example_ark(listing: &serde_json::Value) {
    let listed = |list: &str, id: &str| {
        listing[list]
            .as_array()
            .and_then(|beads| beads.iter().find(|bead| bead["id"] == id))
            .unwrap_or_else(|| panic!("{id} is in {list}: {listing}"))
            .clone()
    };
    assert_eq!(
        listed("in_delivery", "ark-1")["pull_requests"],
        serde_json::json!([{
            "project": "arkham",
            "gate": "ark-2",
            "repo": "example/ark",
            "repo_from": "project",
            "number": "9",
        }])
    );
    let gate = listed("ready_gates", "ark-2");
    assert_eq!(
        (&gate["repo"], &gate["repo_from"]),
        (
            &serde_json::json!("example/ark"),
            &serde_json::json!("project")
        )
    );
    assert_eq!(
        gate["metadata"],
        serde_json::json!({}),
        "the metadata is what bd holds"
    );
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
