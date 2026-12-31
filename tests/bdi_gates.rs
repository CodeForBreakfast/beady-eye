//! `bdi gates` closes the gate on a merged pull request, a closed issue or a
//! release published since the gate was made, and goes on looking
//! through a GitHub that refuses it and a tracker that does not answer,
//! reporting each. Listening, it settles the pull request a delivery signed
//! with its secret names, and refuses every other. Given a socket, it reads a
//! tracker a producer covers only once the producer says it changed, and
//! closes a bead gate as soon as the tracker holding its bead changes. A
//! running `bdi watch` saying the tracker changed does the same, with no
//! socket given.
//!
//! The cases run the binary against the `bd` and `gh` shims, because what is
//! under test is the process a supervisor starts and leaves running.

mod terminal;

use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use beady_eye::collect::changes::testing::socket_temp_dir;
use beady_eye::collect::pr_events::{self, EVENTS};
use chrono::{DateTime, TimeDelta, Timelike, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use terminal::die_with;
use terminal::shims::ShimmedTracker;

/// Long enough for a look that is coming to have come, and short enough
/// that one that is not is a failure rather than a hang.
const GIVING_UP: Duration = Duration::from_secs(10);

const GATE_LIST: &str = include_str!("fixtures/bd_1.3.0_gate_list.json");
const MERGED: &str = r#"{"state":"MERGED","isDraft":false,"mergeCommit":{"oid":"5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff"}}"#;
const OPEN: &str = r#"{"state":"OPEN","isDraft":false,"mergeCommit":null}"#;

/// Each gh:pr gate in `GATE_LIST`, beside what `bd dep list` answers for the
/// beads it holds back. ark-0i5 waits on example/ark#42 and ark-eb1 on
/// example/ark#7.
const HELD_BACK: [(&str, &str); 4] = [
    (
        "ark-0i5",
        include_str!("fixtures/bd_1.3.0_dep_list_up_ark-0i5.json"),
    ),
    (
        "ark-eb1",
        include_str!("fixtures/bd_1.3.0_dep_list_up_ark-eb1.json"),
    ),
    (
        "ark-6pp",
        include_str!("fixtures/bd_1.3.0_dep_list_up_ark-6pp.json"),
    ),
    (
        "ark-tg0",
        include_str!("fixtures/bd_1.3.0_dep_list_up_ark-tg0.json"),
    ),
];

const RESOLVING_42: &str = "gate resolve ark-0i5 --reason Pull request example/ark#42 merged \
                            as 5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff.";

/// The query a delivery about #`number` asks.
fn viewed(number: u64) -> String {
    format!(
        "api graphql -f owner=example -f name=ark -f query=query($owner:String!,$name:String!)\
         {{repository(owner:$owner,name:$name){{pr{number}:pullRequest(number:{number})\
         {{state {}}}}}}}",
        pr_events::fields(EVENTS)
    )
}

/// GitHub's answer to [`viewed`]: #`number` with `fields`.
fn answer(number: u64, fields: &str) -> String {
    format!(r#"{{"data":{{"repository":{{"pr{number}":{fields}}}}}}}"#)
}

/// #7 open and #42 merged, as the one query a look asks reads them.
const QUERIED: &str = include_str!("fixtures/gh_2.102.0_api_graphql_ark_42_merged.json");
const QUERIED_OPEN: &str = include_str!("fixtures/gh_2.102.0_api_graphql_ark_open.json");

/// The one query a look asks about #7 and #42 in example/ark.
fn queried() -> String {
    format!(
        "api graphql -f owner=example -f name=ark -f query=query($owner:String!,$name:String!)\
         {{repository(owner:$owner,name:$name){{pr7:pullRequest(number:7){{state {fields}}} \
         pr42:pullRequest(number:42){{state {fields}}}}}}}",
        fields = pr_events::fields(EVENTS)
    )
}

/// A home holding a config that names `projects`, each a directory of its
/// own under it, settling every owner's gates once a second.
fn a_home_naming(named: &str, projects: &[&str]) -> PathBuf {
    a_home_looking_every(named, projects, 1)
}

/// A home as [`a_home_naming`] gives, looking every `seconds`.
fn a_home_looking_every(named: &str, projects: &[&str], seconds: u64) -> PathBuf {
    let home = socket_temp_dir().join(format!("bdi-gates-{named}-{}", std::process::id()));
    let mut config = format!("[gates]\npoll_seconds = {seconds}\n");
    for project in projects {
        let path = home.join(project);
        std::fs::create_dir_all(&path).expect("the directory is ours to make");
        config.push_str(&format!(
            "\n[[projects]]\nname = \"{project}\"\npath = \"{}\"\n",
            path.display()
        ));
    }
    std::fs::write(home.join("config.toml"), config).expect("the config is ours to write");
    home
}

/// The tracker at `project` holding the captured gates.
fn holds_the_captured_gates(tracker: &ShimmedTracker, project: &str) {
    tracker.answers_for(project, "gate list --limit 0 --json", GATE_LIST);
    for (gate, held) in HELD_BACK {
        tracker.answers_for(
            project,
            &format!("dep list {gate} --direction=up --type blocks --json"),
            held,
        );
    }
}

/// A `gh` answering from files under `home`.
struct ShimmedGitHub {
    answers: PathBuf,
    called: PathBuf,
}

impl ShimmedGitHub {
    fn beside(home: &Path) -> Self {
        Self {
            answers: home.join("gh-answers"),
            called: home.join("gh-called"),
        }
    }

    /// The file the shim answers `asked` from. The shim finds it by the call
    /// written beside it, so no path grows with the call: macOS refuses a
    /// path over 1024 bytes, and the query a look asks is longer than that.
    fn file_for(&self, asked: &str) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        asked.hash(&mut hasher);
        self.answers.join(format!("{:016x}", hasher.finish()))
    }

    fn answers_with(&self, asked: &str, text: &str) {
        let answer = self.file_for(asked);
        std::fs::create_dir_all(&self.answers).expect("the answers are ours to write");
        std::fs::write(&answer, text).expect("the answer is ours to write");
        std::fs::write(answer.with_extension("asked"), asked).expect("the call is ours to write");
    }

    fn refuses_with(&self, asked: &str, said: &str) {
        self.answers_with(&format!("{asked}.refused"), said);
    }

    fn stops_refusing(&self, asked: &str) {
        let refusal = self.file_for(&format!("{asked}.refused"));
        std::fs::remove_file(refusal.with_extension("asked")).expect("the call was ours to write");
        std::fs::remove_file(refusal).expect("the refusal was ours to write");
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.called)
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn environment(&self) -> [(&'static str, PathBuf); 2] {
        [
            ("BDI_SHIM_GH_ANSWERS", self.answers.clone()),
            ("BDI_SHIM_GH_CALLED", self.called.clone()),
        ]
    }
}

/// A running `bdi gates` that is killed and reaped when the test ends, with
/// its stdout in a file the test reads as it goes.
struct Settling {
    child: Child,
    said: PathBuf,
}

impl Settling {
    fn started(home: &Path, tracker: &ShimmedTracker, github: &ShimmedGitHub) -> Self {
        Self::spawned(home, gates(home, tracker, github))
    }

    /// Started listening on a port of the system's choosing, with
    /// [`SECRET`] in the environment.
    fn listening(home: &Path, tracker: &ShimmedTracker, github: &ShimmedGitHub) -> Self {
        let mut command = gates(home, tracker, github);
        command
            .args(["--listen", "127.0.0.1:0"])
            .env("BDI_GATES_WEBHOOK_SECRET", SECRET);
        Self::spawned(home, command)
    }

    fn spawned(home: &Path, mut command: Command) -> Self {
        let said = home.join("said");
        command.stdout(File::create(&said).expect("the file is ours to make"));
        let spawned_by = std::process::id();
        // A test binary that is killed runs no `Drop`, so the kernel is asked
        // to end `bdi gates` with its spawner.
        unsafe { command.pre_exec(move || die_with(spawned_by)) };
        Self {
            child: command.spawn().expect("bdi gates starts"),
            said,
        }
    }

    fn said(&self) -> String {
        std::fs::read_to_string(&self.said).unwrap_or_default()
    }

    /// How many times the thread that settles gates has given up the
    /// processor to wait. The kernel keeps the count of a process that has
    /// exited, so this refuses to read one.
    #[cfg(target_os = "linux")]
    fn times_it_has_slept(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id()))
            .expect("bdi gates has not been waited for");
        assert!(
            !status.contains("State:\tZ"),
            "bdi gates has exited: {status}"
        );
        status
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .and_then(|count| count.trim().parse().ok())
            .expect("the kernel counts them")
    }

    /// The address it said it takes deliveries on.
    fn address(&self) -> SocketAddr {
        const TAKING: &str = "GitHub's deliveries to ";
        until(|| self.said().contains(TAKING), "the address it listens on");
        let said = self.said();
        let after = &said[said.find(TAKING).expect("it said") + TAKING.len()..];
        after
            .split([',', '\n'])
            .next()
            .and_then(|address| address.parse().ok())
            .unwrap_or_else(|| panic!("an address in {said:?}"))
    }

    /// Wait until `bdi gates` has said `line`, and fail with all it said if
    /// it never does.
    #[track_caller]
    fn says(&self, line: &str) {
        until(
            || self.said().lines().any(|said| said == line),
            &format!("{line:?} among {:?}", self.said()),
        );
    }
}

impl Drop for Settling {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `bdi gates` for the home, answered by the shims.
fn gates(home: &Path, tracker: &ShimmedTracker, github: &ShimmedGitHub) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_bdi"));
    command
        .args(["gates", "--config"])
        .arg(home.join("config.toml"))
        .current_dir(home)
        .env("HOME", home)
        .env_remove("BEADS_DIR")
        .env_remove("BEADS_DOLT_PASSWORD")
        .env_remove("BDI_PROJECT")
        .env_remove("BDI_GATES_WEBHOOK_SECRET")
        .env("XDG_RUNTIME_DIR", home)
        .envs(tracker.environment())
        .envs(github.environment());
    command
}

/// A running `bdi watch` over the home's config, answered by the same `bd`
/// shim, on the socket a `bdi gates` in the home looks for it at. It is
/// killed and reaped when the test ends.
struct Watching(Child);

impl Watching {
    fn started(home: &Path, tracker: &ShimmedTracker) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bdi"));
        command
            .args(["watch", "--config"])
            .arg(home.join("config.toml"))
            .current_dir(home)
            .env("HOME", home)
            .env_remove("BEADS_DIR")
            .env_remove("BEADS_DOLT_PASSWORD")
            .env_remove("BDI_PROJECT")
            .env("XDG_RUNTIME_DIR", home)
            .envs(tracker.environment())
            .stdout(Stdio::null())
            .stderr(File::create(home.join("watch-said")).expect("the file is ours to make"));
        let spawned_by = std::process::id();
        unsafe { command.pre_exec(move || die_with(spawned_by)) };
        let watching = Self(command.spawn().expect("bdi watch starts"));
        until(|| Self::socket(home).exists(), "the socket bdi watch takes");
        watching
    }

    fn socket(home: &Path) -> PathBuf {
        home.join("beady-eye/watcher.sock")
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const SECRET: &str = "swordfish";

/// A pull_request delivery for example/ark#42, cut down to what bdi reads
/// and a little of what it does not.
const DELIVERED_42: &str = r#"{"action":"closed","number":42,"pull_request":{"merged":true},"repository":{"full_name":"example/ark"}}"#;

/// `body` signed as GitHub signs it with `secret`.
fn signed(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key");
    mac.update(body.as_bytes());
    let digest: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("sha256={digest}")
}

/// The status `bdi gates` answers `request` with.
fn answered(address: SocketAddr, request: &str) -> u16 {
    let mut stream = TcpStream::connect(address).expect("bdi gates takes the connection");
    stream
        .set_read_timeout(Some(GIVING_UP))
        .expect("a timeout is ours to set");
    stream
        .write_all(request.as_bytes())
        .expect("the request is sent");
    let mut answer = String::new();
    stream
        .read_to_string(&mut answer)
        .expect("bdi gates answers");
    answer
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("a status line in {answer:?}"))
}

/// The status a delivery of `event` carrying `body` is answered with.
fn delivered(address: SocketAddr, event: &str, signature: Option<&str>, body: &str) -> u16 {
    let signature = signature
        .map(|signature| format!("X-Hub-Signature-256: {signature}\r\n"))
        .unwrap_or_default();
    answered(
        address,
        &format!(
            "POST /hook HTTP/1.1\r\nHost: bdi\r\nConnection: close\r\nContent-Type: \
             application/json\r\nContent-Length: {}\r\nX-GitHub-Event: \
             {event}\r\n{signature}\r\n{body}",
            body.len()
        ),
    )
}

#[track_caller]
fn until(holds: impl Fn() -> bool, awaited: &str) {
    let giving_up = Instant::now() + GIVING_UP;
    while !holds() {
        assert!(Instant::now() < giving_up, "never saw {awaited}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The look asks GitHub about both pull requests the captured gates wait on
/// in the one call.
#[test]
fn a_merged_pull_request_closes_the_gate_waiting_on_it() {
    let home = a_home_looking_every("merged", &["arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
    assert!(
        tracker.calls().iter().any(|call| call == RESOLVING_42),
        "{:?}",
        tracker.calls()
    );
    assert_eq!(github.calls(), [queried()]);
}

/// The tracker at `project` holding only the captured gate made by hand,
/// ark-6pp, which waits on #9 and names no repository.
fn holds_a_gate_naming_no_repository(tracker: &ShimmedTracker, project: &str) {
    let listed: Vec<serde_json::Value> =
        serde_json::from_str(GATE_LIST).expect("the capture parses");
    let by_hand: Vec<&serde_json::Value> = listed
        .iter()
        .filter(|gate| gate["id"] == "ark-6pp")
        .collect();
    tracker.answers_for(
        project,
        "gate list --limit 0 --json",
        &serde_json::to_string(&by_hand).expect("the gate serialises"),
    );
    let (gate, held) = HELD_BACK[2];
    tracker.answers_for(
        project,
        &format!("dep list {gate} --direction=up --type blocks --json"),
        held,
    );
    tracker.answers_for(project, RESOLVING_9, "✓ Gate resolved: ark-6pp\n");
}

const RESOLVING_9: &str = "gate resolve ark-6pp --reason Pull request example/ark#9 merged \
                           as 5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff.";

/// gh would ask about example/ark from the checkout: it ranks `upstream`
/// over `origin`.
#[test]
fn a_gate_naming_no_repository_is_settled_in_the_one_gh_picks_from_its_checkout() {
    let home = a_home_looking_every("checkout-repo", &["arkham"], 3600);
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
            .current_dir(home.join("arkham"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .expect("git runs");
        assert!(ran.success(), "git {args:?}");
    }
    let tracker = ShimmedTracker::beside(&home);
    holds_a_gate_naming_no_repository(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(9), &answer(9, MERGED));

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#9 merged: arkham closed gate ark-6pp");
    assert!(
        tracker.calls().iter().any(|call| call == RESOLVING_9),
        "{:?}",
        tracker.calls()
    );
}

#[test]
fn a_gate_naming_no_repository_is_settled_in_the_one_a_project_on_a_server_names() {
    let home = socket_temp_dir().join(format!("bdi-gates-server-repo-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("the home is ours to make");
    std::fs::write(
        home.join("config.toml"),
        "[gates]\npoll_seconds = 3600\n\n\
         [dolt]\nhost = \"db.example.invalid\"\nport = 3306\nuser = \"reader\"\n\n\
         [[projects]]\nname = \"arkham\"\ndatabase = \"arkham\"\nrepo = \"example/ark\"\n",
    )
    .expect("the config is ours to write");
    let tracker = ShimmedTracker::beside(&home);
    holds_a_gate_naming_no_repository(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(9), &answer(9, MERGED));

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#9 merged: arkham closed gate ark-6pp");
    assert!(
        tracker.calls().iter().any(|call| call == RESOLVING_9),
        "{:?}",
        tracker.calls()
    );
}

/// What bd 1.3.0 says, exit 1, asked for the gates of a database on its
/// server that holds no schema yet.
const NO_SCHEMA: &str = r#"{
  "error": "search issues: search issues: Error 1146 (HY000): table not found: issues",
  "schema_version": 1
}
"#;

/// dunwich is named first, so its tracker is asked and fails before
/// arkham's is read. The poll is an hour, so both lines come from one look.
#[test]
fn a_tracker_with_no_schema_is_reported_and_the_other_trackers_gates_are_settled_on_that_look() {
    let home = a_home_looking_every("no-schema", &["dunwich", "arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    tracker.refuses_for("dunwich", "gate list --limit 0 --json", NO_SCHEMA);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
    let refused = "dunwich: its gates could not be read: bd failed for a reason bdi cannot place";
    until(
        || {
            settling.said().lines().any(|said| {
                said.starts_with(refused)
                    && said.contains("gate list --limit 0 --json")
                    && said.contains("Error 1146 (HY000): table not found: issues")
            })
        },
        &format!("what bd said among {:?}", settling.said()),
    );
    assert_eq!(
        tracker.calls_for("dunwich"),
        ["gate list --limit 0 --json"],
        "dunwich was asked for its gates once, on the one look"
    );
}

/// The look is an hour apart and no delivery is sent, so only the look a
/// start runs can close the gate.
#[test]
fn a_pull_request_that_merged_while_bdi_gates_was_stopped_closes_its_gate_on_the_first_look_after_it_starts(
) {
    let home = a_home_looking_every("merged-while-stopped", &["arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED_OPEN);
    let before = Settling::listening(&home, &tracker, &github);
    until(|| looks(&github) == 1, "the first look");
    drop(before);

    github.answers_with(&queried(), QUERIED);
    let after = Settling::listening(&home, &tracker, &github);

    after.says("example/ark#42 merged: arkham closed gate ark-0i5");
    assert_eq!(looks(&github), 2);
}

/// ark-zl0 waits on example/ark#31 closing, and ark-8dq on example/ark
/// publishing a release after it was made, on 2026-10-12.
const UPSTREAM: &str = include_str!("fixtures/bd_1.3.0_gate_list_upstream.json");

const ISSUE_31: &str = "api graphql -f owner=example -f name=ark -f \
                        query=query($owner:String!,$name:String!){repository(owner:$owner,\
                        name:$name){issue(number:31){state}}}";

const RELEASES: &str = "api graphql -f owner=example -f name=ark -f \
                        query=query($owner:String!,$name:String!){repository(owner:$owner,\
                        name:$name){releases(first:10,orderBy:{field:CREATED_AT,direction:\
                        DESC}){nodes{tagName isDraft publishedAt}}}}";

/// What gh 2.102.0 prints, exit 1, when GitHub refuses a GraphQL query for
/// the primary rate limit. The user id is invented.
const RATE_LIMITED: &str = "GraphQL: API rate limit already exceeded for user ID 1234567.\n";

/// `gh api rate_limit` with the GraphQL limit spent until 2100-01-01, far
/// enough off that no look in the test can come after it.
const GRAPHQL_SPENT_UNTIL_2100: &str = r#"{"resources":{"core":{"limit":5000,"used":31,"remaining":4969,"reset":4102444800},"graphql":{"limit":5000,"used":5000,"remaining":0,"reset":4102444800}},"rate":{"limit":5000,"used":31,"remaining":4969,"reset":4102444800}}"#;

const WAITING_UNTIL_2100: &str = "example/ark#7: GitHub refused it for the rate limit of the \
                                  login gh runs as, so GitHub is asked nothing more until the \
                                  limit resets at 2100-01-01 00:00:00 UTC";

/// A home whose gates wait on example/ark#7 and #42, with a GitHub that
/// refuses the query about them for a rate limit spent until 2100.
fn rate_limited(named: &str) -> (PathBuf, ShimmedTracker, ShimmedGitHub) {
    let home = a_home_naming(named, &["arkham"]);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.refuses_with(&queried(), RATE_LIMITED);
    github.answers_with("api rate_limit", GRAPHQL_SPENT_UNTIL_2100);
    (home, tracker, github)
}

/// The poll is a second, so a second and a half without a second look is the
/// limit being waited out rather than a look that has not come yet.
#[test]
fn a_look_github_refuses_for_a_rate_limit_waits_until_the_limit_resets_and_says_so() {
    let (home, tracker, github) = rate_limited("rate-limited");

    let settling = Settling::started(&home, &tracker, &github);

    settling.says(WAITING_UNTIL_2100);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        github.calls(),
        [queried(), "api rate_limit".to_string()],
        "#42 is never asked after, and no look follows the first"
    );
}

/// GitHub's reset is by GitHub's clock, which a held one says nothing about.
#[test]
fn a_rate_limit_is_waited_out_by_the_machines_clock_while_another_is_held() {
    let (home, tracker, github) = rate_limited("rate-limited-held-clock");
    let mut command = gates(&home, &tracker, &github);
    command.env("BDI_CLOCK_STANDS_AT", "2101-01-01T00:00:00Z");

    let settling = Settling::spawned(&home, command);

    settling.says(WAITING_UNTIL_2100);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(github.calls(), [queried(), "api rate_limit".to_string()]);
}

#[test]
fn a_delivery_while_a_rate_limit_is_waited_out_asks_github_nothing() {
    let (home, tracker, github) = rate_limited("rate-limited-delivery");

    let settling = Settling::listening(&home, &tracker, &github);
    let address = settling.address();
    settling.says(WAITING_UNTIL_2100);

    assert_eq!(
        delivered(
            address,
            "pull_request",
            Some(&signed(SECRET, DELIVERED_42)),
            DELIVERED_42
        ),
        202
    );
    settling.says(
        "example/ark#42: a delivery came while GitHub's rate limit is waited out, so the next \
         look settles it",
    );
    assert_eq!(github.calls(), [queried(), "api rate_limit".to_string()]);
}

const LISTING_GATES: &str = "gate list --limit 0 --json";

/// A producer connected to the socket `bdi gates` was told to take reports
/// on.
struct Producer {
    writing: UnixStream,
    answers: BufReader<UnixStream>,
}

impl Producer {
    fn connected(at: &Path) -> Self {
        until(|| at.exists(), "the socket bdi gates takes reports on");
        let writing = UnixStream::connect(at).expect("bdi gates takes the connection");
        writing
            .set_read_timeout(Some(GIVING_UP))
            .expect("a timeout is ours to set");
        let answers = BufReader::new(writing.try_clone().expect("the stream clones"));
        Self { writing, answers }
    }

    /// Say `line`, and what `bdi gates` answered.
    fn says(&mut self, line: &str) -> String {
        writeln!(self.writing, "{line}").expect("the line is sent");
        let mut answer = String::new();
        self.answers
            .read_line(&mut answer)
            .expect("bdi gates answers");
        answer.trim_end().to_string()
    }
}

/// How many times `github` has been asked the query a look asks about the
/// captured gates, which is how many looks there have been.
fn looks(github: &ShimmedGitHub) -> usize {
    github
        .calls()
        .iter()
        .filter(|call| **call == queried())
        .count()
}

/// Once a producer covers arkham, looks go on asking GitHub and read no bd, so
/// the gate closed there is the one thing that makes the next look read it.
#[test]
fn a_tracker_a_producer_covers_is_read_again_after_a_gate_is_closed_in_it() {
    let home = a_home_naming("covered-closed", &["arkham"]);
    let socket = home.join("changes.sock");
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED_OPEN);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let _settling = Settling::spawned(&home, command);
    let listings = || {
        tracker
            .calls()
            .iter()
            .filter(|call| *call == LISTING_GATES)
            .count()
    };
    until(|| looks(&github) == 1, "the first look");
    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("covered arkham"), "ok arkham");
    until(|| looks(&github) == 2, "a look after the cover");
    assert_eq!(listings(), 1);

    tracker.answers_for("arkham", LISTING_GATES, UPSTREAM);
    let closing_zl0 = "gate resolve ark-zl0 --reason example/ark#31 closed.";
    tracker.answers_for("arkham", closing_zl0, "✓ Gate resolved: ark-zl0\n");
    github.answers_with(
        ISSUE_31,
        r#"{"data":{"repository":{"issue":{"state":"CLOSED"}}}}"#,
    );
    github.answers_with(
        RELEASES,
        r#"{"data":{"repository":{"releases":{"nodes":[]}}}}"#,
    );
    assert_eq!(producer.says("arkham"), "ok arkham");
    until(
        || tracker.calls().iter().any(|call| call == closing_zl0),
        "the gate written in arkham closed",
    );

    let read_for_the_close = listings();
    until(
        || listings() > read_for_the_close,
        "arkham read again after bdi gates closed a gate in it",
    );
}

/// arkham's config says nothing of `poll`, so without `--no-poll` each look
/// would read it again.
#[test]
fn bdi_gates_with_no_poll_reads_a_tracker_once_and_goes_on_asking_github() {
    let home = a_home_naming("no-poll", &["arkham"]);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED_OPEN);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--no-poll");
    let _settling = Settling::spawned(&home, command);

    until(|| looks(&github) >= 3, "three looks");

    let listings = tracker
        .calls()
        .iter()
        .filter(|call| *call == LISTING_GATES)
        .count();
    assert_eq!(listings, 1);
}

/// ark-06g, a timer gate of two hours made on 2026-10-12 at 07:32:28.
const TIMER: &str = include_str!("fixtures/bd_1.3.0_gate_list_timer.json");

/// The close of ark-06g, whose timer ran out at `deadline`.
fn closing_06g(deadline: &str) -> String {
    format!("gate resolve ark-06g --reason Its timer ran out at {deadline} UTC.")
}

/// Nothing but the deadline wakes `bdi gates` here: it looks once an hour,
/// and the producer covering arkham reports no change.
#[test]
fn a_covered_tracker_s_timer_gate_closes_at_its_deadline_with_no_read_of_bd_meanwhile() {
    let home = a_home_looking_every("timer-covered", &["arkham"], 3600);
    let socket = home.join("changes.sock");
    let tracker = ShimmedTracker::beside(&home);
    let deadline = Utc::now()
        .with_nanosecond(0)
        .expect("a whole second is a time")
        + TimeDelta::seconds(3);
    let made = (deadline - TimeDelta::hours(2)).format("%Y-%m-%dT%H:%M:%SZ");
    tracker.answers_for(
        "arkham",
        LISTING_GATES,
        &TIMER.replace("2026-10-12T07:32:28Z", &made.to_string()),
    );
    let closing = closing_06g(&deadline.format("%Y-%m-%d %H:%M:%S").to_string());
    tracker.answers_for("arkham", &closing, "✓ Gate resolved: ark-06g\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let _settling = Settling::spawned(&home, command);
    until(
        || tracker.calls().iter().any(|call| call == LISTING_GATES),
        "the first look's read of arkham",
    );
    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("covered arkham"), "ok arkham");

    until(|| tracker.calls().contains(&closing), "ark-06g closed");

    let late = Utc::now() - deadline;
    assert!(
        late < TimeDelta::seconds(3),
        "closed {late} after its deadline"
    );
    assert_eq!(
        tracker.calls(),
        [
            LISTING_GATES.to_string(),
            LISTING_GATES.to_string(),
            closing
        ]
    );
}

/// A clock held a millisecond before ark-06g's deadline is always a
/// millisecond short of it, so a wait for that long would never be the last.
#[cfg(target_os = "linux")]
#[test]
fn a_timer_is_not_waited_for_by_a_clock_that_stands_still() {
    let home = a_home_looking_every("timer-held-clock", &["arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, TIMER);
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.env("BDI_CLOCK_STANDS_AT", "2026-10-12T09:32:27.999Z");
    let settling = Settling::spawned(&home, command);
    until(
        || tracker.calls().iter().any(|call| call == LISTING_GATES),
        "the first look's read of arkham",
    );
    std::thread::sleep(Duration::from_millis(500));

    let before = settling.times_it_has_slept();
    std::thread::sleep(Duration::from_secs(1));
    let woken = settling.times_it_has_slept() - before;

    assert!(woken < 50, "bdi gates woke {woken} times in a second");
}

/// ark-689, a bead gate in arkham awaiting dun-ski in dunwich.
const BEAD_GATE: &str = include_str!("fixtures/bd_1.3.0_gate_list_bead.json");
const NO_GATES: &str = include_str!("fixtures/bd_1.3.0_gate_list_none.json");
const AWAITING_DUN_SKI: &str =
    "list --id dun-ski --all --include-gates --include-infra --include-templates --limit 0 --json";

/// Nothing but the producer wakes `bdi gates` here: it looks once an hour,
/// and the producer covering both trackers says dunwich changed only once
/// dun-ski has closed.
#[test]
fn a_bead_gate_closes_moments_after_its_bead_in_another_tracker_closes_with_no_read_of_bd_meanwhile(
) {
    let home = a_home_looking_every("bead", &["arkham", "dunwich"], 3600);
    let config = home.join("config.toml");
    let stated = std::fs::read_to_string(&config).expect("the config was ours to write")
        + "prefix = \"dun\"\n";
    std::fs::write(&config, stated).expect("the config is ours to write");
    let socket = home.join("changes.sock");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, BEAD_GATE);
    tracker.answers_for("dunwich", LISTING_GATES, NO_GATES);
    tracker.answers_for(
        "dunwich",
        AWAITING_DUN_SKI,
        include_str!("fixtures/bd_1.3.0_list_id_dun-ski_open.json"),
    );
    let closing = "gate resolve ark-689 --reason Bead dun-ski in dunwich closed.";
    tracker.answers_for("arkham", closing, "✓ Gate resolved: ark-689\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let settling = Settling::spawned(&home, command);
    until(
        || tracker.calls_for("dunwich").len() == 2,
        "the first look's reads of dunwich",
    );
    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("covered arkham"), "ok arkham");
    assert_eq!(producer.says("covered dunwich"), "ok dunwich");
    // The shim records a call before it answers it, so nothing observable
    // says the first look's last read is done.
    std::thread::sleep(Duration::from_secs(1));
    let read_before = tracker.calls();

    tracker.answers_for(
        "dunwich",
        AWAITING_DUN_SKI,
        include_str!("fixtures/bd_1.3.0_list_id_dun-ski_closed.json"),
    );
    let told = Instant::now();
    assert_eq!(producer.says("dunwich"), "ok dunwich");
    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-689");

    assert!(
        told.elapsed() < Duration::from_secs(3),
        "closed {:?} after the change",
        told.elapsed()
    );
    assert_eq!(
        tracker.calls()[read_before.len()..],
        [LISTING_GATES, AWAITING_DUN_SKI, LISTING_GATES, closing]
    );
    assert_eq!(
        tracker.calls()[..read_before.len()],
        [LISTING_GATES, LISTING_GATES, AWAITING_DUN_SKI]
    );
}

const DUN_SKI_OPEN: &str = include_str!("fixtures/bd_1.3.0_list_id_dun-ski_open.json");
const DUN_SKI_CLOSED: &str = include_str!("fixtures/bd_1.3.0_list_id_dun-ski_closed.json");

/// ark-d64, a bead gate in arkham awaiting dun-ski in dunwich and holding
/// back ark-dzz, as `bd list` lists them.
const LISTING_THE_GATE_ON_DUN_SKI: &str = include_str!("fixtures/bd_1.3.4_list_all_bead_gate.json");

/// Nothing but a running `bdi watch` wakes `bdi gates` here: it looks once an
/// hour, takes no reports of its own, and neither tracker polls. A producer
/// tells the watcher dunwich changed once dun-ski has closed, and the
/// watcher's answer bringing the bead is what closes the gate. The watcher
/// reads through a `bd` of its own, so every call the `bd` that `bdi gates`
/// runs is asked is one `bdi gates` made.
#[test]
fn a_bead_gate_closes_moments_after_a_running_bdi_watch_reads_its_bead_closed() {
    let home = arkham_and_dunwich_unpolled("watched");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    let closing = CLOSING_D64;
    tracker.answers_for("arkham", closing, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);
    let settling = Settling::started(&home, &tracker, &github);
    until(|| !settling.said().is_empty(), "bdi gates starting");
    // The first look waits for the watcher's answers, and nothing
    // observable says it has had them.
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(
        tracker.calls(),
        Vec::<String>::new(),
        "ark-d64 stays open while dun-ski is"
    );

    watchers_bd.holds_for("dunwich", DUN_SKI_CLOSED);
    let told = Instant::now();
    let mut producer = Producer::connected(&Watching::socket(&home));
    assert_eq!(producer.says("dunwich"), "ok dunwich");
    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");

    assert!(
        told.elapsed() < Duration::from_secs(3),
        "closed {:?} after the change",
        told.elapsed()
    );
    assert_eq!(tracker.calls(), [AWAITING_DUN_SKI, LISTING_GATES, closing]);
}

/// `bdi gates` is told to poll, and the watcher still holds dun-ski open
/// when bd already holds it closed. The poll reads the bead from bd too.
#[test]
fn a_bead_gate_a_poll_reads_closes_on_its_bead_as_bd_holds_it() {
    let home = arkham_and_dunwich_unpolled("watched-poll-bead");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, BEAD_GATE);
    tracker.answers_for("dunwich", LISTING_GATES, NO_GATES);
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    let closing = "gate resolve ark-689 --reason Bead dun-ski in dunwich closed.";
    tracker.answers_for("arkham", closing, "✓ Gate resolved: ark-689\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--poll");

    let settling = Settling::spawned(&home, command);

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-689");
}

/// The watcher holds dun-ski closed, and bd holds it reopened since, as a
/// watcher yet to read dunwich again would. ark-d64 stays open.
#[test]
fn a_bead_gate_whose_bead_reopened_since_the_watcher_read_it_stays_open() {
    let home = arkham_and_dunwich_unpolled("watched-bead-reopened");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_CLOSED);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_OPEN);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);

    let _settling = Settling::started(&home, &tracker, &github);

    until(|| !tracker.calls().is_empty(), "bdi gates reading bd");
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        !tracker.calls().iter().any(|call| call == CLOSING_D64),
        "closed ark-d64 on a bead bd holds open"
    );
}

/// The watcher holds dun-ski open and hears nothing of its close. A producer
/// tells `bdi gates` itself that dunwich changed, so it reads dun-ski from
/// bd, which holds it closed.
#[test]
fn a_bead_a_producer_tells_bdi_gates_itself_closed_is_read_from_bd() {
    let home = arkham_and_dunwich_unpolled("told-bead-not-the-watcher");
    let socket = home.join("changes.sock");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", LISTING_GATES, NO_GATES);
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let settling = Settling::spawned(&home, command);
    until(|| !settling.said().is_empty(), "bdi gates starting");

    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("dunwich"), "ok dunwich");

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
}

/// The watcher holds dun-ski open and hears nothing of its close. A producer
/// tells `bdi gates` itself that arkham changed, so it reads arkham's gates
/// and the bead its bead gate awaits in dunwich from bd, which holds it
/// closed.
#[test]
fn a_bead_gate_a_producer_tells_bdi_gates_itself_of_has_its_bead_read_from_bd() {
    let home = arkham_and_dunwich_unpolled("told-gate-not-the-watcher");
    let socket = home.join("changes.sock");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let settling = Settling::spawned(&home, command);
    until(|| !settling.said().is_empty(), "bdi gates starting");
    // The first look waits for the watcher's answers, and nothing
    // observable says it has had them.
    std::thread::sleep(Duration::from_secs(1));

    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("arkham"), "ok arkham");

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
}

/// A producer tells `bdi gates` itself that arkham changed, and the
/// watcher hears nothing of it. bd holds ark-06g running out in moments and
/// ark-d64 on dun-ski, which has closed, and the watcher holds neither.
/// Closing ark-d64 has arkham read again before the timer runs out, and
/// that read is from bd too, so the timer closes on time.
#[test]
fn a_tracker_a_producer_tells_bdi_gates_itself_of_is_read_from_bd_from_then_on() {
    let home = arkham_and_dunwich_unpolled("told-then-read-again");
    let socket = home.join("changes.sock");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let deadline = Utc::now()
        .with_nanosecond(0)
        .expect("a whole second is a time")
        + TimeDelta::seconds(4);
    let made = (deadline - TimeDelta::hours(2)).format("%Y-%m-%dT%H:%M:%SZ");
    let mut listed: Vec<serde_json::Value> =
        serde_json::from_str(&d64_as_bd_gate_list_lists_it()).expect("rows of bd gate list");
    let timers: Vec<serde_json::Value> =
        serde_json::from_str(&TIMER.replace("2026-10-12T07:32:28Z", &made.to_string()))
            .expect("rows of bd gate list");
    listed.extend(timers);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for(
        "arkham",
        LISTING_GATES,
        &serde_json::to_string(&listed).expect("rows serialise"),
    );
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let closing = closing_06g(&deadline.format("%Y-%m-%d %H:%M:%S").to_string());
    tracker.answers_for("arkham", &closing, "✓ Gate resolved: ark-06g\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let settling = Settling::spawned(&home, command);
    until(|| !settling.said().is_empty(), "bdi gates starting");
    // The first look waits for the watcher's answers, and nothing
    // observable says it has had them.
    std::thread::sleep(Duration::from_secs(1));

    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("arkham"), "ok arkham");

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
    until(|| tracker.calls().contains(&closing), "ark-06g closed");
    let late = Utc::now() - deadline;
    assert!(
        late < TimeDelta::seconds(3),
        "closed {late} after its deadline"
    );
}

/// The watcher cannot read arkham, so `bdi gates` reads arkham's gates from
/// bd. The watcher holds dun-ski open and hears nothing of its close, and bd
/// holds it closed. The bead a gate read from bd awaits is read from bd.
#[test]
fn a_bead_gate_read_from_bd_where_the_watcher_cannot_read_its_tracker_has_its_bead_read_from_bd() {
    let home = arkham_and_dunwich_unpolled("unwatched-gate-watched-bead");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    watchers_bd.refuses_for(
        "arkham",
        "ready --brief --limit 0 --json",
        "Error: no ready list today\n",
    );
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
}

/// As above, with dun-ski closing in bd only after the first look. The
/// change the watcher then brings is dun-ski retitled, in dunwich alone, and
/// the gate it re-asks after was read from bd, so its bead is read from bd.
#[test]
fn a_bead_gate_read_from_bd_on_an_earlier_look_has_its_bead_read_from_bd() {
    let home = arkham_and_dunwich_unpolled("unwatched-gate-earlier");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    watchers_bd.refuses_for(
        "arkham",
        "ready --brief --limit 0 --json",
        "Error: no ready list today\n",
    );
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_OPEN);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);
    let settling = Settling::started(&home, &tracker, &github);
    until(
        || {
            tracker
                .calls_for("dunwich")
                .contains(&AWAITING_DUN_SKI.to_string())
        },
        "the first look asking bd after dun-ski",
    );
    // Nothing observable says the first look has taken the answer.
    std::thread::sleep(Duration::from_secs(1));

    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    watchers_bd.holds_for(
        "dunwich",
        &DUN_SKI_OPEN.replace("the stars come right", "the stars come round"),
    );
    let mut producer = Producer::connected(&Watching::socket(&home));
    assert_eq!(producer.says("dunwich"), "ok dunwich");

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
}

/// arkham polls and dunwich does not. The watcher holds dun-ski open and
/// hears nothing of its close, and bd holds it closed. arkham's poll reads
/// the bead its bead gate awaits from bd.
#[test]
fn a_poll_reads_from_bd_the_bead_its_bead_gate_awaits_in_a_tracker_that_does_not_poll() {
    let home = a_home_looking_every("polled-gate-unpolled-bead", &["arkham", "dunwich"], 1);
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[gates]\npoll_seconds = 1\n\n\
             [[projects]]\nname = \"arkham\"\npath = \"{}\"\npoll = true\n\n\
             [[projects]]\nname = \"dunwich\"\npath = \"{}\"\npoll = false\nprefix = \"dun\"\n",
            home.join("arkham").display(),
            home.join("dunwich").display()
        ),
    )
    .expect("the config is ours to write");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
}

/// `bdi gates` is told to poll, and bd holds ark-06g running out in moments
/// where the watcher holds no open gate. The watcher's answer after a change
/// in arkham leaves the poll's read standing, so the gate closes on time.
#[test]
fn a_polled_timer_gate_the_watcher_does_not_hold_closes_at_its_deadline() {
    let home = arkham_unpolled("polled-timer-watched", 3600);
    let deadline = Utc::now()
        .with_nanosecond(0)
        .expect("a whole second is a time")
        + TimeDelta::seconds(6);
    let made = (deadline - TimeDelta::hours(2)).format("%Y-%m-%dT%H:%M:%SZ");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", &the_gate_on_dun_ski("closed", "open"));
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for(
        "arkham",
        LISTING_GATES,
        &TIMER.replace("2026-10-12T07:32:28Z", &made.to_string()),
    );
    let closing = closing_06g(&deadline.format("%Y-%m-%d %H:%M:%S").to_string());
    tracker.answers_for("arkham", &closing, "✓ Gate resolved: ark-06g\n");
    let github = ShimmedGitHub::beside(&home);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--poll");
    let _settling = Settling::spawned(&home, command);
    until(
        || tracker.calls().iter().any(|call| call == LISTING_GATES),
        "the first look's read of arkham",
    );

    let listings = || watchers_bd.calls_for("arkham").len();
    let before = listings();
    watchers_bd.holds_for("arkham", &the_gate_on_dun_ski("closed", "in_progress"));
    let mut producer = Producer::connected(&Watching::socket(&home));
    assert_eq!(producer.says("arkham"), "ok arkham");
    until(|| listings() > before, "the watcher reading arkham again");

    until(|| tracker.calls().contains(&closing), "ark-06g closed");
    let late = Utc::now() - deadline;
    assert!(
        late < TimeDelta::seconds(3),
        "closed {late} after its deadline"
    );
}

/// The watcher holds ark-06g running out in moments, and bd holds it
/// extended by two hours since, as a watcher yet to read arkham again would.
#[test]
fn a_timer_gate_extended_since_the_watcher_read_it_stays_open_at_its_old_deadline() {
    let home = arkham_unpolled("watched-timer-extended", 3600);
    let deadline = Utc::now()
        .with_nanosecond(0)
        .expect("a whole second is a time")
        + TimeDelta::seconds(3);
    let made = |hours| {
        TIMER.replace(
            "2026-10-12T07:32:28Z",
            &(deadline - TimeDelta::hours(hours))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        )
    };
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", &made(2));
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &made(0));
    let github = ShimmedGitHub::beside(&home);

    let settling = Settling::started(&home, &tracker, &github);

    until(|| !settling.said().is_empty(), "bdi gates starting");
    let past = (deadline + TimeDelta::seconds(2) - Utc::now())
        .to_std()
        .unwrap_or_default();
    std::thread::sleep(past);
    assert!(
        !tracker
            .calls()
            .iter()
            .any(|call| call.starts_with("gate resolve")),
        "ark-06g closed at the deadline bd no longer holds"
    );
}

/// The watcher holds ark-06g running out in moments, and bd holds it
/// extended by a few seconds since. Nothing has the watcher read arkham
/// again, and the gate closes at the deadline bd holds.
#[test]
fn a_timer_gate_extended_since_the_watcher_read_it_closes_at_its_new_deadline() {
    let home = arkham_unpolled("watched-timer-moved", 3600);
    let old = Utc::now()
        .with_nanosecond(0)
        .expect("a whole second is a time")
        + TimeDelta::seconds(3);
    let new = old + TimeDelta::seconds(3);
    let made = |deadline: DateTime<Utc>| {
        TIMER.replace(
            "2026-10-12T07:32:28Z",
            &(deadline - TimeDelta::hours(2))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        )
    };
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", &made(old));
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &made(new));
    let closing = closing_06g(&new.format("%Y-%m-%d %H:%M:%S").to_string());
    tracker.answers_for("arkham", &closing, "✓ Gate resolved: ark-06g\n");
    let github = ShimmedGitHub::beside(&home);

    let _settling = Settling::started(&home, &tracker, &github);

    until(|| tracker.calls().contains(&closing), "ark-06g closed");
    let late = Utc::now() - new;
    assert!(
        late < TimeDelta::seconds(3),
        "closed {late} after its deadline"
    );
}

/// A home where arkham does not poll, looked at every `seconds`.
fn arkham_unpolled(named: &str, seconds: u64) -> PathBuf {
    let home = a_home_looking_every(named, &["arkham"], seconds);
    let config = home.join("config.toml");
    let stated =
        std::fs::read_to_string(&config).expect("the config was ours to write") + "poll = false\n";
    std::fs::write(&config, stated).expect("the config is ours to write");
    home
}

/// A home where `bdi gates` looks once an hour and neither arkham nor
/// dunwich polls, so only a running `bdi watch` has it read either.
fn arkham_and_dunwich_unpolled(named: &str) -> PathBuf {
    let home = a_home_looking_every(named, &["arkham", "dunwich"], 3600);
    std::fs::write(
        home.join("config.toml"),
        format!(
            "[gates]\npoll_seconds = 3600\n\n\
             [[projects]]\nname = \"arkham\"\npath = \"{}\"\npoll = false\n\n\
             [[projects]]\nname = \"dunwich\"\npath = \"{}\"\npoll = false\nprefix = \"dun\"\n",
            home.join("arkham").display(),
            home.join("dunwich").display()
        ),
    )
    .expect("the config is ours to write");
    home
}

/// [`LISTING_THE_GATE_ON_DUN_SKI`] with ark-d64 as `status` and ark-dzz,
/// the bead it holds back, as `held`.
fn the_gate_on_dun_ski(status: &str, held: &str) -> String {
    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_DUN_SKI).expect("a capture of bd list --json");
    rows[0]["status"] = status.into();
    rows[1]["status"] = held.into();
    serde_json::to_string(&rows).expect("rows serialise")
}

/// A `bdi gates` that has closed ark-d64 from what a running `bdi watch`
/// holds, with the watcher's `bd` still listing the gate open, as a
/// watcher that has yet to read arkham since would. The `bd` that
/// `bdi gates` writes through no longer lists it.
struct ClosedThroughTheWatcher {
    home: PathBuf,
    _settling: Settling,
    _watching: Watching,
    watchers_bd: ShimmedTracker,
    /// The `bd` that `bdi gates` writes through.
    tracker: ShimmedTracker,
}

const CLOSING_D64: &str = "gate resolve ark-d64 --reason Bead dun-ski in dunwich closed.";

/// ark-d64 open, as `bd gate list` lists it.
fn d64_as_bd_gate_list_lists_it() -> String {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_DUN_SKI).expect("a capture of bd list --json");
    serde_json::to_string(&rows[..1]).expect("rows serialise")
}

impl ClosedThroughTheWatcher {
    fn started(named: &str) -> Self {
        let home = arkham_and_dunwich_unpolled(named);
        let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
        watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
        watchers_bd.holds_for("dunwich", DUN_SKI_CLOSED);
        let watching = Watching::started(&home, &watchers_bd);
        let tracker = ShimmedTracker::beside(&home);
        tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
        tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
        tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
        tracker.hang_on("gate resolve");
        let github = ShimmedGitHub::beside(&home);
        let settling = Settling::started(&home, &tracker, &github);
        tracker.wait_until_holding(Duration::from_secs(10));
        tracker.answers_for("arkham", LISTING_GATES, NO_GATES);
        tracker.let_go();
        settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
        Self {
            home,
            _settling: settling,
            _watching: watching,
            watchers_bd,
            tracker,
        }
    }

    /// How many times `bdi gates` has listed arkham's gates with bd.
    fn listings(&self) -> usize {
        self.calls_like(LISTING_GATES)
    }

    /// How many times `bdi gates` has closed ark-d64.
    fn closes(&self) -> usize {
        self.calls_like(CLOSING_D64)
    }

    fn calls_like(&self, call: &str) -> usize {
        self.tracker
            .calls()
            .iter()
            .filter(|made| *made == call)
            .count()
    }

    /// Have the watcher read arkham again now its `bd` lists `listing`,
    /// and wait until it has.
    fn the_watcher_reads_arkham(&self, listing: &str) {
        let listings = || {
            self.watchers_bd
                .calls_for("arkham")
                .iter()
                .filter(|call| call.as_str() == "list --all --include-gates --limit 0 --json")
                .count()
        };
        let before = listings();
        self.watchers_bd.holds_for("arkham", listing);
        let mut producer = Producer::connected(&Watching::socket(&self.home));
        assert_eq!(producer.says("arkham"), "ok arkham");
        until(|| listings() > before, "the watcher reading arkham again");
        // Nothing observable says `bdi gates` has taken the answer.
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The watcher's answer brings a change in arkham, ark-dzz starting, but
/// still holds ark-d64 open, since it was read before the gate closed. bd
/// holds it closed, so it is not closed again.
#[test]
fn a_gate_this_run_closed_is_not_closed_again_from_an_answer_read_before_the_close() {
    let closed = ClosedThroughTheWatcher::started("closed-stale");
    let listed_before = closed.listings();

    closed.the_watcher_reads_arkham(&the_gate_on_dun_ski("open", "in_progress"));

    assert!(closed.listings() > listed_before, "bd asked of ark-d64");
    assert_eq!(closed.closes(), 1);
}

/// Someone reopens ark-d64 before the watcher has answered with it closed,
/// so no answer ever holds it closed. The watcher's next answer brings
/// ark-dzz starting. bd holds the gate open, so it is closed again.
#[test]
fn a_gate_reopened_after_this_run_closed_it_is_closed_again() {
    let closed = ClosedThroughTheWatcher::started("closed-reopened");
    closed
        .tracker
        .answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());

    closed.the_watcher_reads_arkham(&the_gate_on_dun_ski("open", "in_progress"));

    until(|| closed.closes() >= 2, "ark-d64 closed again");
}

/// ark-4mm, a gh:pr gate on example/ark#42 holding back ark-esf, as
/// `bd list` lists them.
const LISTING_THE_GATE_ON_42: &str = include_str!("fixtures/bd_1.3.4_list_all_gh_pr_gate.json");
const RESOLVING_4MM: &str = "gate resolve ark-4mm --reason Pull request example/ark#42 merged \
                             as 5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff.";

const LISTING_4MM: &str = "gate list --limit 0 --json";
const HELD_BACK_BY_4MM: &str = "dep list ark-4mm --direction=up --type blocks --json";

/// The `bd` that `bdi gates` writes through listing ark-4mm, as the
/// watcher's `bd` does from [`LISTING_THE_GATE_ON_42`].
fn bd_lists_the_gate_on_42(tracker: &ShimmedTracker) {
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_42).expect("a capture of bd list --json");
    let answer = |row: &serde_json::Value| {
        serde_json::to_string(std::slice::from_ref(row)).expect("rows serialise")
    };
    tracker.answers_for("arkham", LISTING_4MM, &answer(&rows[0]));
    tracker.answers_for("arkham", HELD_BACK_BY_4MM, &answer(&rows[1]));
}

/// The watcher reads arkham through a `bd` of its own, so every call the
/// `bd` that `bdi gates` runs is asked is one `bdi gates` made. It reads
/// the gate from bd only once GitHub says the pull request merged, and
/// arkham's next read after the close is from bd. arkham does not poll,
/// which would read it from bd too. The shim lists the gate after closing
/// it, so that read may find it to settle again.
#[test]
fn a_gate_a_running_bdi_watch_holds_is_read_from_bd_only_to_settle_it() {
    let home = arkham_unpolled("watched-pr", 3600);
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_42);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    bd_lists_the_gate_on_42(&tracker);
    tracker.answers_for("arkham", RESOLVING_4MM, "✓ Gate resolved: ark-4mm\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(42), &answer(42, MERGED));

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#42 merged: arkham closed gate ark-4mm");
    let calls = tracker.calls();
    assert_eq!(calls[..3], [LISTING_4MM, HELD_BACK_BY_4MM, RESOLVING_4MM]);
    assert!(
        calls[3..]
            .iter()
            .all(|call| call == LISTING_4MM || call == HELD_BACK_BY_4MM),
        "{calls:?}"
    );
}

/// The watcher holds no gates in arkham, and bd holds the captured ones.
/// `bdi gates` is told to poll, so it reads arkham from bd at every look.
#[test]
fn a_bdi_gates_told_to_poll_reads_from_bd_while_the_watcher_runs() {
    let home = arkham_unpolled("watched-poll", 3600);
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--poll");

    let settling = Settling::spawned(&home, command);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

/// The gate on example/ark#42 goes from arkham after the watcher has read
/// it, and arkham's config says not to poll it, so the watcher still holds
/// the gate when `bdi gates` asks GitHub. bd no longer lists it, so
/// `bdi gates` reads arkham from bd again and closes nothing.
#[test]
fn a_gate_gone_since_the_watcher_read_it_is_not_closed_on_its_old_pull_request() {
    let home = arkham_unpolled("watched-gone-gate", 3600);
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_42);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_4MM, "[]");
    tracker.answers_for("arkham", RESOLVING_4MM, "✓ Gate resolved: ark-4mm\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(42), &answer(42, MERGED));

    let settling = Settling::started(&home, &tracker, &github);
    until(
        || tracker.calls().iter().any(|call| call == LISTING_4MM),
        "the gates listed to settle",
    );
    std::thread::sleep(Duration::from_secs(1));

    assert!(
        !settling.said().contains("closed gate"),
        "{}",
        settling.said()
    );
    assert_eq!(tracker.calls(), [LISTING_4MM, LISTING_4MM]);
}

/// The watcher holds no gates in arkham and bd holds the captured ones, so a
/// gate settled is one `bdi gates` read from bd once the watcher had gone.
/// arkham does not poll, so a producer's report is what has it read.
#[test]
fn a_bdi_gates_whose_watcher_goes_reads_its_gates_from_bd_and_settles_them() {
    let home = arkham_unpolled("watcher-gone", 1);
    let socket = home.join("changes.sock");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    let watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let settling = Settling::spawned(&home, command);
    until(|| !settling.said().is_empty(), "bdi gates starting");
    // Looks come every second, so three seconds hold two or more of them.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(tracker.calls(), Vec::<String>::new());

    drop(watching);
    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("arkham"), "ok arkham");

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

/// ark-d64 awaits ark-4mm, the gate on example/ark#42, which has merged.
/// The watcher hears nothing of `bdi gates` closing ark-4mm, and still
/// holds it open, so the next look reads arkham from bd, where it is closed.
#[test]
fn a_bead_gate_on_a_gate_this_run_closed_closes_while_the_watcher_holds_it_open() {
    let home = arkham_unpolled("watched-gate-on-a-gate", 1);
    let pr_rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_42).expect("a capture of bd list --json");
    let bead_rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_DUN_SKI).expect("a capture of bd list --json");
    let mut d64 = bead_rows[0].clone();
    d64["await_id"] = "ark-4mm".into();
    let listing =
        |rows: &[&serde_json::Value]| serde_json::to_string(rows).expect("rows serialise");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for(
        "arkham",
        &listing(&[&pr_rows[0], &pr_rows[1], &d64, &bead_rows[1]]),
    );
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    bd_lists_the_gate_on_42(&tracker);
    tracker.answers_for("arkham", LISTING_4MM, &listing(&[&pr_rows[0], &d64]));
    tracker.answers_for("arkham", RESOLVING_4MM, "✓ Gate resolved: ark-4mm\n");
    let mut closed_4mm = pr_rows[0].clone();
    closed_4mm["status"] = "closed".into();
    tracker.answers_for(
        "arkham",
        &AWAITING_DUN_SKI.replace("dun-ski", "ark-4mm"),
        &listing(&[&closed_4mm]),
    );
    let closing_d64 = "gate resolve ark-d64 --reason Bead ark-4mm in arkham closed.";
    tracker.answers_for("arkham", closing_d64, "✓ Gate resolved: ark-d64\n");
    tracker.hang_on("gate resolve");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(42), &answer(42, MERGED));
    let settling = Settling::started(&home, &tracker, &github);
    tracker.wait_until_holding(GIVING_UP);
    tracker.answers_for("arkham", LISTING_4MM, &listing(&[&d64]));
    tracker.let_go();
    settling.says("example/ark#42 merged: arkham closed gate ark-4mm");

    settling.says("Bead ark-4mm in arkham closed: arkham closed gate ark-d64");
}

/// ark-d64 awaits ark-06g, a timer gate that has run out. The watcher hears
/// nothing of `bdi gates` closing ark-06g, and still holds it open, so the
/// next look reads arkham from bd, where it is closed, before anything else.
#[test]
fn a_bead_gate_on_a_timer_gate_this_run_closed_closes_while_the_watcher_holds_it_open() {
    let home = arkham_unpolled("watched-gate-on-a-timer", 1);
    let timer_rows: Vec<serde_json::Value> =
        serde_json::from_str(TIMER).expect("a capture of bd gate list --json");
    let bead_rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_DUN_SKI).expect("a capture of bd list --json");
    let mut d64 = bead_rows[0].clone();
    d64["await_id"] = "ark-06g".into();
    let listing =
        |rows: &[&serde_json::Value]| serde_json::to_string(rows).expect("rows serialise");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", &listing(&[&timer_rows[0], &d64, &bead_rows[1]]));
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &listing(&[&timer_rows[0], &d64]));
    let closing = closing_06g("2026-10-12 09:32:28");
    tracker.answers_for("arkham", &closing, "✓ Gate resolved: ark-06g\n");
    let mut closed_06g = timer_rows[0].clone();
    closed_06g["status"] = "closed".into();
    tracker.answers_for(
        "arkham",
        &AWAITING_DUN_SKI.replace("dun-ski", "ark-06g"),
        &listing(&[&closed_06g]),
    );
    let closing_d64 = "gate resolve ark-d64 --reason Bead ark-06g in arkham closed.";
    tracker.answers_for("arkham", closing_d64, "✓ Gate resolved: ark-d64\n");
    tracker.hang_on("gate resolve");
    let github = ShimmedGitHub::beside(&home);
    let settling = Settling::started(&home, &tracker, &github);
    tracker.wait_until_holding(GIVING_UP);
    tracker.answers_for("arkham", LISTING_GATES, &listing(&[&d64]));
    tracker.let_go();

    settling.says("Bead ark-06g in arkham closed: arkham closed gate ark-d64");
    let awaiting_06g = AWAITING_DUN_SKI.replace("dun-ski", "ark-06g");
    assert_eq!(
        tracker.calls()[..6],
        [
            LISTING_GATES,
            &closing,
            LISTING_GATES,
            &awaiting_06g,
            LISTING_GATES,
            closing_d64
        ]
    );
}

/// The watcher holds no gates in arkham and bd holds the captured ones.
/// arkham does not poll, and nothing reports a change once the watcher has
/// gone, so its going is what has arkham read from bd.
#[test]
fn a_bdi_gates_whose_watcher_goes_reads_its_gates_from_bd_unprompted() {
    let home = arkham_unpolled("watcher-gone-unprompted", 1);
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    let watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);
    let settling = Settling::started(&home, &tracker, &github);
    until(|| !settling.said().is_empty(), "bdi gates starting");
    // Looks come every second, so three seconds hold two or more of them.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(tracker.calls(), Vec::<String>::new());

    drop(watching);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

/// The watcher holds ark-4mm on example/ark#42, and bd holds it moved to
/// #43 since. Both have merged. Nothing has the watcher read arkham again,
/// and the gate closes on #43.
#[test]
fn a_gate_moved_to_another_pull_request_since_the_watcher_read_it_closes_on_that_one() {
    let home = arkham_unpolled("watched-gate-moved", 1);
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_42);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    bd_lists_the_gate_on_42(&tracker);
    let mut rows: Vec<serde_json::Value> =
        serde_json::from_str(LISTING_THE_GATE_ON_42).expect("a capture of bd list --json");
    rows[0]["await_id"] = "43".into();
    tracker.answers_for(
        "arkham",
        LISTING_4MM,
        &serde_json::to_string(&rows[..1]).expect("rows serialise"),
    );
    let resolving_43 = RESOLVING_4MM.replace("#42", "#43");
    tracker.answers_for("arkham", &resolving_43, "✓ Gate resolved: ark-4mm\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(42), &answer(42, MERGED));
    github.answers_with(&viewed(43), &answer(43, MERGED));

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#43 merged: arkham closed gate ark-4mm");
    assert!(
        !tracker.calls().contains(&RESOLVING_4MM.to_string()),
        "closed ark-4mm on #42"
    );
}

/// The watcher answers for both trackers, holding dun-ski open, and bd
/// holds it closed. Once the watcher cannot read arkham, `bdi gates` reads
/// arkham from bd, and the bead its gate awaits from bd too.
#[test]
fn a_bead_gate_whose_tracker_falls_back_to_bd_has_its_bead_read_from_bd_again() {
    let home = arkham_and_dunwich_unpolled("fallen-back-gate");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", LISTING_THE_GATE_ON_DUN_SKI);
    watchers_bd.holds_for("dunwich", DUN_SKI_OPEN);
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);
    let settling = Settling::started(&home, &tracker, &github);
    until(|| !settling.said().is_empty(), "bdi gates starting");
    // The first look waits for the watcher's answers, and nothing
    // observable says it has had them.
    std::thread::sleep(Duration::from_secs(1));
    assert!(
        !tracker.calls().iter().any(|call| call == CLOSING_D64),
        "closed ark-d64 before the watcher stopped answering for arkham"
    );

    watchers_bd.refuses_for(
        "arkham",
        "ready --brief --limit 0 --json",
        "Error: no ready list today\n",
    );
    let mut producer = Producer::connected(&Watching::socket(&home));
    assert_eq!(producer.says("arkham"), "ok arkham");

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
}

/// The watcher holds no gates in arkham and hears nothing of the change. A
/// producer tells `bdi gates` itself that arkham changed, so it reads arkham
/// from bd, which holds the captured gates.
#[test]
fn a_change_a_producer_tells_bdi_gates_itself_is_read_from_bd() {
    let home = arkham_unpolled("told-not-the-watcher", 1);
    let socket = home.join("changes.sock");
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);
    let mut command = gates(&home, &tracker, &github);
    command.arg("--socket").arg(&socket);
    let settling = Settling::spawned(&home, command);
    until(|| !settling.said().is_empty(), "bdi gates starting");

    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("arkham"), "ok arkham");

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

/// The watcher's read of arkham fails on a call `bdi gates` never makes, and
/// bd answers the calls it does, so `bdi gates` reads its gates from bd and
/// settles them as it would with no watcher.
#[test]
fn a_bdi_gates_whose_watcher_cannot_read_a_tracker_reads_its_gates_from_bd() {
    let home = a_home_looking_every("watcher-failing", &["arkham"], 1);
    let watchers_bd = ShimmedTracker::beside(&home.join("watcher"));
    watchers_bd.holds_for("arkham", "[]");
    watchers_bd.refuses_for(
        "arkham",
        "ready --brief --limit 0 --json",
        "Error: no ready list today\n",
    );
    let _watching = Watching::started(&home, &watchers_bd);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

/// The watcher's socket takes no connection, as a wedged watcher's does, and
/// `bdi gates` gives up on it as it would give up on a call to bd. The
/// gate closes well inside the minute the watcher has before it reads as
/// wedged.
#[test]
fn a_bdi_gates_whose_watcher_wedges_waits_on_it_no_longer_than_its_bd_deadline() {
    let home = a_home_looking_every("watcher-wedged", &["arkham"], 3600);
    let config = home.join("config.toml");
    let stated = "[bd]\ndeadline_seconds = 1\n\n".to_string()
        + &std::fs::read_to_string(&config).expect("the config was ours to write");
    std::fs::write(&config, stated).expect("the config is ours to write");
    std::fs::create_dir_all(home.join("beady-eye")).expect("the directory is ours to make");
    let _wedged = UnixListener::bind(Watching::socket(&home)).expect("the socket is ours");
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);

    let settling = Settling::started(&home, &tracker, &github);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

#[test]
fn a_signed_delivery_settles_the_pull_request_it_names_between_looks() {
    let home = a_home_looking_every("delivered", &["arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.refuses_with(&queried(), "HTTP 502\n");
    github.answers_with(&viewed(42), &answer(42, MERGED));

    let settling = Settling::listening(&home, &tracker, &github);
    let address = settling.address();
    settling.says(
        "example/ark#42: GitHub did not say where it stands, so no gate waiting on it was \
         touched: gh exited 1 for a reason bdi cannot place",
    );

    assert_eq!(
        delivered(
            address,
            "pull_request",
            Some(&signed(SECRET, DELIVERED_42)),
            DELIVERED_42
        ),
        202
    );
    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
    assert_eq!(github.calls(), [queried(), viewed(42)]);
}

/// A producer reports a change to arkham over and over, faster than
/// `bdi gates` reads it, and a delivery still gets its turn.
#[test]
fn a_delivery_is_settled_while_a_producer_reports_changes_without_pause() {
    let home = a_home_looking_every("delivered-amid-changes", &["arkham"], 3600);
    let socket = home.join("changes.sock");
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.refuses_with(&queried(), "HTTP 502\n");
    github.answers_with(&viewed(42), &answer(42, MERGED));
    let mut command = gates(&home, &tracker, &github);
    command
        .args(["--listen", "127.0.0.1:0"])
        .env("BDI_GATES_WEBHOOK_SECRET", SECRET)
        .arg("--socket")
        .arg(&socket);
    let settling = Settling::spawned(&home, command);
    let address = settling.address();
    until(|| !tracker.calls().is_empty(), "the first look");
    let reporting = Arc::new(AtomicBool::new(true));
    let reporter = {
        let reporting = Arc::clone(&reporting);
        let mut producer = Producer::connected(&socket);
        std::thread::spawn(move || {
            while reporting.load(Ordering::SeqCst) {
                assert_eq!(producer.says("arkham"), "ok arkham");
            }
        })
    };

    assert_eq!(
        delivered(
            address,
            "pull_request",
            Some(&signed(SECRET, DELIVERED_42)),
            DELIVERED_42
        ),
        202
    );

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
    reporting.store(false, Ordering::SeqCst);
    reporter.join().expect("the producer reported");
}

/// Deliveries about a commit that heads no open pull request arrive without
/// pause, and a producer says dunwich changed once dun-ski has closed. The
/// change is read between deliveries.
#[test]
fn a_change_is_read_while_deliveries_arrive_without_pause() {
    let home = arkham_and_dunwich_unpolled("changed-amid-deliveries");
    let socket = home.join("changes.sock");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for("arkham", LISTING_GATES, &d64_as_bd_gate_list_lists_it());
    tracker.answers_for("dunwich", LISTING_GATES, NO_GATES);
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_OPEN);
    tracker.answers_for("arkham", CLOSING_D64, "✓ Gate resolved: ark-d64\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(
        &format!("api repos/example/ark/commits/{SHA}/pulls?per_page=100"),
        "[]",
    );
    let mut command = gates(&home, &tracker, &github);
    command
        .args(["--listen", "127.0.0.1:0"])
        .env("BDI_GATES_WEBHOOK_SECRET", SECRET)
        .arg("--socket")
        .arg(&socket);
    let settling = Settling::spawned(&home, command);
    let address = settling.address();
    until(
        || tracker.calls().iter().any(|call| call == AWAITING_DUN_SKI),
        "the first look",
    );
    let delivering = Arc::new(AtomicBool::new(true));
    let deliverer = {
        let delivering = Arc::clone(&delivering);
        let body = format!(
            r#"{{"action":"completed","check_suite":{{"head_sha":"{SHA}"}},"repository":{{"full_name":"example/ark"}}}}"#
        );
        std::thread::spawn(move || {
            while delivering.load(Ordering::SeqCst) {
                delivered(address, "check_suite", Some(&signed(SECRET, &body)), &body);
            }
        })
    };
    until(|| github.calls().len() > 5, "deliveries arriving");
    tracker.answers_for("dunwich", AWAITING_DUN_SKI, DUN_SKI_CLOSED);

    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("dunwich"), "ok dunwich");

    settling.says("Bead dun-ski in dunwich closed: arkham closed gate ark-d64");
    delivering.store(false, Ordering::SeqCst);
    deliverer.join().expect("the deliveries were sent");
}

/// The producer's report reaches `bdi gates` while it waits for a delivery,
/// so the delivery that follows is the first thing it settles after the
/// report.
#[test]
fn a_delivery_reads_a_tracker_a_producer_said_changed_just_before_it() {
    let home = a_home_looking_every("delivered-after-report", &["arkham"], 3600);
    let socket = home.join("changes.sock");
    let tracker = ShimmedTracker::beside(&home);
    tracker.answers_for(
        "arkham",
        LISTING_GATES,
        include_str!("fixtures/bd_1.3.0_gate_list_none.json"),
    );
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&viewed(42), &answer(42, MERGED));
    let mut command = gates(&home, &tracker, &github);
    command
        .args(["--listen", "127.0.0.1:0"])
        .env("BDI_GATES_WEBHOOK_SECRET", SECRET)
        .arg("--socket")
        .arg(&socket);
    let settling = Settling::spawned(&home, command);
    let address = settling.address();
    let mut producer = Producer::connected(&socket);
    assert_eq!(producer.says("covered arkham"), "ok arkham");
    until(|| !tracker.calls().is_empty(), "the first look");

    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    assert_eq!(producer.says("arkham"), "ok arkham");
    assert_eq!(
        delivered(
            address,
            "pull_request",
            Some(&signed(SECRET, DELIVERED_42)),
            DELIVERED_42
        ),
        202
    );

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
}

const SHA: &str = "5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff";

/// What GitHub lists of a commit: #42 open with it as head, #43 open without
/// it, #44 closed with it.
const LISTED_FOR_SHA: &str = r#"[
    {"number":42,"state":"open","head":{"sha":"5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff"}},
    {"number":43,"state":"open","head":{"sha":"0badc0de0badc0de0badc0de0badc0de0badc0de"}},
    {"number":44,"state":"closed","head":{"sha":"5eaf00d1c0ffee5eaf00d1c0ffee5eaf00d1c0ff"}}
]"#;

/// The checks on a commit finishing settles the open pull requests it heads,
/// whichever event says so.
#[test]
fn a_signed_check_suite_or_status_delivery_settles_the_open_pull_requests_the_commit_heads() {
    let check_suite = format!(
        r#"{{"action":"completed","check_suite":{{"head_sha":"{SHA}"}},"repository":{{"full_name":"example/ark"}}}}"#
    );
    let status = format!(
        r#"{{"state":"success","sha":"{SHA}","repository":{{"full_name":"example/ark"}}}}"#
    );
    for (event, body) in [("check_suite", check_suite), ("status", status)] {
        let home = a_home_looking_every(&format!("checks-{event}"), &["arkham"], 3600);
        let tracker = ShimmedTracker::beside(&home);
        holds_the_captured_gates(&tracker, "arkham");
        tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
        let github = ShimmedGitHub::beside(&home);
        github.refuses_with(&queried(), "HTTP 502\n");
        github.answers_with(
            &format!("api repos/example/ark/commits/{SHA}/pulls?per_page=100"),
            LISTED_FOR_SHA,
        );
        github.answers_with(&viewed(42), &answer(42, MERGED));

        let settling = Settling::listening(&home, &tracker, &github);
        let address = settling.address();
        settling.says(
            "example/ark#42: GitHub did not say where it stands, so no gate waiting on it was \
             touched: gh exited 1 for a reason bdi cannot place",
        );

        assert_eq!(
            delivered(address, event, Some(&signed(SECRET, &body)), &body),
            202
        );
        settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
        assert_eq!(
            github.calls(),
            [
                queried(),
                format!("api repos/example/ark/commits/{SHA}/pulls?per_page=100"),
                viewed(42)
            ],
            "{event}"
        );
    }
}

/// A delivery that is refused, or about anything but a pull request, never
/// reaches GitHub.
#[test]
fn only_a_delivery_signed_with_the_secret_is_taken_and_only_a_pull_request_one_is_acted_on() {
    let listening = Listening::after_its_first_look("refusing");
    let address = listening.address;

    let ping = r#"{"zen":"Keep it logically awesome.","hook_id":1}"#;
    assert_eq!(
        delivered(address, "ping", Some(&signed(SECRET, ping)), ping),
        202
    );
    assert_eq!(
        delivered(
            address,
            "pull_request",
            Some(&signed("hunter2", DELIVERED_42)),
            DELIVERED_42
        ),
        401
    );
    assert_eq!(delivered(address, "pull_request", None, DELIVERED_42), 401);
    listening
        .settling
        .says("a delivery was refused: its X-Hub-Signature-256 is not the secret's");
    listening
        .settling
        .says("a delivery was refused: it carries no X-Hub-Signature-256");
    listening.caught_up();
    assert_eq!(listening.github.calls(), [queried(), viewed(7)]);
}

#[test]
fn a_listening_bdi_gates_answers_a_readiness_probe() {
    let home = a_home_looking_every("healthy", &["arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED_OPEN);

    let settling = Settling::listening(&home, &tracker, &github);

    assert_eq!(answered(settling.address(), PROBED), 200);
}

const PROBED: &str = "GET /healthz HTTP/1.1\r\nHost: bdi\r\nConnection: close\r\n\r\n";

/// GitHub refuses the query a look asks about both pull requests, as it does
/// for a token that has expired, and then answers it again.
#[test]
fn a_readiness_probe_fails_while_every_read_of_github_is_refused_and_passes_once_one_is_not() {
    let home = a_home_naming("unhealthy", &["arkham"]);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED_OPEN);
    github.refuses_with(&queried(), "HTTP 401: Bad credentials\n");

    let settling = Settling::listening(&home, &tracker, &github);
    let address = settling.address();
    until(
        || answered(address, PROBED) == 503,
        "the probe failing while GitHub refuses every read",
    );

    github.stops_refusing(&queried());
    until(
        || answered(address, PROBED) == 200,
        "the probe passing once GitHub answers a read",
    );
}

/// A listening `bdi gates` whose first look has asked GitHub about both pull
/// requests the captured gates wait on, each still open, and settled nothing.
struct Listening {
    github: ShimmedGitHub,
    settling: Settling,
    address: SocketAddr,
    _tracker: ShimmedTracker,
}

impl Listening {
    fn after_its_first_look(named: &str) -> Self {
        let home = a_home_looking_every(named, &["arkham"], 3600);
        let tracker = ShimmedTracker::beside(&home);
        holds_the_captured_gates(&tracker, "arkham");
        let github = ShimmedGitHub::beside(&home);
        github.answers_with(&queried(), QUERIED_OPEN);
        github.answers_with(&viewed(42), &answer(42, OPEN));
        github.answers_with(&viewed(7), &answer(7, OPEN));
        let settling = Settling::listening(&home, &tracker, &github);
        let address = settling.address();
        until(|| github.calls().len() == 1, "the first look");
        Self {
            github,
            settling,
            address,
            _tracker: tracker,
        }
    }

    /// Wait until every delivery taken before now has been settled. They are
    /// settled one at a time in the order they came, so GitHub being asked
    /// about a delivery for #7 means all those before it have been, and #7
    /// joins [`ShimmedGitHub::calls`].
    fn caught_up(&self) {
        let asked = || {
            self.github
                .calls()
                .iter()
                .filter(|call| **call == viewed(7))
                .count()
        };
        let before = asked();
        assert_eq!(
            delivered(
                self.address,
                "pull_request",
                Some(&signed(SECRET, DELIVERED_7)),
                DELIVERED_7
            ),
            202
        );
        until(|| asked() > before, "GitHub asked about #7");
    }
}

/// A pull_request delivery for example/ark#7, which the captured gates wait
/// on and which is open.
const DELIVERED_7: &str =
    r#"{"action":"edited","number":7,"repository":{"full_name":"example/ark"}}"#;

/// The `gh` shim refuses a call made with the secret's variable in its
/// environment, so a secret handed on would leave #42 unsettled.
#[test]
fn the_secret_reaches_no_program_bdi_gates_starts_even_where_a_file_gives_it() {
    let home = a_home_looking_every("secret", &["arkham"], 3600);
    let tracker = ShimmedTracker::beside(&home);
    holds_the_captured_gates(&tracker, "arkham");
    tracker.answers_for("arkham", RESOLVING_42, "✓ Gate resolved: ark-0i5\n");
    let github = ShimmedGitHub::beside(&home);
    github.answers_with(&queried(), QUERIED);
    github.answers_with(&viewed(42), &answer(42, MERGED));
    let file = home.join("secret");
    std::fs::write(&file, format!("{SECRET}\n")).expect("the file is ours to write");

    let mut command = gates(&home, &tracker, &github);
    command
        .args(["--listen", "127.0.0.1:0", "--webhook-secret-file"])
        .arg(&file)
        .env("BDI_GATES_WEBHOOK_SECRET", "not the one in the file");
    let settling = Settling::spawned(&home, command);

    settling.says("example/ark#42 merged: arkham closed gate ark-0i5");
    assert_eq!(
        delivered(
            settling.address(),
            "pull_request",
            Some(&signed(SECRET, DELIVERED_42)),
            DELIVERED_42
        ),
        202,
        "the file's secret is the one taken"
    );
}

#[test]
fn listening_with_no_secret_refuses_to_start() {
    let home = a_home_naming("secretless", &["arkham"]);
    let tracker = ShimmedTracker::beside(&home);
    let github = ShimmedGitHub::beside(&home);

    let out = gates(&home, &tracker, &github)
        .args(["--listen", "127.0.0.1:0"])
        .output()
        .expect("bdi gates runs");

    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "Error: --listen needs the secret GitHub signs deliveries with, from \
         --webhook-secret-file or BDI_GATES_WEBHOOK_SECRET\n"
    );
    assert_eq!(tracker.calls(), Vec::<String>::new());
}
