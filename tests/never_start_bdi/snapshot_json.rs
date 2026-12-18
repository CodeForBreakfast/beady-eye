//! `bdi --json` emits the contract in `docs/design.md`. These drive the whole
//! binary's model through the one public entry point a consumer sees.

use std::collections::{BTreeMap, BTreeSet};

use beady_eye::collect::bd::parse_beads;
use beady_eye::collect::herdr::Herdr;
use beady_eye::collect::run::{FailureKind, RunFailure};
use beady_eye::collect::tracker::testing::{Asked, Fake, Fakes};
use beady_eye::collect::tracker::{OpenFailure, Tracker, Trackers, Watches};
use beady_eye::config::Config;
use beady_eye::config::Project;
use beady_eye::model::snapshot::{Filter, Listing, Only};
use beady_eye::model::types::Bead;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use crate::canned::{refused, Canned};

/// One project's tracker: an epic with a pane on it, a claimed task with
/// none, a claim nothing has touched in weeks, a task bd calls ready, and a
/// closed task a pane is still sitting on. Every row carries its own
/// `parent` as well as the edge, because bd writes both.
const TREE: &str = r#"[
  {"id":"dun-7","title":"lift the ground station","status":"in_progress",
   "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
   "started_at":"2026-08-20T09:00:00Z","metadata":{"agent_pane":"w:p1"}},
  {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":2,"issue_type":"task",
   "updated_at":"2026-08-29T10:00:00Z","started_at":"2026-08-29T10:00:00Z",
   "metadata":{"blocked_on":"human"}},
  {"id":"dun-7.3","title":"lay the feeder cable","status":"in_progress","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":1,"issue_type":"task",
   "updated_at":"2026-07-01T09:00:00Z","started_at":"2026-07-01T09:00:00Z"},
  {"id":"dun-7.4","title":"file the licence","status":"open","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":3,"issue_type":"chore"},
  {"id":"dun-7.2","title":"survey the mast","status":"closed","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":2,"issue_type":"task",
   "closed_at":"2026-08-28T09:00:00Z"}
]"#;

/// The same tracker with nothing claimed in it: a root waiting on work
/// elsewhere, over open tasks and a closed one. No pane can be on it and no
/// anomaly rule can fire on it, which is the one state the default filter
/// folds away.
const UNSTAFFED_TREE: &str = r#"[
  {"id":"dun-7","title":"lift the ground station","status":"blocked",
   "priority":1,"issue_type":"epic"},
  {"id":"dun-7.4","title":"file the licence","status":"open","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":3,"issue_type":"chore"},
  {"id":"dun-7.2","title":"survey the mast","status":"closed","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":2,"issue_type":"task",
   "closed_at":"2026-08-28T09:00:00Z"}
]"#;

/// `w:p2` names a bead that named a different pane; `w:p9` names nothing.
const PANES: &str = r#"{"id":"cli:agent:list","result":{"agents":[
  {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"working","title":"the dish"},
  {"pane_id":"w:p2","cwd":"/srv/work/dunwich","agent_status":"idle","display_agent":"dun-7"},
  {"pane_id":"w:p3","cwd":"/srv/work/dunwich","agent_status":"idle","display_agent":"dun-7.2"},
  {"pane_id":"w:p9","cwd":"/srv/work/dunwich","agent_status":"blocked"},
  {"pane_id":"w:pF","cwd":"/srv/spike","agent_status":"idle"}
]}}"#;

const CONFIG: &str = r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"

[[badges]]
key = "metadata.blocked_on"
match = "human"
render = "⏸ waiting"

[anomalies]
stale_claim_days = 7
"#;

/// Rows as a test writes them, read into the beads a tracker answers with.
fn beads(rows: &str) -> Vec<Bead> {
    parse_beads(rows).expect("the rows parse")
}

/// The herdr session as these tests find it.
fn panes() -> Canned {
    Canned::default().herdr_holding(PANES)
}

/// Dunwich's tracker holding `rows` in place of its usual tree, with the same
/// task ready and the same task blocked from outside it.
fn dunwich_holding(rows: &str) -> Fake {
    Fake::holding(beads(rows))
        .ready(["dun-7.4"])
        .blocked("dun-7.1", &["dun-9"])
}

/// Dunwich's tracker as these tests find it.
fn dunwich_tracker() -> Fake {
    dunwich_holding(TREE)
}

/// The one project's trackers, with dunwich's staged as `tracker`.
fn dunwich_with(tracker: Fake) -> Fakes {
    Fakes::default().with("dunwich", tracker)
}

/// The one project's trackers as these tests find them.
fn dunwich() -> Fakes {
    dunwich_with(dunwich_tracker())
}

/// A run recorded as wisps, in the shape bd writes one: a `molecule` that is
/// nobody's child, and its steps hanging under it by parent-child. The
/// molecule is what costs the whole run — root discovery is the only thing
/// that can place it, and without it every step hangs off a node the answer
/// does not hold.
const WISP_RUN: &str = r#"[
  {"id":"dun-wisp-gvi","title":"re-point the dish","status":"in_progress","parent":null,
   "priority":2,"issue_type":"molecule","ephemeral":true},
  {"id":"dun-wisp-7dg","title":"slew the mount","status":"closed","parent":"dun-wisp-gvi",
   "priority":2,"issue_type":"task","ephemeral":true,"dependencies":[
     {"issue_id":"dun-wisp-7dg","depends_on_id":"dun-wisp-gvi","type":"parent-child"}]},
  {"id":"dun-wisp-v4p","title":"sign off the alignment","status":"open","parent":"dun-wisp-gvi",
   "priority":2,"issue_type":"gate","ephemeral":true,"dependencies":[
     {"issue_id":"dun-wisp-v4p","depends_on_id":"dun-wisp-gvi","type":"parent-child"},
     {"issue_id":"dun-wisp-v4p","depends_on_id":"dun-wisp-7dg","type":"blocks"}]}
]"#;

/// The run is a tree of its own beside the permanent work, and every step of
/// it is drawn. A wisp bd discards is a step of the run that is invisible
/// while it happens, which is the whole reason to draw them.
#[test]
fn a_run_recorded_as_wisps_is_drawn_beside_the_permanent_work() {
    let trackers = dunwich_with(dunwich_tracker().also(beads(WISP_RUN)));

    let emitted = emit(&panes(), &trackers, Filter::All);

    let trees = emitted["trees"].as_array().expect("trees is an array");
    let run = trees
        .iter()
        .find(|tree| tree["root"] == "dun-wisp-gvi")
        .expect("the molecule is a root of its own");
    assert_eq!(run["title"], "re-point the dish");

    let drawn: Vec<(&str, u64)> = run["nodes"]
        .as_array()
        .expect("nodes is an array")
        .iter()
        .map(|node| {
            (
                node["id"].as_str().expect("an id"),
                node["depth"].as_u64().expect("a depth"),
            )
        })
        .collect();
    // A step reached by two edges is drawn under both, as any bead is: the
    // closed step hangs under the molecule, and again under the gate it
    // blocks.
    assert_eq!(
        drawn,
        vec![
            ("dun-wisp-gvi", 0),
            ("dun-wisp-v4p", 1),
            ("dun-wisp-7dg", 2),
            ("dun-wisp-7dg", 1),
        ]
    );
    assert_eq!(node(run, "dun-wisp-v4p")["edge"], "parent-child");
    assert_eq!(node(run, "dun-wisp-v4p")["issue_type"], "gate");

    assert!(
        trees.iter().any(|tree| tree["root"] == "dun-7"),
        "the permanent work is still drawn"
    );
}

/// Three beads each blocked by a `gh:pr` gate, as bd 1.3.0 wrote them.
const GH_PR_GATES: &str = include_str!("../fixtures/bd_1.3.0_gh_pr_gates.json");

/// A badge on a `gh:pr` gate's pull request, as the README gives it.
const A_BADGE_ON_THE_PULL_REQUEST: &str = r#"
[[badges]]
key      = "metadata.repo"
when     = { await_type = "gh:pr", await_id = "[0-9]+" }
match    = "(?<owner>[A-Za-z0-9_.-]+)/(?<name>[A-Za-z0-9_.-]+)"
render   = "⇢ {name} #{await_id}"
short    = "⇢ #{await_id}"
link     = "https://github.com/{owner}/{name}/pull/{await_id}"
drawn_on = "blocked"
"#;

/// A gate hangs under the bead it blocks, and a badge configured on its pull
/// request draws on the gate whose fields it can fill and on no other bead.
#[test]
fn a_gh_pr_gate_hangs_under_the_bead_it_blocks_and_a_badge_names_its_pull_request() {
    let cfg = Config::from_toml(&format!("{CONFIG}{A_BADGE_ON_THE_PULL_REQUEST}"))
        .expect("the config parses");
    let trackers = dunwich_with(Fake::holding(beads(GH_PR_GATES)));

    let emitted = emit_over(&cfg, &panes(), &trackers, Filter::All);

    let trees = emitted["trees"].as_array().expect("trees is an array");
    let dish = trees
        .iter()
        .find(|tree| tree["title"] == "re-point the dish")
        .expect("the waiting bead is a root");
    let gate = &dish["nodes"][1];
    assert_eq!(
        (&gate["issue_type"], &gate["depth"], &gate["edge"]),
        (&json!("gate"), &json!(1), &json!("blocks"))
    );
    assert_eq!(
        (&gate["badges"][0]["text"], &gate["badges"][0]["link"]),
        (
            &json!("⇢ arkham #12"),
            &json!("https://github.com/dunwich/arkham/pull/12")
        )
    );
    assert_eq!(
        dish["nodes"][0]["badges"],
        json!([]),
        "the waiting bead is no gate"
    );

    let wire = trees
        .iter()
        .find(|tree| tree["title"] == "string the wire")
        .expect("the waiting bead is a root");
    assert_eq!(
        wire["nodes"][1]["issue_type"], "gate",
        "a gate the badge cannot name a pull request for is still drawn"
    );
    assert_eq!(wire["nodes"][1]["badges"], json!([]));
}

fn cfg() -> Config {
    Config::from_toml(CONFIG).expect("the config parses")
}

fn now() -> DateTime<Utc> {
    "2026-08-30T12:00:00Z".parse().expect("the instant parses")
}

fn emit(runner: &Canned, trackers: &Fakes, filter: Filter) -> Value {
    emit_over(&cfg(), runner, trackers, filter)
}

fn node<'a>(tree: &'a Value, id: &str) -> &'a Value {
    tree["nodes"]
        .as_array()
        .expect("nodes is an array")
        .iter()
        .find(|node| node["id"] == id)
        .unwrap_or_else(|| panic!("{id} is among the nodes"))
}

#[test]
fn the_json_carries_the_contract_fields() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);

    assert_eq!(emitted["generated_at"], "2026-08-30T12:00:00Z");
    assert_eq!(
        emitted["agents"],
        json!({"provider": "herdr", "state": "answering",
               "sessions": [{"name": "default", "state": "answering"}]})
    );
    assert_eq!(emitted["filter"], "live-agents");
    assert!(
        emitted.get("scope").is_none(),
        "which projects a run read is in its trees; the scope is the view's"
    );
    assert_eq!(emitted["hidden_trees"], json!([]));
    assert_eq!(emitted["failed_projects"], json!([]));
    assert_eq!(emitted["projects_named_without_git"], json!([]));
    assert_eq!(emitted["unanswered_by_the_watcher"], json!([]));
    assert_eq!(emitted["watcher_down"], json!(false));
    assert_eq!(emitted["watched_by_unknown"], json!(["dunwich"]));

    // `w:p3` sits on a closed bead the one tree already draws, so a second
    // tree here is that pane rooting the bead beside its own tree.
    assert_eq!(emitted["trees"].as_array().map(Vec::len), Some(1));
    let tree = &emitted["trees"][0];
    assert_eq!(tree["project"], "dunwich");
    assert_eq!(tree["root"], "dun-7");
    assert_eq!(tree["title"], "lift the ground station");
    assert_eq!(tree["tracker"], "ok");
    assert_eq!(tree["beads_with_orphaned_dependencies"], json!([]));
    assert_eq!(tree["cycles"], json!([]));
    assert_eq!(
        tree["counts"],
        json!({"total": 5, "finished": 1, "live_agents": 2, "anomalies": 2})
    );
}

#[test]
fn a_node_carries_every_field_the_contract_names() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);
    let claimed = node(&emitted["trees"][0], "dun-7.1");

    assert_eq!(
        claimed,
        &json!({
            "project": "dunwich",
            "id": "dun-7.1",
            "title": "re-point the dish",
            "status": "in_progress",
            "issue_type": "task",
            "priority": 2,
            "depth": 1,
            "edge": "parent-child",
            "ready": false,
            "blocked_by": ["dun-9"],
            "started_at": "2026-08-29T10:00:00Z",
            "closed_at": null,
            "badges": [{
                "key": "metadata.blocked_on",
                "text": "⏸ waiting",
                "short": null,
                "link": null,
                "colour": null,
                "drawn_on": "own",
            }],
            "agent": null,
            "watched_by": null,
            "anomalies": [],
            "orphaned_dependencies": [],
        })
    );
    assert_eq!(
        node(&emitted["trees"][0], "dun-7.2")["closed_at"],
        "2026-08-28T09:00:00Z",
        "a closed bead says when it closed"
    );
}

/// `agent.source` records which direction of the join resolved it, so a
/// consumer can tell a confirmed agent from an inferred one.
#[test]
fn the_agent_records_which_direction_of_the_join_resolved_it() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);
    let tree = &emitted["trees"][0];

    assert_eq!(
        node(tree, "dun-7")["agent"],
        json!({
            "pane": {"session": "default", "id": "w:p1"},
            "pane_status": "working",
            "title": "the dish",
            "source": "agent_pane",
            "agent_session": null,
        }),
        "the bead named its pane"
    );
    assert_eq!(
        node(tree, "dun-7.2")["agent"]["source"],
        "display_agent",
        "the pane named its bead"
    );
}

/// A bead naming its agent's session is drawn against the pane herdr reports
/// that session in, and the agent says both: the session it was joined by,
/// and the pane it was found in. The pane the bead names is the one the agent
/// left, and now holds another agent.
#[test]
fn an_agent_joined_by_its_session_names_the_session_and_the_pane_it_was_found_in() {
    let resumed = Canned::default().herdr_holding(
        r#"{"id":"cli:agent:list","result":{"agents":[
          {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"idle","agent":"claude",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-later"}},
          {"pane_id":"w:p4","cwd":"/srv/work/dunwich","agent_status":"working","agent":"claude",
           "title":"the dish, resumed",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-dish"}}
        ]}}"#,
    );
    let tracker = dunwich_holding(
        r#"[{"id":"dun-7","title":"lift the ground station","status":"in_progress",
             "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
             "metadata":{"agent_pane":"w:p1","agent_session":"sess-dish"}}]"#,
    );

    let emitted = emit(&resumed, &dunwich_with(tracker), Filter::LiveAgents);

    assert_eq!(
        node(&emitted["trees"][0], "dun-7")["agent"],
        json!({
            "pane": {"session": "default", "id": "w:p4"},
            "pane_status": "working",
            "title": "the dish, resumed",
            "source": "agent_session",
            "agent_session": "sess-dish",
        })
    );
    assert_eq!(emitted["conflicts"], json!([]));
}

/// Two beads naming one agent session contest the agent, and neither gets it.
/// The disagreement names the session and the pane herdr found it in, and
/// each bead says the disagreement took its claim.
#[test]
fn two_beads_naming_one_agent_session_is_a_conflict_naming_the_session() {
    let herdr = Canned::default().herdr_holding(
        r#"{"id":"cli:agent:list","result":{"agents":[
          {"pane_id":"w:p4","cwd":"/srv/work/dunwich","agent_status":"working","agent":"claude",
           "title":"the dish",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-dish"}}
        ]}}"#,
    );
    let tracker = dunwich_holding(
        r#"[{"id":"dun-7","title":"lift the ground station","status":"in_progress",
             "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
             "metadata":{"agent_session":"sess-dish"}},
            {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
             "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
             "priority":2,"issue_type":"task","updated_at":"2026-08-29T10:00:00Z",
             "metadata":{"agent_session":"sess-dish"}}]"#,
    );

    let emitted = emit(&herdr, &dunwich_with(tracker), Filter::All);
    let tree = &emitted["trees"][0];

    let contested = json!({
        "conflict": "several-beads-name-one-agent-session",
        "agent_session": "sess-dish",
        "pane": {"session": "default", "id": "w:p4"},
        "caption": "the dish",
        "beads": [
            {"project": "dunwich", "id": "dun-7"},
            {"project": "dunwich", "id": "dun-7.1"},
        ],
    });
    assert_eq!(emitted["conflicts"], json!([contested]));
    for id in ["dun-7", "dun-7.1"] {
        assert_eq!(node(tree, id)["agent"], Value::Null, "{id}");
        assert_eq!(
            node(tree, id)["anomalies"],
            json!([{"rule": "orphan-claim", "refused": contested}]),
            "{id}"
        );
    }
}

/// An agent session two live panes hold is in neither for certain, so the
/// bead gets neither and the disagreement names both panes. A pane whose
/// agent has left still carries the session, and is not a third holder.
#[test]
fn an_agent_session_two_live_panes_hold_is_a_conflict_naming_the_panes() {
    let herdr = Canned::default().herdr_holding(
        r#"{"id":"cli:agent:list","result":{"agents":[
          {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"idle",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-dish"}},
          {"pane_id":"w:p4","cwd":"/srv/work/dunwich","agent_status":"working","agent":"claude",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-dish"}},
          {"pane_id":"w:p5","cwd":"/srv/work/dunwich","agent_status":"working","agent":"claude",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-dish"}}
        ]}}"#,
    );
    let tracker = dunwich_holding(
        r#"[{"id":"dun-7","title":"lift the ground station","status":"in_progress",
             "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
             "metadata":{"agent_pane":"w:p1","agent_session":"sess-dish"}}]"#,
    );

    let emitted = emit(&herdr, &dunwich_with(tracker), Filter::All);

    let held_twice = json!({
        "conflict": "agent-session-in-several-panes",
        "bead": {"project": "dunwich", "id": "dun-7"},
        "agent_session": "sess-dish",
        "panes": [
            {"session": "default", "id": "w:p4"},
            {"session": "default", "id": "w:p5"},
        ],
    });
    assert_eq!(emitted["conflicts"], json!([held_twice]));
    assert_eq!(
        node(&emitted["trees"][0], "dun-7")["anomalies"],
        json!([{"rule": "orphan-claim", "refused": held_twice}])
    );
}

/// A claim whose pane now holds another agent's session, `sess-later`, and a
/// closed bead whose agent is still running in another pane.
fn a_claim_on_a_pane_another_agent_holds() -> (Canned, Fakes) {
    let herdr = Canned::default().herdr_holding(
        r#"{"id":"cli:agent:list","result":{"agents":[
          {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"idle","agent":"claude",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-later"}},
          {"pane_id":"w:p4","cwd":"/srv/work/dunwich","agent_status":"done","agent":"claude",
           "agent_session":{"agent":"claude","kind":"id","source":"herdr:claude","value":"sess-mast"}}
        ]}}"#,
    );
    let tracker = dunwich_holding(
        r#"[{"id":"dun-7","title":"lift the ground station","status":"in_progress",
             "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
             "metadata":{"agent_pane":"w:p1","agent_session":"sess-dish"}},
            {"id":"dun-7.2","title":"survey the mast","status":"closed","parent":"dun-7",
             "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
             "priority":2,"issue_type":"task","closed_at":"2026-08-28T09:00:00Z",
             "metadata":{"agent_pane":"w:p2","agent_session":"sess-mast"}}]"#,
    );
    (herdr, dunwich_with(tracker))
}

/// What took `dun-7`'s claim in `a_claim_on_a_pane_another_agent_holds`.
fn its_pane_holds_another_agent_session() -> Value {
    json!({
        "conflict": "pane-holds-another-agent-session",
        "bead": {"project": "dunwich", "id": "dun-7"},
        "pane": {"session": "default", "id": "w:p1"},
        "agent_session": "sess-dish",
        "pane_agent_session": "sess-later",
    })
}

/// The anomaly rules read the agent rather than the pane. A claim whose
/// agent session no live pane holds has lost its agent even though the pane
/// it names is alive, and the session the pane holds instead is the reason
/// given. A closed bead whose agent is still running in another pane has
/// outlived it.
#[test]
fn the_anomaly_rules_follow_the_agent_session_rather_than_the_pane() {
    let (herdr, trackers) = a_claim_on_a_pane_another_agent_holds();

    let emitted = emit(&herdr, &trackers, Filter::LiveAgents);
    let tree = &emitted["trees"][0];

    assert_eq!(node(tree, "dun-7")["agent"], Value::Null);
    assert_eq!(
        emitted["conflicts"],
        json!([its_pane_holds_another_agent_session()])
    );
    assert_eq!(
        node(tree, "dun-7")["anomalies"],
        json!([{"rule": "orphan-claim", "refused": its_pane_holds_another_agent_session()}])
    );
    assert_eq!(node(tree, "dun-7.2")["agent"]["pane"]["id"], "w:p4");
    assert_eq!(
        node(tree, "dun-7.2")["anomalies"],
        json!([{"rule": "stale-pane"}])
    );
    assert_eq!(
        emitted["unattributed"]
            .as_array()
            .expect("unattributed is an array")
            .iter()
            .map(|pane| pane["pane"]["id"].clone())
            .collect::<Vec<_>>(),
        vec![json!("w:p1")]
    );
    assert_eq!(emitted["unattributed"][0]["claim_refused"], true);
}

/// `--beads` says why a bead's claim has no agent, as its node does.
#[test]
fn a_listed_bead_says_which_agent_session_its_pane_holds_instead() {
    let (herdr, trackers) = a_claim_on_a_pane_another_agent_holds();

    let listed = listing_over(&cfg(), &herdr, &trackers);

    let dun_7 = listed_once(&listed, "dunwich", "dun-7");
    assert_eq!(dun_7["agent"], Value::Null);
    assert_eq!(
        dun_7["anomalies"],
        json!([{"rule": "orphan-claim", "refused": its_pane_holds_another_agent_session()}])
    );
}

/// The field is `anomalies`, a list, and a bead carries every rule that
/// fires. `docs/design.md`'s example still shows a single `anomaly`; its
/// prose governs and the model follows the prose.
#[test]
fn a_node_carries_every_anomaly_that_fires_on_it() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);
    let tree = &emitted["trees"][0];

    assert_eq!(
        node(tree, "dun-7.3")["anomalies"],
        json!([{"rule": "stale-claim", "days": 60}]),
        "under dun-7's pane, so only its age is held against it"
    );
    assert_eq!(
        node(tree, "dun-7.2")["anomalies"],
        json!([{"rule": "stale-pane"}])
    );
    assert_eq!(node(tree, "dun-7")["anomalies"], json!([]));

    let unseated = dunwich_with(Fake::holding(beads(
        r#"[{"id":"dun-8","title":"survey the quay","status":"in_progress",
             "updated_at":"2026-07-01T09:00:00Z"}]"#,
    )));
    let emitted = emit(&panes(), &unseated, Filter::All);
    assert_eq!(
        node(&emitted["trees"][0], "dun-8")["anomalies"],
        json!([{"rule": "orphan-claim"}, {"rule": "stale-claim", "days": 60}])
    );
}

#[test]
fn readiness_reaches_the_json_as_bd_reported_it() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);
    let tree = &emitted["trees"][0];

    assert_eq!(node(tree, "dun-7.4")["ready"], true);
    assert_eq!(node(tree, "dun-7.1")["ready"], false);
    assert_eq!(node(tree, "dun-7.1")["blocked_by"], json!(["dun-9"]));
    assert_eq!(node(tree, "dun-7.4")["blocked_by"], json!([]));
}

/// A pane belonging to no bead is reported with the project its directory
/// sits in, so a consumer groups it without resolving the path again, and
/// with what it reported about itself under the names a node's `agent`
/// carries the same things — null where it reported nothing, never absent.
#[test]
fn a_pane_on_no_bead_is_reported_with_its_project() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["unattributed"],
        json!([
            {"pane": {"session": "default", "id": "w:p2"}, "project": "dunwich", "cwd": "/srv/work/dunwich",
             "pane_status": "idle", "display_agent": "dun-7", "title": null, "claim_refused": true},
            {"pane": {"session": "default", "id": "w:p9"}, "project": "dunwich", "cwd": "/srv/work/dunwich",
             "pane_status": "blocked", "display_agent": null, "title": null, "claim_refused": false},
        ])
    );
}

/// A pane nothing claims and a pane whose claim `bdi` read and would not
/// honour are opposites that reach a consumer through this one array, so
/// each entry says which of the two it is. `w:p2` named a bead the bead's
/// own key had already given to another pane; `w:p9` named nothing and was
/// named by nothing.
///
/// The fact rather than the disagreement behind it: which disagreement it
/// was is in `conflicts`, in full, and a consumer re-deriving this from
/// there could come to disagree with the screen about a pane the screen has
/// already spoken for.
#[test]
fn an_unattributed_pane_says_whether_a_claim_on_it_was_refused() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["unattributed"]
            .as_array()
            .expect("unattributed is an array")
            .iter()
            .map(|pane| (pane["pane"]["id"].clone(), pane["claim_refused"].clone()))
            .collect::<Vec<_>>(),
        vec![(json!("w:p2"), json!(true)), (json!("w:p9"), json!(false))]
    );
}

/// A pane under no configured project is a finding about the configuration,
/// so it is its own array rather than an `unattributed` entry with the
/// project left out. The two carry different keys, which a consumer can test
/// for; a missing value would be a judgement they have to make.
#[test]
fn a_pane_under_no_configured_project_is_its_own_array() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["unconfigured"],
        json!([{"pane": {"session": "default", "id": "w:pF"}, "cwd": "/srv/spike", "pane_status": "idle"}])
    );
    assert!(
        emitted["unconfigured"][0].get("project").is_none(),
        "there is no project to name, so there is no key"
    );
    assert!(
        !emitted["unattributed"]
            .as_array()
            .expect("unattributed is an array")
            .iter()
            .any(|pane| pane["pane"]["id"] == "w:pF"),
        "a pane is in one array or the other, never both"
    );
}

/// bdi-2jh. A seat that claims a bead and moves on without clearing its key
/// leaves a claim standing on the pane it is still sitting in, so two beads
/// name one pane and `bdi` awards it to neither. Nothing else in the emitted
/// snapshot then says what that pane is working on — the caption is carried
/// on the agent a pane was awarded, and this one was awarded to nobody — so
/// the disagreement carries it, and a consumer can tell the live claim from
/// the stale one without going back to the tracker.
#[test]
fn a_contested_pane_is_reported_with_its_own_account_of_itself() {
    let contested = TREE.replace(
        r#""started_at":"2026-07-01T09:00:00Z"}"#,
        r#""started_at":"2026-07-01T09:00:00Z","metadata":{"agent_pane":"w:p1"}}"#,
    );
    let emitted = emit(
        &panes(),
        &dunwich_with(dunwich_holding(&contested)),
        Filter::LiveAgents,
    );

    assert!(
        emitted["conflicts"]
            .as_array()
            .expect("conflicts is an array")
            .contains(&json!({
                "conflict": "several-beads-name-one-pane",
                "pane": {"session": "default", "id": "w:p1"},
                "caption": "the dish",
                "beads": [
                    {"project": "dunwich", "id": "dun-7"},
                    {"project": "dunwich", "id": "dun-7.3"},
                ],
            })),
        "{}",
        emitted["conflicts"]
    );
    assert!(
        emitted["unattributed"]
            .as_array()
            .expect("unattributed is an array")
            .contains(&json!({
                "pane": {"session": "default", "id": "w:p1"},
                "project": "dunwich",
                "cwd": "/srv/work/dunwich",
                "pane_status": "working",
                "display_agent": null,
                "title": "the dish",
                "claim_refused": true,
            })),
        "the contested pane says its claim was refused, not that it had none: {}",
        emitted["unattributed"]
    );
}

/// The two directions of the join disagreeing is a finding, not something to
/// resolve by picking a winner.
#[test]
fn a_join_disagreement_is_reported_at_the_top_level() {
    let emitted = emit(&panes(), &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["conflicts"],
        json!([{
            "conflict": "bead-and-pane-disagree",
            "bead": {"project": "dunwich", "id": "dun-7"},
            "named_by_bead": {"session": "default", "id": "w:p1"},
            "named_by_pane": {"session": "default", "id": "w:p2"},
        }])
    );
}

/// Every root but a configured one is read off the answer, so an answer
/// holding no bead is an empty forest and not a tree the tracker failed to
/// draw.
#[test]
fn a_tracker_holding_no_bead_emits_no_tree_and_no_failure() {
    let trackers = dunwich_with(dunwich_holding("[]"));

    let emitted = emit(&panes(), &trackers, Filter::LiveAgents);

    assert_eq!(emitted["trees"], json!([]));
    assert_eq!(emitted["failed_projects"], json!([]));
    assert_eq!(emitted["hidden_trees"], json!([]));
}

/// One read draws a project's whole forest, so its failure is the project's
/// and not any one root's — named, with its reason, rather than a screen of
/// empty trees.
#[test]
fn a_tracker_that_stops_answering_is_named_in_the_json_as_the_project_it_is() {
    let trackers =
        dunwich_with(dunwich_tracker().failing(Asked::All, refused(FailureKind::Unavailable)));

    let emitted = emit(&panes(), &trackers, Filter::LiveAgents);

    assert_eq!(emitted["trees"], json!([]));
    assert_eq!(
        emitted["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "unavailable"}}])
    );
    assert_eq!(emitted["hidden_trees"], json!([]), "never filtered away");
}

#[test]
fn a_project_whose_tracker_refuses_the_credential_is_named_in_the_json() {
    let emitted = emit(&panes(), &dunwich_refusing(), Filter::LiveAgents);

    assert_eq!(emitted["trees"], json!([]));
    assert_eq!(
        emitted["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "auth"}}])
    );
}

/// A credential command that would not run is the project's own failure, and
/// says nothing about a tracker nobody spoke to.
#[test]
fn a_project_whose_credential_command_will_not_run_is_named_in_the_json() {
    let trackers = Fakes::default().without_the_credential_it_asked_for("dunwich");

    let emitted = emit(&panes(), &trackers, Filter::LiveAgents);

    assert_eq!(emitted["trees"], json!([]));
    assert_eq!(
        emitted["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "no-credential"}}])
    );
}

/// An environment `bdi` could not enter is the project's own failure in the
/// same way.
#[test]
fn a_project_bdi_could_not_enter_is_named_in_the_json() {
    let trackers = Fakes::default().without_the_environment_it_asked_for("dunwich");

    let emitted = emit(&panes(), &trackers, Filter::LiveAgents);

    assert_eq!(emitted["trees"], json!([]));
    assert_eq!(
        emitted["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "no-environment"}}])
    );
}

/// The one reason that says more than itself says it under the same key,
/// alongside the reason rather than instead of it. A consumer reads every
/// failure the same way and finds the extra where there is any.
///
/// The read is what sends a reader back to the command that broke, and the
/// cause is where in that command's answer it broke. Neither is bd's account
/// of anything: `a_trackers_own_words_never_reach_the_json` holds that, and
/// this run never reached a failing exit for bd to have written one.
#[test]
fn a_tracker_whose_answer_would_not_parse_says_which_read_and_where_in_it() {
    let would_not_parse = RunFailure::parse(
        "bd",
        "invalid type: null, expected a string at line 1 column 29",
    )
    .reading("list");
    let trackers = dunwich_with(dunwich_tracker().failing(Asked::All, would_not_parse));

    let emitted = emit(&panes(), &trackers, Filter::LiveAgents);

    assert_eq!(
        emitted["failed_projects"],
        json!([{
            "project": "dunwich",
            "tracker": {
                "reason": "parse",
                "read": "list",
                "cause": "invalid type: null, expected a string at line 1 column 29",
            },
        }])
    );
}

/// A bd that does not know a flag `bdi` uses is a bd to replace, which a
/// consumer cannot tell from an outage unless the reason says so.
#[test]
fn a_project_whose_bd_does_not_know_a_flag_is_named_in_the_json_as_such() {
    let trackers =
        dunwich_with(dunwich_tracker().failing(Asked::All, refused(FailureKind::UnknownFlag)));

    let emitted = emit(&panes(), &trackers, Filter::LiveAgents);

    assert_eq!(
        emitted["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "unknown-flag"}}])
    );
}

/// The two ways bd never ran carry their own reasons, because they want
/// different things of the reader: one is a bd to install, the other a bd or
/// a project directory to repair.
#[test]
fn a_bd_that_is_not_installed_and_one_that_will_not_start_carry_different_reasons() {
    let missing =
        dunwich_with(dunwich_tracker().failing(Asked::All, refused(FailureKind::NotInstalled)));
    let broken =
        dunwich_with(dunwich_tracker().failing(Asked::All, refused(FailureKind::Unstartable)));

    assert_eq!(
        emit(&panes(), &missing, Filter::LiveAgents)["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "not-installed"}}])
    );
    assert_eq!(
        emit(&panes(), &broken, Filter::LiveAgents)["failed_projects"],
        json!([{"project": "dunwich", "tracker": {"reason": "unstartable"}}])
    );
}

/// A configured project whose tracker refused is still a configured project.
/// Its panes have nowhere to be attributed, which is not the same as `bdi`
/// never having been told the project exists — and telling those two apart is
/// the whole of the split.
#[test]
fn a_pane_in_a_refused_project_is_unattributed_rather_than_unconfigured() {
    let emitted = emit(&panes(), &dunwich_refusing(), Filter::LiveAgents);

    let unattributed = emitted["unattributed"]
        .as_array()
        .expect("unattributed is an array");
    assert!(
        unattributed
            .iter()
            .all(|pane| pane["project"] == "dunwich" && pane["cwd"] == "/srv/work/dunwich"),
        "{unattributed:#?}"
    );
    assert_eq!(
        emitted["unconfigured"],
        json!([{"pane": {"session": "default", "id": "w:pF"}, "cwd": "/srv/spike", "pane_status": "idle"}]),
        "only the pane outside every configured project"
    );
}

/// The one project's trackers, with dunwich's refusing its credential the
/// way bd does: naming the database and the SQL user it turned away.
fn dunwich_refusing() -> Fakes {
    dunwich_with(dunwich_tracker().failing(Asked::All, refused(FailureKind::Auth)))
}

/// A tracker names the database and the SQL user when it refuses a
/// credential.
#[test]
fn a_trackers_own_words_never_reach_the_json() {
    let emitted = emit(&panes(), &dunwich_refusing(), Filter::All).to_string();

    for leak in ["Access denied", "db.example.invalid", "3306", "'dunwich'"] {
        assert!(!emitted.contains(leak), "{leak:?} survived into {emitted}");
    }
}

/// A machine with no herdr installed. `NotInstalled` is the one failure that
/// means nothing was there to run, so the contract says the provider is
/// absent rather than that something the reader had has broken.
#[test]
fn with_no_provider_installed_the_json_says_absent_and_still_carries_every_tree() {
    let nothing = Canned::default().herdr_failing(FailureKind::NotInstalled);

    let emitted = emit(&nothing, &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["agents"],
        json!({"provider": "herdr", "state": "absent", "sessions": []})
    );
    assert_eq!(emitted["trees"][0]["root"], "dun-7");
    assert_eq!(emitted["trees"][0]["counts"]["live_agents"], 0);
    assert_eq!(emitted["unattributed"], json!([]));
    assert_eq!(emitted["conflicts"], json!([]));
}

/// The same forest, and the other reason for it: herdr is installed and would
/// not answer. Every tree still draws, and a consumer can tell the two apart
/// because only this one is a finding.
#[test]
fn a_provider_that_will_not_answer_is_told_apart_from_one_that_is_not_there() {
    let no_session = Canned::default().herdr_failing(FailureKind::Unavailable);

    let emitted = emit(&no_session, &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["agents"],
        json!({"provider": "herdr", "state": "not-answering", "sessions": []})
    );
    assert_eq!(emitted["trees"][0]["root"], "dun-7");
    assert_eq!(emitted["trees"][0]["counts"]["live_agents"], 0);
}

/// The third way, and the one that used to be read as the first: herdr is
/// installed and the run could not be started. A consumer sees the finding,
/// not the absence a machine with no herdr at all reports.
#[test]
fn a_provider_that_is_there_and_will_not_start_is_not_reported_as_absent() {
    let broken = Canned::default().herdr_failing(FailureKind::InstalledUnstartable);

    let emitted = emit(&broken, &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["agents"],
        json!({"provider": "herdr", "state": "not-answering", "sessions": []})
    );
    assert_eq!(emitted["trees"][0]["root"], "dun-7");
}

/// A filtered tree is reported, never dropped.
#[test]
fn a_tree_with_no_live_agent_is_reported_and_the_flag_shows_it() {
    let nobody = Canned::default().herdr_holding(r#"{"result":{"agents":[]}}"#);
    let trackers = dunwich_with(Fake::holding(beads(UNSTAFFED_TREE)).ready(["dun-7.4"]));

    let filtered = emit(&nobody, &trackers, Filter::LiveAgents);
    assert_eq!(filtered["trees"], json!([]));
    assert_eq!(
        filtered["hidden_trees"],
        json!([{"project": "dunwich", "root": "dun-7",
                "title": "lift the ground station", "reason": "no-live-agent"}])
    );

    let unfiltered = emit(&nobody, &trackers, Filter::All);
    assert_eq!(unfiltered["filter"], "all");
    assert_eq!(unfiltered["trees"][0]["root"], "dun-7");
    assert_eq!(unfiltered["hidden_trees"], json!([]));
}

/// A second tracker's own `dun-7`: the same bare id, a different bead, a
/// different project. Prefixes are per-tracker and uncoordinated, so this is
/// the case `(project, id)` exists for. Invented rather than captured — no
/// other project's tracker was read to write it.
const HARBOUR_TREE: &str = r#"[
  {"id":"dun-7","title":"re-dredge the north channel","status":"in_progress",
   "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
   "started_at":"2026-08-25T09:00:00Z","metadata":{"agent_pane":"w:p5"}},
  {"id":"dun-7.1","title":"hire the dredger","status":"in_progress","parent":"dun-7",
   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
   "priority":2,"issue_type":"task",
   "updated_at":"2026-08-29T11:00:00Z","started_at":"2026-08-29T11:00:00Z"}
]"#;

/// One live pane in each project's directory.
const PANES_ACROSS: &str = r#"{"id":"cli:agent:list","result":{"agents":[
  {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"working","title":"the dish"},
  {"pane_id":"w:p5","cwd":"/srv/work/harbour","agent_status":"working","title":"the channel"}
]}}"#;

const TWO_PROJECTS: &str = r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"

[[projects]]
name = "harbour"
path = "/srv/work/harbour"

[[badges]]
key = "metadata.blocked_on"
match = "human"
render = "⏸ waiting"

[anomalies]
stale_claim_days = 7
"#;

fn two_projects() -> Config {
    Config::from_toml(TWO_PROJECTS).expect("the config parses")
}

/// Dunwich's tracker beside harbour's. Every answer harbour gives contradicts
/// dunwich's, so a tree drawn from the wrong tracker fails the case rather
/// than passing on a coincidence.
fn across_two_projects() -> Fakes {
    across_two_projects_with(Fake::holding(beads(HARBOUR_TREE)))
}

/// The same, with harbour's tracker staged as `harbour`.
fn across_two_projects_with(harbour: Fake) -> Fakes {
    Fakes::default()
        .with("dunwich", dunwich_tracker())
        .with("harbour", harbour)
}

/// The herdr session with one live pane in each project's directory.
fn panes_across() -> Canned {
    Canned::default().herdr_holding(PANES_ACROSS)
}

fn emit_over(cfg: &Config, runner: &Canned, trackers: &dyn Trackers, filter: Filter) -> Value {
    let snapshot = beady_eye::app::run(cfg, &Herdr::new(runner), trackers, filter, now());
    serde_json::to_value(&snapshot).expect("the snapshot serialises")
}

/// The two `dun-7.1`s are different beads: each carries its own tracker's
/// title, its own tracker's readiness, and the agent in its own project.
///
/// Both roots are called `dun-7`, so the project each tree was read from is
/// the only thing that tells the two trees apart.
#[test]
fn a_bare_id_in_two_trackers_names_two_beads() {
    let emitted = emit_over(
        &two_projects(),
        &panes_across(),
        &across_two_projects(),
        Filter::LiveAgents,
    );
    let trees = emitted["trees"].as_array().expect("trees is an array");
    assert_eq!(trees.len(), 2);
    let dunwich = &trees[0];
    let harbour = &trees[1];

    assert_eq!(dunwich["project"], "dunwich");
    assert_eq!(dunwich["root"], "dun-7");
    assert_eq!(dunwich["title"], "lift the ground station");

    assert_eq!(harbour["project"], "harbour");
    assert_eq!(harbour["root"], "dun-7");
    assert_eq!(harbour["title"], "re-dredge the north channel");

    assert_eq!(node(dunwich, "dun-7.1")["title"], "re-point the dish");
    assert_eq!(node(harbour, "dun-7.1")["title"], "hire the dredger");

    assert_eq!(node(dunwich, "dun-7.1")["blocked_by"], json!(["dun-9"]));
    assert_eq!(node(harbour, "dun-7.1")["blocked_by"], json!([]));

    assert_eq!(node(dunwich, "dun-7")["agent"]["pane"]["id"], "w:p1");
    assert_eq!(node(harbour, "dun-7")["agent"]["pane"]["id"], "w:p5");
    assert_eq!(emitted["conflicts"], json!([]));
}

/// Degrade, never disappear, at project granularity: harbour's tracker
/// refusing the credential costs harbour's trees and nothing else.
#[test]
fn one_projects_tracker_failing_leaves_the_others_trees_standing() {
    let trackers = across_two_projects_with(
        Fake::holding(beads(HARBOUR_TREE)).failing(Asked::All, refused(FailureKind::Auth)),
    );

    let emitted = emit_over(
        &two_projects(),
        &panes_across(),
        &trackers,
        Filter::LiveAgents,
    );

    assert_eq!(
        emitted["failed_projects"],
        json!([{"project": "harbour", "tracker": {"reason": "auth"}}])
    );

    let trees = emitted["trees"].as_array().expect("trees is an array");
    assert_eq!(trees.len(), 1);
    assert_eq!(trees[0]["project"], "dunwich");
    assert_eq!(node(&trees[0], "dun-7.1")["title"], "re-point the dish");
    assert_eq!(node(&trees[0], "dun-7")["agent"]["pane"]["id"], "w:p1");

    assert_eq!(
        emitted["unattributed"],
        json!([{"pane": {"session": "default", "id": "w:p5"}, "project": "harbour", "cwd": "/srv/work/harbour",
                "pane_status": "working", "display_agent": null,
                "title": "the channel", "claim_refused": false}]),
        "the pane in the failed project is still reported"
    );
}

/// bdi-9vm. Run from a git worktree, `bdi` has no config file to read and
/// synthesises one whose project path is the worktree, while every live pane
/// is in the checkout the worktree was cut from. Not one pane is under the
/// configured path, so nothing joins — and a claimed bead saying only that it
/// has no pane sends the reader looking for a dead agent that is sitting
/// right there.
#[test]
fn a_claim_whose_pane_is_under_no_configured_path_says_that_on_the_bead() {
    let elsewhere = Config::from_toml(&CONFIG.replace("/srv/work/dunwich", "/srv/wt/dunwich"))
        .expect("the config parses");

    let emitted = emit_over(&elsewhere, &panes(), &dunwich(), Filter::All);

    let tree = &emitted["trees"][0];
    assert_eq!(node(tree, "dun-7")["agent"], json!(null));
    assert_eq!(
        node(tree, "dun-7")["anomalies"],
        json!([{
            "rule": "orphan-claim",
            "refused": {
                "conflict": "pane-in-another-project",
                "bead": {"project": "dunwich", "id": "dun-7"},
                "pane": {"session": "default", "id": "w:p1"},
                "pane_project": null,
            },
        }]),
        "the bead named a live pane, so the reason it has none is the refusal"
    );
    assert_eq!(
        node(tree, "dun-7.3")["anomalies"][0],
        json!({"rule": "orphan-claim"}),
        "a claim that named no pane has no refusal to carry"
    );
}

/// A pane in `kadath`, the same session's name on a box running the default
/// beside it, and `standing-agents` running and not answering.
const PANES_IN_KADATH: &str = r#"{"id":"cli:agent:list","result":{"agents":[
  {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"working","title":"the dish"}
]}}"#;

/// A box running three sessions: the default holds nothing, `kadath` holds
/// the seat the bead names, and `standing-agents` will not answer.
fn three_sessions() -> Canned {
    Canned::default()
        .answering("herdr --session default agent list", NO_PANES)
        .herdr_running(&[("kadath", Some(PANES_IN_KADATH)), ("standing-agents", None)])
}

const NO_PANES: &str = r#"{"result":{"agents":[]}}"#;

/// Every session the provider runs is in the JSON with how it answered, so a
/// consumer can tell a seat that is not there from a session it could not
/// see into — and the seats of the sessions that answered are drawn, keyed
/// on their session.
#[test]
fn a_session_that_will_not_answer_is_named_and_the_others_seats_are_still_drawn() {
    let emitted = emit(&three_sessions(), &dunwich(), Filter::LiveAgents);

    assert_eq!(
        emitted["agents"],
        json!({"provider": "herdr", "state": "answering",
               "sessions": [{"name": "default", "state": "answering"},
                            {"name": "kadath", "state": "answering"},
                            {"name": "standing-agents", "state": "not-answering"}]})
    );
    assert_eq!(
        node(&emitted["trees"][0], "dun-7")["agent"]["pane"],
        json!({"session": "kadath", "id": "w:p1"}),
        "the bead's key names the pane by id, and the one session holding it is its"
    );
}

/// One project's tracker holding a single claim, whose seat sits in a
/// session that will not answer. Nothing live carries `w:p7`, so the claim
/// resolves to no agent — which is what makes it an orphan claim rather than
/// a seat.
const A_CLAIM_IN_A_SILENT_SESSION: &str = r#"[
  {"id":"dun-7","title":"lift the ground station","status":"in_progress",
   "priority":1,"issue_type":"epic","updated_at":"2026-08-29T09:00:00Z",
   "started_at":"2026-08-29T09:00:00Z","metadata":{"agent_pane":"w:p7"}}
]"#;

/// A one-shot builds one collection, so it has no previous one to remember a
/// wedged session's panes by, and it reports an orphan claim a screen on its
/// second collection would suppress. What makes that answerable rather than
/// merely wrong is that the same document says the pane listing was
/// incomplete: `agents.sessions` names the session that did not answer, so a
/// consumer can discount every orphan claim in the snapshot without going
/// back to the provider.
///
/// The two halves are asserted together, because either alone is what the
/// contract already had and the pair is what the consumer needs.
#[test]
fn an_orphan_claim_arrives_beside_the_session_that_could_not_be_read() {
    let emitted = emit(
        &three_sessions(),
        &dunwich_with(dunwich_holding(A_CLAIM_IN_A_SILENT_SESSION)),
        Filter::All,
    );

    assert_eq!(
        node(&emitted["trees"][0], "dun-7")["anomalies"],
        json!([{"rule": "orphan-claim"}]),
        "the claim was not reported as an orphan: {emitted:#}"
    );
    let unanswered: Vec<&Value> = emitted["agents"]["sessions"]
        .as_array()
        .expect("sessions is an array")
        .iter()
        .filter(|session| session["state"] == "not-answering")
        .map(|session| &session["name"])
        .collect();
    assert_eq!(
        unanswered,
        [&json!("standing-agents")],
        "nothing in the snapshot says the pane listing was short of a session: {emitted:#}"
    );
}

/// The other side of the same discrimination: every session answered, so the
/// pane listing is whole and an orphan claim in this snapshot rests on it. A
/// consumer that could not tell this run from the one above would have to
/// treat every orphan claim as unsound.
#[test]
fn an_orphan_claim_from_a_whole_pane_listing_says_every_session_answered() {
    let emitted = emit(
        &every_session_answering(),
        &dunwich_with(dunwich_holding(A_CLAIM_IN_A_SILENT_SESSION)),
        Filter::All,
    );

    assert_eq!(
        node(&emitted["trees"][0], "dun-7")["anomalies"],
        json!([{"rule": "orphan-claim"}])
    );
    assert_eq!(
        emitted["agents"],
        json!({"provider": "herdr", "state": "answering",
               "sessions": [{"name": "default", "state": "answering"},
                            {"name": "kadath", "state": "answering"}]}),
        "a run every session answered for was not published as whole: {emitted:#}"
    );
}

/// The same box as `three_sessions`, with the session that would not answer
/// gone: every session the provider names answers, so the panes are every
/// pane there is.
fn every_session_answering() -> Canned {
    Canned::default()
        .answering("herdr --session default agent list", NO_PANES)
        .herdr_running(&[("kadath", Some(PANES_IN_KADATH))])
}

/// A bead's key names a pane id alone, and two sessions each hold one. The
/// bead gets neither, the disagreement names the sessions, and both panes are
/// still in the JSON, each under its own session.
#[test]
fn a_pane_id_two_sessions_hold_is_a_conflict_naming_the_sessions() {
    let held_twice = Canned::default()
        .answering("herdr --session default agent list", PANES_IN_KADATH)
        .herdr_running(&[("kadath", Some(PANES_IN_KADATH))]);

    let emitted = emit(&held_twice, &dunwich(), Filter::LiveAgents);

    let tree = &emitted["trees"][0];
    assert_eq!(node(tree, "dun-7")["agent"], json!(null));
    assert_eq!(
        emitted["conflicts"],
        json!([{
            "conflict": "pane-id-in-several-sessions",
            "bead": {"project": "dunwich", "id": "dun-7"},
            "pane_id": "w:p1",
            "sessions": ["default", "kadath"],
        }])
    );
    assert_eq!(
        node(tree, "dun-7")["anomalies"][0]["refused"]["conflict"],
        "pane-id-in-several-sessions"
    );
    let loose: Vec<&Value> = emitted["unattributed"]
        .as_array()
        .expect("unattributed is an array")
        .iter()
        .map(|pane| &pane["pane"])
        .collect();
    assert_eq!(
        loose,
        [
            &json!({"session": "default", "id": "w:p1"}),
            &json!({"session": "kadath", "id": "w:p1"}),
        ]
    );
}

/// Dunwich's side of a dependency another project holds on it: the bead
/// arkham's captured row waits on, with a pane on it and a task under it.
const WAITED_ON: &str = r#"[
  {"id":"dun-2e7","title":"calibrate the receiver","status":"in_progress",
   "priority":1,"issue_type":"epic","metadata":{"agent_pane":"w:p1"}},
  {"id":"dun-2e7.1","title":"swap the feed horn","status":"open","parent":"dun-2e7",
   "dependencies":[{"depends_on_id":"dun-2e7","type":"parent-child"}],
   "priority":2,"issue_type":"task","metadata":{"blocked_on":"human"}}
]"#;

/// Each project draws a waiting bead in its own words, so a badge drawn from
/// the wrong project's config names the wrong project.
const ARKHAM_AND_DUNWICH: &str = r#"
[[projects]]
name = "arkham"
path = "/srv/work/arkham"

[[projects.badges]]
key    = "metadata.blocked_on"
match  = "human"
render = "⏸ ask the archivist"

[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"

[[projects.badges]]
key    = "metadata.blocked_on"
match  = "human"
render = "⏸ ask the ground station"
"#;

/// Arkham's tracker as bd 1.3.0 wrote it — one bead, waiting on `dun-2e7` —
/// beside the dunwich tracker that holds that bead.
fn arkham_waiting_on_dunwich() -> Fakes {
    Fakes::default()
        .with(
            "arkham",
            Fake::holding(beads(include_str!(
                "../fixtures/bd_1.3.0_a_dependency_on_another_project.json"
            ))),
        )
        .with(
            "dunwich",
            Fake::holding(beads(WAITED_ON)).ready(["dun-2e7.1"]),
        )
}

/// A bead waiting on another project's bead holds it beneath itself, with its
/// subtree, as it would a bead of its own project. Each of those beads is
/// still the other project's: its id, its readiness, its badges and its agent
/// are the ones it has there.
#[test]
fn a_bead_waiting_on_another_projects_bead_draws_it_beneath_itself() {
    let cfg = Config::from_toml(ARKHAM_AND_DUNWICH).expect("the config parses");
    let emitted = emit_over(&cfg, &panes(), &arkham_waiting_on_dunwich(), Filter::All);

    let trees = emitted["trees"].as_array().expect("trees is an array");
    let arkham = trees
        .iter()
        .find(|tree| tree["project"] == "arkham")
        .expect("arkham draws a tree");
    assert_eq!(arkham["root"], "ark-43o");

    let drawn: Vec<(&str, &str, u64)> = arkham["nodes"]
        .as_array()
        .expect("nodes is an array")
        .iter()
        .map(|node| {
            (
                node["project"].as_str().expect("a project"),
                node["id"].as_str().expect("an id"),
                node["depth"].as_u64().expect("a depth"),
            )
        })
        .collect();
    assert_eq!(
        drawn,
        vec![
            ("arkham", "ark-43o", 0),
            ("dunwich", "dun-2e7", 1),
            ("dunwich", "dun-2e7.1", 2),
        ]
    );
    assert_eq!(node(arkham, "dun-2e7")["edge"], "blocks");
    assert_eq!(
        arkham["beads_with_orphaned_dependencies"],
        json!([]),
        "the bead it waits on is held"
    );
    assert_eq!(
        node(arkham, "ark-43o")["orphaned_dependencies"],
        json!([]),
        "a bead with nothing missing beneath it says so, rather than leaving the key out"
    );

    assert_eq!(node(arkham, "dun-2e7")["agent"]["pane"]["id"], "w:p1");
    assert_eq!(node(arkham, "dun-2e7.1")["ready"], true);
    assert_eq!(
        node(arkham, "dun-2e7.1")["badges"][0]["text"],
        "⏸ ask the ground station"
    );

    assert!(
        trees
            .iter()
            .any(|tree| tree["project"] == "dunwich" && tree["root"] == "dun-2e7"),
        "dunwich still draws its own work"
    );
}

/// Arkham's tracker as bd 1.3.0 wrote it, waiting on `dun-2e7`, beside
/// `dunwich` staged as given.
fn arkham_beside(dunwich: Fake) -> Fakes {
    Fakes::default()
        .with(
            "arkham",
            Fake::holding(beads(include_str!(
                "../fixtures/bd_1.3.0_a_dependency_on_another_project.json"
            ))),
        )
        .with("dunwich", dunwich)
}

/// The orphaned dependencies `ark-43o` is drawn waiting on.
fn orphaned_under_the_beacon(cfg: &Config, trackers: &Fakes) -> Value {
    let emitted = emit_over(cfg, &panes(), trackers, Filter::All);
    let arkham = emitted["trees"]
        .as_array()
        .expect("trees is an array")
        .iter()
        .find(|tree| tree["project"] == "arkham")
        .expect("arkham draws a tree")
        .clone();
    assert_eq!(
        arkham["beads_with_orphaned_dependencies"],
        json!(["ark-43o"]),
        "the tree still reports the bead waiting on what it cannot draw"
    );
    node(&arkham, "ark-43o")["orphaned_dependencies"].clone()
}

/// Dunwich answered, and its beads carry the prefix `dun-2e7` does, so the
/// bead is one dunwich's tracker does not hold.
#[test]
fn a_bead_waiting_on_one_the_other_tracker_does_not_hold_says_so_at_the_edge() {
    let cfg = Config::from_toml(ARKHAM_AND_DUNWICH).expect("the config parses");
    let dunwich = Fake::holding(beads(
        r#"[{"id":"dun-7","title":"lift the ground station","status":"open"}]"#,
    ));

    assert_eq!(
        orphaned_under_the_beacon(&cfg, &arkham_beside(dunwich)),
        json!([{"id": "dun-2e7", "reason": "not-held", "projects": ["dunwich"]}])
    );
}

/// Dunwich's config states the prefix `dun-2e7` carries, so the bead is
/// dunwich's although the run read neither dunwich nor innsmouth.
#[test]
fn a_bead_waiting_on_one_whose_prefix_an_unread_project_states_names_that_project_alone() {
    let cfg = Config::from_toml(
        r#"
[[projects]]
name = "arkham"
path = "/srv/work/arkham"

[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
prefix = "dun"

[[projects]]
name = "innsmouth"
path = "/srv/work/innsmouth"
"#,
    )
    .expect("the config parses")
    .scoped_to(&["arkham".to_string()])
    .expect("arkham is configured");

    assert_eq!(
        orphaned_under_the_beacon(&cfg, &arkham_waiting_on_dunwich()),
        json!([{"id": "dun-2e7", "reason": "held-by-unread", "project": "dunwich"}])
    );
}

/// Arkham is the only project configured, and it answered, so the bead is
/// in a project `bdi` was never told about.
#[test]
fn a_bead_waiting_on_one_in_a_project_not_configured_says_so_at_the_edge() {
    let cfg = Config::from_toml(
        r#"
[[projects]]
name = "arkham"
path = "/srv/work/arkham"
"#,
    )
    .expect("the config parses");

    assert_eq!(
        orphaned_under_the_beacon(&cfg, &arkham_waiting_on_dunwich()),
        json!([{"id": "dun-2e7", "reason": "unconfigured"}])
    );
}

/// Arkham's tracker as bd 1.3.0 wrote it, answering as bd 1.3.0 does: the
/// bead is ready, because bd reads no edge to another project's bead.
fn arkham_calling_the_beacon_ready_beside(dunwich: Fake) -> Fakes {
    Fakes::default()
        .with(
            "arkham",
            Fake::holding(beads(include_str!(
                "../fixtures/bd_1.3.0_a_dependency_on_another_project.json"
            )))
            .ready(["ark-43o"]),
        )
        .with("dunwich", dunwich)
}

/// `ark-43o` as the arkham tree draws it.
fn the_beacon(trackers: &Fakes) -> Value {
    the_beacon_under(
        &Config::from_toml(ARKHAM_AND_DUNWICH).expect("the config parses"),
        trackers,
    )
}

/// `ark-43o` as the arkham tree draws it, in a run `cfg` configures.
fn the_beacon_under(cfg: &Config, trackers: &Fakes) -> Value {
    let emitted = emit_over(cfg, &panes(), trackers, Filter::All);
    let arkham = emitted["trees"]
        .as_array()
        .expect("trees is an array")
        .iter()
        .find(|tree| tree["project"] == "arkham")
        .expect("arkham draws a tree")
        .clone();
    node(&arkham, "ark-43o").clone()
}

/// bd calls `ark-43o` ready because it reads no edge to another project's
/// bead. `bdi` reads both trackers, and dunwich's bead is still in progress.
#[test]
fn a_bead_waiting_on_another_projects_open_bead_is_blocked_by_it_though_bd_calls_it_ready() {
    let beacon = the_beacon(&arkham_calling_the_beacon_ready_beside(Fake::holding(
        beads(WAITED_ON),
    )));

    assert_eq!(beacon["ready"], false);
    assert_eq!(beacon["blocked_by"], json!(["dun-2e7"]));
}

/// Once dunwich's bead closes, nothing bd cannot see holds the bead up, and
/// its readiness is bd's again.
#[test]
fn a_bead_whose_blocker_in_another_project_has_closed_is_as_ready_as_bd_says() {
    let closed = r#"[{"id":"dun-2e7","title":"calibrate the receiver","status":"closed",
                      "closed_at":"2026-09-24T12:00:00Z"}]"#;
    let beacon = the_beacon(&arkham_calling_the_beacon_ready_beside(Fake::holding(
        beads(closed),
    )));

    assert_eq!(beacon["ready"], true);
    assert_eq!(beacon["blocked_by"], json!([]));
}

/// bd holds a pinned bead as blocking nothing, and `bdi` departs from bd only
/// by the edges bd does not read.
#[test]
fn a_bead_whose_blocker_in_another_project_is_pinned_is_as_ready_as_bd_says() {
    let pinned = r#"[{"id":"dun-2e7","title":"calibrate the receiver","status":"pinned"}]"#;
    let beacon = the_beacon(&arkham_calling_the_beacon_ready_beside(Fake::holding(
        beads(pinned),
    )));

    assert_eq!(beacon["ready"], true);
    assert_eq!(beacon["blocked_by"], json!([]));
}

/// Dunwich's tracker refused its credential, so its bead may be the blocker
/// and may be open. A bead whose blocker nothing could check is not ready,
/// and the blocker is reported as not read rather than as open.
///
/// Nothing says which prefix dunwich's beads carry, so the edge names
/// dunwich as the project the bead may be in.
#[test]
fn a_bead_waiting_on_one_in_a_tracker_that_could_not_be_read_is_not_ready_and_not_blocked_by_it() {
    let cfg = Config::from_toml(ARKHAM_AND_DUNWICH).expect("the config parses");
    let dunwich = Fake::holding(beads(WAITED_ON)).failing(Asked::All, refused(FailureKind::Auth));
    let trackers = arkham_calling_the_beacon_ready_beside(dunwich);
    let beacon = the_beacon_under(&cfg, &trackers);

    assert_eq!(beacon["ready"], false);
    assert_eq!(beacon["blocked_by"], json!([]));
    assert_eq!(
        orphaned_under_the_beacon(&cfg, &trackers),
        json!([{"id": "dun-2e7", "reason": "not-read", "projects": ["dunwich"]}])
    );
}

/// A project the run left out is not read either, so the same holds. It is
/// still configured, so the edge names it.
#[test]
fn a_bead_waiting_on_one_in_a_project_the_run_left_out_is_not_ready_and_not_blocked_by_it() {
    let cfg = Config::from_toml(ARKHAM_AND_DUNWICH)
        .expect("the config parses")
        .scoped_to(&["arkham".to_string()])
        .expect("arkham is configured");
    let trackers = arkham_calling_the_beacon_ready_beside(Fake::holding(beads(WAITED_ON)));
    let beacon = the_beacon_under(&cfg, &trackers);

    assert_eq!(beacon["ready"], false);
    assert_eq!(beacon["blocked_by"], json!([]));
    assert_eq!(
        orphaned_under_the_beacon(&cfg, &trackers),
        json!([{"id": "dun-2e7", "reason": "not-read", "projects": ["dunwich"]}])
    );
}

/// Dunwich answered and holds no `dun-2e7`. bd holds a dependency on a bead
/// that does not exist as blocking nothing, and so does `bdi`.
#[test]
fn a_bead_waiting_on_one_the_other_tracker_does_not_hold_is_as_ready_as_bd_says() {
    let dunwich = Fake::holding(beads(
        r#"[{"id":"dun-7","title":"lift the ground station","status":"open"}]"#,
    ));
    let beacon = the_beacon(&arkham_calling_the_beacon_ready_beside(dunwich));

    assert_eq!(beacon["ready"], true);
    assert_eq!(beacon["blocked_by"], json!([]));
}

/// Every configured project answered and none carries the prefix, so no
/// read `bdi` could make would find the blocker.
#[test]
fn a_bead_waiting_on_one_in_a_project_not_configured_is_as_ready_as_bd_says() {
    let cfg = Config::from_toml(
        r#"
[[projects]]
name = "arkham"
path = "/srv/work/arkham"
"#,
    )
    .expect("the config parses");
    let beacon = the_beacon_under(
        &cfg,
        &arkham_calling_the_beacon_ready_beside(Fake::holding(beads(WAITED_ON))),
    );

    assert_eq!(beacon["ready"], true);
    assert_eq!(beacon["blocked_by"], json!([]));
}

/// Arkham and dunwich, and innsmouth, whose tracker also holds a `dun-2e7`.
const ARKHAM_DUNWICH_AND_INNSMOUTH: &str = r#"
[[projects]]
name = "arkham"
path = "/srv/work/arkham"

[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"

[[projects]]
name = "innsmouth"
path = "/srv/work/innsmouth"
"#;

/// `ark-43o` where dunwich and innsmouth each hold a `dun-2e7`, dunwich's in
/// `dunwich_status` and innsmouth's closed.
fn the_beacon_where_two_hold_its_blocker(dunwich_status: &str) -> Value {
    let dunwich = format!(
        r#"[{{"id":"dun-2e7","title":"calibrate the receiver","status":"{dunwich_status}"}}]"#
    );
    let innsmouth = r#"[{"id":"dun-2e7","title":"dredge the reef","status":"closed",
                         "closed_at":"2026-09-24T12:00:00Z"}]"#;
    the_beacon_under(
        &Config::from_toml(ARKHAM_DUNWICH_AND_INNSMOUTH).expect("the config parses"),
        &arkham_calling_the_beacon_ready_beside(Fake::holding(beads(&dunwich)))
            .with("innsmouth", Fake::holding(beads(innsmouth))),
    )
}

/// Nothing in the row says which of two holders is the blocker, and one of
/// them is still open, so the bead may be waiting on it.
#[test]
fn a_bead_waiting_on_an_id_two_trackers_hold_is_blocked_by_it_while_either_is_open() {
    let beacon = the_beacon_where_two_hold_its_blocker("in_progress");

    assert_eq!(beacon["ready"], false);
    assert_eq!(beacon["blocked_by"], json!(["dun-2e7"]));
}

/// Whichever of two holders is the blocker, it is finished.
#[test]
fn a_bead_waiting_on_an_id_two_trackers_hold_is_as_ready_as_bd_says_once_both_are_finished() {
    let beacon = the_beacon_where_two_hold_its_blocker("pinned");

    assert_eq!(beacon["ready"], true);
    assert_eq!(beacon["blocked_by"], json!([]));
}

/// The listing of the collection a run over `cfg` makes of `trackers`, under
/// the default filter, which hides every tree with no live agent.
fn listing_over(cfg: &Config, runner: &Canned, trackers: &dyn Trackers) -> Value {
    let snapshot = beady_eye::app::run(
        cfg,
        &Herdr::new(runner),
        trackers,
        Filter::LiveAgents,
        now(),
    );
    serde_json::to_value(Listing::of(&snapshot, &Only::default(), false))
        .expect("the listing serialises")
}

/// The one project's listing.
fn listing(trackers: &dyn Trackers) -> Value {
    listing_over(&cfg(), &panes(), trackers)
}

/// Every entry the listing holds for `project`'s `id`.
fn every_entry_for<'a>(listing: &'a Value, project: &str, id: &str) -> Vec<&'a Value> {
    listing["beads"]
        .as_array()
        .expect("beads is an array")
        .iter()
        .filter(|bead| bead["project"] == project && bead["id"] == id)
        .collect()
}

/// The one entry the listing holds for `project`'s `id`.
fn listed_once<'a>(listing: &'a Value, project: &str, id: &str) -> &'a Value {
    match every_entry_for(listing, project, id).as_slice() {
        [bead] => bead,
        several => panic!("{project}:{id} is listed {} times", several.len()),
    }
}

/// The ids the listing holds, in the order it holds them.
fn ids_listed(listing: &Value) -> Vec<&str> {
    listing["beads"]
        .as_array()
        .expect("beads is an array")
        .iter()
        .map(|bead| bead["id"].as_str().expect("an id"))
        .collect()
}

/// Where no dependency crosses projects, what the listing calls ready is
/// what `bd ready` answered, and what blocks a bead is what bd said.
#[test]
fn the_listing_is_ready_where_bd_ready_says_and_blocked_by_what_bd_says() {
    let listed = listing(&dunwich());

    let ready: Vec<&str> = listed["beads"]
        .as_array()
        .expect("beads is an array")
        .iter()
        .filter(|bead| bead["ready"] == true)
        .map(|bead| bead["id"].as_str().expect("an id"))
        .collect();
    assert_eq!(ready, ["dun-7.4"]);
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.1")["blocked_by"],
        json!(["dun-9"])
    );
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.4")["blocked_by"],
        json!([])
    );
}

/// The live-agent filter is the screen's, and a bead nobody is working on is
/// the one a reader picking work is looking for.
#[test]
fn the_listing_holds_the_beads_the_live_agent_filter_hides() {
    let nobody = Canned::default().herdr_holding(r#"{"result":{"agents":[]}}"#);

    let listed = listing_over(
        &cfg(),
        &nobody,
        &dunwich_with(dunwich_holding(UNSTAFFED_TREE)),
    );

    assert_eq!(listed_once(&listed, "dunwich", "dun-7.4")["ready"], true);
}

/// A closed bead is nothing anybody has left to pick up.
#[test]
fn the_listing_leaves_finished_beads_out() {
    let listed = listing(&dunwich());

    assert_eq!(
        ids_listed(&listed),
        ["dun-7", "dun-7.1", "dun-7.3", "dun-7.4"]
    );
}

/// Each bead carries the agent `bdi` joins to it and the badges its
/// project's config draws, as its tree does.
#[test]
fn a_listed_bead_carries_its_agent_and_its_badges() {
    let listed = listing(&dunwich());

    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7")["agent"]["pane"],
        json!({"session": "default", "id": "w:p1"})
    );
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.4")["agent"],
        Value::Null
    );
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.1")["badges"][0]["text"],
        "⏸ waiting"
    );
}

/// Each bead carries its labels and its description as bd reported them, so
/// a reader can pick out the beads labelled for them and read what each asks.
#[test]
fn a_listed_bead_carries_its_labels_and_its_description() {
    let rows = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open","issue_type":"epic",
       "labels":["human","mast"],"description":"Lift it before the storm, or after?"},
      {"id":"dun-7.1","title":"re-point the dish","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]}
    ]"#;

    let listed = listing(&dunwich_with(Fake::holding(beads(rows))));

    let asked = listed_once(&listed, "dunwich", "dun-7");
    assert_eq!(asked["labels"], json!(["human", "mast"]));
    assert_eq!(
        asked["description"],
        json!("Lift it before the storm, or after?")
    );
    let silent = listed_once(&listed, "dunwich", "dun-7.1");
    assert_eq!(silent["labels"], json!([]));
    assert_eq!(silent["description"], Value::Null);
}

/// Each bead carries the date it was created and its whole metadata, as the
/// tracker holds them, so a reader can age a bead and read any key it keeps.
#[test]
fn a_listed_bead_carries_its_created_date_and_its_metadata() {
    let rows = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open","issue_type":"epic",
       "created_at":"2026-03-14T09:00:00Z",
       "metadata":{"source_project":"innsmouth","severity":"high"}},
      {"id":"dun-7.1","title":"re-point the dish","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]}
    ]"#;

    let listed = listing(&dunwich_with(Fake::holding(beads(rows))));

    let kept = listed_once(&listed, "dunwich", "dun-7");
    assert_eq!(kept["created_at"], json!("2026-03-14T09:00:00Z"));
    assert_eq!(
        kept["metadata"],
        json!({"source_project": "innsmouth", "severity": "high"})
    );
    let bare = listed_once(&listed, "dunwich", "dun-7.1");
    assert_eq!(bare["created_at"], Value::Null);
    assert_eq!(bare["metadata"], json!({}));
}

/// A bead deferred to a date carries that date, so a reader can tell a snooze
/// from a bead deferred until someone undefers it.
#[test]
fn a_listed_bead_carries_the_date_it_is_deferred_until_and_only_where_it_has_one() {
    let rows = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open","issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"deferred","parent":"dun-7",
       "defer_until":"2026-03-20T09:00:00Z",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]},
      {"id":"dun-7.2","title":"order the cable","status":"deferred","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]}
    ]"#;

    let listed = listing(&dunwich_with(Fake::holding(beads(rows))));

    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.1")["defer_until"],
        json!("2026-03-20T09:00:00Z")
    );
    let undated = listed_once(&listed, "dunwich", "dun-7.2");
    assert!(undated.get("defer_until").is_none(), "{undated}");
}

/// A bead with a due date carries it, so a reader can order beads by how near
/// their date is.
#[test]
fn a_listed_bead_carries_its_due_date_and_only_where_it_has_one() {
    let rows = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open","issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"open","parent":"dun-7",
       "due_at":"2026-03-25T17:00:00Z",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]},
      {"id":"dun-7.2","title":"order the cable","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]}
    ]"#;

    let listed = listing(&dunwich_with(Fake::holding(beads(rows))));

    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.1")["due_at"],
        json!("2026-03-25T17:00:00Z")
    );
    let undated = listed_once(&listed, "dunwich", "dun-7.2");
    assert!(undated.get("due_at").is_none(), "{undated}");
}

/// A claimed bead carries who holds it and when the claim's lease runs out,
/// which the tracker says the same on every machine, so a reader can tell a
/// claim still held from one that lapsed without asking for its pane.
#[test]
fn a_listed_bead_carries_its_claim_and_only_where_it_has_one() {
    let rows = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open","issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
       "assignee":"Rowan Ash","lease_expires_at":"2026-03-25T17:05:00Z",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]},
      {"id":"dun-7.2","title":"order the cable","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]}
    ]"#;

    let listed = listing(&dunwich_with(Fake::holding(beads(rows))));

    let claimed = listed_once(&listed, "dunwich", "dun-7.1");
    assert_eq!(claimed["assignee"], json!("Rowan Ash"));
    assert_eq!(claimed["lease_expires_at"], json!("2026-03-25T17:05:00Z"));
    let unclaimed = listed_once(&listed, "dunwich", "dun-7.2");
    assert!(unclaimed.get("assignee").is_none(), "{unclaimed}");
    assert!(unclaimed.get("lease_expires_at").is_none(), "{unclaimed}");
}

/// `dun-7.1` is drawn under its parent in one tree and under the bead it
/// blocks in another, and is one bead to pick up.
#[test]
fn a_bead_reached_several_ways_is_listed_once() {
    let rows = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open","issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]},
      {"id":"dun-8","title":"open the observatory","status":"open","issue_type":"epic"},
      {"id":"dun-8.1","title":"take first light","status":"open","parent":"dun-8",
       "dependencies":[{"depends_on_id":"dun-8","type":"parent-child"},
                       {"depends_on_id":"dun-7.1","type":"blocks"}]}
    ]"#;
    let trackers = dunwich_with(Fake::holding(beads(rows)).ready(["dun-7.1"]));

    let listed = listing(&trackers);

    assert_eq!(
        ids_listed(&listed),
        ["dun-7", "dun-7.1", "dun-8", "dun-8.1"]
    );
}

/// bd calls `ark-43o` ready, and `bdi` reads dunwich's tracker too. Dunwich's
/// bead is drawn in arkham's tree and in its own, and is listed once.
#[test]
fn a_bead_waiting_on_another_projects_open_bead_is_listed_not_ready_blocked_by_it() {
    let listed = listing_over(
        &Config::from_toml(ARKHAM_AND_DUNWICH).expect("the config parses"),
        &panes(),
        &arkham_calling_the_beacon_ready_beside(Fake::holding(beads(WAITED_ON))),
    );

    let beacon = listed_once(&listed, "arkham", "ark-43o");
    assert_eq!(beacon["ready"], false);
    assert_eq!(beacon["blocked_by"], json!(["dun-2e7"]));
    listed_once(&listed, "dunwich", "dun-2e7");
}

/// A project whose tracker could not be read lists nothing, and says so
/// rather than leaving the list short with nothing to show for it.
#[test]
fn the_listing_names_the_projects_it_could_not_read() {
    let trackers = across_two_projects_with(
        Fake::holding(beads(HARBOUR_TREE)).failing(Asked::All, refused(FailureKind::Auth)),
    );

    let listed = listing_over(&two_projects(), &panes_across(), &trackers);

    assert_eq!(
        listed["failed_projects"],
        json!([{"project": "harbour", "tracker": {"reason": "auth"}}])
    );
    assert!(every_entry_for(&listed, "harbour", "dun-7").is_empty());
}

/// A root the config names and the tracker does not hold drew nothing, so
/// whatever was meant to be beneath it is missing, and the listing says so.
#[test]
fn the_listing_names_the_roots_that_drew_nothing() {
    let cfg = Config::from_toml(&format!(
        "{CONFIG}\n[roots.explicit]\ndunwich = [\"dun-404\"]\n"
    ))
    .expect("the config parses");

    let listed = listing_over(&cfg, &panes(), &dunwich());

    assert_eq!(
        listed["unread_trees"],
        json!([{"project": "dunwich", "root": "dun-404", "tracker": "root-not-found"}])
    );
}

/// A run scoped to arkham leaves dunwich unread, so nothing it read says
/// whether the bead's blocker is open. The bead is not ready, and the listing
/// names the blocker as not read rather than among what blocks it.
#[test]
fn a_listed_bead_waiting_on_a_project_the_run_left_out_names_its_blocker_not_read() {
    let cfg = Config::from_toml(ARKHAM_AND_DUNWICH)
        .expect("the config parses")
        .scoped_to(&["arkham".to_string()])
        .expect("arkham is configured");

    let listed = listing_over(
        &cfg,
        &panes(),
        &arkham_calling_the_beacon_ready_beside(Fake::holding(beads(WAITED_ON))),
    );

    let beacon = listed_once(&listed, "arkham", "ark-43o");
    assert_eq!(beacon["ready"], false);
    assert_eq!(beacon["blocked_by"], json!([]));
    assert_eq!(
        beacon["orphaned_dependencies"],
        json!([{"id": "dun-2e7", "reason": "not-read", "projects": ["dunwich"]}])
    );
}

/// A reader checking the graph needs every edge and not only what blocks:
/// the parent, a blocker already closed, an edge that never blocks, a
/// blocker and an edge that never blocks in another project, and one no
/// tracker held, which has no project or status to give. A parent in another
/// project is that project's bead too.
#[test]
fn a_listed_bead_lists_every_edge_it_has_with_its_type_and_the_other_beads_status() {
    let arkham = r#"[
      {"id":"ark-4","title":"light the beacon","status":"open","issue_type":"epic"},
      {"id":"ark-3","title":"haul the oil","status":"closed","closed_at":"2026-08-20T09:00:00Z"},
      {"id":"ark-6","title":"log the keepers","status":"open"},
      {"id":"ark-5","title":"trim the wick","status":"open","parent":"ark-4",
       "dependencies":[{"depends_on_id":"ark-4","type":"parent-child"},
                       {"depends_on_id":"ark-3","type":"blocks"},
                       {"depends_on_id":"ark-6","type":"related"},
                       {"depends_on_id":"dun-2e7","type":"blocks"},
                       {"depends_on_id":"dun-2e7.1","type":"related"},
                       {"depends_on_id":"ark-404","type":"blocks"}]},
      {"id":"ark-7","title":"paint the lamp room","status":"open","parent":"dun-2e7",
       "dependencies":[{"depends_on_id":"dun-2e7","type":"parent-child"}]}
    ]"#;
    let trackers = Fakes::default()
        .with("arkham", Fake::holding(beads(arkham)))
        .with("dunwich", Fake::holding(beads(WAITED_ON)));

    let listed = listing_over(
        &Config::from_toml(ARKHAM_AND_DUNWICH).expect("the config parses"),
        &panes(),
        &trackers,
    );

    assert_eq!(
        listed_once(&listed, "arkham", "ark-5")["dependencies"],
        json!([
            {"project": "arkham", "id": "ark-4", "type": "parent-child", "status": "open"},
            {"project": "arkham", "id": "ark-3", "type": "blocks", "status": "closed"},
            {"project": "arkham", "id": "ark-6", "type": "related", "status": "open"},
            {"project": "dunwich", "id": "dun-2e7", "type": "blocks", "status": "in_progress"},
            {"project": "dunwich", "id": "dun-2e7.1", "type": "related", "status": "open"},
            {"project": null, "id": "ark-404", "type": "blocks", "status": null}
        ])
    );
    let adopted = listed_once(&listed, "arkham", "ark-7");
    assert_eq!(
        adopted["dependencies"],
        json!([{"project": "dunwich", "id": "dun-2e7", "type": "parent-child", "status": "in_progress"}])
    );
    assert_eq!(
        adopted["parent"],
        json!({"project": "dunwich", "id": "dun-2e7"})
    );
    assert_eq!(
        listed_once(&listed, "arkham", "ark-4")["dependencies"],
        json!([])
    );
}

/// Trackers whose watcher says which agent sessions watch dunwich's beads,
/// and says it of all of them where `whole`.
struct WatchedBy {
    inner: Fakes,
    agent_sessions: BTreeMap<String, BTreeSet<String>>,
    whole: bool,
}

impl WatchedBy {
    /// dunwich, whose watcher says `dun-7.1` is watched by a keeper and a
    /// ferryman, and nothing of any other bead.
    fn dunwich(whole: bool) -> Self {
        WatchedBy {
            inner: dunwich(),
            agent_sessions: BTreeMap::from([(
                "dun-7.1".to_string(),
                ["9a2e-ferryman", "4f1c-keeper"].map(str::to_string).into(),
            )]),
            whole,
        }
    }
}

impl Trackers for WatchedBy {
    fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
        self.inner.of(project)
    }

    fn watches(&self, project: &str) -> Option<Watches> {
        (project == "dunwich").then(|| Watches {
            agent_sessions: self.agent_sessions.clone(),
            whole: self.whole,
        })
    }
}

/// A run no watcher answers for cannot say that nobody watches a bead, so it
/// says it does not know, of the project and of each of its beads.
#[test]
fn a_run_no_watcher_answers_marks_every_project_and_bead_unknown_rather_than_unwatched() {
    let emitted = emit(&panes(), &dunwich(), Filter::All);
    let listed = listing(&dunwich());

    assert_eq!(emitted["watched_by_unknown"], json!(["dunwich"]));
    for drawn in emitted["trees"][0]["nodes"]
        .as_array()
        .expect("nodes is an array")
    {
        assert_eq!(drawn["watched_by"], Value::Null, "{drawn}");
    }
    assert_eq!(listed["watched_by_unknown"], json!(["dunwich"]));
    for bead in listed["beads"].as_array().expect("beads is an array") {
        assert_eq!(bead["watched_by"], Value::Null, "{bead}");
    }
}

/// A watcher that has said who watches every bead names each bead's agent
/// sessions, and a bead it names none for is watched by nobody.
#[test]
fn a_watcher_that_says_who_watches_every_bead_names_the_sessions_and_the_beads_nobody_watches() {
    let watched = WatchedBy::dunwich(true);
    let emitted = emit_over(&cfg(), &panes(), &watched, Filter::All);
    let listed = listing(&watched);

    assert_eq!(emitted["watched_by_unknown"], json!([]));
    let tree = &emitted["trees"][0];
    assert_eq!(
        node(tree, "dun-7.1")["watched_by"],
        json!(["4f1c-keeper", "9a2e-ferryman"])
    );
    assert_eq!(node(tree, "dun-7.4")["watched_by"], json!([]));
    assert_eq!(listed["watched_by_unknown"], json!([]));
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.1")["watched_by"],
        json!(["4f1c-keeper", "9a2e-ferryman"])
    );
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.4")["watched_by"],
        json!([])
    );
}

/// A watcher that may say more later knows who watches the beads it has
/// named, and nothing of the rest.
#[test]
fn a_watcher_that_has_not_said_who_watches_every_bead_leaves_the_rest_unknown() {
    let watched = WatchedBy::dunwich(false);
    let emitted = emit_over(&cfg(), &panes(), &watched, Filter::All);
    let listed = listing(&watched);

    assert_eq!(emitted["watched_by_unknown"], json!(["dunwich"]));
    let tree = &emitted["trees"][0];
    assert_eq!(
        node(tree, "dun-7.1")["watched_by"],
        json!(["4f1c-keeper", "9a2e-ferryman"])
    );
    assert_eq!(node(tree, "dun-7.4")["watched_by"], Value::Null);
    assert_eq!(listed["watched_by_unknown"], json!(["dunwich"]));
    assert_eq!(
        listed_once(&listed, "dunwich", "dun-7.4")["watched_by"],
        Value::Null
    );
}
