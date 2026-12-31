//! What the sessions on this machine answer about their panes, whichever
//! program answers it.
//!
//! Five questions, and `bdi` asks a session nothing else. How one reaches a
//! session — herdr's command line today, another multiplexer some day — is an
//! adapter's business, and this is the line it stays behind.
//!
//! All five are answered in full here. The three that must not hold up the
//! thread reading keys are made asynchronous in `collect::panes`, once, over
//! whichever provider a run was given.

use std::time::SystemTime;

use crate::collect::run::RunFailure;
use crate::model::types::Pane;

/// The agent provider: the sessions on this machine and the panes each
/// holds.
pub trait Agents: Send + Sync {
    /// What to call this provider wherever `bdi` says which one it read.
    fn name(&self) -> &'static str;

    /// Every session the provider is running, by name. A session that is
    /// not running holds no pane and is not here.
    fn sessions(&self) -> Result<Vec<String>, RunFailure>;

    /// The same, asked outright by a provider that otherwise keeps its answer.
    fn sessions_now(&self) -> Result<Vec<String>, RunFailure> {
        self.sessions()
    }

    /// Whether `sessions` may answer as it last did, so that a session can
    /// have started with nothing there to say so.
    fn keeps_its_sessions(&self) -> bool {
        false
    }

    /// Every pane one session holds, each with where it is working and what
    /// it is showing.
    fn list(&self, session: &str) -> Result<Vec<Pane>, RunFailure>;

    /// When the server answering for `session` started, where the provider
    /// can say without starting a process. A session under the same name
    /// whose server started at another time holds other panes, so a view keeps
    /// what one listed for a while only where this is known. A provider that
    /// lists for next to nothing need not say.
    fn server_started_at(&self, _session: &str) -> Option<SystemTime> {
        None
    }
}

/// A provider that answers from what a test staged, and counts what it was
/// asked. Shared by the tests inside the crate and the ones under `tests/`,
/// which is why it sits behind the feature rather than `cfg(test)`.
#[cfg(feature = "testing")]
pub mod testing {
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::model::types::testing::A_SESSION;
    use crate::model::types::{AgentSession, PaneStatus};

    /// What a fake provider calls itself, so a test can tell a snapshot built
    /// over one from a snapshot built over herdr.
    pub const THE_FAKE: &str = "a fake provider";

    /// One of the four questions, as a fake records being asked it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Asked {
        Sessions,
        List { session: String },
    }

    /// One pane, as a test says it rather than as herdr spells it, in the
    /// session a test's panes are in unless it says otherwise.
    ///
    /// The whole of `Pane` a provider has to answer with: a pane that has
    /// identified itself adds to this, and one that has not is this. It is
    /// the only place inside the crate that builds a `Pane` from parts, so a
    /// field added to it is added here and nowhere else.
    pub fn pane(id: &str, cwd: &str, status: PaneStatus) -> Pane {
        Pane::answered(
            A_SESSION.to_string(),
            id.to_string(),
            PathBuf::from(cwd),
            status,
        )
    }

    /// The same pane, in another session.
    pub fn in_session(mut pane: Pane, session: &str) -> Pane {
        pane.session = session.to_string();
        pane
    }

    /// The same pane, saying which bead it is working.
    pub fn named(mut pane: Pane, bead: &str) -> Pane {
        pane.display_agent = Some(bead.to_string());
        pane
    }

    /// The same pane, saying what it is doing.
    pub fn titled(mut pane: Pane, title: &str) -> Pane {
        pane.title = Some(title.to_string());
        pane
    }

    /// The same pane, with an agent in it that herdr names by `session`.
    pub fn holding_agent(mut pane: Pane, session: &str) -> Pane {
        pane.agent = Some("claude".to_string());
        pane.agent_session = Some(AgentSession {
            agent: "claude".to_string(),
            kind: "id".to_string(),
            source: "herdr:claude".to_string(),
            value: session.to_string(),
        });
        pane
    }

    /// A provider answering each question from what was staged.
    ///
    /// The sessions it runs are the ones its panes are in, and the one a
    /// test's panes are in unless it says otherwise is always among them —
    /// so a provider holding no pane still runs one session and answers for
    /// it, which is a provider that answered and not one that did not.
    #[derive(Default)]
    pub struct Fake {
        sessions: Option<RunFailure>,
        panes: Vec<Pane>,
        unanswering: BTreeMap<String, RunFailure>,
        listed_by_a_process: bool,
        started_at: Option<SystemTime>,
        starting_unseen: Option<String>,
        asked: Mutex<Vec<Asked>>,
    }

    impl Fake {
        /// A provider holding `panes`, with nothing staged to read and every
        /// focus succeeding.
        pub fn holding(panes: Vec<Pane>) -> Self {
            Self {
                panes,
                ..Self::default()
            }
        }

        /// A provider that fails to say which sessions it runs, rather than
        /// answering — the two states a run is in when it has no panes,
        /// told apart by the kind.
        pub fn unlistable(failure: RunFailure) -> Self {
            Self {
                sessions: Some(failure),
                ..Self::default()
            }
        }

        /// This provider, with `session` among the ones it runs and failing
        /// to list its panes rather than answering.
        pub fn not_answering_for(mut self, session: &str, failure: RunFailure) -> Self {
            self.unanswering.insert(session.to_string(), failure);
            self
        }

        /// This provider, starting a process for each listing, keeping the
        /// sessions it listed and saying when each server started, as herdr
        /// does.
        pub fn listed_by_a_process(mut self) -> Self {
            self.listed_by_a_process = true;
            self.started_at.get_or_insert(SystemTime::UNIX_EPOCH);
            self
        }

        /// This provider, with the server of each session started at `at`.
        pub fn started_at(mut self, at: SystemTime) -> Self {
            self.started_at = Some(at);
            self
        }

        /// This provider, unable to say when any server started.
        pub fn started_at_no_known_time(mut self) -> Self {
            self.started_at = None;
            self
        }

        /// A provider running `session` with one pane in it, started unseen.
        pub fn with_a_session_started_unseen(session: &str) -> Self {
            Self::holding(vec![in_session(
                pane("w:p1", "/srv/work", PaneStatus::Idle),
                session,
            )])
            .starting_unseen(session)
        }

        /// This provider, with `session` started since it last listed the
        /// ones it runs and nothing to say so.
        pub fn starting_unseen(mut self, session: &str) -> Self {
            self.starting_unseen = Some(session.to_string());
            self
        }

        /// Every question this provider has been asked, in order.
        pub fn asked(&self) -> Vec<Asked> {
            self.asked
                .lock()
                .expect("no test panics holding this")
                .clone()
        }

        fn note(&self, question: Asked) {
            self.asked
                .lock()
                .expect("no test panics holding this")
                .push(question);
        }
    }

    impl Agents for Fake {
        fn name(&self) -> &'static str {
            THE_FAKE
        }

        fn sessions(&self) -> Result<Vec<String>, RunFailure> {
            let mut sessions = self.sessions_now()?;
            sessions.retain(|session| self.starting_unseen.as_ref() != Some(session));
            Ok(sessions)
        }

        fn sessions_now(&self) -> Result<Vec<String>, RunFailure> {
            self.note(Asked::Sessions);
            if let Some(failure) = &self.sessions {
                return Err(failure.clone());
            }
            let mut sessions = vec![A_SESSION.to_string()];
            for session in self
                .panes
                .iter()
                .map(|pane| &pane.session)
                .chain(self.unanswering.keys())
            {
                if !sessions.contains(session) {
                    sessions.push(session.clone());
                }
            }
            Ok(sessions)
        }

        fn list(&self, session: &str) -> Result<Vec<Pane>, RunFailure> {
            self.note(Asked::List {
                session: session.to_string(),
            });
            if let Some(failure) = self.unanswering.get(session) {
                return Err(failure.clone());
            }
            Ok(self
                .panes
                .iter()
                .filter(|pane| pane.session == session)
                .cloned()
                .collect())
        }

        fn keeps_its_sessions(&self) -> bool {
            self.listed_by_a_process
        }

        fn server_started_at(&self, _session: &str) -> Option<SystemTime> {
            self.started_at
        }
    }
}
