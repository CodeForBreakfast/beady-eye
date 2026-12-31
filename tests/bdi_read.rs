//! `bdi read <project> …` reads any bead in that project's tracker, whatever
//! its status, and the tracker's events, and prints bd's JSON as bd wrote it.
//! A tracker bd cannot read is an error, never an empty answer.
//!
//! The cases run the binary from arkham's checkout and read kadath, because
//! what is under test is the command line a script types and the bd it ends
//! up running in a project other than the one it started in.

mod terminal;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use terminal::shims::ShimmedTracker;

/// What bd 1.3.4 says of a closed bead with a comment and a dependent.
const A_CLOSED_BEAD: &str =
    include_str!("fixtures/bd_1.3.4_show_closed_with_comments_and_dependents.json");

/// What bd 1.3.0 says of a journal's records.
const THE_EVENTS: &str = include_str!("fixtures/bd_1.3.0_events_tail.jsonl");

/// What bd 1.3.4 says on stderr when its tracker's server refuses it.
const UNREACHABLE: &str = "Error: failed to open database: Dolt server unreachable at \
127.0.0.1:3307: dial tcp 127.0.0.1:3307: connect: connection refused\n";

/// A `HOME` whose config names arkham and kadath, each in a directory of its
/// own, with `kadath` settled by `settings`.
fn a_home_naming_two_projects(named: &str, settings: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("bdi-read-{named}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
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

/// `bdi` run from arkham's checkout with `args`.
fn bdi(home: &Path, tracker: &ShimmedTracker, args: &[&str]) -> Output {
    bdi_exporting(home, tracker, args, &[])
}

/// The same, run from a shell that also exports `exported`.
fn bdi_exporting(
    home: &Path,
    tracker: &ShimmedTracker,
    args: &[&str],
    exported: &[(&str, &str)],
) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bdi"))
        .args(args)
        .current_dir(home.join("arkham"))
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

/// The answer is only kadath's, so bd reaching arkham's tracker instead would
/// be refused rather than served.
#[test]
fn a_closed_bead_in_another_project_is_read_with_its_comments_and_dependents() {
    let home = a_home_naming_two_projects("closed-bead", "");
    let tracker = ShimmedTracker::beside(&home);
    let asked = "show --json --include-comments --include-dependents --id=kad-1";
    tracker.answers_for("kadath", asked, A_CLOSED_BEAD);

    let out = bdi(&home, &tracker, &["read", "kadath", "show", "kad-1"]);

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(said(&out.stdout), A_CLOSED_BEAD);
    let bead: serde_json::Value = serde_json::from_slice(&out.stdout).expect("bd's JSON");
    assert_eq!(bead[0]["status"], "closed");
    assert_eq!(bead[0]["comments"][0]["author"], "carter");
    assert_eq!(bead[0]["dependents"][0]["id"], "kad-2");
    assert_eq!(tracker.calls_for("kadath"), [asked]);
    assert_eq!(tracker.calls_for("arkham"), Vec::<String>::new());
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

/// bd is told of the server the config puts the project on, and of none where
/// the config puts it on none. A server the caller exports never reaches it.
#[test]
fn only_the_config_says_which_server_a_read_reaches() {
    let on_the_dolt_server =
        "on_dolt_server = true\n\n[dolt]\nhost = \"db.example.invalid\"\nport = 3306\n";
    let asked = "show --json --include-comments --include-dependents --id=kad-1";
    for (named, settings, server) in [
        ("server-from-the-caller", "", "-:- -"),
        (
            "server-from-the-config",
            on_the_dolt_server,
            "db.example.invalid:3306 1",
        ),
    ] {
        let home = a_home_naming_two_projects(named, settings);
        let tracker = ShimmedTracker::beside(&home);
        tracker.answers_for("kadath", asked, A_CLOSED_BEAD);

        let out = bdi_exporting(
            &home,
            &tracker,
            &["read", "kadath", "show", "kad-1"],
            &[
                ("BEADS_DOLT_SERVER_HOST", "caller.example.invalid"),
                ("BEADS_DOLT_SERVER_PORT", "3399"),
                ("BEADS_DOLT_SERVER_MODE", "1"),
            ],
        );

        assert!(out.status.success(), "{named}: {}", said(&out.stderr));
        assert_eq!(
            tracker.calls_with_the_server(),
            [format!("{server} {asked}")],
            "{named}"
        );
        std::fs::remove_dir_all(home).expect("the home is ours to remove");
    }
}

#[test]
fn beads_are_listed_in_every_status_unless_one_is_named() {
    let home = a_home_naming_two_projects("list", "");
    let tracker = ShimmedTracker::beside(&home);
    let every_status = "list --json --include-gates --include-infra --include-templates --include-ephemeral --limit 0 --all";
    let closed_and_labelled =
        "list --json --include-gates --include-infra --include-templates --include-ephemeral --limit 0 --status=closed,deferred --label=survey --label=deep";
    tracker.answers_for("kadath", every_status, "[]\n");
    tracker.answers_for("kadath", closed_and_labelled, A_CLOSED_BEAD);

    let every = bdi(&home, &tracker, &["read", "kadath", "list"]);
    let filtered = bdi(
        &home,
        &tracker,
        &[
            "read",
            "kadath",
            "list",
            "--status",
            "closed,deferred",
            "--label",
            "survey",
            "--label=deep",
        ],
    );

    assert!(every.status.success(), "{}", said(&every.stderr));
    assert_eq!(said(&every.stdout), "[]\n");
    assert!(filtered.status.success(), "{}", said(&filtered.stderr));
    assert_eq!(said(&filtered.stdout), A_CLOSED_BEAD);
    assert_eq!(
        tracker.calls_for("kadath"),
        [every_status, closed_and_labelled]
    );
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

#[test]
fn the_events_after_a_sequence_number_are_read_where_the_config_says_a_journal_is_kept() {
    let home = a_home_naming_two_projects("events", "events_journal = true\n");
    let tracker = ShimmedTracker::beside(&home);
    let asked = "events tail --json --since=2";
    tracker.answers_for("kadath", asked, THE_EVENTS);

    let out = bdi(
        &home,
        &tracker,
        &["read", "kadath", "events", "--since", "2"],
    );

    assert!(out.status.success(), "{}", said(&out.stderr));
    assert_eq!(said(&out.stdout), THE_EVENTS);
    assert_eq!(tracker.calls_for("kadath"), [asked]);
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

/// bd answers an empty success from a tracker that keeps no journal, which a
/// caller would take for nothing having happened.
#[test]
fn the_events_of_a_project_not_said_to_keep_a_journal_are_refused_before_bd_is_reached() {
    let home = a_home_naming_two_projects("events-unkept", "");
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(
        &home,
        &tracker,
        &["read", "kadath", "events", "--since", "0"],
    );

    assert!(!out.status.success());
    assert_eq!(said(&out.stdout), "");
    assert!(
        said(&out.stderr).contains("events_journal = true"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

/// bd reads a limit of 0 as no limit at all.
#[test]
fn an_events_limit_of_none_is_refused_before_bd_is_reached() {
    let home = a_home_naming_two_projects("events-limit", "events_journal = true\n");
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(
        &home,
        &tracker,
        &["read", "kadath", "events", "--since", "0", "--limit", "0"],
    );

    assert!(!out.status.success());
    assert!(
        said(&out.stderr).contains("--limit"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

#[test]
fn a_tracker_bd_cannot_reach_is_an_error_with_bds_words_and_no_answer() {
    let home = a_home_naming_two_projects("unreachable", "events_journal = true\n");
    let tracker = ShimmedTracker::beside(&home);
    let reads: [(&[&str], &str); 3] = [
        (
            &["show", "kad-1"],
            "show --json --include-comments --include-dependents --id=kad-1",
        ),
        (&["list"], "list --json --include-gates --include-infra --include-templates --include-ephemeral --limit 0 --all"),
        (&["events", "--since", "0"], "events tail --json --since=0"),
    ];
    for (_, asked) in reads {
        tracker.refuses_for("kadath", asked, UNREACHABLE);
    }

    for (args, asked) in reads {
        let out = bdi(&home, &tracker, &[&["read", "kadath"], args].concat());

        assert!(!out.status.success(), "{asked}");
        assert_eq!(said(&out.stdout), "", "{asked}");
        assert!(
            said(&out.stderr).contains("Dolt server unreachable"),
            "{asked}: {}",
            said(&out.stderr)
        );
    }
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}

#[test]
fn a_project_the_config_does_not_name_is_refused_before_bd_is_reached() {
    let home = a_home_naming_two_projects("unnamed", "");
    let tracker = ShimmedTracker::beside(&home);

    let out = bdi(&home, &tracker, &["read", "dunwich", "show", "dun-1"]);

    assert!(!out.status.success());
    assert!(
        said(&out.stderr).contains("dunwich is not a project the config"),
        "{}",
        said(&out.stderr)
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
    std::fs::remove_dir_all(home).expect("the home is ours to remove");
}
