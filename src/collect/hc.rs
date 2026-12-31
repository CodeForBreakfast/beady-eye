//! The herdr app's terminals, through its `hc` and `herdr-app` command lines.
//!
//! The one module that spells either command or reads what it answers. The
//! app runs one core per machine, and the core lists the terminals of every
//! machine it has added beside its own, each by its address: `t7` here,
//! `vps/t7` on a machine called `vps`. A seat writes that address as its pane.
//!
//! `hc ls` leaves out a terminal's labels and where its program is working,
//! so the list is asked of the core's API instead, as a request on the stdin
//! of `hc connect`.
//!
//! A view lists the terminals about once a second, and its band reads one of
//! them several times a second. So the lists are made over one `hc connect`
//! held open between them, and the reads over another, so that neither waits
//! on the other. What a held one does not answer is asked with a command of
//! its own.
//!
//! Every `hc` command starts the core where none is running, `connect`
//! included. So `bdi` asks `hc` nothing unless the reader's config asks it to.
//!
//! `hc` knows the terminals and nothing of the window that shows them, so
//! bringing one to the front is asked of `herdr-app`, which does not open the
//! window where it is closed.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::Deserialize;

use crate::collect::agents::Agents;
use crate::collect::run::{Env, FailureKind, LeftRunning, RunFailure, Runner, HERDR_APP};
use crate::model::types::{AgentSession, Pane, PaneKey, PaneStatus};

/// The session `bdi` holds the app's terminals in. The app has sessions of
/// its own, and its default is called `default` as herdr's is, so `bdi`
/// names the one it reads after the app. herdr refuses a session name with a
/// space in it, so no herdr session is ever routed to the app.
pub const SESSION: &str = "herdr app";

/// How long a read waits on its held connection. Short enough that the
/// `hc read` made in its place still answers before the band gives up.
const A_READ_WAITS: Duration = Duration::from_secs(1);

/// How long a list waits on its held connection. Long enough for a core with
/// a great deal to do, which another connection would only give more.
const A_LIST_WAITS: Duration = Duration::from_secs(5);

/// How long after a connection failed the next is opened.
const REOPENS_AFTER: Duration = Duration::from_secs(10);

/// The core's answer to a request, which carries an error instead of a
/// result where it refused, and exits 0 either way.
#[derive(Deserialize)]
struct Answer<T> {
    result: Option<T>,
    error: Option<IgnoredAny>,
}

/// What a terminal shows, as `hc read` prints it.
#[derive(Deserialize)]
struct Screen {
    text: String,
}

#[derive(Deserialize)]
struct TerminalList {
    terminals: Vec<Terminal>,
}

/// One terminal as the core writes it: only the fields `bdi` reads.
#[derive(Deserialize)]
struct Terminal {
    address: String,
    /// Where it was started, which its program may since have left.
    cwd: PathBuf,
    #[serde(default)]
    foreground: Option<Foreground>,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    /// What the program last reported through OSC 7501. None where it never
    /// reported, which is a terminal with no agent in it.
    #[serde(default)]
    status: Option<Status>,
}

#[derive(Deserialize)]
struct Foreground {
    name: String,
    cwd: PathBuf,
}

/// One OSC 7501 report, in the program's own words.
#[derive(Deserialize)]
struct Status {
    state: PaneStatus,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    msg: Option<String>,
}

impl Terminal {
    /// This terminal as a pane, where its program has reported a status.
    ///
    /// The agent is the program's own name for itself, in herdr's word for
    /// it, else the name of the process in front, as `hc ls` names it. The
    /// message the program gave is the label for the state it gave it with.
    fn into_pane(self, session_label: Option<&str>) -> Option<Pane> {
        let status = self.status?;
        let named = status.app.map(in_herdrs_word);
        let (agent, cwd) = match self.foreground {
            Some(front) => (named.or(Some(front.name)), front.cwd),
            None => (named, self.cwd),
        };
        let agent_session = session_label.and_then(|key| {
            Some(AgentSession {
                agent: agent.clone().unwrap_or_default(),
                kind: "id".to_string(),
                source: format!("hc:{key}"),
                value: self.labels.get(key)?.clone(),
            })
        });
        let mut pane = Pane::answered(SESSION.to_string(), self.address, cwd, status.state);
        if let Some(msg) = status.msg {
            pane.state_labels
                .insert(state_word(&pane.agent_status), msg);
        }
        pane.agent = agent;
        pane.agent_session = agent_session;
        pane.title = status.title.filter(|title| !title.is_empty());
        Some(pane)
    }
}

/// What herdr calls the agent that calls itself `app`. The two differ for
/// Claude Code alone among the agents `bdi` has seen in both.
fn in_herdrs_word(app: String) -> String {
    match app.as_str() {
        "claude-code" => "claude".to_string(),
        _ => app,
    }
}

/// A state as the program spelled it, which is the key a label is kept under.
fn state_word(state: &PaneStatus) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|word| word.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Parse the core's answer to `terminal.list` into the panes of the
/// terminals whose programs have reported a status.
pub fn parse_terminal_list(s: &str, session_label: Option<&str>) -> anyhow::Result<Vec<Pane>> {
    panes_of(serde_json::from_str(s)?, session_label)
}

fn panes_of(
    answer: Answer<TerminalList>,
    session_label: Option<&str>,
) -> anyhow::Result<Vec<Pane>> {
    let list = answer
        .result
        .ok_or_else(|| anyhow::anyhow!("the core answered with an error"))?;
    Ok(list
        .terminals
        .into_iter()
        .filter_map(|terminal| terminal.into_pane(session_label))
        .collect())
}

/// One request to the core's API, as the line it is asked in.
fn request(method: &str, params: serde_json::Value) -> String {
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    });
    format!("{request}\n")
}

/// The request that lists every terminal.
fn terminal_list() -> String {
    request("terminal.list", serde_json::json!({}))
}

/// The request for what the terminal at `address` shows.
fn terminal_read(address: &str) -> String {
    request("terminal.read", serde_json::json!({ "terminal": address }))
}

/// An `hc connect` held open, and stopped when this is dropped.
struct Connection {
    hears: Box<dyn Write + Send>,
    answers: Receiver<String>,
    _running: LeftRunning,
}

impl Connection {
    fn open(runner: &dyn Runner) -> Option<Self> {
        let mut running = runner.leave_answering("hc", &["connect"]).ok()?;
        let hears = running.hears.take()?;
        let prints = running.prints.take()?;
        let (said, answers) = mpsc::channel();
        thread::spawn(move || {
            for line in prints.lines().map_while(Result::ok) {
                if said.send(line).is_err() {
                    return;
                }
            }
        });
        Some(Self {
            hears,
            answers,
            _running: running,
        })
    }

    /// What the core answers to `request`, or nothing where no answer to it
    /// came `within` that long.
    fn ask<T: DeserializeOwned>(&mut self, request: &str, within: Duration) -> Option<Answer<T>> {
        // This cannot wait on `hc`: a request is far smaller than a pipe holds,
        // and the pipe is empty, as one left unanswered ends the connection.
        self.hears.write_all(request.as_bytes()).ok()?;
        let said = self.answers.recv_timeout(within).ok()?;
        serde_json::from_str(&said)
            .ok()
            .filter(|answer: &Answer<T>| answer.result.is_some() || answer.error.is_some())
    }
}

/// The connection one kind of request is made over, where one is open.
struct Held {
    connection: Option<Connection>,
    /// When the last one to fail did.
    failed_at: Option<Instant>,
    /// How long a request waits for its answer.
    patience: Duration,
    reopens_after: Duration,
}

impl Held {
    fn waiting(patience: Duration) -> Mutex<Self> {
        Mutex::new(Self {
            connection: None,
            failed_at: None,
            patience,
            reopens_after: REOPENS_AFTER,
        })
    }

    /// What the core answers to `request` over the connection, which is
    /// opened where there is none. Nothing where there is no connection to be
    /// had, or none that answered.
    fn ask<T: DeserializeOwned>(
        &mut self,
        runner: &dyn Runner,
        request: &str,
    ) -> Option<Answer<T>> {
        if self.connection.is_none() {
            if self
                .failed_at
                .is_some_and(|failed| failed.elapsed() < self.reopens_after)
            {
                return None;
            }
            self.connection = Connection::open(runner);
        }
        let answer = self
            .connection
            .as_mut()
            .and_then(|connection| connection.ask(request, self.patience));
        if answer.is_none() {
            self.connection = None;
            self.failed_at = Some(Instant::now());
        }
        answer
    }
}

/// The herdr app as a provider of panes, reached through one runner.
pub struct Hc<'r> {
    runner: &'r dyn Runner,
    session_label: Option<String>,
    /// What the band's reads are made over, let go once nobody is reading.
    reads: Mutex<Held>,
    /// What the lists are made over, for as long as this is.
    lists: Mutex<Held>,
}

fn held(line: &Mutex<Held>) -> MutexGuard<'_, Held> {
    line.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'r> Hc<'r> {
    /// `session_label` names the label a terminal holds its agent session in.
    pub fn new(runner: &'r dyn Runner, session_label: Option<String>) -> Self {
        Self {
            runner,
            session_label,
            reads: Held::waiting(A_READ_WAITS),
            lists: Held::waiting(A_LIST_WAITS),
        }
    }
}

impl Agents for Hc<'_> {
    fn name(&self) -> &'static str {
        "hc"
    }

    /// The one session `bdi` reads, which takes no command to name.
    fn sessions(&self) -> Result<Vec<String>, RunFailure> {
        Ok(vec![SESSION.to_string()])
    }

    /// A connection of its own, closed once it is told, says why the
    /// terminals cannot be listed, so it is asked whenever the held one has
    /// no answer to give.
    fn list(&self, _session: &str) -> Result<Vec<Pane>, RunFailure> {
        let session_label = self.session_label.as_deref();
        let answered = held(&self.lists).ask(self.runner, &terminal_list());
        match answered {
            Some(answer) => panes_of(answer, session_label),
            None => {
                let out = self
                    .runner
                    .run_feeding("hc", &["connect"], &terminal_list())?;
                parse_terminal_list(&out, session_label)
            }
        }
        .map_err(|e| RunFailure::parse("hc", e).reading("terminal list"))
    }

    /// The screen as text, without its styling, of which the last `lines`
    /// rows are kept. `hc read <address>` says why a terminal cannot be read,
    /// so it is asked whenever the connection has no screen to give.
    fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
        let shown = held(&self.reads)
            .ask::<Screen>(self.runner, &terminal_read(&pane.id))
            .and_then(|answer| answer.result);
        let out = match shown {
            Some(screen) => screen.text,
            None => self
                .runner
                .run("hc", &["read", &pane.id], None, &Env::new())?,
        };
        let rows: Vec<&str> = out.lines().collect();
        let from = rows.len().saturating_sub(usize::from(lines));
        Ok(rows[from..].iter().map(|row| row.to_string()).collect())
    }

    /// `herdr-app do pane.focus --terminal <address>`, which shows the space
    /// and the tab holding the pane. `agent.focus` is not the one to ask: for
    /// a terminal no pane shows, it answers that it worked and moves nothing.
    fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure> {
        self.runner.run(
            HERDR_APP,
            &["do", "pane.focus", "--terminal", &pane.id],
            None,
            &Env::new(),
        )?;
        Ok(())
    }

    fn done_reading(&self) {
        held(&self.reads).connection = None;
    }
}

/// herdr's panes and the app's terminals, read together.
///
/// The app's terminals are held in their one session, and herdr's in theirs.
/// A run asks each question of whichever provider holds the session it names.
pub struct WithHc<'r, A> {
    others: A,
    hc: Hc<'r>,
}

impl<'r, A: Agents> WithHc<'r, A> {
    pub fn new(others: A, hc: Hc<'r>) -> Self {
        Self { others, hc }
    }

    fn holding(&self, session: &str) -> &dyn Agents {
        if session == SESSION {
            &self.hc
        } else {
            &self.others
        }
    }
}

/// The other provider's sessions, then the app's. A machine without the other
/// provider installed is one where the app is read alone.
fn with_the_apps(
    others: Result<Vec<String>, RunFailure>,
    apps: Result<Vec<String>, RunFailure>,
) -> Result<Vec<String>, RunFailure> {
    let mut sessions = match others {
        Ok(sessions) => sessions,
        Err(failure) if failure.kind == FailureKind::NotInstalled => Vec::new(),
        Err(failure) => return Err(failure),
    };
    sessions.extend(apps?);
    Ok(sessions)
}

impl<A: Agents> Agents for WithHc<'_, A> {
    fn name(&self) -> &'static str {
        "herdr and hc"
    }

    fn sessions(&self) -> Result<Vec<String>, RunFailure> {
        with_the_apps(self.others.sessions(), self.hc.sessions())
    }

    fn sessions_now(&self) -> Result<Vec<String>, RunFailure> {
        with_the_apps(self.others.sessions_now(), self.hc.sessions_now())
    }

    fn keeps_its_sessions(&self) -> bool {
        self.others.keeps_its_sessions()
    }

    fn list(&self, session: &str) -> Result<Vec<Pane>, RunFailure> {
        self.holding(session).list(session)
    }

    fn server_started_at(&self, session: &str) -> Option<SystemTime> {
        self.holding(session).server_started_at(session)
    }

    fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
        self.holding(&pane.session).read(pane, lines)
    }

    fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure> {
        self.holding(&pane.session).focus(pane)
    }

    fn watch(&self, pane: &PaneKey) -> Option<LeftRunning> {
        self.holding(&pane.session).watch(pane)
    }

    fn done_reading(&self) {
        self.others.done_reading();
        self.hc.done_reading();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::agents::testing::{pane, Asked, Fake};
    use crate::collect::run::testing::FakeRunner;
    use crate::model::types::testing::A_SESSION;
    use pretty_assertions::assert_eq;
    use std::collections::VecDeque;
    use std::io::BufReader;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::sync::mpsc::Sender;

    const FIXTURE: &str = include_str!("../../tests/fixtures/hc_0.1.21_terminal_list.json");
    const LABEL: Option<&str> = Some("claude.session");
    const CONNECT: &str = "hc connect";
    const A_REQUEST_TO_LIST: &str =
        r#"{"id":1,"jsonrpc":"2.0","method":"terminal.list","params":{}}"#;

    fn terminal<'a>(panes: &'a [Pane], address: &str) -> &'a Pane {
        panes
            .iter()
            .find(|p| p.pane_id == address)
            .expect("the terminal is in the fixture")
    }

    fn in_hc(address: &str) -> PaneKey {
        PaneKey {
            session: SESSION.to_string(),
            id: address.to_string(),
        }
    }

    fn in_herdr(id: &str) -> PaneKey {
        PaneKey {
            session: A_SESSION.to_string(),
            id: id.to_string(),
        }
    }

    /// A shell that never reported a status has no agent in it, and herdr
    /// lists only the panes with one.
    #[test]
    fn a_terminal_that_never_reported_a_status_is_left_out() {
        let panes = parse_terminal_list(FIXTURE, LABEL).expect("parses");

        let addresses: Vec<&str> = panes.iter().map(|p| p.pane_id.as_str()).collect();
        assert_eq!(addresses, ["t4", "t7", "kadath/t3"]);
    }

    #[test]
    fn reads_every_field_of_a_terminal_that_reported() {
        let panes = parse_terminal_list(FIXTURE, LABEL).unwrap();
        let p = terminal(&panes, "t4");

        assert_eq!(p.session, SESSION);
        assert_eq!(p.cwd, PathBuf::from("/tmp/bdi-ground/dunwich"));
        assert_eq!(p.agent.as_deref(), Some("claude"));
        assert_eq!(p.agent_status, PaneStatus::Working);
        assert_eq!(p.title.as_deref(), Some("reading the trailers"));
        assert_eq!(p.caption(), Some("parsing the log"));
        assert_eq!(p.display_agent, None);
    }

    /// Claude Code calls itself `claude-code` in the app and herdr calls it
    /// `claude`. An agent is held by herdr's name whichever provider named it.
    #[test]
    fn claude_code_is_called_what_herdr_calls_it() {
        assert!(FIXTURE.contains(r#""app": "claude-code""#));

        let panes = parse_terminal_list(FIXTURE, LABEL).unwrap();

        assert!(panes.iter().all(|p| p.agent.as_deref() == Some("claude")));
    }

    #[test]
    fn an_agent_the_two_name_alike_keeps_its_name() {
        let list = r#"{"result":{"terminals":[{"address":"t1","cwd":"/tmp","labels":{},
            "status":{"state":"working","app":"codex"}}]}}"#;

        let panes = parse_terminal_list(list, None).unwrap();

        assert_eq!(panes[0].agent.as_deref(), Some("codex"));
    }

    /// Where the program is working now, rather than where the terminal
    /// was started, is what places the pane in a project.
    #[test]
    fn a_terminal_is_where_its_program_is_working() {
        let panes = parse_terminal_list(FIXTURE, LABEL).unwrap();

        assert_eq!(
            terminal(&panes, "t7").cwd,
            PathBuf::from("/tmp/bdi-ground/lander")
        );
    }

    #[test]
    fn the_session_label_the_config_names_is_the_agent_session() {
        let panes = parse_terminal_list(FIXTURE, LABEL).unwrap();

        assert_eq!(
            terminal(&panes, "t4").live_agent_session(),
            Some("4c1f0a2e-7d3b-4e8a-9f61-2b5c8d0e7a13")
        );
    }

    #[test]
    fn a_terminal_without_the_label_has_no_agent_session() {
        let panes = parse_terminal_list(FIXTURE, LABEL).unwrap();

        assert_eq!(terminal(&panes, "t7").agent_session, None);
    }

    /// The label is the reader's to name, so with none named no label is an
    /// agent session, whatever it is called.
    #[test]
    fn with_no_label_named_no_terminal_has_an_agent_session() {
        let panes = parse_terminal_list(FIXTURE, None).unwrap();

        assert!(panes.iter().all(|p| p.agent_session.is_none()));
    }

    /// A seat writes its terminal's address as its pane, machine and all.
    #[test]
    fn a_terminal_on_another_machine_keeps_its_whole_address() {
        let panes = parse_terminal_list(FIXTURE, LABEL).unwrap();
        let p = terminal(&panes, "kadath/t3");

        assert_eq!(p.agent_status, PaneStatus::Idle);
        assert_eq!(
            p.live_agent_session(),
            Some("9e2d7c41-0b6a-4f3e-8d15-7a4c2e9b1f08")
        );
    }

    /// The app's five states, `error` among them, which herdr has no word for.
    #[test]
    fn reads_each_state_the_app_reports() {
        let states = ["idle", "working", "done", "blocked", "error"];
        let terminals: Vec<String> = states
            .iter()
            .enumerate()
            .map(|(n, state)| {
                format!(
                    r#"{{"address":"t{n}","cwd":"/tmp","labels":{{}},"status":{{"state":"{state}"}}}}"#
                )
            })
            .collect();
        let list = format!(r#"{{"result":{{"terminals":[{}]}}}}"#, terminals.join(","));

        let got: Vec<PaneStatus> = parse_terminal_list(&list, None)
            .expect("parses")
            .into_iter()
            .map(|p| p.agent_status)
            .collect();

        assert_eq!(
            got,
            [
                PaneStatus::Idle,
                PaneStatus::Working,
                PaneStatus::Done,
                PaneStatus::Blocked,
                PaneStatus::Other("error".to_string()),
            ]
        );
    }

    /// A program that reported without naming itself is named by the process
    /// in front, as `hc ls` names it.
    #[test]
    fn a_program_that_gave_no_name_is_named_by_its_process() {
        let list = r#"{"result":{"terminals":[{"address":"t1","cwd":"/tmp","labels":{},
            "foreground":{"name":"node","cwd":"/tmp","pid":1,"argv":["node"]},
            "status":{"state":"working"}}]}}"#;

        let panes = parse_terminal_list(list, None).unwrap();

        assert_eq!(panes[0].agent.as_deref(), Some("node"));
    }

    /// The core answers a request it refused with an error in place of a
    /// result, and exits 0.
    #[test]
    fn an_answer_holding_an_error_is_a_parse_failure() {
        let refused = r#"{"error":{"code":-32700,"message":"no"},"id":null,"jsonrpc":"2.0"}"#;
        let runner = FakeRunner::default().with(CONNECT, refused);

        assert_eq!(
            Hc::new(&runner, None).list(SESSION).unwrap_err().kind,
            FailureKind::Parse
        );
    }

    /// One request on the API's stdin, in no directory and with nothing laid
    /// over the environment.
    #[test]
    fn the_list_is_one_request_to_the_api() {
        let runner = FakeRunner::default().with(CONNECT, FIXTURE);

        let panes = Hc::new(&runner, LABEL.map(str::to_string))
            .list(SESSION)
            .unwrap();

        assert_eq!(panes.len(), 3);
        let call = runner.call(CONNECT);
        assert_eq!(call.cwd, None);
        assert!(call.env.is_empty());
        assert_eq!(
            call.input.as_deref(),
            Some(format!("{A_REQUEST_TO_LIST}\n").as_str())
        );
    }

    /// `hc` has no way to say when a terminal draws, so one is polled, while
    /// a pane herdr holds is watched through herdr.
    #[test]
    fn only_a_pane_herdr_holds_is_watched() {
        let runner = FakeRunner::default().with(
            &format!("herdr --session {A_SESSION} terminal session observe w:p1"),
            "a frame\n",
        );
        let both = WithHc::new(
            crate::collect::herdr::Herdr::new(&runner),
            Hc::new(&runner, None),
        );

        assert!(both.watch(&in_hc("t4")).is_none());
        assert!(both
            .watch(&crate::model::types::testing::key("w:p1"))
            .is_some());
    }

    #[test]
    fn the_sessions_are_kept_where_herdr_keeps_its_own() {
        let runner = FakeRunner::default();
        let both = WithHc::new(
            crate::collect::herdr::Herdr::new(&runner),
            Hc::new(&runner, None),
        );

        assert!(both.keeps_its_sessions());
    }

    #[test]
    fn a_servers_start_is_asked_of_the_provider_that_runs_it() {
        let runner = FakeRunner::default();
        let started = Some(SystemTime::UNIX_EPOCH);
        let both = WithHc::new(
            crate::collect::agents::testing::Fake::default().started_at(SystemTime::UNIX_EPOCH),
            Hc::new(&runner, None),
        );

        assert_eq!(both.server_started_at(A_SESSION), started);
        assert_eq!(both.server_started_at(SESSION), None);
    }

    #[test]
    fn the_other_provider_is_asked_outright_which_sessions_it_runs() {
        let runner = FakeRunner::default();
        let others = crate::collect::agents::testing::Fake::with_a_session_started_unseen("kadath");
        let both = WithHc::new(others, Hc::new(&runner, None));

        assert_eq!(both.sessions().unwrap(), [A_SESSION, SESSION]);
        assert_eq!(both.sessions_now().unwrap(), [A_SESSION, "kadath", SESSION]);
    }

    /// Asking which sessions there are is free: every `hc` command starts the
    /// core, so a question that ran one would start it for nothing.
    #[test]
    fn the_session_is_named_without_running_anything() {
        let runner = FakeRunner::default();

        assert_eq!(Hc::new(&runner, None).sessions().unwrap(), [SESSION]);
        assert!(runner.calls().is_empty());
    }

    /// What an `hc connect` does once it has given the answers staged for it.
    enum Then {
        Ends,
        SaysNothing,
        /// Says nothing, and ends once the sender is dropped.
        SaysNothingUntil(Receiver<()>),
    }

    /// The herdr app's core, over connections that each answer what a test
    /// staged, and over one command for each other question.
    struct Core {
        commands: FakeRunner,
        connections: Mutex<VecDeque<(Vec<String>, Then)>>,
        /// Each connection opened, request made and connection stopped.
        saw: Sender<String>,
    }

    struct Stops(UnixStream, Sender<String>);

    impl Drop for Stops {
        fn drop(&mut self) {
            let _ = self.0.shutdown(Shutdown::Both);
            let _ = self.1.send("stopped".to_string());
        }
    }

    impl Core {
        fn new(
            commands: FakeRunner,
            connections: impl IntoIterator<Item = (Vec<String>, Then)>,
        ) -> (Self, Receiver<String>) {
            let (saw, seen) = mpsc::channel();
            let core = Self {
                commands,
                connections: Mutex::new(connections.into_iter().collect()),
                saw,
            };
            (core, seen)
        }

        fn commands(&self) -> Vec<String> {
            self.commands.calls().into_iter().map(|c| c.argv).collect()
        }
    }

    impl Runner for Core {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            cwd: Option<&Path>,
            env: &Env,
        ) -> Result<String, RunFailure> {
            self.commands.run(program, args, cwd, env)
        }

        fn leave_answering(&self, program: &str, args: &[&str]) -> Result<LeftRunning, RunFailure> {
            // Taken before the report, so a test that asks again on seeing it
            // cannot be given this one.
            let staged = self.connections.lock().unwrap().pop_front();
            let _ = self.saw.send(format!("{program} {}", args.join(" ")));
            let Some((answers, then)) = staged else {
                return Err(RunFailure::unstartable(program, "no connection is staged"));
            };
            let (ours, theirs) = UnixStream::pair().expect("a pair of sockets");
            let saw = self.saw.clone();
            thread::spawn(move || {
                let mut asks = BufReader::new(theirs.try_clone().unwrap()).lines();
                let mut says = theirs;
                for answer in answers {
                    let Some(Ok(asked)) = asks.next() else {
                        return;
                    };
                    let _ = saw.send(asked);
                    let _ = says.write_all(format!("{answer}\n").as_bytes());
                }
                match then {
                    Then::Ends => {}
                    Then::SaysNothing => asks.for_each(drop),
                    Then::SaysNothingUntil(ended) => {
                        let _ = ended.recv();
                    }
                }
            });
            let prints = BufReader::new(ours.try_clone().unwrap());
            let stops = Stops(ours.try_clone().unwrap(), self.saw.clone());
            Ok(LeftRunning::printing(prints, stops).hearing(ours))
        }
    }

    fn showing(text: &str) -> String {
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "result": { "text": text } }).to_string()
    }

    fn a_request_to_read(address: &str) -> String {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "terminal.read",
            "params": { "terminal": address },
        })
        .to_string()
    }

    /// The terminals the core lists, each with an agent working in it.
    fn listing(addresses: &[&str]) -> String {
        let terminals: Vec<serde_json::Value> = addresses
            .iter()
            .map(|address| {
                serde_json::json!({
                    "address": address, "cwd": "/tmp", "status": { "state": "working" }
                })
            })
            .collect();
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "result": { "terminals": terminals } })
            .to_string()
    }

    fn listed(hc: &dyn Agents) -> Vec<String> {
        let panes = hc.list(SESSION).expect("the terminals are listed");
        panes.into_iter().map(|pane| pane.pane_id).collect()
    }

    /// The provider over `core`, opening another connection as soon as one
    /// has failed.
    fn reopening_at_once(core: &Core) -> Hc<'_> {
        let hc = Hc::new(core, None);
        held(&hc.reads).reopens_after = Duration::ZERO;
        held(&hc.lists).reopens_after = Duration::ZERO;
        hc
    }

    /// The provider over `core`, giving a connection little time to answer.
    fn impatient(core: &Core) -> Hc<'_> {
        let hc = Hc::new(core, None);
        held(&hc.reads).patience = Duration::from_millis(50);
        held(&hc.lists).patience = Duration::from_millis(50);
        hc
    }

    /// Far longer than a busy machine takes to do anything a fake core asks.
    const AMPLE: Duration = Duration::from_secs(60);

    /// What `waits` and `meanwhile` are answered, where `meanwhile` is asked
    /// over `connection` while `waits` is still waiting on a connection that
    /// does not answer it.
    fn asked_while_the_other_waits<W: Send, M>(
        connection: (Vec<String>, Then),
        waits: impl FnOnce(&Hc<'_>) -> W + Send,
        meanwhile: impl FnOnce(&Hc<'_>) -> M,
    ) -> (W, M) {
        let commands = FakeRunner::default()
            .with(CONNECT, &listing(&["from-the-command"]))
            .with("hc read t1", "from the command\n");
        let (end, ended) = mpsc::channel();
        let unanswering = (Vec::new(), Then::SaysNothingUntil(ended));
        let (core, seen) = Core::new(commands, [unanswering, connection]);
        let hc = Hc::new(&core, None);
        held(&hc.reads).patience = AMPLE;
        held(&hc.lists).patience = AMPLE;

        thread::scope(|asking| {
            let waiting = asking.spawn(|| waits(&hc));
            assert_eq!(seen.recv_timeout(AMPLE).as_deref(), Ok(CONNECT));
            let answered = meanwhile(&hc);
            assert!(
                !seen.try_iter().any(|saw| saw == "stopped"),
                "the one waiting had to give up first"
            );
            drop(end);
            (waiting.join().unwrap(), answered)
        })
    }

    #[test]
    fn a_terminal_is_read_again_over_the_one_connection() {
        let answers = vec![showing("one\ntwo\nthree\n"), showing("four\n")];
        let (core, seen) = Core::new(FakeRunner::default(), [(answers, Then::SaysNothing)]);
        let hc = Hc::new(&core, None);

        assert_eq!(hc.read(&in_hc("kadath/t3"), 2).unwrap(), ["two", "three"]);
        assert_eq!(hc.read(&in_hc("t4"), 2).unwrap(), ["four"]);

        assert_eq!(core.commands(), Vec::<String>::new());
        assert_eq!(
            seen.try_iter().collect::<Vec<_>>(),
            [
                CONNECT.to_string(),
                a_request_to_read("kadath/t3"),
                a_request_to_read("t4")
            ]
        );
    }

    /// The core restarting ends every connection to it.
    #[test]
    fn a_connection_that_ends_costs_one_command_and_is_opened_again() {
        let commands = FakeRunner::default().with("hc read t4", "from the command\n");
        let (core, _seen) = Core::new(
            commands,
            [
                (vec![showing("first\n")], Then::Ends),
                (vec![showing("second\n")], Then::SaysNothing),
            ],
        );
        let hc = reopening_at_once(&core);

        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["first"]);
        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["from the command"]);
        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["second"]);
        assert_eq!(core.commands(), ["hc read t4"]);
    }

    #[test]
    fn a_connection_that_cannot_be_opened_leaves_each_read_to_a_command() {
        let commands = FakeRunner::default().with("hc read t4", "from the command\n");
        let (core, seen) = Core::new(commands, []);
        let hc = Hc::new(&core, None);

        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["from the command"]);
        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["from the command"]);

        assert_eq!(core.commands(), ["hc read t4", "hc read t4"]);
        assert_eq!(
            seen.try_iter().collect::<Vec<_>>(),
            [CONNECT],
            "another connection is not tried so soon"
        );
    }

    #[test]
    fn a_connection_that_stops_answering_is_let_go_and_the_command_asked() {
        let commands = FakeRunner::default().with("hc read t4", "from the command\n");
        let (core, seen) = Core::new(commands, [(Vec::new(), Then::SaysNothing)]);
        let hc = impatient(&core);

        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["from the command"]);

        assert_eq!(seen.try_iter().collect::<Vec<_>>(), [CONNECT, "stopped"]);
    }

    /// Something that is neither a screen nor a refusal answers no read, and
    /// the next line on that connection could be the answer to this one.
    #[test]
    fn a_connection_that_says_something_else_is_let_go() {
        let event = r#"{"jsonrpc":"2.0","method":"event","params":{}}"#.to_string();
        let commands = FakeRunner::default().with("hc read t4", "from the command\n");
        let (core, seen) = Core::new(commands, [(vec![event], Then::SaysNothing)]);
        let hc = Hc::new(&core, None);

        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["from the command"]);

        assert_eq!(
            seen.try_iter().last().as_deref(),
            Some("stopped"),
            "it is not read again"
        );
    }

    /// `hc read` says why, in the words every other failure of `hc` is
    /// placed by. The connection is still good for the next terminal.
    #[test]
    fn a_terminal_the_core_refuses_to_read_fails_as_the_command_does() {
        let refused = r#"{"error":{"code":-32000,"data":{"kind":"not_found"},"message":"not_found"},"id":1,"jsonrpc":"2.0"}"#;
        let failure = RunFailure::parse("hc", "what the command said");
        let commands = FakeRunner::default().failing("hc read t9", failure.clone());
        let answers = vec![refused.to_string(), showing("still here\n")];
        let (core, seen) = Core::new(commands, [(answers, Then::SaysNothing)]);
        let hc = Hc::new(&core, None);

        assert_eq!(hc.read(&in_hc("t9"), 1), Err(failure));
        assert_eq!(hc.read(&in_hc("t4"), 1).unwrap(), ["still here"]);

        assert_eq!(seen.try_iter().filter(|saw| saw == CONNECT).count(), 1);
    }

    #[test]
    fn the_connection_is_stopped_once_nobody_is_reading() {
        let connection = || (vec![showing("a screen\n")], Then::SaysNothing);
        let (core, seen) = Core::new(FakeRunner::default(), [connection(), connection()]);
        let both = WithHc::new(Fake::holding(Vec::new()), Hc::new(&core, None));
        let stopped = || seen.try_iter().last().as_deref() == Some("stopped");

        both.read(&in_hc("t4"), 1).unwrap();
        assert!(!stopped());
        both.done_reading();
        assert!(stopped());

        assert_eq!(both.read(&in_hc("t4"), 1).unwrap(), ["a screen"]);
        assert!(!stopped());
        drop(both);
        assert!(stopped());
    }

    #[test]
    fn the_terminals_are_listed_again_over_the_one_connection() {
        let answers = vec![listing(&["t1"]), listing(&["t1", "kadath/t3"])];
        let (core, seen) = Core::new(FakeRunner::default(), [(answers, Then::SaysNothing)]);
        let hc = Hc::new(&core, None);

        assert_eq!(listed(&hc), ["t1"]);
        assert_eq!(listed(&hc), ["t1", "kadath/t3"]);

        assert_eq!(core.commands(), Vec::<String>::new());
        assert_eq!(
            seen.try_iter().collect::<Vec<_>>(),
            [CONNECT, A_REQUEST_TO_LIST, A_REQUEST_TO_LIST]
        );
    }

    /// The app stopping ends the connection, and one starting again answers
    /// the next. Either is known at the list that asks, as it is from a
    /// command started for each.
    #[test]
    fn a_list_whose_connection_ended_is_made_by_a_command_there_and_then() {
        let commands = FakeRunner::default().with(CONNECT, &listing(&["from-the-command"]));
        let (core, _seen) = Core::new(
            commands,
            [
                (vec![listing(&["first"])], Then::Ends),
                (vec![listing(&["second"])], Then::SaysNothing),
            ],
        );
        let hc = reopening_at_once(&core);

        assert_eq!(listed(&hc), ["first"]);
        assert_eq!(listed(&hc), ["from-the-command"]);
        assert_eq!(listed(&hc), ["second"]);
        assert_eq!(core.commands(), [CONNECT]);
    }

    #[test]
    fn a_list_the_connection_never_answers_is_made_by_a_command() {
        let commands = FakeRunner::default().with(CONNECT, &listing(&["from-the-command"]));
        let (core, seen) = Core::new(commands, [(Vec::new(), Then::SaysNothing)]);
        let hc = impatient(&core);

        assert_eq!(listed(&hc), ["from-the-command"]);
        assert_eq!(listed(&hc), ["from-the-command"]);

        assert_eq!(
            seen.try_iter().filter(|saw| saw == CONNECT).count(),
            1,
            "another connection is not tried so soon"
        );
    }

    /// An app that has gone, or was never there, is said as the command says
    /// it, at every list until it is back.
    #[test]
    fn a_list_no_connection_can_be_opened_for_fails_as_the_command_does() {
        let failure = RunFailure::not_installed("hc", "not there");
        let commands = FakeRunner::default().failing(CONNECT, failure.clone());
        let (core, _seen) = Core::new(commands, []);
        let hc = Hc::new(&core, None);

        assert_eq!(hc.list(SESSION), Err(failure.clone()));
        assert_eq!(hc.list(SESSION), Err(failure));
    }

    /// A refusal over the connection is the failure it is from a command, and
    /// the connection is still good for the next list.
    #[test]
    fn a_list_the_core_refuses_is_a_parse_failure() {
        let refused = r#"{"error":{"code":-32603,"message":"no"},"id":1,"jsonrpc":"2.0"}"#;
        let by_command = FakeRunner::default().with(CONNECT, refused);
        let answers = vec![refused.to_string(), listing(&["t1"])];
        let (core, _seen) = Core::new(FakeRunner::default(), [(answers, Then::SaysNothing)]);
        let hc = Hc::new(&core, None);

        assert_eq!(
            hc.list(SESSION),
            Hc::new(&by_command, None).list(SESSION),
            "said as a command's refusal is"
        );
        assert_eq!(hc.list(SESSION).map(|panes| panes.len()), Ok(1));
        assert_eq!(core.commands(), Vec::<String>::new());
    }

    /// Whichever of a list and a read is waiting on the core, the other is
    /// asked and answered meanwhile. The one waiting is answered by a command
    /// once its connection ends.
    #[test]
    fn neither_a_list_nor_a_read_waits_on_the_other() {
        let read = |hc: &Hc<'_>| hc.read(&in_hc("t1"), 1).unwrap();
        let list = |hc: &Hc<'_>| listed(hc);

        let shows = (vec![showing("a screen\n")], Then::SaysNothing);
        let (listed_by, read_by) = asked_while_the_other_waits(shows, list, read);
        assert_eq!(listed_by, ["from-the-command"]);
        assert_eq!(read_by, ["a screen"]);

        let lists = (vec![listing(&["t1"])], Then::SaysNothing);
        let (read_by, listed_by) = asked_while_the_other_waits(lists, read, list);
        assert_eq!(read_by, ["from the command"]);
        assert_eq!(listed_by, ["t1"]);
    }

    /// The band letting go of its connection leaves the lists theirs, which
    /// lasts as long as the provider does.
    #[test]
    fn the_connection_lists_are_made_over_outlasts_the_bands() {
        let lists = (vec![listing(&["t1"]), listing(&["t1"])], Then::SaysNothing);
        let shows = (vec![showing("a screen\n")], Then::SaysNothing);
        let (core, seen) = Core::new(FakeRunner::default(), [lists, shows]);
        let both = WithHc::new(Fake::holding(Vec::new()), Hc::new(&core, None));
        let stopped = || seen.try_iter().filter(|saw| saw == "stopped").count();

        assert_eq!(listed(&both), ["t1"]);
        both.read(&in_hc("t1"), 1).unwrap();
        both.done_reading();
        assert_eq!(stopped(), 1, "the band's alone");

        assert_eq!(listed(&both), ["t1"]);
        assert_eq!(core.commands(), Vec::<String>::new());
        drop(both);
        assert_eq!(stopped(), 1, "and then the lists'");
    }

    #[test]
    fn a_pane_herdr_holds_is_read_without_a_connection() {
        let (core, seen) = Core::new(FakeRunner::default(), []);
        let other = Fake::holding(vec![pane("w:p1", "/tmp", PaneStatus::Idle)])
            .showing("w:p1", ["herdr's screen"]);
        let both = WithHc::new(other, Hc::new(&core, None));

        assert_eq!(both.read(&in_herdr("w:p1"), 1).unwrap(), ["herdr's screen"]);

        assert_eq!(seen.try_iter().collect::<Vec<_>>(), Vec::<String>::new());
    }

    #[test]
    fn a_read_keeps_the_last_rows_of_the_screen() {
        let runner = FakeRunner::default().with("hc read kadath/t3", "one\ntwo\nthree\n");

        let lines = Hc::new(&runner, None).read(&in_hc("kadath/t3"), 2).unwrap();

        assert_eq!(lines, ["two", "three"]);
    }

    #[test]
    fn a_read_of_more_rows_than_the_screen_holds_is_the_screen() {
        let runner = FakeRunner::default().with("hc read t4", "one\n");

        let lines = Hc::new(&runner, None).read(&in_hc("t4"), 40).unwrap();

        assert_eq!(lines, ["one"]);
    }

    /// The command answers `{"ok": true}`, and a terminal on another machine
    /// is named with that machine as it is everywhere else.
    #[test]
    fn a_focus_asks_the_window_for_the_pane_showing_the_terminal() {
        for address in ["t4", "kadath/t3"] {
            let argv = format!("herdr-app do pane.focus --terminal {address}");
            let runner = FakeRunner::default().with(&argv, "{\n  \"ok\": true\n}\n");

            assert_eq!(Hc::new(&runner, None).focus(&in_hc(address)), Ok(()));

            let call = runner.call(&argv);
            assert_eq!(call.cwd, None);
            assert!(call.env.is_empty());
        }
    }

    #[test]
    fn a_focus_the_window_refuses_is_the_failure() {
        let argv = "herdr-app do pane.focus --terminal t4";
        let refusal = RunFailure::not_installed("herdr-app", "not there");
        let runner = FakeRunner::default().failing(argv, refusal.clone());

        assert_eq!(Hc::new(&runner, None).focus(&in_hc("t4")), Err(refusal));
    }

    #[test]
    fn both_are_read_and_the_app_after_the_other() {
        let runner = FakeRunner::default();
        let both = WithHc::new(Fake::holding(Vec::new()), Hc::new(&runner, None));

        assert_eq!(both.sessions().unwrap(), [A_SESSION, SESSION]);
    }

    /// herdr names a session with ASCII letters, digits, `.`, `_` and `-`
    /// alone, so a herdr session called `hc` stays herdr's.
    #[test]
    fn the_apps_session_is_one_herdr_cannot_name() {
        assert!(!SESSION
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')));
    }

    /// A machine running the app and not herdr is one where the app is read
    /// alone, rather than one where nothing is.
    #[test]
    fn the_app_is_read_alone_where_the_other_is_not_installed() {
        let runner = FakeRunner::default();
        let missing = Fake::unlistable(RunFailure::not_installed("herdr", "not there"));
        let both = WithHc::new(missing, Hc::new(&runner, None));

        assert_eq!(both.sessions().unwrap(), [SESSION]);
    }

    #[test]
    fn the_other_failing_any_other_way_is_the_failure() {
        let runner = FakeRunner::default();
        let failing = Fake::unlistable(RunFailure::parse("herdr", "garbled"));
        let both = WithHc::new(failing, Hc::new(&runner, None));

        assert_eq!(both.sessions().unwrap_err().kind, FailureKind::Parse);
    }

    /// Each question goes to the provider holding the session it names, and
    /// the app's are never put to the other.
    #[test]
    fn each_question_goes_to_the_provider_holding_its_session() {
        let runner = FakeRunner::default()
            .with(CONNECT, FIXTURE)
            .with("hc read t4", "the app's screen\n")
            .with("herdr-app do pane.focus --terminal t4", "{}");
        let other = Fake::holding(vec![pane("w:p1", "/tmp", PaneStatus::Idle)])
            .showing("w:p1", ["herdr's screen"]);
        let both = WithHc::new(other, Hc::new(&runner, None));

        assert_eq!(both.list(A_SESSION).unwrap()[0].pane_id, "w:p1");
        assert_eq!(both.list(SESSION).unwrap().len(), 3);
        assert_eq!(both.read(&in_herdr("w:p1"), 1).unwrap(), ["herdr's screen"]);
        assert_eq!(both.read(&in_hc("t4"), 1).unwrap(), ["the app's screen"]);
        assert_eq!(both.focus(&in_herdr("w:p1")), Ok(()));
        assert_eq!(both.focus(&in_hc("t4")), Ok(()));
        assert_eq!(
            both.others.asked(),
            [
                Asked::List {
                    session: A_SESSION.to_string()
                },
                Asked::Read {
                    pane: in_herdr("w:p1"),
                    lines: 1
                },
                Asked::Focus {
                    pane: in_herdr("w:p1")
                },
            ]
        );
    }
}
