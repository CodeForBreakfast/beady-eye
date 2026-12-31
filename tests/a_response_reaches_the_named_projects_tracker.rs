//! `bdi bd <project> human respond …` runs bd against that project's tracker
//! and no other, and refuses every other command line before bd is reached.
//!
//! The cases run the binary, because what is under test is the command line a
//! person or a seat types and the bd it ends up running.

mod terminal;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use terminal::shims::ShimmedTracker;

/// What bd says on closing a bead with a response.
const CLOSED: &str = "✔ Bead kad-1 closed with response.\n";

/// The call as the shim records it, past the `-C` naming the tracker.
const RESPONDED: &str = "human respond kad-1 -r yes";

/// The call that asks bd, before it responds, whether it takes the response
/// from a file. The shim answers nothing for it, so the response goes inline.
const ASKED_WHAT_IT_TAKES: &str = "human respond --help";

/// A server exported by whoever runs `bdi`.
const A_SERVER_THE_CALLER_CHOSE: [(&str, &str); 3] = [
    ("BEADS_DOLT_SERVER_HOST", "caller.example.invalid"),
    ("BEADS_DOLT_SERVER_PORT", "3399"),
    ("BEADS_DOLT_SERVER_MODE", "1"),
];

/// A `HOME` whose config names two projects, each in a directory of its own,
/// with `kadath` settled by `settings`.
fn a_home_naming_two_projects(named: &str, settings: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("bdi-{named}-{}", std::process::id()));
    for project in ["arkham", "kadath"] {
        std::fs::create_dir_all(home.join(project)).expect("the directory is ours to make");
    }
    std::fs::create_dir_all(home.join(".config/beady-eye")).expect("the directory is ours to make");
    std::fs::write(
        home.join(".config/beady-eye/config.toml"),
        format!(
            "[[projects]]\nname = \"arkham\"\npath = \"{arkham}\"\n\n\
             [[projects]]\nname = \"kadath\"\npath = \"{kadath}\"\n{settings}",
            arkham = home.join("arkham").display(),
            kadath = home.join("kadath").display(),
        ),
    )
    .expect("the config is ours to write");
    home
}

fn bdi(home: &Path, tracker: &ShimmedTracker, args: &str) -> Output {
    bdi_exporting(home, tracker, args, &[])
}

/// `bdi` run from a shell that also exports `exported`.
fn bdi_exporting(
    home: &Path,
    tracker: &ShimmedTracker,
    args: &str,
    exported: &[(&str, &str)],
) -> Output {
    let args: Vec<&str> = args.split_whitespace().collect();
    bdi_given(home, tracker, &args, exported)
}

/// The same, with each argument given whole, so that one can hold spaces.
fn bdi_given(
    home: &Path,
    tracker: &ShimmedTracker,
    args: &[&str],
    exported: &[(&str, &str)],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_CLOCK_STANDS_AT")
        .env("XDG_RUNTIME_DIR", home)
        .envs(tracker.environment())
        .envs(exported.iter().copied())
        .output()
        .expect("bdi runs")
}

fn said(out: &[u8]) -> String {
    String::from_utf8_lossy(out).into_owned()
}

/// Only kadath's tracker has an answer, so bd reaching arkham's instead would
/// be refused rather than served.
#[test]
fn a_response_is_run_against_the_named_projects_tracker_and_bd_answers_the_caller() {
    let home = a_home_naming_two_projects("respond-reaches-kadath", "");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi(&home, &tracker, "bd kadath human respond kad-1 -r yes");

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(said(&out.stdout), CLOSED);
    assert_eq!(tracker.calls(), [ASKED_WHAT_IT_TAKES, RESPONDED]);
}

/// Every light-touch write lands in the named project's tracker as it was
/// typed. Only kadath's tracker has an answer for each, so a write reaching
/// arkham's instead would be refused rather than served.
#[test]
fn each_light_touch_write_is_run_against_the_named_projects_tracker() {
    let home = a_home_naming_two_projects("each-write-reaches-kadath", "");
    let tracker = ShimmedTracker::beside(&home);
    let writes = [
        "defer kad-1 --until 2026-03-20",
        "comments add kad-1 -- one more thing",
        "close kad-1 -r done",
        "reopen kad-1",
        "human dismiss kad-1 not needed",
        "unclaim kad-1 --if-assignee nyarlathotep",
        "update kad-1 --priority 1",
    ];
    for write in writes {
        tracker.answers_for("kadath", write, "✓\n");
    }

    for write in writes {
        let out = bdi(&home, &tracker, &format!("bd kadath {write}"));

        assert!(out.status.success(), "{write:?}: {}", said(&out.stderr));
        assert_eq!(said(&out.stdout), "✓\n", "{write:?}");
    }
    assert_eq!(tracker.calls(), writes);
}

/// The holder is what lets bd refuse a claim taken since the caller looked,
/// so an unclaim without it never reaches bd.
#[test]
fn an_unclaim_naming_no_holder_is_refused_before_bd_is_reached() {
    let home = a_home_naming_two_projects("unclaim-without-holder", "");
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(&home, &tracker, "bd kadath unclaim kad-1");

    assert!(!out.status.success());
    assert!(
        said(&out.stderr).contains("--if-assignee"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
}

/// Where the config names a surface key, `update` sets and clears that key in
/// the named project's tracker.
#[test]
fn the_configured_surface_key_is_set_and_cleared_in_the_named_projects_tracker() {
    let home = a_home_naming_two_projects(
        "surface-key-reaches-kadath",
        "\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let tracker = ShimmedTracker::beside(&home);
    let writes = [
        r#"update kad-1 --set-metadata layout={"version":"1.0"}"#,
        "update kad-1 --unset-metadata layout",
    ];
    for write in writes {
        tracker.answers_for("kadath", write, "✓\n");
    }

    for write in writes {
        let out = bdi(&home, &tracker, &format!("bd kadath {write}"));

        assert!(out.status.success(), "{write:?}: {}", said(&out.stderr));
        assert_eq!(said(&out.stdout), "✓\n", "{write:?}");
    }
    assert_eq!(tracker.calls(), writes);
}

#[test]
fn a_metadata_write_to_another_key_never_reaches_bd() {
    let home = a_home_naming_two_projects(
        "surface-key-refuses-another",
        "\n[a2ui]\nsurface_key = \"layout\"\n",
    );
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(
        &home,
        &tracker,
        "bd kadath update kad-1 --set-metadata agent_pane=w:p1",
    );

    assert!(!out.status.success());
    assert!(
        said(&out.stderr).contains("agent_pane"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
}

#[test]
fn with_no_surface_key_configured_a_metadata_write_never_reaches_bd() {
    let home = a_home_naming_two_projects("surface-key-unconfigured", "");
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(
        &home,
        &tracker,
        "bd kadath update kad-1 --set-metadata layout=x",
    );

    assert!(!out.status.success());
    assert!(
        said(&out.stderr).contains("[a2ui] surface_key"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
}

/// A config that allows two keys beside the surface key.
const ALLOWING_TWO_KEYS: &str = "\n[a2ui]\nsurface_key = \"layout\"\n\n\
     [bd]\nwritable_metadata = [\"berth\", \"tide_note\"]\n";

#[test]
fn a_key_the_config_allows_is_set_and_cleared_on_every_bead_named() {
    let home = a_home_naming_two_projects("allowed-key-reaches-kadath", ALLOWING_TWO_KEYS);
    let tracker = ShimmedTracker::beside(&home);
    let sentence = "tide_note=Low water at 04:10, so wait; it's \"too shallow\" = no.";
    let writes = [
        vec!["update", "kad-1", "kad-2", "--set-metadata", sentence],
        vec!["update", "kad-1", "kad-2", "--unset-metadata", "tide_note"],
        vec!["update", "kad-1", "--set-metadata", "layout=x"],
    ];
    let spelled: Vec<String> = writes.iter().map(|write| write.join(" ")).collect();
    for write in &spelled {
        tracker.answers_for("kadath", write, "✓\n");
    }

    for write in &writes {
        let args: Vec<&str> = ["bd", "kadath"].iter().chain(write).copied().collect();
        let out = bdi_given(&home, &tracker, &args, &[]);

        assert!(out.status.success(), "{write:?}: {}", said(&out.stderr));
        assert_eq!(said(&out.stdout), "✓\n", "{write:?}");
    }
    assert_eq!(tracker.calls(), spelled);
    let arguments = tracker.arguments();
    assert!(
        arguments.iter().any(|argument| argument == sentence),
        "the sentence reaches bd as one argument: {arguments:?}"
    );
}

#[test]
fn a_key_the_config_does_not_allow_never_reaches_bd_and_the_refusal_names_those_it_does() {
    let home = a_home_naming_two_projects("allowed-key-refuses-another", ALLOWING_TWO_KEYS);
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(
        &home,
        &tracker,
        "bd kadath update kad-1 --set-metadata tide_note=x --set-metadata agent_pane=w:p1",
    );

    assert!(!out.status.success());
    let refused = said(&out.stderr);
    for named in ["`agent_pane`", "`layout`", "`berth`", "`tide_note`"] {
        assert!(refused.contains(named), "{named} is not in: {refused}");
    }
    assert_eq!(tracker.calls(), Vec::<String>::new());
}

/// Whoever runs an unattended write has only its exit and its stderr to go
/// by, so both are bd's own.
#[test]
fn a_metadata_write_bd_does_not_take_exits_as_bd_does_and_says_why() {
    let home = a_home_naming_two_projects("allowed-key-refused-by-bd", ALLOWING_TWO_KEYS);
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(
        &home,
        &tracker,
        "bd kadath update kad-1 --set-metadata tide_note=x",
    );

    assert_eq!(out.status.code(), Some(127), "the shim's own exit code");
    assert!(
        said(&out.stderr).contains("which nothing wrote an answer for"),
        "bd's own words reach the caller: {}",
        said(&out.stderr)
    );
}

/// Whether a tracker keeps the journal is its config's to say, so the
/// caller's own setting reaches bd no more than its choice of database does.
#[test]
fn a_journal_the_caller_turns_on_does_not_reach_bd() {
    let home = a_home_naming_two_projects("respond-ignores-exported-journal", "");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi_exporting(
        &home,
        &tracker,
        "bd kadath human respond kad-1 -r yes",
        &[("BD_EVENTS_JOURNAL", "1")],
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(tracker.calls(), [ASKED_WHAT_IT_TAKES, RESPONDED]);
    assert_eq!(tracker.journalled_calls(), Vec::<String>::new());
}

/// A permission rule reads the command line, and an exported variable is not
/// on it. So a database the caller exports never reaches bd, and the response
/// lands where kadath's own config says. Only kadath has an answer, so a
/// redirected call is refused.
#[test]
fn a_database_the_caller_exports_does_not_redirect_the_response() {
    let home = a_home_naming_two_projects("respond-ignores-exported-database", "");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi_exporting(
        &home,
        &tracker,
        "bd kadath human respond kad-1 -r yes",
        &[("BEADS_DOLT_SERVER_DATABASE", "arkham")],
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(said(&out.stdout), CLOSED);
    assert_eq!(tracker.calls(), [ASKED_WHAT_IT_TAKES, RESPONDED]);
}

/// Entering the directory inherits the caller's shell, so the variable would
/// otherwise come back in what direnv captured.
#[test]
fn a_database_the_caller_exports_does_not_come_back_through_direnv() {
    let home = a_home_naming_two_projects("respond-ignores-database-via-direnv", "");
    std::fs::write(home.join("kadath/.envrc"), "use flake\n").expect("the .envrc is ours to write");
    let tracker = ShimmedTracker::beside(&home);
    tracker.enters_with(&[]);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi_exporting(
        &home,
        &tracker,
        "bd kadath human respond kad-1 -r yes",
        &[("BEADS_DOLT_SERVER_DATABASE", "arkham")],
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(
        tracker.direnv_runs(),
        ["exec . env -0", "status --json"],
        "kadath was entered"
    );
    assert_eq!(tracker.calls(), [ASKED_WHAT_IT_TAKES, RESPONDED]);
}

/// What the project's own directory sets is its own config, so it still
/// picks the database over the caller's.
#[test]
fn a_database_the_projects_own_directory_sets_still_reaches_bd() {
    let home = a_home_naming_two_projects("respond-keeps-the-projects-database", "");
    std::fs::write(home.join("kadath/.envrc"), "use flake\n").expect("the .envrc is ours to write");
    let tracker = ShimmedTracker::beside(&home);
    tracker.enters_with(&[("BEADS_DOLT_SERVER_DATABASE", "kadath-db")]);
    tracker.answers_for("kadath-db", RESPONDED, CLOSED);

    let out = bdi_exporting(
        &home,
        &tracker,
        "bd kadath human respond kad-1 -r yes",
        &[("BEADS_DOLT_SERVER_DATABASE", "arkham")],
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(tracker.calls(), [ASKED_WHAT_IT_TAKES, RESPONDED]);
}

/// A project read from its server takes a response the same way, from the
/// directory `bdi` keeps for its database.
#[test]
fn a_response_reaches_a_tracker_on_a_server() {
    let home = std::env::temp_dir().join(format!("bdi-respond-on-a-server-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".config/beady-eye")).expect("the directory is ours to make");
    std::fs::write(
        home.join(".config/beady-eye/config.toml"),
        "[dolt]\nhost = \"db.example.invalid\"\nport = 3306\nuser = \"kadath\"\n\n\
         [[projects]]\nname = \"kadath\"\ndatabase = \"kadath\"\n",
    )
    .expect("the config is ours to write");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi(&home, &tracker, "bd kadath human respond kad-1 -r yes");

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(said(&out.stdout), CLOSED);
    assert!(home
        .join(".cache/beady-eye/trackers/kadath/.beads/metadata.json")
        .exists());
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

/// A server the caller exports is as much a choice of tracker as a database
/// is, so none of it reaches bd.
#[test]
fn a_server_the_caller_exports_never_reaches_bd() {
    let home = a_home_naming_two_projects("respond-ignores-exported-server", "");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi_exporting(
        &home,
        &tracker,
        "bd kadath human respond kad-1 -r yes",
        &A_SERVER_THE_CALLER_CHOSE,
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(
        tracker.calls_with_the_server(),
        [
            format!("-:- - {ASKED_WHAT_IT_TAKES}"),
            format!("-:- - {RESPONDED}")
        ]
    );
}

/// bd 1.4.2 sends no password to a server that only the checkout's own files
/// name, so a project the config puts on the `[dolt]` server has bd told of
/// that server, whatever the caller exports.
#[test]
fn a_checkout_on_the_dolt_server_is_written_to_on_the_server_the_config_names() {
    let home = a_home_naming_two_projects(
        "respond-on-the-dolt-server",
        "on_dolt_server = true\n\n[dolt]\nhost = \"db.example.invalid\"\nport = 3306\n",
    );
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi_exporting(
        &home,
        &tracker,
        "bd kadath human respond kad-1 -r yes",
        &A_SERVER_THE_CALLER_CHOSE,
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(
        tracker.calls_with_the_server(),
        [
            format!("db.example.invalid:3306 1 {ASKED_WHAT_IT_TAKES}"),
            format!("db.example.invalid:3306 1 {RESPONDED}")
        ]
    );
}

/// What bd says and how it exits are the caller's, so a widget can tell a
/// bead already closed from one recorded.
#[test]
fn bd_refusing_the_response_reaches_the_caller_with_its_exit_code() {
    let home = a_home_naming_two_projects("respond-refused-by-bd", "");
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(&home, &tracker, "bd kadath human respond kad-1 -r yes");

    assert_eq!(out.status.code(), Some(127), "the shim's own exit code");
    assert!(
        said(&out.stderr).contains("which nothing wrote an answer for"),
        "bd's own words reach the caller: {}",
        said(&out.stderr)
    );
}

#[test]
fn any_command_line_but_a_response_is_refused_before_bd_is_reached() {
    let home = a_home_naming_two_projects("respond-refusals", "");
    let tracker = ShimmedTracker::beside(&home);

    for args in [
        "bd innsmouth human respond kad-1 yes",
        "--json bd kadath human respond kad-1 yes",
    ] {
        let out = bdi(&home, &tracker, args);

        assert!(!out.status.success(), "{args:?} was run");
        assert_eq!(tracker.calls(), Vec::<String>::new(), "{args:?} reached bd");
    }
}

/// The credential is the project's own, so a credential command that will not
/// run leaves nothing to write with.
#[test]
fn a_project_whose_credential_command_fails_writes_nothing() {
    let home =
        a_home_naming_two_projects("respond-no-credential", "credential_command = \"false\"\n");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("kadath", RESPONDED, CLOSED);

    let out = bdi(&home, &tracker, "bd kadath human respond kad-1 -r yes");

    assert!(!out.status.success());
    assert!(
        said(&out.stderr).contains("credential command failed"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
}
