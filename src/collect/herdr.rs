//! herdr's command line as the way to the panes on this machine.
//!
//! The one module that spells `herdr session …` or `herdr agent …`, or reads
//! their envelopes. Each question the seam asks is one herdr invocation,
//! answered in herdr's own JSON and parsed here and nowhere else.
//!
//! A box runs several sessions at once, each its own server with its own
//! socket, and `herdr agent list` answers for one of them: the one named on
//! the command line, else the one `bdi`'s environment names, else the
//! default. `bdi` may be run outside herdr, so it takes the sessions from
//! `herdr session list` and names each on the command line, and nothing here
//! treats the session `bdi` happens to sit in as special.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::collect::agents::Agents;
use crate::collect::run::{Env, LeftRunning, RunFailure, Runner};
use crate::model::types::{AgentSession, Pane, PaneKey, PaneStatus};

#[derive(Deserialize)]
struct Envelope {
    result: AgentList,
}

#[derive(Deserialize)]
struct AgentList {
    agents: Vec<Agent>,
}

/// What `herdr session list --json` answers, which has no envelope.
#[derive(Debug, Deserialize)]
struct SessionList {
    sessions: Vec<Session>,
}

/// One session as herdr writes it. herdr is asked by the session's name, and
/// where it keeps the session says only whether one has started or stopped.
#[derive(Debug, Deserialize)]
struct Session {
    name: String,
    running: bool,
    #[serde(default)]
    session_dir: Option<PathBuf>,
    #[serde(default)]
    socket_path: Option<PathBuf>,
}

impl SessionList {
    /// The sessions that are running. One that is not has no server to answer
    /// for it and holds no pane.
    fn running(&self) -> Vec<String> {
        self.sessions
            .iter()
            .filter(|session| session.running)
            .map(|session| session.name.clone())
            .collect()
    }

    /// Where the socket of each session is, where herdr says.
    fn sockets(&self) -> BTreeMap<String, PathBuf> {
        self.sessions
            .iter()
            .filter_map(|session| Some((session.name.clone(), session.socket_path.clone()?)))
            .collect()
    }

    /// Every place that is written to when a session starts or stops: each
    /// session's directory and its socket, the directory each of those is in,
    /// and the one the default session keeps the named ones in. Nothing where herdr leaves one unsaid, or lists no session to say
    /// where the first would be.
    fn places(&self) -> Option<BTreeSet<PathBuf>> {
        let mut places = BTreeSet::new();
        for session in &self.sessions {
            let session_dir = session.session_dir.as_ref()?;
            places.insert(session_dir.join("sessions"));
            for place in [session_dir, session.socket_path.as_ref()?] {
                places.extend(place.parent().map(Path::to_path_buf));
                places.insert(place.clone());
            }
        }
        (!places.is_empty()).then_some(places)
    }
}

/// The sessions herdr last listed as running, kept until one may have
/// started or stopped, because each listing is a process and a view asks
/// about once a second.
///
/// A server that is killed leaves its socket where it was, so nothing here
/// moves for it. Its session is asked for its panes and does not answer,
/// which is what has the sessions listed again. Nor does anything move for a
/// session listed as stopped while its server is starting, which only an
/// outright ask finds.
struct Listed {
    /// Whether it may stand for another ask: herdr said where it keeps every
    /// session, and each one asked for its panes since has answered.
    may_stand: bool,
    running: Vec<String>,
    /// Each session's socket, by the session's name.
    sockets: BTreeMap<String, PathBuf>,
    stood: BTreeMap<PathBuf, Option<SystemTime>>,
}

/// When each of `places` was last written to, or nothing for one that is not
/// there.
fn as_they_stand<'p>(
    places: impl IntoIterator<Item = &'p PathBuf>,
) -> BTreeMap<PathBuf, Option<SystemTime>> {
    places
        .into_iter()
        .map(|place| (place.clone(), written_at(place)))
        .collect()
}

fn written_at(place: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(place)
        .and_then(|held| held.modified())
        .ok()
}

/// One pane as herdr writes it.
///
/// The field names are herdr's and stay so on `Pane`, under the terminology
/// rule — another provider maps into them. What is herdr's alone is the shape
/// on the wire: which of them it may leave out, which is what the defaults
/// here say.
#[derive(Deserialize)]
struct Agent {
    pane_id: String,
    cwd: PathBuf,
    #[serde(default)]
    agent: Option<String>,
    /// herdr's name for the agent in the pane. What used to be called
    /// `display_agent` on the wire; the name is the lane's identity.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    agent_session: Option<AgentSession>,
    /// What the pane last drew across its top row. herdr calls it
    /// `terminal_title`; `title` is kept for a provider that still sends one.
    #[serde(default)]
    display_agent: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    terminal_title: Option<String>,
    #[serde(default)]
    state_labels: BTreeMap<String, String>,
    agent_status: PaneStatus,
}

impl Agent {
    /// This pane as `bdi` holds it, in the session that listed it. The
    /// listing does not name the session: a session answers for its own
    /// panes, and which one was asked is the caller's to remember.
    fn in_session(self, session: &str) -> Pane {
        let mut pane = Pane::answered(
            session.to_string(),
            self.pane_id,
            self.cwd,
            self.agent_status,
        );
        pane.agent = self.agent;
        pane.name = self.name;
        pane.agent_session = self.agent_session;
        pane.display_agent = self.display_agent;
        pane.title = self.title.or(self.terminal_title);
        pane.state_labels = self.state_labels;
        pane
    }
}

/// Parse the output of `herdr agent list`, asked of `session`.
pub fn parse_agent_list(session: &str, s: &str) -> anyhow::Result<Vec<Pane>> {
    let envelope: Envelope = serde_json::from_str(s)?;
    Ok(envelope
        .result
        .agents
        .into_iter()
        .map(|agent| agent.in_session(session))
        .collect())
}

/// herdr as the provider of a run's panes, reached through one runner.
pub struct Herdr<'r> {
    runner: &'r dyn Runner,
    listed: Mutex<Option<Listed>>,
}

impl<'r> Herdr<'r> {
    pub fn new(runner: &'r dyn Runner) -> Self {
        Self {
            runner,
            listed: Mutex::default(),
        }
    }

    fn listed(&self) -> MutexGuard<'_, Option<Listed>> {
        self.listed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The sessions running, as they were last listed where they `may_be_kept`
    /// and nothing has moved since.
    fn running(&self, may_be_kept: bool) -> Result<Vec<String>, RunFailure> {
        let mut listed = self.listed();
        let standing = listed
            .as_ref()
            .map(|listed| as_they_stand(listed.stood.keys()));
        if let (Some(listed), Some(standing)) = (listed.as_ref(), &standing) {
            if may_be_kept && listed.may_stand && listed.stood == *standing {
                return Ok(listed.running.clone());
            }
        }
        *listed = None;
        let sessions = session_list(self.runner)?;
        let running = sessions.running();
        // How a place stood is taken before the listing, so that a session
        // starting just after it is not taken for one it listed. A place
        // first heard of from this listing was not looked at in time, so it
        // is held as never seen, and the next ask lists again.
        let mut before = standing.unwrap_or_default();
        let places = sessions.places();
        *listed = Some(Listed {
            may_stand: places.is_some(),
            running: running.clone(),
            sockets: sessions.sockets(),
            stood: places
                .into_iter()
                .flatten()
                .map(|place| {
                    let stood = before.remove(&place).unwrap_or(Some(UNIX_EPOCH));
                    (place, stood)
                })
                .collect(),
        });
        Ok(running)
    }
}

impl Agents for Herdr<'_> {
    fn name(&self) -> &'static str {
        "herdr"
    }

    fn sessions(&self) -> Result<Vec<String>, RunFailure> {
        self.running(true)
    }

    fn sessions_now(&self) -> Result<Vec<String>, RunFailure> {
        self.running(false)
    }

    fn keeps_its_sessions(&self) -> bool {
        true
    }

    fn list(&self, session: &str) -> Result<Vec<Pane>, RunFailure> {
        agent_list(self.runner, session).inspect_err(|_| {
            if let Some(listed) = self.listed().as_mut() {
                listed.may_stand = false;
            }
        })
    }

    /// When the session's socket was made, which a server does as it starts.
    fn server_started_at(&self, session: &str) -> Option<SystemTime> {
        written_at(self.listed().as_ref()?.sockets.get(session)?)
    }

    fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
        agent_read(self.runner, pane, lines)
    }

    fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure> {
        agent_focus(self.runner, pane)
    }

    fn watch(&self, pane: &PaneKey) -> Option<LeftRunning> {
        terminal_observe(self.runner, pane).ok()
    }
}

/// `herdr session list --json`: every session on the box, whichever one
/// `bdi` is in, if any. Takes no project's directory or credential. A failure here is not fatal: the caller degrades
/// to a tier with no panes in it.
fn session_list(runner: &dyn Runner) -> Result<SessionList, RunFailure> {
    let out = runner.run("herdr", &["session", "list", "--json"], None, &Env::new())?;
    serde_json::from_str(&out).map_err(|e| RunFailure::parse("herdr", e).reading("session list"))
}

/// `herdr --session <name> agent list`, which answers with JSON and needs no
/// flag to.
///
/// The session is named on the command line every time, because `agent
/// list` otherwise answers for whichever session `bdi`'s own environment
/// names — the one the pane `bdi` sits in, or the default outside herdr —
/// and nothing from any other (`bdi-dd5`). A failure here is one session's:
/// the caller reports it and draws the rest.
fn agent_list(runner: &dyn Runner, session: &str) -> Result<Vec<Pane>, RunFailure> {
    let out = runner.run(
        "herdr",
        &["--session", session, "agent", "list"],
        None,
        &Env::new(),
    )?;
    parse_agent_list(session, &out).map_err(|e| RunFailure::parse("herdr", e).reading("agent list"))
}

/// `herdr --session <session> agent read <pane>`, as the lines it drew.
///
/// The session is named for the reason `agent_list` names it, and here the
/// cost of leaving it off is quieter: a pane id is minted per session, so a
/// read that named none would read whichever session `bdi` sits in and draw
/// that session's pane of the same id under this one's name.
///
/// Always the visible screen. herdr's other snapshots are not `bdi`'s to ask
/// for: `recent` and `recent-unwrapped` scroll a pane's history, which herdr
/// will only do while the pane is idle — asked for either while an
/// alternate-screen pane is working, which is every Claude Code agent most of
/// the time, it refuses with `agent_not_idle` and names `visible` as the way
/// through — and `detection` is the snapshot herdr takes to decide a pane's
/// state rather than a view it offers a reader.
///
/// `lines` counts back from the newest and clamps to what the snapshot holds.
/// With its styling, as SGR sequences in the rows: what the pane drew is the
/// colour it drew it in, and the tail reads that off the text where it draws
/// it. Every row is wrapped at the pane's own width, and ends `\r\n`.
fn agent_read(runner: &dyn Runner, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
    let lines = lines.to_string();
    let out = runner.run(
        "herdr",
        &[
            "--session",
            &pane.session,
            "agent",
            "read",
            &pane.id,
            "--source",
            "visible",
            "--lines",
            &lines,
            "--format",
            "ansi",
        ],
        None,
        &Env::new(),
    )?;
    Ok(out.lines().map(str::to_string).collect())
}

/// `herdr --session <session> terminal session observe <pane>`, left running:
/// a line for the pane as it stands, and one each time what it shows changes.
///
/// Only that a line came is used. Each holds the escape sequences that turn
/// the last frame into this one, which takes a terminal to read, and
/// `agent read` answers with the whole screen. Measured on herdr 0.9.5,
/// 2026-12-25: every change `agent read` would show brought a line, most
/// within 2 ms, except inside a synchronised update, whose line comes when
/// the program ends the update.
fn terminal_observe(runner: &dyn Runner, pane: &PaneKey) -> Result<LeftRunning, RunFailure> {
    runner.leave_running(
        "herdr",
        &[
            "--session",
            &pane.session,
            "terminal",
            "session",
            "observe",
            &pane.id,
        ],
    )
}

/// `herdr --session <session> agent focus <pane>` — the only write `bdi`
/// makes to herdr.
fn agent_focus(runner: &dyn Runner, pane: &PaneKey) -> Result<(), RunFailure> {
    runner.run(
        "herdr",
        &["--session", &pane.session, "agent", "focus", &pane.id],
        None,
        &Env::new(),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::types::testing::{key, A_SESSION};
    use crate::model::types::PaneStatus;
    use pretty_assertions::assert_eq;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const FIXTURE: &str = include_str!("../../tests/fixtures/herdr_agent_list.json");

    fn pane<'a>(panes: &'a [Pane], id: &str) -> &'a Pane {
        panes
            .iter()
            .find(|p| p.pane_id == id)
            .expect("pane is in the fixture")
    }

    #[test]
    fn unwraps_the_envelope() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).expect("parses");

        assert_eq!(panes.len(), 10);
    }

    #[test]
    fn a_pane_that_has_not_identified_itself_is_kept() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();
        let p = pane(&panes, "wG:p1");

        assert_eq!(p.display_agent, None);
        assert_eq!(p.name, None);
        assert_eq!(p.state_labels, BTreeMap::new());
        // The pane names no agent, but herdr still says what it is drawing.
        assert_eq!(p.title.as_deref(), Some("✳ Trailer syntax review"));
    }

    #[test]
    fn a_pane_takes_its_name_and_title_from_herdrs_current_fields() {
        // herdr 0.9.5 names the agent in `name` and the top row in
        // `terminal_title`; the older `display_agent` and `title` are gone,
        // and serde used to default them to None, leaving every lane blank.
        let panes = parse_agent_list(
            A_SESSION,
            r#"{"result":{"agents":[
                {"pane_id":"w1:p1","cwd":"/work/x","agent_status":"working",
                 "agent":"pi","name":"synomone-leader",
                 "terminal_title":"pi - synomone","terminal_title_stripped":"pi - synomone",
                 "agent_session":{"agent":"pi","kind":"path","source":"herdr:pi",
                                  "value":"/sessions/x.jsonl"}}]}}"#,
        )
        .expect("parses");

        let p = pane(&panes, "w1:p1");
        assert_eq!(p.name.as_deref(), Some("synomone-leader"));
        assert_eq!(p.title.as_deref(), Some("pi - synomone"));
        assert_eq!(p.caption(), Some("pi - synomone"));
        // A lane's name is not a claim about a bead; display_agent stays empty.
        assert_eq!(p.display_agent, None);
    }

    #[test]
    fn a_pane_keeps_the_agent_session_herdr_reports() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();

        assert_eq!(
            pane(&panes, "wG:p6").agent_session,
            Some(AgentSession {
                agent: "claude".to_string(),
                kind: "id".to_string(),
                source: "herdr:claude".to_string(),
                value: "86b40e17-52c9-4d70-a3e5-14f806db9c27".to_string(),
            })
        );
    }

    #[test]
    fn a_pane_herdr_reports_no_agent_session_for_has_none() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();

        assert_eq!(pane(&panes, "wG:p1").agent_session, None);
    }

    #[test]
    fn an_agent_session_of_another_kind_is_kept_as_that_kind() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();
        let session = pane(&panes, "wH:p1").agent_session.clone();

        assert_eq!(session.map(|s| s.kind), Some("path".to_string()));
    }

    #[test]
    fn reads_every_field_of_an_identified_pane() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();
        let p = pane(&panes, "wG:p6");

        assert_eq!(p.cwd, PathBuf::from("/tmp/bdi-ground/dunwich"));
        assert_eq!(p.agent.as_deref(), Some("claude"));
        assert_eq!(p.display_agent.as_deref(), Some("dun-2kd.5"));
        assert_eq!(
            p.title.as_deref(),
            Some("read the trailers into typed entries")
        );
        assert_eq!(p.agent_status, PaneStatus::Working);
        assert_eq!(
            p.state_labels.get("idle").map(String::as_str),
            Some("asleep: capture taken, awaiting review")
        );
    }

    #[test]
    fn caption_prefers_the_label_for_the_current_state() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();
        let p = pane(&panes, "wG:p6");

        assert_eq!(p.agent_status, PaneStatus::Working);
        assert_eq!(p.caption(), Some("writing the parser and its tests"));
    }

    #[test]
    fn caption_falls_back_to_title_when_a_pane_has_no_labels() {
        let panes = parse_agent_list(A_SESSION, FIXTURE).unwrap();
        let p = pane(&panes, "wG:p5");

        assert_eq!(p.state_labels, BTreeMap::new());
        assert_eq!(p.caption(), Some("parse the commit log into typed entries"));
    }

    /// The same labels under two states, so the lookup cannot be a fixed key.
    #[test]
    fn caption_follows_the_state_the_pane_is_in() {
        let list = r#"{"id":"cli:agent:list","result":{"type":"agent_list","agents":[
            {"pane_id":"w:p1","cwd":"/tmp","agent_status":"idle","title":"a title",
             "state_labels":{"idle":"the idle line","working":"the working line"}},
            {"pane_id":"w:p2","cwd":"/tmp","agent_status":"working","title":"a title",
             "state_labels":{"idle":"the idle line","working":"the working line"}}
        ]}}"#;

        let panes = parse_agent_list(A_SESSION, list).unwrap();

        assert_eq!(panes[0].caption(), Some("the idle line"));
        assert_eq!(panes[1].caption(), Some("the working line"));
    }

    /// Labels present, but none for this state — the title still wins over
    /// whichever label happens to be there.
    #[test]
    fn caption_falls_back_to_title_when_no_label_covers_this_state() {
        let list = r#"{"id":"cli:agent:list","result":{"type":"agent_list","agents":[
            {"pane_id":"w:p1","cwd":"/tmp","agent_status":"blocked","title":"the title",
             "state_labels":{"idle":"the idle line","working":"the working line"}}
        ]}}"#;

        let panes = parse_agent_list(A_SESSION, list).unwrap();

        assert_eq!(panes[0].caption(), Some("the title"));
    }

    /// herdr's four states, so a rename in the enum cannot pass unnoticed. The
    /// fixture is one capture and holds whichever states this machine was in.
    #[test]
    fn reads_each_state_herdr_reports() {
        let list = r#"{"id":"cli:agent:list","result":{"type":"agent_list","agents":[
            {"pane_id":"w:p1","cwd":"/tmp","agent_status":"idle"},
            {"pane_id":"w:p2","cwd":"/tmp","agent_status":"working"},
            {"pane_id":"w:p3","cwd":"/tmp","agent_status":"blocked"},
            {"pane_id":"w:p4","cwd":"/tmp","agent_status":"done"}
        ]}}"#;

        let got: Vec<PaneStatus> = parse_agent_list(A_SESSION, list)
            .expect("parses")
            .into_iter()
            .map(|p| p.agent_status)
            .collect();

        assert_eq!(
            got,
            vec![
                PaneStatus::Idle,
                PaneStatus::Working,
                PaneStatus::Blocked,
                PaneStatus::Done,
            ]
        );
    }

    /// A state a future herdr reports must not break the parse.
    #[test]
    fn an_unrecognised_state_is_kept_verbatim() {
        let list = r#"{"id":"cli:agent:list","result":{"type":"agent_list","agents":[
            {"pane_id":"w:p1","cwd":"/tmp","agent_status":"hibernating","title":"a state we do not know"}
        ]}}"#;

        let panes = parse_agent_list(A_SESSION, list).expect("an unknown state still parses");

        assert_eq!(
            panes[0].agent_status,
            PaneStatus::Other("hibernating".into())
        );
        assert_eq!(panes[0].caption(), Some("a state we do not know"));

        let out = serde_json::to_string(&panes[0].agent_status).unwrap();
        assert_eq!(out, r#""hibernating""#);
    }

    /// The contract spells the known states the way herdr does, not the way
    /// Rust does.
    #[test]
    fn a_known_state_serialises_back_to_herdrs_spelling() {
        let out = serde_json::to_string(&PaneStatus::Blocked).unwrap();

        assert_eq!(out, r#""blocked""#);
    }

    use crate::collect::run::testing::FakeRunner;
    use crate::collect::run::FailureKind;

    const SESSIONS: &str = include_str!("../../tests/fixtures/herdr_session_list.json");

    /// The capture: four sessions on the machine it was taken from, three of
    /// them running and `bdi` in none of them in particular. The fourth had
    /// been stopped, so the filter below is answered by a capture rather than
    /// only by the hand-written list under it.
    #[test]
    fn session_list_names_every_running_session() {
        let sessions = serde_json::from_str::<SessionList>(SESSIONS)
            .map(|listed| listed.running())
            .expect("parses");

        assert_eq!(sessions, ["default", "harbour", "standing-agents"]);
    }

    /// A session that is not running has no server to answer for it, so it
    /// is not a session to ask.
    #[test]
    fn a_session_that_is_not_running_is_left_out() {
        let list = r#"{"sessions":[
            {"default":true,"name":"default","running":true,"session_dir":"/h","socket_path":"/h/herdr.sock"},
            {"default":false,"name":"stopped","running":false,"session_dir":"/h/sessions/stopped","socket_path":"/h/sessions/stopped/herdr.sock"}
        ]}"#;

        let sessions = serde_json::from_str::<SessionList>(list)
            .map(|listed| listed.running())
            .expect("parses");

        assert_eq!(sessions, ["default"]);
    }

    /// The one call that finds the sessions, and it names no session itself:
    /// there is no session to name before this has answered.
    #[test]
    fn session_list_asks_herdr_once_with_no_session_named() {
        let runner = FakeRunner::default().with("herdr session list --json", SESSIONS);

        assert_eq!(session_list(&runner).unwrap().running().len(), 3);

        let call = runner.call("herdr session list --json");
        assert_eq!(call.cwd, None);
        assert!(call.env.is_empty());
    }

    /// One session's panes, asked of that session by name on the command
    /// line — never left to whatever session `bdi`'s own environment names —
    /// and every pane that comes back is held as that session's.
    #[test]
    fn agent_list_asks_the_session_it_is_given_by_name() {
        let runner = FakeRunner::default().with("herdr --session kadath agent list", FIXTURE);

        let panes = agent_list(&runner, "kadath").unwrap();

        assert_eq!(panes.len(), 10);
        assert!(panes.iter().all(|pane| pane.session == "kadath"));
        let call = runner.call("herdr --session kadath agent list");
        assert_eq!(call.cwd, None);
        assert!(call.env.is_empty());
    }

    #[test]
    fn a_missing_herdr_is_a_failure_the_caller_can_degrade_on() {
        let runner = FakeRunner::default().failing(
            "herdr session list --json",
            RunFailure::not_installed("herdr", "No such file or directory (os error 2)"),
        );

        assert_eq!(
            session_list(&runner).unwrap_err().kind,
            FailureKind::NotInstalled
        );
    }

    #[test]
    fn output_herdr_could_not_have_written_is_a_parse_failure() {
        let sessions = FakeRunner::default().with("herdr session list --json", "not json at all");
        let agents =
            FakeRunner::default().with("herdr --session default agent list", "not json at all");

        assert_eq!(
            session_list(&sessions).unwrap_err().kind,
            FailureKind::Parse
        );
        assert_eq!(
            agent_list(&agents, "default").unwrap_err().kind,
            FailureKind::Parse
        );
    }

    /// The read a tail makes: one pane, the visible screen — the caller is
    /// given no way to ask for another snapshot — with the styling the pane
    /// drew it in.
    #[test]
    fn agent_read_asks_for_one_panes_visible_screen_with_its_styling() {
        const ARGV: &str =
            "herdr --session default agent read wCW:p6 --source visible --lines 40 --format ansi";
        let runner = FakeRunner::default().with(ARGV, "");

        agent_read(&runner, &key("wCW:p6"), 40).expect("herdr answers");

        let call = runner.call(ARGV);
        assert_eq!(call.cwd, None);
        assert!(call.env.is_empty());
    }

    /// herdr ends its output with a newline, which a split would read as one
    /// more, empty, line.
    #[test]
    fn the_newline_herdr_ends_on_is_not_a_line() {
        let runner = FakeRunner::default().with(
            "herdr --session default agent read w:p1 --source visible --lines 2 --format ansi",
            "one\ntwo\n",
        );

        let lines = agent_read(&runner, &key("w:p1"), 2).unwrap();

        assert_eq!(lines, ["one", "two"]);
    }

    /// The styled form ends every row with a carriage return before the
    /// newline, and the return is a row ending rather than a character on
    /// the row.
    #[test]
    fn a_carriage_return_before_the_newline_is_part_of_the_row_ending() {
        let runner = FakeRunner::default().with(
            "herdr --session default agent read w:p1 --source visible --lines 2 --format ansi",
            "\x1b[1mone\x1b[0m\r\ntwo\r\n",
        );

        let lines = agent_read(&runner, &key("w:p1"), 2).unwrap();

        assert_eq!(lines, ["\x1b[1mone\x1b[0m", "two"]);
    }

    /// A pane's own blank lines are its shape and are drawn as it drew them.
    #[test]
    fn a_blank_line_within_the_snapshot_is_kept() {
        let runner = FakeRunner::default().with(
            "herdr --session default agent read w:p1 --source visible --lines 4 --format ansi",
            "\none\n\nthree\n",
        );

        let lines = agent_read(&runner, &key("w:p1"), 4).unwrap();

        assert_eq!(lines, ["", "one", "", "three"]);
    }

    #[test]
    fn a_pane_that_has_drawn_nothing_reads_as_no_lines() {
        let runner = FakeRunner::default().with(
            "herdr --session default agent read w:p1 --source visible --lines 4 --format ansi",
            "",
        );

        let lines = agent_read(&runner, &key("w:p1"), 4).unwrap();

        assert_eq!(lines, Vec::<String>::new());
    }

    /// herdr's directory as it keeps one session, `kadath`, in it.
    struct Kept {
        root: PathBuf,
    }

    impl Kept {
        fn named(test: &str) -> Self {
            let root = std::env::temp_dir().join(format!("bdi-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let kept = Self { root };
            std::fs::create_dir_all(kept.session()).expect("the directory is ours to make");
            kept.starts();
            kept
        }

        fn session(&self) -> PathBuf {
            self.root.join("sessions/kadath")
        }

        /// The session's socket is made, as at a time no other was.
        fn starts(&self) {
            let socket = std::fs::File::create(self.session().join("herdr.sock"))
                .expect("the socket is ours to make");
            let later = SystemTime::now() + std::time::Duration::from_secs(60);
            socket.set_modified(later).expect("it is ours to date");
        }

        fn stops(&self) {
            std::fs::remove_file(self.session().join("herdr.sock")).expect("it was there");
        }

        fn listing(&self, running: bool) -> String {
            serde_json::json!({"sessions": [{
                "name": "kadath",
                "running": running,
                "session_dir": self.session(),
                "socket_path": self.session().join("herdr.sock"),
            }]})
            .to_string()
        }
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const LISTING: &str = "herdr session list --json";

    fn listings(runner: &FakeRunner) -> usize {
        runner
            .calls()
            .iter()
            .filter(|call| call.argv == LISTING)
            .count()
    }

    #[test]
    fn the_sessions_are_listed_again_only_once_one_may_have_started_or_stopped() {
        let kept = Kept::named("herdr-sessions-kept");
        let runner = FakeRunner::default().in_turn(
            LISTING,
            vec![
                Ok(kept.listing(true)),
                Ok(kept.listing(true)),
                Ok(kept.listing(false)),
                Ok(kept.listing(true)),
            ],
        );
        let herdr = Herdr::new(&runner);
        let running = || herdr.sessions().expect("herdr answers");

        for _ in 0..5 {
            assert_eq!(running(), ["kadath"]);
        }
        assert_eq!(
            listings(&runner),
            2,
            "the first says where to look, and the second is looked at from before it"
        );

        kept.stops();
        assert_eq!(running(), Vec::<String>::new());
        assert_eq!(running(), Vec::<String>::new());
        assert_eq!(listings(&runner), 3);

        kept.starts();
        assert_eq!(running(), ["kadath"]);
        assert_eq!(listings(&runner), 4);
    }

    /// A server that starts again between two asks is listed as running both
    /// times, and its socket is what says it is another server.
    #[test]
    fn a_restarted_server_is_told_from_the_one_before_it() {
        let kept = Kept::named("herdr-session-restarted");
        let runner = FakeRunner::default().with(LISTING, &kept.listing(true));
        let herdr = Herdr::new(&runner);
        let started = || {
            assert_eq!(herdr.sessions().expect("herdr answers"), ["kadath"]);
            herdr.server_started_at("kadath")
        };

        let first = started();
        assert!(first.is_some());
        assert_eq!(started(), first);

        kept.stops();
        kept.starts();

        assert_ne!(started(), first);
    }

    /// The sessions still to be asked are dated by the listing they came
    /// from, whatever one asked before them does.
    #[test]
    fn a_session_that_does_not_answer_leaves_the_others_dated() {
        let kept = Kept::named("herdr-session-dated");
        let runner = FakeRunner::default()
            .with(LISTING, &kept.listing(true))
            .failing(
                "herdr --session leng agent list",
                RunFailure::not_installed("herdr", "nothing answers on its socket"),
            );
        let herdr = Herdr::new(&runner);
        herdr.sessions().expect("herdr answers");
        let started = herdr.server_started_at("kadath");
        assert!(started.is_some());

        assert!(herdr.list("leng").is_err());

        assert_eq!(herdr.server_started_at("kadath"), started);
    }

    /// The default session alone names no session's directory but its own,
    /// which a named one starting is not written to.
    #[test]
    fn a_first_named_session_has_the_sessions_listed_again() {
        let kept = Kept::named("herdr-first-named");
        let named = kept.session().join("sessions");
        std::fs::create_dir(&named).expect("the directory is ours to make");
        let default = serde_json::json!({"sessions": [{
            "name": "default",
            "running": true,
            "session_dir": kept.session(),
            "socket_path": kept.session().join("herdr.sock"),
        }]})
        .to_string();
        let runner = FakeRunner::default().in_turn(
            LISTING,
            vec![Ok(default.clone()), Ok(default), Ok(kept.listing(true))],
        );
        let herdr = Herdr::new(&runner);
        for _ in 0..3 {
            assert_eq!(herdr.sessions().expect("herdr answers"), ["default"]);
        }

        std::fs::File::open(named)
            .and_then(|named| {
                named.set_modified(SystemTime::now() + std::time::Duration::from_secs(60))
            })
            .expect("it is ours to date");

        assert_eq!(herdr.sessions().expect("herdr answers"), ["kadath"]);
    }

    /// A server killed outright leaves its socket behind.
    #[test]
    fn a_session_that_does_not_answer_has_the_sessions_listed_again() {
        let kept = Kept::named("herdr-session-killed");
        let runner = FakeRunner::default()
            .in_turn(
                LISTING,
                vec![
                    Ok(kept.listing(true)),
                    Ok(kept.listing(true)),
                    Ok(kept.listing(false)),
                ],
            )
            .failing(
                "herdr --session kadath agent list",
                RunFailure::not_installed("herdr", "nothing answers on its socket"),
            );
        let herdr = Herdr::new(&runner);
        herdr.sessions().expect("herdr answers");
        assert_eq!(herdr.sessions().expect("herdr answers"), ["kadath"]);

        assert!(herdr.list("kadath").is_err());

        assert_eq!(
            herdr.sessions().expect("herdr answers"),
            Vec::<String>::new()
        );
    }

    /// With no session listed, nothing says where one would start.
    /// A session listed as stopped while its server was starting is running
    /// with nothing to show for it, and an ask that keeps no answer finds it.
    #[test]
    fn the_sessions_as_they_are_now_are_listed_whatever_has_moved() {
        let kept = Kept::named("herdr-sessions-now");
        let runner = FakeRunner::default().in_turn(
            LISTING,
            vec![
                Ok(kept.listing(false)),
                Ok(kept.listing(false)),
                Ok(kept.listing(true)),
            ],
        );
        let herdr = Herdr::new(&runner);
        for _ in 0..3 {
            assert_eq!(
                herdr.sessions().expect("herdr answers"),
                Vec::<String>::new()
            );
        }

        assert_eq!(herdr.sessions_now().expect("herdr answers"), ["kadath"]);
        assert_eq!(herdr.sessions().expect("herdr answers"), ["kadath"]);
        assert_eq!(listings(&runner), 3, "and it is kept from there");
    }

    #[test]
    fn a_herdr_with_no_session_is_asked_until_it_has_one() {
        let kept = Kept::named("herdr-first-session");
        let none = r#"{"sessions":[]}"#.to_string();
        let runner = FakeRunner::default().in_turn(
            LISTING,
            vec![Ok(none.clone()), Ok(none), Ok(kept.listing(true))],
        );
        let herdr = Herdr::new(&runner);

        let running: Vec<usize> = (0..3)
            .map(|_| herdr.sessions().expect("herdr answers").len())
            .collect();

        assert_eq!(running, [0, 0, 1]);
    }

    /// A herdr that does not say where it keeps a session is asked each time.
    #[test]
    fn sessions_kept_nobody_knows_where_are_listed_every_time() {
        let runner = FakeRunner::default().with(
            LISTING,
            r#"{"sessions":[{"name":"kadath","running":true}]}"#,
        );
        let herdr = Herdr::new(&runner);

        for _ in 0..3 {
            assert_eq!(herdr.sessions().expect("herdr answers"), ["kadath"]);
        }

        assert_eq!(listings(&runner), 3);
    }

    /// One session herdr says too little of leaves the others dated.
    #[test]
    fn a_session_kept_nobody_knows_where_leaves_the_others_dated() {
        let kept = Kept::named("herdr-session-unplaced");
        let mut listing: serde_json::Value =
            serde_json::from_str(&kept.listing(true)).expect("our own listing");
        listing["sessions"]
            .as_array_mut()
            .expect("the sessions")
            .push(serde_json::json!({"name": "leng", "running": true}));
        let runner = FakeRunner::default().with(LISTING, &listing.to_string());
        let herdr = Herdr::new(&runner);

        assert_eq!(herdr.sessions().expect("herdr answers"), ["kadath", "leng"]);

        assert!(herdr.server_started_at("kadath").is_some());
        assert_eq!(herdr.server_started_at("leng"), None);
    }

    #[test]
    fn a_watch_through_the_seam_observes_the_pane_in_its_own_session() {
        let runner = FakeRunner::default().with(
            "herdr --session kadath terminal session observe w:p1",
            "a frame\nanother\n",
        );
        let pane = PaneKey {
            session: "kadath".to_string(),
            id: "w:p1".to_string(),
        };

        let mut watched = Herdr::new(&runner).watch(&pane).expect("herdr can say");

        let lines = std::io::BufRead::lines(watched.prints.take().expect("ours to take"));
        assert_eq!(lines.count(), 2);
    }

    #[test]
    fn a_herdr_that_cannot_observe_watches_no_pane() {
        let runner = FakeRunner::default().failing(
            &format!("herdr --session {A_SESSION} terminal session observe w:p1"),
            RunFailure::not_installed("herdr", "no such command"),
        );

        assert!(Herdr::new(&runner).watch(&key("w:p1")).is_none());
    }

    /// Asked through the seam, because that is the only way anything reaches
    /// this: `focus` is the one question no other test puts to the adapter,
    /// and a `focus` that never ran herdr answers `Ok(())` exactly as this
    /// one does. The call it left on the runner is what tells them apart.
    #[test]
    fn a_focus_through_the_seam_names_the_pane_and_nothing_else() {
        let runner = FakeRunner::default().with("herdr --session default agent focus wCW:p6", "");

        Herdr::new(&runner)
            .focus(&key("wCW:p6"))
            .expect("herdr answers");

        let call = runner.call("herdr --session default agent focus wCW:p6");
        assert_eq!(call.cwd, None);
        assert!(call.env.is_empty());
    }

    /// A pane id is minted per session, so a pane in another session is
    /// read from that session and not the one `bdi` sits in.
    #[test]
    fn a_pane_in_another_session_is_read_from_that_session() {
        const ARGV: &str =
            "herdr --session kadath agent read w1:p1 --source visible --lines 4 --format ansi";
        let runner = FakeRunner::default().with(ARGV, "one\n");

        let lines = Herdr::new(&runner)
            .read(&in_kadath("w1:p1"), 4)
            .expect("herdr answers");

        assert_eq!(lines, ["one"]);
        runner.call(ARGV);
    }

    /// A focus is the one write `bdi` makes to herdr, so one sent to the
    /// session `bdi` sits in would move somebody else's terminal.
    #[test]
    fn a_focus_on_a_pane_in_another_session_is_sent_to_that_session() {
        const ARGV: &str = "herdr --session kadath agent focus w1:p1";
        let runner = FakeRunner::default().with(ARGV, "");

        Herdr::new(&runner)
            .focus(&in_kadath("w1:p1"))
            .expect("herdr answers");

        runner.call(ARGV);
    }

    fn in_kadath(id: &str) -> PaneKey {
        PaneKey {
            session: "kadath".to_string(),
            id: id.to_string(),
        }
    }

    fn vanished() -> RunFailure {
        RunFailure {
            kind: FailureKind::Gone,
            program: "herdr".to_string(),
            detail: "herdr no longer has that pane".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    /// The tail's commonest real failure. Both reach the caller as the kind
    /// run.rs gave them, so a closed pane is never drawn as a dead herdr.
    #[test]
    fn a_closed_pane_reaches_the_caller_as_its_own_kind() {
        let read = FakeRunner::default().failing(
            "herdr --session default agent read w:gone --source visible --lines 4 --format ansi",
            vanished(),
        );
        let focus =
            FakeRunner::default().failing("herdr --session default agent focus w:gone", vanished());

        assert_eq!(
            agent_read(&read, &key("w:gone"), 4).unwrap_err().kind,
            FailureKind::Gone
        );
        assert_eq!(
            agent_focus(&focus, &key("w:gone")).unwrap_err().kind,
            FailureKind::Gone
        );
    }
}
