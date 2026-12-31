//! The agents: which beads have one, and what `herdr` prints about them.

use chrono::TimeDelta;
use serde_json::{json, Value};

use super::beads::{written, Status, Tracker};
use super::chance::Chance;
use super::the_clock;

/// The pane two beads both name.
pub const CLAIMED_TWICE: &str = "wT:p1";

/// The sessions running, which the agents are shared out between.
const SESSIONS: [&str; 2] = ["default", "harbour"];

/// Seat `agents` agents on unfinished beads across `trackers`, and hand back
/// what herdr says about them, each answer under its path.
///
/// The seats go to the newest trees first and to one bead of each, so the
/// trees with an agent in them are the ones being worked.
pub fn seated(trackers: &mut [Tracker], agents: usize, directory: &str) -> Vec<(String, Vec<u8>)> {
    let mut chance = Chance::seeded("the agents");
    let mut panes: Vec<Vec<Value>> = vec![Vec::new(); SESSIONS.len()];
    let projects = trackers.len();
    let mut taken: Vec<Vec<String>> = vec![Vec::new(); projects];

    for seat in 0..agents {
        let session = seat % SESSIONS.len();
        let pane = format!("w{}:p{}", ["K", "H"][session], seat + 1);
        // Half the seats are in the first project, which is the one whose
        // reader this dataset is about.
        let at = if seat % 2 == 0 {
            0
        } else {
            seat / 2 % projects
        };
        let tracker = &mut trackers[at];
        let id = the_newest_free_bead(tracker, &taken[at]);
        let since = the_clock() - TimeDelta::minutes(chance.between(5, 3 * 24 * 60) as i64);
        let since = written(since);
        let agent_session = chance.session();
        let bead = tracker
            .beads
            .iter_mut()
            .find(|bead| bead.id == id)
            .expect("the bead was just chosen");
        bead.status = Status::InProgress;
        bead.assignee = Some("Mira Vance");
        let since = since.max(bead.created_at.clone());
        bead.started_at = Some(since.clone());
        bead.updated_at = since.max(bead.updated_at.clone());
        bead.metadata.insert("agent_pane", pane.clone());
        bead.metadata.insert("agent_session", agent_session.clone());
        let title = format!("on {id}");
        panes[session].push(a_pane(
            &pane,
            &agent_session,
            ["working", "working", "idle", "blocked", "done"][seat % 5],
            &format!("{directory}/home/{}", tracker.project),
            &title,
        ));
        taken[at].push(the_root_of(&id).to_string());
    }

    let first = format!("{directory}/home/{}", trackers[0].project);
    panes[0].push(a_pane(
        CLAIMED_TWICE,
        &chance.session(),
        "working",
        &first,
        "on two at once",
    ));
    panes[0].push(a_pane(
        "wT:p2",
        &chance.session(),
        "idle",
        &first,
        "on nothing",
    ));
    let elsewhere = format!("{directory}/home/elsewhere");
    panes[1].push(a_pane(
        "wT:p3",
        &chance.session(),
        "idle",
        &elsewhere,
        "in no project",
    ));

    let mut answers = vec![("sessions.json".to_string(), printed(&sessions(directory)))];
    for (session, agents) in SESSIONS.iter().zip(panes) {
        let listed = json!({
            "id": "cli:agent:list",
            "result": { "agents": agents, "type": "agent_list" },
        });
        answers.push((format!("agents/{session}.json"), printed(&listed)));
    }
    answers
}

fn the_root_of(id: &str) -> &str {
    id.split('.').next().expect("an id has a beginning")
}

/// The newest bead a person could be working, in a tree with no seat in it.
fn the_newest_free_bead(tracker: &Tracker, taken: &[String]) -> String {
    tracker
        .beads
        .iter()
        .rev()
        .find(|bead| {
            matches!(bead.status, Status::Open | Status::InProgress)
                && bead.is_work()
                && !bead.metadata.contains_key("agent_pane")
                && !taken.iter().any(|root| root == the_root_of(&bead.id))
        })
        .expect("a tracker has more unfinished trees than agents")
        .id
        .clone()
}

fn a_pane(pane: &str, session: &str, status: &str, cwd: &str, title: &str) -> Value {
    let workspace = pane.split(':').next().expect("a pane names its workspace");
    json!({
        "agent": "claude",
        "agent_session": {
            "agent": "claude",
            "kind": "id",
            "source": "herdr:claude",
            "value": session,
        },
        "agent_status": status,
        "cwd": cwd,
        "focused": false,
        "foreground_cwd": cwd,
        "pane_id": pane,
        "revision": 2,
        "state_change_seq": 1,
        "tab_id": format!("{workspace}:t1"),
        "terminal_id": format!("term_{}", pane.replace(':', "_")),
        "terminal_title": title,
        "terminal_title_stripped": title,
        "title": title,
        "workspace_id": workspace,
    })
}

fn sessions(directory: &str) -> Value {
    let named = |name: &str, running: bool| {
        let beneath = match name {
            "default" => format!("{directory}/home/.config/herdr"),
            name => format!("{directory}/home/.config/herdr/sessions/{name}"),
        };
        json!({
            "default": name == "default",
            "name": name,
            "running": running,
            "session_dir": beneath,
            "socket_path": format!("{beneath}/herdr.sock"),
        })
    };
    json!({ "sessions": [named("default", true), named("harbour", true), named("laid-up", false)] })
}

fn printed(said: &Value) -> Vec<u8> {
    let mut printed = serde_json::to_vec_pretty(said).expect("the answer serialises");
    printed.push(b'\n');
    printed
}
