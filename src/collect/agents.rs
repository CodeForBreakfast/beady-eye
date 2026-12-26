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

use crate::collect::run::{LeftRunning, RunFailure};
use crate::model::types::{Pane, PaneKey};

/// The agent provider: the sessions on this machine, the panes each holds,
/// and the one thing `bdi` does to one of them.
///
/// `Send + Sync` because a run holds one of these and asks it from two
/// threads — the collection asks `sessions` and `list` while the tail asks
/// `read`.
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

    /// Whether listing `session` starts a process, which costs enough that a
    /// view keeps the answer for a while rather than ask at every collection.
    fn listing_starts_a_process(&self, _session: &str) -> bool {
        false
    }

    /// When the server answering for `session` started, where the provider
    /// can say without starting a process. A session under the same name
    /// whose server started at another time holds other panes.
    fn server_started_at(&self, _session: &str) -> Option<SystemTime> {
        None
    }

    /// The last `lines` rows one pane drew, in the styling it drew them in.
    fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure>;

    /// Bring a pane to the front. The only write `bdi` makes to an agent provider.
    fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure>;

    /// Hear each time a pane draws, starting with once for how it stands.
    /// Nothing where this provider cannot say, which leaves a pane to be
    /// read again and again.
    fn watch(&self, _pane: &PaneKey) -> Option<LeftRunning> {
        None
    }

    /// Nobody is reading a pane any more, so let go of anything kept open to
    /// read one with. The next `read` opens what it needs again.
    fn done_reading(&self) {}
}

/// No provider, for a run that reports nothing from a pane. It says it is
/// not installed, which is what lets the run say it read beads alone rather
/// than that every claim has nobody on it. Nothing is run to find that out.
pub struct Unasked;

impl Agents for Unasked {
    fn name(&self) -> &'static str {
        "none"
    }

    fn sessions(&self) -> Result<Vec<String>, RunFailure> {
        Err(RunFailure::not_installed(
            self.name(),
            "no provider is asked",
        ))
    }

    fn list(&self, _session: &str) -> Result<Vec<Pane>, RunFailure> {
        Ok(Vec::new())
    }

    fn read(&self, _pane: &PaneKey, _lines: u16) -> Result<Vec<String>, RunFailure> {
        Ok(Vec::new())
    }

    fn focus(&self, _pane: &PaneKey) -> Result<(), RunFailure> {
        Ok(())
    }
}

/// A provider shared between the collection that lists and the tail that
/// reads, each on its own thread, is held as one of these — so the seam
/// carries through the sharing rather than stopping at it.
impl<A: Agents + ?Sized> Agents for std::sync::Arc<A> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    fn sessions(&self) -> Result<Vec<String>, RunFailure> {
        (**self).sessions()
    }

    fn sessions_now(&self) -> Result<Vec<String>, RunFailure> {
        (**self).sessions_now()
    }

    fn keeps_its_sessions(&self) -> bool {
        (**self).keeps_its_sessions()
    }

    fn list(&self, session: &str) -> Result<Vec<Pane>, RunFailure> {
        (**self).list(session)
    }

    fn listing_starts_a_process(&self, session: &str) -> bool {
        (**self).listing_starts_a_process(session)
    }

    fn server_started_at(&self, session: &str) -> Option<SystemTime> {
        (**self).server_started_at(session)
    }

    fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
        (**self).read(pane, lines)
    }

    fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure> {
        (**self).focus(pane)
    }

    fn watch(&self, pane: &PaneKey) -> Option<LeftRunning> {
        (**self).watch(pane)
    }

    fn done_reading(&self) {
        (**self).done_reading();
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{pane, Fake, THE_FAKE};
    use super::*;
    use crate::model::types::testing::{key, A_SESSION};
    use crate::model::types::PaneStatus;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;

    #[test]
    fn a_shared_provider_is_asked_outright_which_sessions_it_runs() {
        let shared: Arc<dyn Agents> = Arc::new(Fake::with_a_session_started_unseen("kadath"));

        assert_eq!(shared.sessions().expect("it answers"), [A_SESSION]);
        assert_eq!(
            shared.sessions_now().expect("it answers"),
            [A_SESSION, "kadath"]
        );
    }

    /// A run holds its provider as an `Arc` and asks it through that, so every
    /// question this crate ever puts to a provider goes through the forwarding
    /// impl rather than to the adapter directly. Nothing else reaches it: the
    /// collection and the tail are handed the shared one and no test of either
    /// would notice a question that stopped at the `Arc`.
    #[test]
    fn a_shared_provider_answers_as_the_one_it_holds() {
        let alone = Fake::holding(vec![pane("w:p1", "/srv/work", PaneStatus::Idle)])
            .showing("w:p1", ["what the pane drew"])
            .listed_by_a_process()
            .started_at(SystemTime::UNIX_EPOCH);
        let shared: Arc<dyn Agents> = Arc::new(alone);

        assert_eq!(shared.name(), THE_FAKE);
        assert_eq!(
            shared.sessions().expect("the provider runs one session"),
            [A_SESSION]
        );
        assert_eq!(
            shared.list(A_SESSION).expect("the provider holds one pane")[0].pane_id,
            "w:p1"
        );
        assert!(shared.listing_starts_a_process(A_SESSION));
        assert!(shared.keeps_its_sessions());
        assert_eq!(
            shared.server_started_at(A_SESSION),
            Some(SystemTime::UNIX_EPOCH)
        );
        assert_eq!(
            shared.read(&key("w:p1"), 1).expect("the pane was staged"),
            ["what the pane drew"]
        );
        assert_eq!(shared.focus(&key("w:p1")), Ok(()));
    }

    /// A focus that failed has to come back through the share as a failure.
    ///
    /// The success above cannot say so: `Ok(())` is what a forwarding impl
    /// that answered for itself and never asked would give, so the only
    /// reading that tells the two apart is a provider whose focus fails.
    #[test]
    fn a_focus_the_provider_refused_is_refused_through_the_share() {
        let refusing = Fake::holding(Vec::new()).unfocusable(RunFailure {
            kind: crate::collect::run::FailureKind::Gone,
            program: THE_FAKE.to_string(),
            detail: "the pane is not there".to_string(),
            unreadable: None,
            ran: None,
        });
        let shared: Arc<dyn Agents> = Arc::new(refusing);

        assert_eq!(
            shared.focus(&key("w:gone")).map_err(|failure| failure.kind),
            Err(crate::collect::run::FailureKind::Gone)
        );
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
        Read { pane: PaneKey, lines: u16 },
        Focus { pane: PaneKey },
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
        reads: BTreeMap<PaneKey, Result<Vec<String>, RunFailure>>,
        focus: Option<RunFailure>,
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

        /// Reading `pane` answers with `lines`.
        pub fn showing<'a>(mut self, pane: &str, lines: impl IntoIterator<Item = &'a str>) -> Self {
            self.reads.insert(
                crate::model::types::testing::key(pane),
                Ok(lines.into_iter().map(str::to_string).collect()),
            );
            self
        }

        /// Every focus fails rather than succeeding.
        pub fn unfocusable(mut self, failure: RunFailure) -> Self {
            self.focus = Some(failure);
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

    /// A read nobody staged, said the way a provider says a pane it has never
    /// heard of.
    fn no_such_pane(pane: &PaneKey) -> RunFailure {
        RunFailure {
            kind: crate::collect::run::FailureKind::Gone,
            program: THE_FAKE.to_string(),
            detail: format!("no test staged a read of {} in {}", pane.id, pane.session),
            unreadable: None,
            ran: None,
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

        fn listing_starts_a_process(&self, _session: &str) -> bool {
            self.listed_by_a_process
        }

        fn server_started_at(&self, _session: &str) -> Option<SystemTime> {
            self.started_at
        }

        fn read(&self, pane: &PaneKey, lines: u16) -> Result<Vec<String>, RunFailure> {
            self.note(Asked::Read {
                pane: pane.clone(),
                lines,
            });
            self.reads
                .get(pane)
                .cloned()
                .unwrap_or_else(|| Err(no_such_pane(pane)))
        }

        fn focus(&self, pane: &PaneKey) -> Result<(), RunFailure> {
            self.note(Asked::Focus { pane: pane.clone() });
            self.focus.clone().map_or(Ok(()), Err)
        }
    }
}
