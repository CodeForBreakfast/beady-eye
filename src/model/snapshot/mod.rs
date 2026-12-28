//! What one collection saw, as the view is handed it: the trees it drew,
//! and everything it could not.
//!
//! One module for how a snapshot is built from what the collectors returned,
//! and one for which of its trees the filter shows and in what order. What is
//! left here is the shape itself — what a snapshot holds, and what it can be
//! asked about what it holds.

mod build;
mod filter;
mod listing;

#[cfg(feature = "testing")]
pub use build::said_by;
pub use build::{build, build_tree, on_no_bead, Said};
pub use listing::{DependencyListing, Listing, Only, ReadyListing};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::config::Scope;
use crate::model::anomaly::Anomaly;
use crate::model::badges::{Badged, Undrawn};
use crate::model::edges::Related;
use crate::model::join::{AgentRef, BeadKey, Conflict};
use crate::model::tree::{self, Link, OrphanedDependency};
use crate::model::types::{Edge, Pane, PaneKey, PaneStatus, Printed, Status, Unreadable};
use crate::model::watching::Watching;

/// Which agent provider this run read, and how that went.
///
/// Which tier `bdi` is reading follows from the state: with no panes there is
/// no agent to join and no filter to apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentProvider {
    /// What the provider calls itself, so a consumer knows which one was
    /// asked without being told separately.
    pub provider: &'static str,
    pub state: ProviderState,
    /// Every session the provider said it was running, and whether each
    /// answered for its panes. Empty where the provider never said: a
    /// session is a fact to draw, and the panes of the ones that answered
    /// are drawn whatever the others did.
    pub sessions: Vec<Session>,
    /// The agent the provider named in each pane it listed, where it named
    /// one. Not drawn and not published: the tail finds a pane's crop by it.
    #[serde(skip)]
    pub pane_agents: BTreeMap<PaneKey, String>,
}

impl AgentProvider {
    pub fn answering(provider: &'static str, sessions: Vec<Session>, panes: &[Pane]) -> Self {
        Self {
            provider,
            state: ProviderState::Answering,
            sessions,
            pane_agents: panes
                .iter()
                .filter_map(|pane| Some((pane.key(), pane.agent.clone()?)))
                .collect(),
        }
    }

    /// The agent the provider named in `pane`, where it named one.
    pub fn agent_in(&self, pane: &PaneKey) -> Option<&str> {
        self.pane_agents.get(pane).map(String::as_str)
    }

    /// Whether this says what `other` does of how asking for the panes went,
    /// whichever agents were in them.
    pub fn answered_as(&self, other: &AgentProvider) -> bool {
        let Self {
            provider,
            state,
            sessions,
            pane_agents: _,
        } = self;
        *provider == other.provider && *state == other.state && *sessions == other.sessions
    }

    /// The sessions the provider named and that did not answer for their
    /// panes, each a finding said at the foot.
    pub fn unanswered(&self) -> impl Iterator<Item = &str> {
        self.sessions
            .iter()
            .filter(|session| session.state == SessionState::NotAnswering)
            .map(|session| session.name.as_str())
    }
}

/// One session the provider runs, and whether it answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    pub name: String,
    pub state: SessionState,
}

/// How one session's listing went. Two states rather than the provider's
/// three: a session the provider named is there, so it is answering or it is
/// a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionState {
    /// It answered, so its panes are every pane it holds.
    Answering,
    /// It is running and did not answer. A finding, said at the foot.
    NotAnswering,
}

/// What a provider is called where a test does not care which one answered.
#[cfg(feature = "testing")]
pub const A_PROVIDER: &str = "a provider";

/// One of the three states, over a provider a test does not name.
///
/// Which provider answered changes nothing the model decides or the view
/// draws — only the state does — so a test about either says the state and
/// leaves the name alone.
#[cfg(feature = "testing")]
pub fn a_provider(state: ProviderState) -> AgentProvider {
    AgentProvider {
        provider: A_PROVIDER,
        state,
        sessions: Vec::new(),
        pane_agents: BTreeMap::new(),
    }
}

/// How a run's agent provider went.
///
/// Three states rather than two, because a machine with no provider is not a
/// machine whose provider stopped working. *Absent* is where every reader
/// with a tracker and nothing else stands, and it is not a finding: "degrade,
/// never disappear" is about something the reader has that broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderState {
    /// It answered, so the panes are every pane there is.
    Answering,
    /// It is installed and did not answer. A finding, said at the foot.
    NotAnswering,
    /// Nothing is installed to answer. Said once, in the tail band, and
    /// nowhere else.
    Absent,
}

impl ProviderState {
    /// Whether this run holds pane facts at all.
    ///
    /// A rule that reads a pane's *absence* can only be evaluated where
    /// something answered for panes; where nothing did, the absence is the
    /// reader's ignorance rather than anything about the bead. Both states
    /// that are not `Answering` are told to the reader in the tail band and
    /// the foot, so a rule falling silent here hides nothing.
    pub fn answered(self) -> bool {
        self == ProviderState::Answering
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Filter {
    LiveAgents,
    All,
}

/// Why a tracker could not be read, in `bdi`'s own words rather than bd's:
/// bd names the database and the SQL user when it refuses a credential, so
/// nothing it wrote about a failure `bdi` can name is carried this far.
///
/// `Parse` carries more, and what it carries is not bd's account of anything.
/// bd names the database and the user on *stderr*, when it refuses a
/// credential and exits non-zero; a parse failure is a run that succeeded, so
/// what would not read is bd's stdout — the tracker's own rows, which `bdi`
/// draws.
///
/// `Unavailable` carries bd's own words only where `bdi` cannot name the
/// failure, because then they are all the reader has, and where the tracker
/// did not answer, because only they say how. They go to whoever runs `bdi`,
/// whose database and user they are, with the password taken out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum TrackerFailure {
    /// The project asked to be read in a captured environment — by the command
    /// its config names, or by the `.envrc` in its own directory — and `bdi`
    /// could not produce one, so it read nothing.
    ///
    /// One of the two that are not about bd, and no bd ran for this project at
    /// all. That is deliberate rather than incidental — the bd on `bdi`'s own
    /// `PATH` is not the bd the project asked to be read with, and opening a
    /// tracker with the wrong one migrates its schema wherever that bd is older
    /// than 1.3.0.
    ///
    /// It carries the `error` the operating system refused to start the
    /// environment command with, where it refused, and nothing the command
    /// wrote.
    NoEnvironment {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The project's own `credential_command` would not run, so the tracker
    /// was never opened.
    ///
    /// The other of the two that is not about bd, and for the same reason: no
    /// bd ran for this project either. Opening a tracker settles the
    /// environment and then produces the credential, and a failure at either
    /// step returns before there is anything to ask bd.
    ///
    /// It carries no kind, where a bd that ran and would not answer carries
    /// seven. The kinds are about the machine's `sh` and the tracker it never
    /// reached, and none of them is what the reader does next — which is to go
    /// and look at the command they wrote in config. Two would actively
    /// mislead: the usual failure is a helper `sh` cannot find, whose stderr
    /// matches no phrase list and so arrives as `Unavailable`, and a command
    /// whose own words happen to match one arrives as `Auth` claiming a
    /// tracker refused a credential it was never offered.
    NoCredential,
    /// The watcher the run read through had given no answer for the project
    /// when the run stopped waiting, and was still there. The run asked bd
    /// nothing, because the watcher is reading the tracker already.
    StillReading,
    /// The tracker refused the credential it was given.
    ///
    /// This and every kind after it but `Parse` carries the `command` bd
    /// failed on: the arguments `bdi` gave it, quoted as a shell needs them,
    /// with the password taken out. A failure that did not come from a run
    /// of bd has none.
    Auth {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// The tracker did not answer, or bd failed for a reason `bdi` cannot
    /// place. A tracker that did not answer is `unanswered` where bd said
    /// so, and is the only kind besides the second that carries what bd
    /// `said`, because only those words say how it did not answer. The second
    /// carries them because they are all a reader has to go on. Each has the
    /// password taken out.
    Unavailable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        said: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        unanswered: bool,
    },
    /// Nothing is installed under bd's name for the tracker to be read with.
    NotInstalled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
    /// bd never ran, and whether bd is there was not established: a `PATH`
    /// entry nothing may search hides bd and a machine with no bd alike.
    /// It carries the `error` the operating system refused to start bd with.
    Unstartable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// bd is there and never ran: no execute bit, a dangling symlink, a
    /// project directory that is not there to run it in. It carries what
    /// `Unstartable` does.
    InstalledUnstartable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// bd answered with something `bdi` cannot read, and where in the answer
    /// the reader will find it.
    Parse(Unreadable),
    /// bd does not know a flag `bdi` uses, so it refused the command line
    /// before reading anything: a bd below the floor README states.
    UnknownFlag {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
}

impl TrackerFailure {
    /// Whether `self` fails the way `other` does, whichever command it came
    /// from and whatever bd or the system said of it. A tracker polled while
    /// it fails fails from whichever read failed first, in words that can
    /// name the moment, and is still failing the same way.
    pub fn fails_as(&self, other: &Self) -> bool {
        self.as_failed() == other.as_failed()
    }

    /// `self` without its command or what was said of it, keeping whether
    /// it is a failure `bdi` cannot place or a tracker that did not answer.
    fn as_failed(&self) -> Self {
        let mut failed = self.clone();
        match &mut failed {
            Self::NoCredential | Self::StillReading | Self::Parse(_) => {}
            Self::NoEnvironment { error } => *error = None,
            Self::Auth { command }
            | Self::NotInstalled { command }
            | Self::UnknownFlag { command } => *command = None,
            Self::Unavailable {
                command,
                said,
                unanswered,
            } => {
                *command = None;
                *said = (said.is_some() && !*unanswered).then(String::new);
                *unanswered = false;
            }
            Self::Unstartable { command, error }
            | Self::InstalledUnstartable { command, error } => {
                *command = None;
                *error = None;
            }
        }
        failed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrackerState {
    Ok,
    Unreachable(TrackerFailure),
    /// The tracker answered, and its answer holds no bead of this id. Only a
    /// root named outright — in config or on the command line — can be here:
    /// a discovered root came out of the same tracker's answers.
    RootNotFound,
}

/// What bd knows about dependencies that a dep-tree row does not carry: a row
/// holds its tree parent, not its blocker set. Both are asked for and never
/// inferred.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Readiness {
    pub ready: BTreeSet<String>,
    pub blocked_by: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub total: usize,
    pub finished: usize,
    pub live_agents: usize,
    /// Beads carrying at least one anomaly, not rules fired. Every other count
    /// here counts beads, and a header's warning count sends a reader looking
    /// for that many rows.
    pub anomalies: usize,
}

impl Counts {
    /// The beads a tree still holds a call on. A closed or pinned one is a
    /// row on the screen and nothing anybody has left to do.
    pub(crate) fn unfinished(&self) -> usize {
        self.total - self.finished
    }

    /// What these beads add up to, each counted once.
    ///
    /// A bead drawn once for every way down to it is still one bead, and every
    /// count here is a count of beads: a line over the rows would name more
    /// work than the tracker holds and send a reader hunting for copies. That
    /// holds over one tree's nodes and over a project's trees alike — a root's
    /// orphaned-dependency children stand in every tree of its project, so a project line
    /// that added its trees' counts would name them once per tree.
    pub fn over<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> Self {
        let mut counted = BTreeSet::new();
        let once: Vec<&Node> = nodes
            .into_iter()
            .filter(|node| counted.insert(node.key()))
            .collect();
        Counts {
            total: once.len(),
            finished: once.iter().filter(|n| n.status.is_finished()).count(),
            live_agents: once.iter().filter(|n| n.agent.is_some()).count(),
            anomalies: once.iter().filter(|n| !n.anomalies.is_empty()).count(),
        }
    }
}

/// One bead as its tree draws it: what the tracker said of it, and what the
/// join and the rules added.
///
/// A bead is drawn once for every way down to it, and this is the bead and
/// not the copy: where a copy sits, and by which kind of edge, belongs to the
/// way down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Node {
    /// The project whose tracker holds the bead. Its own project's, which is
    /// not the tree's where the tree reached it through a bead waiting on it.
    pub project: String,
    pub id: String,
    pub title: String,
    pub status: Status,
    pub issue_type: String,
    pub priority: u8,
    /// Open, with every dependency satisfied. From `bd ready`, which is the
    /// only thing that knows.
    pub ready: bool,
    /// The beads this one waits on that some answer read as unfinished. A
    /// blocker in a project that was not read is in `orphaned_dependencies`
    /// instead, and still keeps the bead from being ready.
    pub blocked_by: Vec<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    pub badges: Vec<Badged>,
    /// The configured badges that drew less than their config asked for.
    /// Reported beside the bead rather than dropped, because a badge naming a
    /// `link` is a reference, and a reference silently gone is worse than one
    /// the reader can see has gone.
    ///
    /// Not part of the JSON contract, which publishes what a tree draws.
    #[serde(skip)]
    pub undrawn: Vec<Undrawn>,
    pub agent: Option<AgentRef>,
    /// Who watches the bead besides `agent`. Not part of the JSON contract.
    #[serde(skip)]
    pub watching: Watching,
    /// Every agent session the watcher says watches the bead, sorted, the
    /// one on its claim among them. Nothing where no watcher could say.
    pub watched_by: Option<Vec<String>>,
    pub anomalies: Vec<Anomaly>,
    /// The blockers the bead waits on that no tracker holds a bead for, each
    /// drawn beneath it with why.
    pub orphaned_dependencies: Vec<OrphanedDependency>,
    /// The row as the tracker printed it, carried so the screen can show
    /// what the bead says of itself without asking the tracker again. Not
    /// part of the forest's JSON, which is the forest and not the beads'
    /// prose.
    #[serde(skip)]
    pub row: Printed,
    /// The row's `created_by`, and not the address its `owner` carries.
    #[serde(skip)]
    pub created_by: Option<String>,
    #[serde(skip)]
    pub assignee: Option<String>,
    #[serde(skip)]
    pub labels: Vec<String>,
    /// The names of the configured views that list this bead. Not part of
    /// the JSON contract.
    #[serde(skip)]
    pub views: Vec<String>,
    #[serde(skip)]
    pub created_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub updated_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub defer_until: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub due_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub lease_expires_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    pub metadata: BTreeMap<String, String>,
    /// The keys of `metadata` whose values were written as JSON other than a
    /// string.
    #[serde(skip)]
    pub metadata_not_strings: BTreeSet<String>,
    /// The repository a gate naming none of its own waits in, which is its
    /// project's. Nothing for a gate naming one, a gate gh is not asked
    /// about, and every other bead.
    #[serde(skip)]
    pub project_repo: Option<String>,
    #[serde(skip)]
    pub parent: Option<Related>,
    #[serde(skip)]
    pub depends_on: Vec<Related>,
    #[serde(skip)]
    pub children: Vec<Related>,
    #[serde(skip)]
    pub blocks: Vec<Related>,
}

impl Node {
    /// What the bead is known by wherever it is drawn.
    pub fn key(&self) -> BeadKey {
        BeadKey {
            project: self.project.clone(),
            id: self.id.clone(),
        }
    }

    /// The bead this one hangs beneath by its parent-child edge, if any.
    pub fn parent_key(&self) -> Option<BeadKey> {
        let parent = self.parent.as_ref()?;
        Some(BeadKey {
            project: parent.project.as_ref().unwrap_or(&self.project).clone(),
            id: parent.id.clone(),
        })
    }

    /// What the bead says of itself, where it says anything.
    pub fn description(&self) -> Option<String> {
        self.row.text("description")
    }

    /// Everything noted on the bead, where anything has been.
    pub fn notes(&self) -> Option<String> {
        self.row.text("notes")
    }

    /// Whether this is the bead `key` names.
    pub fn is(&self, key: &BeadKey) -> bool {
        self.id == key.id && self.project == key.project
    }

    /// Whether bd's `human` commands answer the bead: it is labelled as
    /// needing a human, and it is not closed.
    pub fn awaits_a_human(&self) -> bool {
        self.status != Status::Closed && self.needs_a_human()
    }

    /// Whether the bead is labelled as needing a human, closed or not.
    pub fn needs_a_human(&self) -> bool {
        self.labels
            .iter()
            .any(|label| label == crate::collect::bd::NEEDS_A_HUMAN)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    pub project: String,
    pub root: String,
    pub title: String,
    pub counts: Counts,
    pub tracker: TrackerState,
    /// Every bead the tree draws, once each: the root first, then the rest in
    /// the order a walk down from it first reaches them.
    pub beads: Vec<Node>,
    /// The ways down from each of `beads` to the beads beneath it, in render
    /// order. A bead is drawn once for every way down to it, so the tree the
    /// screen shows is this unrolled from the root — and `--json` writes it
    /// that way, as `nodes`.
    pub children: Vec<Vec<Link>>,
    /// Ids in `beads` naming work the tracker's answer does not hold — most
    /// often a parent that was deleted. A bead this tree does not draw is not
    /// reported here, whatever its own dependencies are missing.
    pub orphaned_dependencies: Vec<String>,
    /// Ids whose own descendants lead back to them. Each is still in
    /// `beads`, drawn where the loop was cut.
    pub cycles: Vec<String>,
}

/// A tree is written the way it is drawn: `nodes` is the beads unrolled into
/// render order, one row for every way down to a bead, each carrying the
/// depth and the edge that way down gives it. The tree holds each bead once
/// and unrolls only here, because the unrolled shape can be very much larger
/// than the tree and `--json` is the one consumer that wants the whole of it.
impl Serialize for Tree {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tree = serializer.serialize_struct("Tree", 8)?;
        tree.serialize_field("project", &self.project)?;
        tree.serialize_field("root", &self.root)?;
        tree.serialize_field("title", &self.title)?;
        tree.serialize_field("counts", &self.counts)?;
        tree.serialize_field("tracker", &self.tracker)?;
        tree.serialize_field("nodes", &self.unrolled())?;
        tree.serialize_field(
            "beads_with_orphaned_dependencies",
            &self.orphaned_dependencies,
        )?;
        tree.serialize_field("cycles", &self.cycles)?;
        tree.end()
    }
}

/// One row of `nodes`: a bead at one of its places. Every field of the bead,
/// with `depth` and `edge` — the two that belong to the place rather than
/// the bead — where the contract puts them.
#[derive(Serialize)]
struct Drawn<'a> {
    project: &'a str,
    id: &'a str,
    title: &'a str,
    status: &'a Status,
    issue_type: &'a str,
    priority: u8,
    depth: u16,
    edge: Option<Edge>,
    ready: bool,
    blocked_by: &'a [String],
    started_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    badges: &'a [Badged],
    agent: Option<&'a AgentRef>,
    watched_by: Option<&'a [String]>,
    anomalies: &'a [Anomaly],
    orphaned_dependencies: &'a [OrphanedDependency],
}

impl Tree {
    fn unrolled(&self) -> Vec<Drawn<'_>> {
        tree::unroll(&self.children)
            .into_iter()
            .map(|placed| {
                let node = &self.beads[placed.bead];
                Drawn {
                    project: &node.project,
                    id: &node.id,
                    title: &node.title,
                    status: &node.status,
                    issue_type: &node.issue_type,
                    priority: node.priority,
                    depth: placed.depth,
                    edge: placed.edge,
                    ready: node.ready,
                    blocked_by: &node.blocked_by,
                    started_at: node.started_at,
                    closed_at: node.closed_at,
                    badges: &node.badges,
                    agent: node.agent.as_ref(),
                    watched_by: node.watched_by.as_deref(),
                    anomalies: &node.anomalies,
                    orphaned_dependencies: &node.orphaned_dependencies,
                }
            })
            .collect()
    }
}

/// A project whose tracker could not be read at all. It has no root and no
/// title, and several such failures must stay apart from one another, so an
/// anonymous empty tree cannot carry it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FailedProject {
    pub project: String,
    pub tracker: TrackerFailure,
}

/// One outcome per configured project: a tree that was read, or a tracker
/// that could not be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Collected {
    pub trees: Vec<Tree>,
    pub failed_projects: Vec<FailedProject>,
    pub read_at: BTreeMap<String, DateTime<Utc>>,
    pub vouched_elsewhere: BTreeMap<String, DateTime<Utc>>,
    pub speaks_until: BTreeMap<String, DateTime<Utc>>,
    /// The projects read only for what the trees reach in them. None roots a
    /// tree, so a pane in one that no drawn bead holds is on work nothing
    /// here drew.
    pub read_for_reach: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HiddenTree {
    pub project: String,
    pub root: String,
    pub title: String,
    pub reason: &'static str,
    /// Whether the tree took findings out of the forest with it — a bead
    /// waiting on work the tracker never returned, a loop, or a bead with an
    /// anomaly on it. Hidden, the tree draws none of them, so the group
    /// holding it admits to them instead.
    /// Not part of the JSON contract, whose `hidden_trees` rows say which
    /// trees were hidden and why.
    #[serde(skip)]
    pub findings: bool,
}

/// A live pane in a configured project that no bead in it claims.
///
/// What the pane reported about itself comes with it, under the names
/// `AgentRef` gives the same things: the `display_agent` the agent in it
/// stamped, and its caption as `title`. No bead's row will say them for this
/// pane, so its own row has to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoosePane {
    pub pane: PaneKey,
    pub project: String,
    pub cwd: String,
    pub pane_status: PaneStatus,
    pub display_agent: Option<String>,
    pub title: Option<String>,
    /// Whether a claim naming this pane was read and refused, as against a
    /// pane nothing claims. The two are opposites and read alike everywhere
    /// else here: a seat that never registered and a seat whose registration
    /// `bdi` understood and would not honour both come away with no bead.
    ///
    /// Published as the fact rather than the disagreement behind it. Which
    /// disagreement it was is in `conflicts`, in full, and a consumer that
    /// had to re-derive this from there could disagree with the screen about
    /// a pane the screen has already spoken for.
    pub claim_refused: bool,
}

impl LoosePane {
    fn of(pane: &Pane, project: &str, claim_refused: bool) -> Self {
        Self {
            pane: pane.key(),
            project: project.to_string(),
            cwd: pane.cwd.display().to_string(),
            pane_status: pane.agent_status.clone(),
            display_agent: pane.display_agent.clone(),
            title: pane.caption().map(str::to_string),
            claim_refused,
        }
    }
}

/// A live pane whose directory sits under no `[[projects]]` entry. `bdi` has
/// not failed to attribute it; it has never been told the project exists, so
/// there was no tracker to look in. There is no project to name, and the
/// absence of the field is how a consumer tells this from a `LoosePane`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnconfiguredPane {
    pub pane: PaneKey,
    pub cwd: String,
    pub pane_status: PaneStatus,
}

impl UnconfiguredPane {
    fn of(pane: &Pane) -> Self {
        Self {
            pane: pane.key(),
            cwd: pane.cwd.display().to_string(),
            pane_status: pane.agent_status.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub generated_at: DateTime<Utc>,
    pub agents: AgentProvider,
    pub filter: Filter,
    /// The trees the filter shows, each shared with `collected` rather than
    /// copied out of it: a filter is a display choice, and a shown tree is
    /// held once however many lists point at it.
    pub trees: Vec<Arc<Tree>>,
    pub hidden_trees: Vec<HiddenTree>,
    pub failed_projects: Vec<FailedProject>,
    pub unattributed: Vec<LoosePane>,
    /// Panes in directories no configured project covers. Apart from
    /// `unattributed` because the fix is a config entry, not a bead.
    pub unconfigured: Vec<UnconfiguredPane>,
    pub conflicts: Vec<Conflict>,
    /// The projects here whose names git did not give, because git could not
    /// be run — named after the directory their tracker sits at the top of
    /// instead. Empty where nothing was guessed, which is every run on a
    /// machine that has git and every run a config file or `BDI_PROJECT`
    /// named the project for.
    ///
    /// Published as the projects rather than as the sentence the foot draws
    /// from it, because a name is half of every key here and a consumer
    /// holding one wants to know about *that* project. It is the same fact
    /// the status bar says, read by both from here — which is what keeps a
    /// screen and a `--json` of the same moment from qualifying differently.
    pub projects_named_without_git: Vec<String>,
    /// The projects here that a running watcher answered for from a tracker
    /// it reaches another way, or would not answer for at all, so this run
    /// read them itself. Empty where the watcher answered every project, and
    /// where no watcher was answering.
    pub unanswered_by_the_watcher: Vec<String>,
    /// The projects here whose rows are the watcher's from before the last
    /// record in the project's journal, because it had not caught up when
    /// the run stopped waiting. A run that stays never waits, so it names
    /// none.
    pub behind_the_journal: Vec<String>,
    /// Whether a watcher this run read through has gone, with none answering
    /// since, so that each project it answered for is drawn as it last said
    /// until the run reads it itself. False where a watcher is answering and
    /// where none was ever found.
    pub watcher_down: bool,
    /// The projects here whose beads' watchers the watcher did not wholly
    /// say, so that a bead of theirs may carry no `watched_by`. Every
    /// project where no watcher was answering.
    pub watched_by_unknown: Vec<String>,
    /// Every tree that was read, in the order it was read, shown or hidden.
    /// `trees` and `hidden_trees` are how the current filter divides this, and
    /// keeping it is what lets `refilter` change the filter without asking the
    /// trackers again. Not part of the JSON contract.
    #[serde(skip)]
    pub collected: Vec<Arc<Tree>>,
    /// The roots of the trees the board's focus left unbuilt. What is
    /// beneath them is unknown to this snapshot, which is not the same as
    /// nothing being there. Not part of the JSON contract: `--json` is
    /// never focused.
    #[serde(skip)]
    pub out_of_focus: Arc<BTreeSet<BeadKey>>,
    /// When each configured project's tracker was last read.
    ///
    /// Not `generated_at`, which is when the snapshot was drawn. A refresh
    /// naming one project draws every project, and the ones it did not read
    /// keep the rows of whatever read last touched them — so one time for the
    /// whole snapshot would date those rows to a read that never saw them.
    /// Not part of the JSON contract: `--json` is one whole collection and
    /// nothing else, so `generated_at` answers this for a consumer.
    #[serde(skip)]
    pub read_at: BTreeMap<String, DateTime<Utc>>,
    /// When another process last vouched for each project this run
    /// answered from what that process read, rather than reading it itself.
    /// Not part of the JSON contract, as `read_at` is not.
    #[serde(skip)]
    pub vouched_elsewhere: BTreeMap<String, DateTime<Utc>>,
    /// When each project's standing read stops speaking for its tracker with
    /// nothing written — the soonest `defer_until` it held back — for the
    /// projects whose read holds one back.
    ///
    /// Carried for the loop, which asks for a project again at this instant
    /// where it is sooner than the poll would. Not part of the JSON contract:
    /// a `--json` consumer is handed the `defer_until`s themselves.
    #[serde(skip)]
    pub speaks_until: BTreeMap<String, DateTime<Utc>>,
    /// When every session running was last asked for its panes, with nothing
    /// kept from an earlier listing, or nothing where that has not been done
    /// or no provider answered. A release waits for one, because a session
    /// can start with nothing to show for it. Not part of the JSON contract.
    #[serde(skip)]
    pub agents_listed_at: Option<DateTime<Utc>>,
    /// When the next listing is due, where this was drawn from one kept from
    /// an earlier collection. Carried for the loop, which has the agents
    /// listed then whatever else it is waiting for. Not part of the JSON
    /// contract.
    #[serde(skip)]
    pub agents_due_at: Option<DateTime<Utc>>,
    /// The projects read for this only because the panes had come to name
    /// other beads in them, which nothing asked for. Carried for the loop,
    /// which asks for each again from the read it last had. Not part of the
    /// JSON contract.
    #[serde(skip)]
    pub read_for_a_pane: BTreeSet<String>,
    /// Every project the config names, in the order it names them —
    /// including the ones no collection has reached yet.
    ///
    /// The trees say which projects were read, and until one is read a
    /// project has no tree to be found in. So this is what the first frame of
    /// a run is drawn from: a forest of every project, each waiting on the
    /// collection that will fill it in. It is also what fixes the order the
    /// projects are drawn in, which the trees could only imply.
    ///
    /// Not part of the JSON contract. `--json` is one whole collection, and a
    /// project drawn before its collection returns is a thing only the view
    /// ever sees.
    #[serde(skip)]
    pub projects: Vec<String>,
    /// The name of every view the config defines, in the order it names
    /// them. Not part of the JSON contract.
    #[serde(skip)]
    pub views: Vec<String>,
    /// Which of the configured projects this run reads, and what chose
    /// them. The view says so on the screen where the directory chose, and
    /// nothing where the reader typed the scope. Not part of the JSON
    /// contract: which projects were read is in the trees.
    #[serde(skip)]
    pub scope: Scope,
}

impl Snapshot {
    /// Whether `other` says what this does of everything but when: the same
    /// work, the same agents and the same projects read, whatever the
    /// instants they were read and drawn at.
    pub fn says_the_same_as(&self, other: &Snapshot) -> bool {
        let Snapshot {
            generated_at: _,
            read_at,
            vouched_elsewhere: _,
            speaks_until: _,
            agents_listed_at: _,
            agents_due_at: _,
            read_for_a_pane: _,
            agents,
            filter,
            trees,
            hidden_trees,
            failed_projects,
            unattributed,
            unconfigured,
            conflicts,
            projects_named_without_git,
            unanswered_by_the_watcher,
            behind_the_journal,
            watcher_down,
            watched_by_unknown,
            collected,
            out_of_focus,
            projects,
            views,
            scope,
        } = self;
        *agents == other.agents
            && *filter == other.filter
            && *failed_projects == other.failed_projects
            && *unattributed == other.unattributed
            && *unconfigured == other.unconfigured
            && *conflicts == other.conflicts
            && *projects_named_without_git == other.projects_named_without_git
            && *unanswered_by_the_watcher == other.unanswered_by_the_watcher
            && *behind_the_journal == other.behind_the_journal
            && *watcher_down == other.watcher_down
            && *watched_by_unknown == other.watched_by_unknown
            && *out_of_focus == other.out_of_focus
            && *projects == other.projects
            && *views == other.views
            && *scope == other.scope
            && read_at.keys().eq(other.read_at.keys())
            && *hidden_trees == other.hidden_trees
            && *trees == other.trees
            && *collected == other.collected
    }

    /// Whether every tree collected is one `other` holds too, rather than
    /// one built again.
    pub fn shares_its_trees_with(&self, other: &Snapshot) -> bool {
        self.collected.len() == other.collected.len()
            && self
                .collected
                .iter()
                .zip(&other.collected)
                .all(|(mine, theirs)| Arc::ptr_eq(mine, theirs))
    }

    /// The panes on no bead as `panes` have them now, where each is held as it
    /// was when this was drawn and so is on no bead still.
    pub fn on_no_bead_in(&self, panes: &[Pane]) -> (Vec<LoosePane>, Vec<UnconfiguredPane>) {
        let listed = |key: &PaneKey| {
            panes
                .iter()
                .find(|pane| pane.pane_id == key.id && pane.session == key.session)
        };
        let unattributed = self.unattributed.iter().filter_map(|was| {
            let pane = listed(&was.pane)?;
            Some(LoosePane::of(pane, &was.project, was.claim_refused))
        });
        let unconfigured = self.unconfigured.iter();
        let unconfigured = unconfigured.filter_map(|was| listed(&was.pane));
        (
            unattributed.collect(),
            unconfigured.map(UnconfiguredPane::of).collect(),
        )
    }

    /// The projects a run is about, before any of them has been read.
    ///
    /// What the first frame of a run is drawn from. Every other field is
    /// empty because nothing has answered yet, and `read_at` being empty is
    /// what says so: a project absent from it has not been read, as against
    /// read and found to hold nothing.
    ///
    /// The filter is carried in because `Forest::refresh` re-filters every
    /// snapshot that arrives with the filter the forest already holds, so the
    /// one this frame is built with is the one every later collection is
    /// shown through.
    ///
    /// The provider reads as answering because nothing has asked it. Either
    /// other state is something to say on the screen, and saying it here
    /// would say it before `bdi` had spoken to the provider at all.
    /// How the projects were named is carried from the first frame, because
    /// their names are on that frame: the forest is drawn from `projects`
    /// before anything has been read, and a name the reader is looking at is
    /// a name they should already know was guessed.
    pub fn awaiting(
        projects: Vec<String>,
        projects_named_without_git: Vec<String>,
        provider: &'static str,
        scope: Scope,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> Self {
        Snapshot {
            generated_at: now,
            agents: AgentProvider::answering(provider, Vec::new(), &[]),
            filter,
            trees: Vec::new(),
            hidden_trees: Vec::new(),
            failed_projects: Vec::new(),
            unattributed: Vec::new(),
            unconfigured: Vec::new(),
            conflicts: Vec::new(),
            projects_named_without_git,
            unanswered_by_the_watcher: Vec::new(),
            behind_the_journal: Vec::new(),
            watcher_down: false,
            watched_by_unknown: Vec::new(),
            collected: Vec::new(),
            out_of_focus: Arc::default(),
            read_at: BTreeMap::new(),
            vouched_elsewhere: BTreeMap::new(),
            speaks_until: BTreeMap::new(),
            agents_listed_at: None,
            agents_due_at: None,
            read_for_a_pane: BTreeSet::new(),
            projects,
            views: Vec::new(),
            scope,
        }
    }

    /// Whether every root of a project answered the last time it was read.
    ///
    /// One answer for a project whose roots can disagree, and it is the worse
    /// of them: a project with one root unreachable and three fine is on the
    /// screen short of that root's rows, and saying the collection went well
    /// would be a claim about work nothing drew.
    ///
    /// A project with no tree at all reads as whole. Nothing refused — its
    /// tracker never answered for a root, which is a failed project and is
    /// reported as one.
    pub fn every_root_read(&self, project: &str) -> bool {
        self.trees
            .iter()
            .filter(|tree| tree.project == project)
            .all(|tree| tree.tracker == TrackerState::Ok)
    }

    /// Why the snapshot holds no bead `key` names in the tree rooted at
    /// `root`: `RootNotFound` where both trackers answered, and so answered
    /// without it, or else the failure of the one that did not answer.
    pub fn why_not_held(&self, key: &BeadKey, root: &BeadKey) -> TrackerState {
        let failed = |project: &str| {
            self.failed_projects
                .iter()
                .find(|failed| failed.project == project)
                .map(|failed| TrackerState::Unreachable(failed.tracker.clone()))
        };
        let refused = self
            .tree(root)
            .map(|tree| &tree.tracker)
            .filter(|tracker| matches!(tracker, TrackerState::Unreachable(_)))
            .cloned();
        failed(&key.project)
            .or_else(|| failed(&root.project))
            .or(refused)
            .unwrap_or(TrackerState::RootNotFound)
    }

    /// The tree a root names, shown or hidden. A filter is a display choice
    /// over what was collected, so what it hid is still in hand and still
    /// answers for itself.
    pub fn tree(&self, root: &BeadKey) -> Option<&Tree> {
        self.shared_tree(root).map(Arc::as_ref)
    }

    /// The same tree, as the snapshot shares it, for a holder that outlives
    /// the snapshot's own view of it.
    pub fn shared_tree(&self, root: &BeadKey) -> Option<&Arc<Tree>> {
        self.collected
            .iter()
            .find(|tree| tree.project == root.project && tree.root == root.id)
    }

    /// Where a key sits: the tree holding it, shown or hidden, and its place
    /// among that tree's beads. Bead ids are unique only within a tracker, so
    /// both halves of the key are matched together here and neither is ever
    /// matched alone anywhere else.
    ///
    /// The bead's own project's trees are asked first, then the trees of the
    /// projects that reach it through a bead waiting on it.
    pub fn locate(&self, key: &BeadKey) -> Option<(&Tree, usize)> {
        let trees = || self.collected.iter();
        trees()
            .filter(|tree| tree.project == key.project)
            .chain(trees().filter(|tree| tree.project != key.project))
            .find_map(|tree| {
                let at = tree.beads.iter().position(|node| node.is(key))?;
                Some((tree.as_ref(), at))
            })
    }

    /// The bead a key names.
    pub fn node(&self, key: &BeadKey) -> Option<&Node> {
        self.locate(key).map(|(tree, at)| &tree.beads[at])
    }
}

impl Tree {
    /// A root whose tracker refused to answer: known by project and id, with
    /// nothing to show beneath it.
    #[cfg(test)]
    pub fn tracker_unreachable(project: &str, root: &str, failure: TrackerFailure) -> Self {
        Self::unread(project, root, TrackerState::Unreachable(failure))
    }

    /// A root that drew no rows, with why beside it.
    pub fn unread(project: &str, root: &str, tracker: TrackerState) -> Self {
        Self {
            project: project.to_string(),
            root: root.to_string(),
            title: String::new(),
            counts: Counts::default(),
            tracker,
            beads: Vec::new(),
            children: Vec::new(),
            orphaned_dependencies: Vec::new(),
            cycles: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::bd::parse_shared_beads;
    use crate::collect::herdr::parse_agent_list;
    use crate::config::Config;
    use crate::model::edges;
    use crate::model::join::{self, Joined, Listed, ProjectRows};
    use crate::model::tree::{Assembled, Nesting};
    use crate::model::types::testing::{an_unreadable, A_SESSION};
    use crate::model::types::{Bead, Pane};
    use pretty_assertions::assert_eq;

    /// One project's tree as bd writes it. `dun-7.3` is claimed and long
    /// untouched with no pane; `dun-7.2` is closed with a pane still on it.
    pub(super) const BEADS: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic","updated_at":"2026-08-29T12:00:00Z",
       "started_at":"2026-08-20T09:00:00Z","metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.1","title":"re-point the dish","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "metadata":{"blocked_on":"human"}},
      {"id":"dun-7.2","title":"survey the mast","status":"closed",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","closed_at":"2026-08-28T09:00:00Z"},
      {"id":"dun-7.3","title":"lay the feeder cable","status":"in_progress",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":1,"issue_type":"task","updated_at":"2026-07-01T12:00:00Z"},
      {"id":"dun-7.4","title":"file the licence","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":3,"issue_type":"chore"}
    ]"#;

    /// `w:p9` is a session on no bead; `w:pF` is one outside every
    /// configured project.
    pub(super) const PANES: &str = r#"{"result":{"agents":[
      {"pane_id":"w:p1","cwd":"/srv/work/dunwich","agent_status":"working",
       "state_labels":{"working":"lifting the mast"}},
      {"pane_id":"w:p2","cwd":"/srv/work/dunwich","agent_status":"idle",
       "display_agent":"dun-7.2","title":"survey"},
      {"pane_id":"w:p9","cwd":"/srv/work/dunwich","agent_status":"blocked"},
      {"pane_id":"w:pF","cwd":"/srv/spike","agent_status":"idle"}
    ]}}"#;

    pub(super) fn cfg() -> Config {
        Config::from_toml(
            r#"
[[projects]]
name = "dunwich"
path = "/srv/work/dunwich"
credential_command = "secret dunwich"

[[projects]]
name = "ferry"
path = "/srv/work/ferry"
credential_command = "secret ferry"

[[badges]]
key = "metadata.blocked_on"
match = "human"
render = "⏸ waiting"
"#,
        )
        .expect("the config parses")
    }

    pub(super) fn now() -> DateTime<Utc> {
        "2026-08-30T12:00:00Z".parse().expect("the instant parses")
    }

    /// The root of a hand-written tree: the one row that depends on nothing.
    fn root_row(beads: &[Arc<Bead>]) -> String {
        beads
            .iter()
            .find(|b| b.dependencies.is_empty())
            .expect("a root row")
            .id
            .clone()
    }

    pub(super) fn assembled(json: &str) -> Assembled {
        let beads = parse_shared_beads(json).expect("the rows parse");
        let root = root_row(&beads);
        Nesting::of(&beads)
            .assemble(&root)
            .expect("the rows assemble")
    }

    pub(super) fn panes(json: &str) -> Vec<Pane> {
        parse_agent_list(A_SESSION, json).expect("the panes parse")
    }

    pub(super) fn joined(rows: &[Arc<Bead>], panes: &[Pane]) -> Joined {
        let cfg = cfg();
        join::resolve(
            &[ProjectRows {
                project: "dunwich",
                rows,
            }],
            Listed::all(panes),
            &cfg,
        )
    }

    /// bd's answers about dependencies. `dun-7.1` is blocked by a bead that is
    /// not in this tree at all, and `dun-7.4` is ready while `dun-7.1` — the
    /// other open bead — is not.
    pub(super) fn readiness() -> Readiness {
        Readiness {
            ready: BTreeSet::from(["dun-7.4".to_string()]),
            blocked_by: BTreeMap::from([(
                "dun-7.1".to_string(),
                vec!["dun-9".to_string(), "dun-7.3".to_string()],
            )]),
        }
    }

    pub(super) fn tree() -> Tree {
        let assembled = assembled(BEADS);
        let panes = panes(PANES);
        let mut joined = joined(&assembled.beads, &panes);
        joined.cover("dunwich", &assembled, now());
        let relations = edges::relations(&assembled.beads);
        build_tree(
            "dunwich",
            &assembled,
            &joined,
            &crate::model::snapshot::said_by("dunwich", &readiness(), &relations),
            ProviderState::Answering,
            &cfg(),
            now(),
        )
    }

    pub(super) fn built(trees: Vec<Tree>, filter: Filter) -> Snapshot {
        let panes = panes(PANES);
        let joined = joined(&assembled(BEADS).beads, &panes);
        build(
            Collected {
                trees,
                ..Collected::default()
            },
            &panes,
            &joined,
            &cfg(),
            a_provider(ProviderState::Answering),
            filter,
            now(),
        )
    }

    pub(super) fn snapshot(trees: Vec<Tree>) -> Snapshot {
        built(trees, Filter::LiveAgents)
    }

    /// `nodes` is written by hand, field by field, and a field added to a
    /// bead and not to the row would leave the JSON silently. So the row is
    /// held to the bead: every field the bead writes, with the same value,
    /// and nothing else but the two that belong to the place.
    #[test]
    fn a_row_of_nodes_carries_every_field_of_its_bead_and_its_place() {
        let t = tree();
        let json = serde_json::to_value(&t).expect("the tree serialises");
        let bead = serde_json::to_value(&t.beads[1]).expect("the bead serialises");
        let bead = bead.as_object().expect("a bead is an object");

        let row = json["nodes"][1].as_object().expect("a row is an object");
        let mut expected: BTreeSet<&str> = bead.keys().map(String::as_str).collect();
        expected.extend(["depth", "edge"]);
        assert_eq!(
            row.keys().map(String::as_str).collect::<BTreeSet<_>>(),
            expected
        );
        for (key, value) in bead {
            assert_eq!(&row[key], value, "{key}");
        }
    }

    /// And in the contract's order, which a parsed value cannot show: the
    /// two fields of the place follow `priority`.
    #[test]
    fn a_row_of_nodes_puts_its_place_after_the_beads_priority() {
        let written = serde_json::to_string(&tree()).expect("the tree serialises");

        assert!(
            written.contains(r#""priority":1,"depth":1,"edge":"parent-child","ready":false"#),
            "{written}"
        );
    }

    #[test]
    fn an_unreachable_tracker_serialises_with_its_reason() {
        let snap = build(
            Collected {
                trees: vec![Tree::tracker_unreachable(
                    "ferry",
                    "fry-3",
                    TrackerFailure::Auth { command: None },
                )],
                failed_projects: vec![FailedProject {
                    project: "dunwich".to_string(),
                    tracker: TrackerFailure::Parse(an_unreadable()),
                }],
                ..Default::default()
            },
            &[],
            &Joined::default(),
            &cfg(),
            a_provider(ProviderState::Answering),
            Filter::LiveAgents,
            now(),
        );
        let json: serde_json::Value = serde_json::to_value(&snap).expect("the snapshot serialises");

        assert_eq!(json["trees"][0]["tracker"]["unreachable"]["reason"], "auth");
        assert_eq!(json["trees"][0]["counts"]["total"], 0);

        // Every reason is an object under one key, and the one that knows
        // more writes the rest inside it, so a consumer reads one shape.
        let tracker = &json["failed_projects"][0]["tracker"];
        assert_eq!(tracker["reason"], "parse");
        assert_eq!(tracker["read"], "list");
        assert_eq!(
            tracker["cause"],
            "invalid type: null, expected a string at line 1 column 25"
        );
    }

    #[test]
    fn a_root_the_tracker_does_not_hold_serialises_as_such() {
        let snap = build(
            Collected {
                trees: vec![Tree::unread("ferry", "fry-3", TrackerState::RootNotFound)],
                ..Default::default()
            },
            &[],
            &Joined::default(),
            &cfg(),
            a_provider(ProviderState::Answering),
            Filter::All,
            now(),
        );
        let json: serde_json::Value = serde_json::to_value(&snap).expect("the snapshot serialises");

        assert_eq!(json["trees"][0]["tracker"], "root-not-found");
        assert!(json["failed_projects"]
            .as_array()
            .is_some_and(Vec::is_empty));
    }

    // ---- finding a bead across trackers -------------------------------

    /// A second tracker whose ids collide with `dunwich`'s, because bead
    /// prefixes are per-tracker and uncoordinated. The titles are what tells
    /// two beads of one id apart, and `frr-1` belongs to this project alone.
    fn ferry() -> Tree {
        let json = r#"[
          {"id":"dun-7","title":"berth the ferry","status":"open"},
          {"id":"dun-7.1","title":"paint the hull","status":"open",
           "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]},
          {"id":"frr-1","title":"lift the ramp","status":"open",
           "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}]}
        ]"#;
        build_tree(
            "ferry",
            &assembled(json),
            &Joined::default(),
            &crate::model::snapshot::said_by("ferry", &Readiness::default(), &BTreeMap::new()),
            ProviderState::Answering,
            &cfg(),
            now(),
        )
    }

    fn key(project: &str, id: &str) -> BeadKey {
        BeadKey {
            project: project.to_string(),
            id: id.to_string(),
        }
    }

    #[test]
    fn one_id_in_two_trackers_answers_for_each_project_separately() {
        let snap = built(vec![tree(), ferry()], Filter::All);

        assert_eq!(
            snap.node(&key("dunwich", "dun-7.1"))
                .map(|n| n.title.as_str()),
            Some("re-point the dish")
        );
        assert_eq!(
            snap.node(&key("ferry", "dun-7.1"))
                .map(|n| n.title.as_str()),
            Some("paint the hull")
        );
        assert_eq!(
            snap.locate(&key("ferry", "dun-7.1"))
                .map(|(t, _)| t.project.as_str()),
            Some("ferry")
        );
    }

    /// A filter is a display choice over what was collected, so a bead in a
    /// tree the filter hid is still the bead its key names: the show key on
    /// a hidden tree's row has to find it, and so does the row's own tree.
    #[test]
    fn a_bead_in_a_hidden_tree_is_still_named_by_its_key() {
        let snap = built(vec![tree(), ferry()], Filter::LiveAgents);
        assert_eq!(snap.hidden_trees.len(), 1, "{:?}", snap.hidden_trees);
        let hidden = key("ferry", &snap.hidden_trees[0].root);

        assert_eq!(
            snap.node(&hidden).map(|n| n.title.as_str()),
            Some("berth the ferry")
        );
        assert_eq!(
            snap.node(&key("ferry", "dun-7.1"))
                .map(|n| n.title.as_str()),
            Some("paint the hull")
        );
        assert_eq!(
            snap.tree(&hidden).map(|t| t.title.as_str()),
            Some("berth the ferry")
        );
        assert_eq!(
            snap.tree(&key("ferry", "dun-7.1")),
            None,
            "a bead that is not a root names no tree"
        );
    }

    #[test]
    fn a_bead_in_one_project_is_not_found_through_another_projects_key() {
        let snap = built(vec![tree(), ferry()], Filter::All);

        assert_eq!(snap.node(&key("ferry", "dun-7.4")), None);
        assert_eq!(snap.node(&key("dunwich", "frr-1")), None);
    }
}
