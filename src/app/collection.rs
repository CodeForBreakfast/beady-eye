//! The standing set of reads, and what one collection is asked to add to it.
//!
//! A collection reads what it is asked for and draws everything standing, so
//! refreshing one project and rebuilding from nothing produce the same
//! snapshot — for as long as every session answers. A collection that has
//! watched one answer knows which panes it was holding when it stops, and a
//! collection built from nothing has never seen it: that is the one thing
//! the two can disagree about, and `every_pane` is where it is decided.
//! What a read of one project costs, and what its failures mean, belongs to
//! `tracker`.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Deref;
use std::sync::{mpsc, Arc, OnceLock};
use std::time::SystemTime;

use chrono::{DateTime, TimeDelta, Utc};

use crate::collect::agents::Agents;
use crate::collect::run::{FailureKind, RunFailure};
use crate::collect::tracker::{OpenFailure, Trackers, Watches};
use crate::collect::worktree;
use crate::config::{Config, Project, Scope};
use crate::model::edges::{self, Crossed, Relations};
use crate::model::join::{self, BeadKey, Joined, Listed, OutOfReach, Places, ProjectRows};
use crate::model::snapshot::{
    self, AgentProvider, Collected, FailedProject, Filter, LoosePane, ProviderState, Said, Session,
    SessionState, Snapshot, TrackerFailure, TrackerState, Tree, UnconfiguredPane,
};
use crate::model::tree::{self, Across, Assembled, Moved, Unreachable};
use crate::model::types::{Bead, Pane};
use crate::model::watching::{self, ProjectWatchers};

use super::bearing::{Bearing, Reader, Touch};
use super::flags::{self, Flag};
use super::tracker::{
    on_the_command_line, open_failure, refresh_project, tracker_failure, ProjectWork, ReadAt,
    Refresh, RootUnread, Tailed,
};
use super::watcher::{self, Answer, BeadReadiness, Held};

/// What one project's tracker last said, and when it said it.
///
/// The time belongs to the read rather than to the collection that drew it:
/// a collection naming one project leaves every other project's `Read`
/// untouched, which is how a snapshot can say how fresh each project is
/// rather than only when it was assembled.
struct Read {
    at: DateTime<Utc>,
    /// Whether `at` is when another process vouched for what was read,
    /// rather than when this run read it.
    vouched_elsewhere: bool,
    work: Result<ProjectWork, TrackerFailure>,
    /// What the last read that answered was read against, where that could
    /// be established. The next refresh of this project skips the cascade, or
    /// asks only for what changed, against this alone.
    taken_at: Option<ReadAt>,
    /// The beads the last read to come back held, kept through any failure
    /// since, for the next read to share.
    last_read: Vec<Arc<Bead>>,
}

/// What a collection is asked to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    /// Every project, as a run that has read nothing yet must.
    Everything,
    /// One project. Every other keeps what its tracker last said.
    Project(String),
}

/// Everything the collector is asked for.
///
/// A read is one of two things rather than the only one, because a config
/// the reader has written is not a read: it draws nothing by itself, and
/// what it changes is what every read after it reads. Sending it down the
/// same channel is what puts it in order against them — the collector works
/// to it before the collection that reads under it, without either having to
/// know when the other was decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Read(Wanted),
    /// The config the collector works to from here on.
    Reloaded(Box<Config>),
    /// What the board is on from here on. What is standing is drawn again
    /// under it, over a listing of the agents where one is due, and no
    /// tracker is read for it. Every one is answered, because the loop shows
    /// no snapshot while one is unanswered.
    Focused(Focused),
    /// Whether anything drawn has moved that no project's news tells of, as
    /// [`Collection::look`] says.
    Look,
}

/// What the collector made of an ask.
#[derive(Debug, PartialEq)]
pub enum CameBack {
    Anew(Box<Snapshot>),
    /// The last drawing still says what one made now would.
    AsBefore(Looked),
}

impl From<Snapshot> for CameBack {
    fn from(snapshot: Snapshot) -> Self {
        CameBack::Anew(Box::new(snapshot))
    }
}

/// How the agents were looked at for a drawing that was not made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Looked {
    pub at: DateTime<Utc>,
    /// As [`Snapshot::agents_due_at`].
    pub agents_due_at: Option<DateTime<Utc>>,
    /// As [`Snapshot::agents_listed_at`].
    pub agents_listed_at: Option<DateTime<Utc>>,
}

/// What the board is on, as the collector is told it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Focused {
    /// The beads the board is focused on, or none.
    pub on: BTreeSet<BeadKey>,
    /// When the bead window opened, where it is on a claim whose release it
    /// could offer. The agents are listed at every look and collection
    /// meanwhile, because a release rests on the claim having no live agent.
    pub on_a_release_since: Option<DateTime<Utc>>,
}

/// A read that has been asked for and has not come back: what it is to
/// read, when it was asked for, and how long it may wait before that is
/// worth saying.
///
/// Asked for rather than in flight, because only the first of them is being
/// served. A read waiting its turn is on its way as much as the one the
/// collector has, and its project's rows have been coming since it was asked
/// for rather than since it was sent.
///
/// The instant is the whole reason this is not a bare `Wanted`. A collection
/// blocks in `Command::output()`, which has no deadline, so a tracker hung
/// for an hour hands the same thing back as one asked half a second ago —
/// nothing, for as long as it takes. A read still waiting its turn hands
/// back less than that. Stamping the ask is what lets anything downstream
/// tell those apart, and it is stamped where the ask happens rather than
/// where its effects are drawn.
///
/// The patience travels beside it rather than being looked up wherever the
/// answer is wanted, so every reader of one collection answers the same way
/// about it, and the config is read once at the edge as everything else is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Awaited {
    pub wanted: Wanted,
    pub asked_at: DateTime<Utc>,
    /// How long this may go unanswered before the project it names is
    /// reported as having stopped being read rather than as being read.
    pub patience: TimeDelta,
}

impl Awaited {
    /// Whether this has gone unanswered for longer than it may.
    pub fn unanswered_at(&self, now: DateTime<Utc>) -> bool {
        now - self.asked_at >= self.patience
    }

    /// The read among `awaited` that has been on its way to `project` for
    /// longest, or nothing where none names it.
    ///
    /// More than one can name a project, and routinely does: a whole
    /// collection names every project, so one queued behind a single project
    /// — or with one queued behind it — names that project twice over. The
    /// reader's question is how long the project's rows have been on their
    /// way, so the answer is the earliest of them.
    pub fn longest_for<'a>(awaited: &'a [Awaited], project: &str) -> Option<&'a Awaited> {
        awaited
            .iter()
            .filter(|awaited| awaited.wanted.names(project))
            .min_by_key(|awaited| awaited.asked_at)
    }
}

impl Wanted {
    /// Whether a collection asked for this names one project.
    ///
    /// Public because the screen asks it too, of the very sequence the
    /// collector is served from: what a project line says about its rows and
    /// what will be read are decided by one predicate over one list, so the
    /// two agree by construction rather than by argument.
    pub fn names(&self, project: &str) -> bool {
        match self {
            Wanted::Everything => true,
            Wanted::Project(named) => named == project,
        }
    }
}

/// A pane herdr listed, told where its directory sits in the main working
/// tree of the repository it is in.
///
/// herdr says only where the pane is. A pane in a linked worktree of a
/// project this run never asked where it is worked — one the scope left
/// out — is held by no configured path as it stands, and only the
/// filesystem can say which project it belongs to. That read happens here,
/// once per listing, because `model` is pure over what it is handed: it
/// places panes at paths that exist on no machine, and a placement that
/// asked the disk would answer differently on a machine where one of them
/// happened to exist.
fn placed(pane: Pane) -> Pane {
    let main_tree = worktree::in_the_main_working_tree(&pane.cwd);
    pane.with_cwd_in_the_main_working_tree(main_tree)
}

/// What each project's tracker last said, kept between collections.
///
/// Reading a tracker is dozens of round trips; joining what came back is a
/// pass over rows already in hand. Keeping the reads is what lets a project a
/// change message named be read on its own, and the join then runs over the
/// standing set exactly as it runs over a set read all at once — so refreshing
/// one project and rebuilding everything agree by construction rather than by
/// argument.
#[derive(Default)]
pub struct Collection {
    read: BTreeMap<String, Read>,
    /// What each session last answered with. A session that answers replaces
    /// its own entry and no other's, and one the provider has stopped
    /// running loses its.
    ///
    /// Read while the answer is young enough to stand for another, and at a
    /// collection where a session does *not* answer. A seat writes a bare
    /// pane id, and an id names a pane only within its session, so nothing in
    /// the run's own answer can place the id a silent session was holding,
    /// nor the agent session it was holding. What it last answered with can.
    last_answered: BTreeMap<String, LastAnswered>,
    /// Whether the bead window could offer a release, which has every
    /// session listed at every look and collection.
    on_a_release: bool,
    /// The flags of the last drawing that rest on a listing, or nothing
    /// before the first.
    flags: Option<BTreeSet<Flag>>,
    /// When every session was last asked for its panes with nothing kept from
    /// an earlier listing, not even which sessions there are.
    asked_outright_at: Option<DateTime<Utc>>,
    /// When the provider last said which sessions it runs.
    sessions_heard_at: Option<DateTime<Utc>>,
    /// When it was last asked so outright.
    sessions_asked_at: Option<DateTime<Utc>>,
    /// The beads the panes in hand named in each project when it was last
    /// read. Its trees are the ones those panes lead to, so panes naming
    /// others have it read again.
    named_by_panes: BTreeMap<String, BTreeSet<String>>,
    /// Where the panes in hand sit.
    places: Places,
    /// The projects the scope left out that held a drawn bead's blocker. Each
    /// is read from the collection that needed it onwards. Kept here
    /// rather than written into a config, so a config the reader rewrites
    /// does not stop them being read.
    read_on_demand: BTreeSet<String>,
    /// Set for a collection made once and never refreshed, which has no later
    /// read to compare a tracker's fingerprint against and so asks for none.
    once: bool,
    /// Each project whose tracker was opened with its events journal: where
    /// in the journal it has read to, and what the journal said since the
    /// answers were last handed over.
    journals: BTreeMap<String, Journalled>,
    /// What the collection in hand found of each project it read.
    found: BTreeMap<String, Found>,
    /// For each project a watcher was last told of, the readiness it was told
    /// of each bead where that differs from bd's own. bd's own moves only
    /// with a read of the project, so a project not read since says nothing
    /// new to a watcher unless these move.
    answered: BTreeMap<String, BTreeMap<String, BeadReadiness>>,
    /// How many reads `read` has taken in, so trees assembled from the
    /// standing set can tell when one of them has been replaced.
    reads_taken: u64,
    reached: Reached,
    /// The beads the board is focused on. Only a tree holding one of them
    /// is drawn, and every tree is where there are none.
    focus: BTreeSet<BeadKey>,
    /// The last drawing, for a collection that finds nothing it was made
    /// from has moved.
    last_drawn: Option<LastDrawn>,
    /// Each project read again since the last drawing, with the answer that
    /// was drawn from, or nothing where the project gave none then or since.
    replaced: BTreeMap<String, Option<ProjectWork>>,
}

/// Whether a read found its project's tracker had moved since the read
/// standing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// Read again, or found unreachable.
    Moved,
    /// Nothing had moved, so the read standing still speaks for it.
    Unmoved,
}

/// What the source reading for a watcher arms the next read from, once a
/// collection has told the watcher what each project had new to say.
pub struct Watched {
    /// Every project the collection reads, as a snapshot names them.
    pub projects: Vec<String>,
    /// When each project's read stops speaking for its tracker with nothing
    /// written, where it does.
    pub speaks_until: BTreeMap<String, DateTime<Utc>>,
    /// Every project whose tracker could not be reached.
    pub failed_projects: Vec<FailedProject>,
}

/// Trees, each by its project and then its root.
type ByRoot = BTreeMap<String, BTreeMap<String, Assembled>>;

/// The trees that reach into another project's answer, each kept from one
/// collection to the next until what it was assembled from changes.
#[derive(Default)]
struct Reached {
    from: Option<ReachedFrom>,
    trees: ByRoot,
    /// What the reads taken in since have moved.
    moved: Moved,
    /// The edges crossing between the answers the trees were assembled
    /// from, found when a drawing first needs them. A read that widens
    /// assembles the trees again after each round, and draws only after the
    /// last.
    edges: OnceLock<Crossed>,
    /// What each bead drawn is tied to, by its project, found when a drawing
    /// first needs it and kept while the focus stands.
    relations: OnceLock<BTreeMap<String, BTreeMap<String, Relations>>>,
}

/// What a set of trees reaching across projects was assembled from.
#[derive(PartialEq)]
struct ReachedFrom {
    reads_taken: u64,
    /// Every project that answered, and whether it draws trees of its own.
    answered: Vec<(String, bool)>,
    not_read: Vec<(String, Option<String>)>,
}

impl ReachedFrom {
    /// Whether the same projects answered and the same did not, so that a
    /// tree of one can differ from the other's only by what has moved in the
    /// answers.
    fn is_of_the_same_projects_as(&self, other: &ReachedFrom) -> bool {
        self.answered == other.answered && self.not_read == other.not_read
    }
}

/// A drawing, and what it was made from. Its trees are shared with whoever
/// was handed it, so holding it keeps no second copy of them.
struct LastDrawn {
    from: DrawnFrom,
    cfg: Config,
    /// When it stops being true with nothing it was made from moving.
    until: Option<DateTime<Utc>>,
    snapshot: Snapshot,
    bearing: Bearing,
    /// Of the beads it draws alone.
    attending: Attending,
}

/// What the agents are to the beads, wherever a drawing says it.
struct Attending {
    joined: Joined,
    /// Who watches each project's beads, for each a watcher answers for.
    watching: BTreeMap<String, ProjectWatchers>,
}

/// Beads, each by its project and its id there.
type Beads<'a> = HashSet<(&'a str, &'a str)>;

impl Attending {
    /// Whether this says of the beads `drawn`, and of the conflicts, what
    /// `last` does, which says it of those beads alone.
    fn says_as(&self, last: &Attending, drawn: &Beads<'_>) -> bool {
        let is_watched_as = |(project, last): (&String, &ProjectWatchers)| {
            self.watching.get(project).is_some_and(|now| {
                let of_the_drawn = now
                    .by_bead
                    .iter()
                    .filter(|(id, _)| drawn.contains(&(project.as_str(), id.as_str())));
                now.whole == last.whole && of_the_drawn.eq(&last.by_bead)
            })
        };
        self.joined.says_as(&last.joined, is_among(drawn))
            && self.watching.len() == last.watching.len()
            && last.watching.iter().all(is_watched_as)
    }

    /// This, of the beads `drawn` alone.
    fn of_the_beads(mut self, drawn: &Beads<'_>) -> Self {
        for (project, watchers) in &mut self.watching {
            watchers
                .by_bead
                .retain(|id, _| drawn.contains(&(project.as_str(), id.as_str())));
        }
        Self {
            joined: self.joined.of_the_beads(is_among(drawn)),
            watching: self.watching,
        }
    }
}

fn is_among<'a>(beads: &'a Beads<'a>) -> impl Fn(&BeadKey) -> bool + 'a {
    |bead| beads.contains(&(bead.project.as_str(), bead.id.as_str()))
}

impl LastDrawn {
    /// Whether the clock alone leaves this as it was drawn. A clock put back
    /// is no later moment, and what had run out may not have.
    fn stands_at(&self, now: DateTime<Utc>) -> bool {
        self.snapshot.generated_at <= now && self.until.is_none_or(|until| now < until)
    }

    /// Whether this says of every agent what a drawing over `listed` would.
    fn says_all_of(&self, listed: &Provided) -> bool {
        if self.from.listed.touch_of(listed, &self.bearing) != Touch::Nothing {
            return false;
        }
        let (unattributed, unconfigured) = self.snapshot.on_no_bead_in(&listed.panes);
        unattributed == self.snapshot.unattributed && unconfigured == self.snapshot.unconfigured
    }
}

/// Everything a drawing is made from but the reads, the config and the clock.
///
/// The watcher is heard on a thread of its own, so what it says is taken once
/// for a drawing and the drawing made from that alone. What it says meanwhile
/// is then in neither, and the next collection finds it has moved.
struct DrawnFrom {
    listed: Provided,
    filter: Filter,
    focus: BTreeSet<BeadKey>,
    /// Who watches each project's beads, for each a watcher answers for.
    watches: BTreeMap<String, Watches>,
    unanswered_by_the_watcher: BTreeSet<String>,
    behind_the_journal: BTreeSet<String>,
    watcher_down: bool,
}

impl DrawnFrom {
    /// How far this going to `later` can reach into what was drawn from it, as
    /// `bearing` says, but for the reads.
    fn touch_of(&self, later: &DrawnFrom, bearing: &Bearing) -> Touch {
        let DrawnFrom {
            listed,
            filter,
            focus,
            watches,
            unanswered_by_the_watcher,
            behind_the_journal,
            watcher_down,
        } = self;
        let is_as_before = *filter == later.filter
            && *focus == later.focus
            && *unanswered_by_the_watcher == later.unanswered_by_the_watcher
            && *behind_the_journal == later.behind_the_journal
            && *watcher_down == later.watcher_down;
        if !is_as_before {
            return Touch::Trees;
        }
        let by_watching = match *watches == later.watches {
            true => Touch::Nothing,
            false => Touch::Agents,
        };
        by_watching.max(listed.touch_of(&later.listed, bearing))
    }
}

/// What the agent provider said to one collection.
struct Provided {
    panes: Vec<Pane>,
    out_of_reach: OutOfReach,
    provider: AgentProvider,
    /// When the earlier listings this went by are due again, or nothing where
    /// every one was made now.
    due_at: Option<DateTime<Utc>>,
}

impl Provided {
    /// How far this going to `later` can reach into what was drawn from it, as
    /// `bearing` says.
    fn touch_of(&self, later: &Provided, bearing: &Bearing) -> Touch {
        let Provided {
            panes,
            out_of_reach,
            provider,
            due_at: _,
        } = self;
        if *out_of_reach != later.out_of_reach || !provider.answered_as(&later.provider) {
            return Touch::Trees;
        }
        bearing.touched_by_panes(panes, &later.panes)
    }

    /// Whether every session's panes are here, listed now or kept.
    fn is_from_every_session(&self) -> bool {
        self.provider.state.answered() && self.provider.unanswered().next().is_none()
    }
}

/// The panes one session last answered with.
struct LastAnswered {
    panes: Vec<Pane>,
    /// When, or nothing where it has been asked since and did not answer.
    at: Option<DateTime<Utc>>,
    /// When the server that answered had started, where the provider says.
    server_started_at: Option<SystemTime>,
    /// Since when it may have opened a pane no listing here shows, or nothing
    /// where each collection since it answered has asked it.
    unseen_since: Option<DateTime<Utc>>,
}

/// One project's events journal as a collection has read it.
#[derive(Default)]
struct Journalled {
    /// The last `seq` read. Nothing until a read has found where the journal
    /// ends, which reads no record, because a consumer is sent the records
    /// from when it watches and none from before.
    seq: Option<u64>,
    said: Option<watcher::Journal>,
}

impl Journalled {
    fn read(&mut self, journal: Result<Tailed, RunFailure>) {
        let records = match journal {
            Ok(Tailed::Head(head)) => {
                self.seq = Some(head);
                Vec::new()
            }
            Ok(Tailed::Records(records)) => {
                self.seq = records
                    .last()
                    .and_then(|record| record["seq"].as_u64())
                    .or(self.seq);
                records
            }
            Err(failure) => {
                // The records bd pruned are lost to every consumer, and the
                // ones it kept are read on the next poll.
                if let FailureKind::Pruned(retained) = &failure.kind {
                    self.seq = Some(retained.floor.saturating_sub(1));
                }
                self.said = Some(watcher::Journal::Unreadable(tracker_failure(&failure)));
                return;
            }
        };
        let Some(seq) = self.seq else {
            return;
        };
        let mut sent = match self.said.take() {
            Some(watcher::Journal::Read { records, .. }) => records,
            _ => Vec::new(),
        };
        sent.extend(records);
        self.said = Some(watcher::Journal::Read { records: sent, seq });
    }
}

impl Collection {
    /// Read what `wanted` names, and draw everything standing — reading as
    /// well any project the scope left out that holds a drawn bead's blocker.
    pub fn collect(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        wanted: &Wanted,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> Snapshot {
        self.drawn_after(
            cfg,
            agents,
            trackers,
            &|project| wanted.names(project),
            *wanted == Wanted::Everything,
            filter,
            now,
        )
    }

    /// Draw everything standing again, reading no tracker that has been read
    /// already.
    pub fn redraw(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> Snapshot {
        self.drawn_after(cfg, agents, trackers, &|_| false, false, filter, now)
    }

    /// Look for what would change the last drawing with no project having
    /// news, which is an agent, a session or the clock, and draw again only
    /// where one has.
    ///
    /// The agents are listed for it as they are for a collection. No project
    /// is read but one in which the panes have come to name other beads.
    pub fn look(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> CameBack {
        let heard_before = self.sessions_heard_at;
        let listed = self.listed_for(cfg, agents, false, heard_before, now);
        let stands = self
            .last_drawn
            .as_ref()
            .is_some_and(|last| last.stands_at(now) && last.says_all_of(&listed));
        if stands {
            return CameBack::AsBefore(Looked {
                at: now,
                agents_due_at: listed.due_at,
                agents_listed_at: self.asked_outright_at,
            });
        }
        self.drawn_over_agents(
            cfg,
            agents,
            trackers,
            &|_| false,
            listed,
            heard_before,
            filter,
            now,
        )
        .into()
    }

    /// Read every project as news of each would have it read.
    #[cfg(test)]
    pub(super) fn collect_news_of_every_project(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        now: DateTime<Utc>,
    ) -> Snapshot {
        self.drawn_after(cfg, agents, trackers, &|_| true, false, Filter::All, now)
    }

    /// Build every tree at the next collection, whatever has moved.
    #[cfg(test)]
    pub(super) fn forget_every_tree(&mut self) {
        self.draw_again();
        self.reached = Reached::default();
    }

    /// Draw at the next collection, whatever has moved.
    #[cfg(test)]
    pub(super) fn draw_again(&mut self) {
        self.last_drawn = None;
    }

    /// The trees reaching across projects, where nothing read since they were
    /// looked over has moved.
    #[cfg(test)]
    pub(super) fn trees_across(&self) -> Option<&ByRoot> {
        let from = self.reached.from.as_ref()?;
        (from.reads_taken == self.reads_taken).then_some(&self.reached.trees)
    }

    /// Whether every bead of those trees is the very one its project's answer
    /// holds now, rather than another copy of it.
    #[cfg(test)]
    pub(super) fn trees_across_hold_beads_as_last_read(&self) -> bool {
        self.reached.trees.iter().all(|(root_project, trees)| {
            trees.values().all(|tree| {
                tree.beads.iter().enumerate().all(|(at, bead)| {
                    let project = tree.external.get(&at).unwrap_or(root_project);
                    let work = self.read[project].work.as_ref().ok();
                    work.and_then(|work| work.nesting(project).bead(&bead.id))
                        .is_some_and(|held| Arc::ptr_eq(held, bead))
                })
            })
        })
    }

    /// Draw from here on only the trees holding one of `beads`, or every
    /// tree where there are none.
    pub fn focus_on(&mut self, beads: impl IntoIterator<Item = BeadKey>) {
        let focus = beads.into_iter().collect();
        if self.focus != focus {
            self.focus = focus;
            self.reached.relations = OnceLock::new();
        }
    }

    /// Draw from here on what `focused` says the board is on.
    pub fn told(&mut self, focused: Focused) {
        self.on_a_release = focused.on_a_release_since.is_some();
        self.focus_on(focused.on);
    }

    /// Read what `named` names, and draw everything standing, over the
    /// agents as they stand now where `listing` says to or where a listing
    /// is due, and otherwise as they were last listed.
    #[allow(clippy::too_many_arguments)]
    fn drawn_after(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        named: &(dyn Fn(&str) -> bool + Sync),
        listing: bool,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> Snapshot {
        let heard_before = self.sessions_heard_at;
        // The provider is the second tier: without its panes there is no agent
        // to join and no filter to apply, and every tracker still reads.
        //
        // Read however few projects `named` names: the join it feeds is
        // across every project, and a project with a producer is never
        // polled, so a refresh naming it is a chance the agent join gets.
        let listed = self.listed_for(cfg, agents, listing, heard_before, now);
        self.drawn_over_agents(
            cfg,
            agents,
            trackers,
            named,
            listed,
            heard_before,
            filter,
            now,
        )
    }

    /// Every pane there is, each placed in its project: as they stand now
    /// where `listing` says to, where the bead window could offer a release
    /// or where a listing is due, and otherwise as they were last listed.
    fn listed_for(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        listing: bool,
        heard_before: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Provided {
        let listed = if listing || self.on_a_release {
            self.every_pane_now(agents, heard_before, now)
        } else {
            self.every_pane(agents, cfg.tui.agent_refresh(), heard_before, now)
        };
        self.place(&listed.panes, cfg);
        listed
    }

    /// Read what `named` names, and draw everything standing over `listed`.
    ///
    /// A drawing that would flag what the last one did not is made again over
    /// the agents as they stand now, because an agent that has started or
    /// left since a listing, or that is in a session started since the
    /// sessions were listed, can be all there is to the flag.
    #[allow(clippy::too_many_arguments)]
    fn drawn_over_agents(
        &mut self,
        cfg: &Config,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        named: &(dyn Fn(&str) -> bool + Sync),
        listed: Provided,
        heard_before: Option<DateTime<Utc>>,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> Snapshot {
        let is_as_they_stand = listed.due_at.is_none();
        let mut read_for_a_pane = self.named_otherwise_by(&listed, cfg);
        let reading = |project: &str| named(project) || read_for_a_pane.contains(project);
        self.read_named(cfg, trackers, &reading, &listed, now);
        let flagged = self.flags.clone();
        let snapshot = self.drawn_over(cfg, trackers, listed, filter, now);
        let is_newly_flagged = match (&self.flags, &flagged) {
            (Some(flags), Some(flagged)) => !flags.is_subset(flagged),
            _ => false,
        };
        if is_as_they_stand || !is_newly_flagged {
            return Snapshot {
                read_for_a_pane,
                ..snapshot
            };
        }
        let listed = self.every_pane_now(agents, heard_before, now);
        self.place(&listed.panes, cfg);
        let named_otherwise = self.named_otherwise_by(&listed, cfg);
        let reading = |project: &str| named_otherwise.contains(project);
        self.read_named(cfg, trackers, &reading, &listed, now);
        read_for_a_pane.extend(named_otherwise);
        Snapshot {
            read_for_a_pane,
            ..self.drawn_over(cfg, trackers, listed, filter, now)
        }
    }

    fn place(&mut self, panes: &[Pane], cfg: &Config) {
        self.places = std::mem::take(&mut self.places).moved_on_to(panes, &cfg.projects);
    }

    /// The projects in which the panes of `listed` name other beads than the
    /// panes in hand did when it was last read. A session that did not answer
    /// may still name what it did, so without it only a bead newly named
    /// counts.
    fn named_otherwise_by(&self, listed: &Provided, cfg: &Config) -> BTreeSet<String> {
        let by_panes = named_by(&listed.panes, &self.places);
        self.widened(cfg)
            .read()
            .filter(|project| {
                self.named_by_panes
                    .get(&project.name)
                    .is_some_and(|before| {
                        let named = named_in(project, &by_panes, cfg);
                        if listed.is_from_every_session() {
                            named != *before
                        } else {
                            !named.is_subset(before)
                        }
                    })
            })
            .map(|project| project.name.clone())
            .collect()
    }

    /// Everything standing, drawn over what the agent provider said.
    fn drawn_over(
        &mut self,
        cfg: &Config,
        trackers: &dyn Trackers,
        listed: Provided,
        filter: Filter,
        now: DateTime<Utc>,
    ) -> Snapshot {
        let from = self.drawing_from(cfg, trackers, listed, filter);
        let replaced = std::mem::take(&mut self.replaced);
        let touch = self.touch_since_last_drawn(cfg, &from, &replaced, now);
        let last = self.last_drawn.take_if(|_| touch != Touch::Trees);
        let standing = last.map(|mut last| {
            last.snapshot.out_of_focus = self.left_out_since(cfg, &last, &replaced);
            last
        });
        self.last_drawn = None;
        drop(replaced);
        let drawn = match standing {
            Some(last) if touch == Touch::Nothing => {
                let on_no_bead = last.snapshot.on_no_bead_in(&from.listed.panes);
                self.handed_on(cfg, last, from, on_no_bead, now)
            }
            standing => self.drawn(cfg, trackers, from, standing, now),
        };
        self.replaced.clear();
        if self.once {
            return drawn.snapshot;
        }
        let snapshot = drawn.snapshot.clone();
        self.last_drawn = Some(drawn);
        snapshot
    }

    /// What a drawing made now is made from.
    fn drawing_from(
        &self,
        cfg: &Config,
        trackers: &dyn Trackers,
        listed: Provided,
        filter: Filter,
    ) -> DrawnFrom {
        DrawnFrom {
            listed,
            filter,
            focus: self.focus.clone(),
            watches: cfg
                .projects
                .iter()
                .filter_map(|project| {
                    Some((project.name.clone(), trackers.watches(&project.name)?))
                })
                .collect(),
            unanswered_by_the_watcher: trackers.unanswered_by_the_watcher(),
            behind_the_journal: trackers.behind_the_journal(),
            watcher_down: trackers.the_watcher_is_down(),
        }
    }

    /// How far what has moved since the last drawing can reach into it.
    /// `replaced` is each project read again since, with what it answered
    /// then.
    fn touch_since_last_drawn(
        &self,
        cfg: &Config,
        from: &DrawnFrom,
        replaced: &BTreeMap<String, Option<ProjectWork>>,
        now: DateTime<Utc>,
    ) -> Touch {
        let Some(last) = self.last_drawn.as_ref() else {
            return Touch::Trees;
        };
        if last.cfg != *cfg || !last.stands_at(now) {
            return Touch::Trees;
        }
        let mut touch = last.from.touch_of(from, &last.bearing);
        for (project, was) in replaced {
            if touch == Touch::Trees {
                break;
            }
            let now = self
                .read
                .get(project)
                .and_then(|read| read.work.as_ref().ok());
            let (Some(was), Some(now)) = (was, now) else {
                return Touch::Trees;
            };
            let reader = Reader::of(
                project,
                cfg.reads(project),
                !self.focus.is_empty(),
                &cfg.join,
                &from.listed.panes,
                &from.listed.out_of_reach,
            );
            touch = touch.max(last.bearing.touched_by(was, now, &reader));
        }
        touch
    }

    /// `last` as it still stands, over what a drawing made now is made from:
    /// dated as the reads standing now are, with `on_no_bead`, the panes on
    /// no bead now, in a project and in none.
    fn handed_on(
        &self,
        cfg: &Config,
        last: LastDrawn,
        from: DrawnFrom,
        on_no_bead: (Vec<LoosePane>, Vec<UnconfiguredPane>),
        now: DateTime<Utc>,
    ) -> LastDrawn {
        let (unattributed, unconfigured) = on_no_bead;
        let read_here = &self.widened(cfg);
        let snapshot = Snapshot {
            generated_at: now,
            agents: from.listed.provider.clone(),
            read_at: self.read_at(read_here),
            vouched_elsewhere: self.vouched_elsewhere(read_here),
            speaks_until: self.speaks_until(read_here),
            agents_listed_at: self.asked_outright_at,
            agents_due_at: from.listed.due_at,
            unattributed,
            unconfigured,
            ..last.snapshot
        };
        LastDrawn {
            from,
            snapshot,
            ..last
        }
    }

    /// The roots left out of focus as `last` was drawn, but for the ones that
    /// have come and gone in the projects read again since.
    fn left_out_since(
        &self,
        cfg: &Config,
        last: &LastDrawn,
        replaced: &BTreeMap<String, Option<ProjectWork>>,
    ) -> Arc<BTreeSet<BeadKey>> {
        let mut left_out = Arc::clone(&last.snapshot.out_of_focus);
        if self.focus.is_empty() {
            return left_out;
        }
        for (project, was) in replaced.iter().filter(|(project, _)| cfg.reads(project)) {
            let now = self
                .read
                .get(project)
                .and_then(|read| read.work.as_ref().ok());
            let (Some(was), Some(now)) = (was, now) else {
                continue;
            };
            let roots = |work: &ProjectWork| -> BTreeSet<BeadKey> {
                work.roots
                    .iter()
                    .map(|(root, _)| BeadKey {
                        project: project.clone(),
                        id: root.clone(),
                    })
                    .collect()
            };
            let (before, after) = (roots(was), roots(now));
            if before != after {
                let left_out = Arc::make_mut(&mut left_out);
                left_out.retain(|root| !before.contains(root) || after.contains(root));
                left_out.extend(after.difference(&before).cloned());
            }
        }
        left_out
    }

    /// When a drawing made at `now` stops being true with nothing written
    /// and no pane moved.
    fn turns_over_at(
        &self,
        rooted: &Config,
        bearing: &Bearing,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        let cfg = &self.widened(rooted);
        let answered: Vec<(&str, &ProjectWork)> = self.that_answered(cfg).collect();
        reaching_across(&answered, &rooted.scope, &self.reached.trees)
            .iter()
            .filter_map(|(_, _, read)| read.as_ref().ok())
            .flat_map(|assembled| &assembled.beads)
            .filter_map(|bead| bearing.turns_over_at(bead, now))
            .min()
    }

    /// Read what `wanted` names, and tell a watcher what each project
    /// standing has new to say, as each tracker's read returns rather than
    /// once the slowest has, as [`Self::took_back`] says. `bdi watch` makes
    /// its reads each on a thread of its own instead, and this makes them
    /// together, so a test can take back what they found in order.
    #[cfg(test)]
    pub fn watched(
        &mut self,
        cfg: &Config,
        trackers: &dyn Trackers,
        wanted: &Wanted,
        now: DateTime<Utc>,
        tell: &mut dyn FnMut(Answer),
    ) -> Watched {
        self.refresh_as_each_returns(
            cfg,
            trackers,
            &|project| wanted.names(project),
            &|_| false,
            &[],
            now,
            &mut |collection, returned| collection.took_back(cfg, returned, tell),
        );
        self.watching(cfg)
    }

    /// A read of each project `cfg` reads that `named` names, as of `now`,
    /// each to be made wherever its caller likes and handed back to
    /// [`Self::took_back`]. Only a project that `draws_trees` has its trees
    /// assembled.
    pub(super) fn reads_of(
        &self,
        cfg: &Config,
        named: &dyn Fn(&str) -> bool,
        draws_trees: &dyn Fn(&str) -> bool,
        panes: &Arc<[Pane]>,
        now: DateTime<Utc>,
    ) -> Vec<ProjectRead> {
        cfg.read()
            .filter(|project| named(&project.name))
            .map(|project| ProjectRead {
                project: project.clone(),
                panes: Arc::clone(panes),
                draws_trees: draws_trees(&project.name),
                standing: self
                    .read
                    .get(&project.name)
                    .and_then(|read| read.taken_at.clone()),
                probing: !self.once,
                last_read: self
                    .read
                    .get(&project.name)
                    .map(|read| read.last_read.clone())
                    .unwrap_or_default(),
                since: self
                    .journals
                    .get(&project.name)
                    .and_then(|journal| journal.seq),
                now,
            })
            .collect()
    }

    /// Take in the reads that `returned` together, and tell a watcher what
    /// each project standing has new to say. Where the reads found nothing
    /// moved, only the projects read are spoken of.
    ///
    /// No tree is drawn: a bead's readiness turns on its own edges, and on
    /// the beads of other projects they name.
    pub(super) fn took_back(
        &mut self,
        cfg: &Config,
        returned: Vec<Answered>,
        tell: &mut dyn FnMut(Answer),
    ) {
        self.found.clear();
        for Answered {
            project,
            answer,
            asked_at,
        } in returned
        {
            self.take_in(&project, answer, asked_at);
        }
        let answers = if self.found.values().any(|found| *found == Found::Moved) {
            self.answers(cfg)
        } else {
            self.vouched()
        };
        answers.into_iter().for_each(tell);
    }

    /// What the source reading for a watcher arms its next reads from, as
    /// the reads taken back so far leave it.
    pub(super) fn watching(&self, cfg: &Config) -> Watched {
        Watched {
            projects: cfg.read().map(|project| project.name.clone()).collect(),
            speaks_until: self.speaks_until(cfg),
            failed_projects: self.failed_projects(cfg),
        }
    }

    fn read_named(
        &mut self,
        cfg: &Config,
        trackers: &dyn Trackers,
        named: &(dyn Fn(&str) -> bool + Sync),
        listed: &Provided,
        now: DateTime<Utc>,
    ) {
        self.found.clear();
        let reading = self.widened(cfg);
        let by_panes = named_by(&listed.panes, &self.places);
        for project in reading.read().filter(|project| named(&project.name)) {
            let naming = named_in(project, &by_panes, cfg);
            self.named_by_panes.insert(project.name.clone(), naming);
        }
        self.read(
            &reading,
            trackers,
            named,
            &|project| cfg.reads(project),
            &listed.panes,
            now,
        );
    }

    /// Everything standing drawn, reading as well any project the scope left
    /// out that holds a drawn bead's blocker.
    ///
    /// `standing` is the last drawing where the agents alone have moved since.
    /// It is handed on where they are to its beads what they were.
    fn drawn(
        &mut self,
        cfg: &Config,
        trackers: &dyn Trackers,
        mut from: DrawnFrom,
        mut standing: Option<LastDrawn>,
        now: DateTime<Utc>,
    ) -> LastDrawn {
        loop {
            self.reach_across(cfg);
            match self.attending(cfg, &from, now) {
                Ok(attending) => {
                    let last = standing.take();
                    let last = last.filter(|last| self.is_attended_as(cfg, &attending, last));
                    if let Some(last) = last {
                        let on_no_bead = snapshot::on_no_bead(
                            &from.listed.panes,
                            &attending.joined,
                            &self.widened(cfg),
                            &self.read_for_reach(cfg),
                        );
                        return self.handed_on(cfg, last, from, on_no_bead, now);
                    }
                    let drawn = self.draw(cfg, from, attending, now);
                    if !self.once {
                        self.flags = Some(flags::resting_on_a_listing(&drawn.snapshot, &cfg.join));
                    }
                    return drawn;
                }
                Err(needed) => {
                    standing = None;
                    self.read_on_demand.extend(needed.iter().cloned());
                    let reading = self.widened(cfg);
                    self.read(
                        &reading,
                        trackers,
                        &|project| needed.contains(project),
                        &|project| cfg.reads(project),
                        &from.listed.panes,
                        now,
                    );
                    from = self.drawing_from(cfg, trackers, from.listed, from.filter);
                }
            }
        }
    }

    /// What each project with something new to say says to a watcher.
    ///
    /// A project read again says so. So does one where a read of another
    /// project moved a bead's readiness, because a blocker closing in one
    /// project frees a bead in another. A project read and found unmoved is
    /// vouched for, and any other is not spoken of. A project not yet
    /// answered is one no edge can be followed into, so a bead waiting on it
    /// is never told as ready.
    fn answers(&mut self, cfg: &Config) -> Vec<Answer> {
        let answered: Vec<(&str, &ProjectWork)> = self.that_answered(cfg).collect();
        let across = tree::Answers::of(
            answered
                .iter()
                .map(|(project, work)| (*project, work.beads.as_slice())),
            not_read(cfg, &answered),
        );
        let mut differing: BTreeMap<String, BTreeMap<String, BeadReadiness>> = answered
            .iter()
            .map(|(project, work)| {
                (
                    project.to_string(),
                    differing_readiness(project, work, &across),
                )
            })
            .collect();
        let mut answers = Vec::new();
        for (project, read) in &self.read {
            let found = self.found.get(project).copied();
            let said = match &read.work {
                Ok(work) => {
                    let differing = differing.remove(project).unwrap_or_default();
                    let moved = self.answered.get(project) != Some(&differing);
                    let said = (found == Some(Found::Moved) || moved)
                        .then(|| held_by_watcher(work, &differing, read.at));
                    self.answered.insert(project.clone(), differing);
                    said
                }
                Err(failure) => (found == Some(Found::Moved)).then(|| watcher::Said::Unreachable {
                    at: read.at,
                    failure: failure.clone(),
                }),
            };
            let said = said.or_else(|| {
                (found == Some(Found::Unmoved)).then_some(watcher::Said::Unmoved { at: read.at })
            });
            if let Some(said) = said {
                answers.push(Answer {
                    project: project.clone(),
                    said,
                    journal: self
                        .journals
                        .get_mut(project)
                        .and_then(|journal| journal.said.take()),
                });
            }
        }
        answers
    }

    /// What a watcher is told where no read found anything moved: that each
    /// project read is as current as the read.
    fn vouched(&self) -> Vec<Answer> {
        self.found
            .iter()
            .filter(|(_, found)| **found == Found::Unmoved)
            .filter_map(|(project, _)| {
                Some(Answer {
                    project: project.clone(),
                    said: watcher::Said::Unmoved {
                        at: self.read.get(project)?.at,
                    },
                    journal: None,
                })
            })
            .collect()
    }

    /// `cfg`, with its scope taking in every project read on demand that it
    /// can.
    fn widened<'c>(&self, cfg: &'c Config) -> Cow<'c, Config> {
        let mut widened = Cow::Borrowed(cfg);
        for project in &self.read_on_demand {
            if widened.scope.widens_to(project) {
                widened.to_mut().scope.widen_to(project);
            }
        }
        widened
    }

    /// Refresh every project `cfg` reads that `named` names, and keep what
    /// each said. Only a project that `draws_trees` has its trees assembled.
    fn read(
        &mut self,
        cfg: &Config,
        trackers: &dyn Trackers,
        named: &(dyn Fn(&str) -> bool + Sync),
        draws_trees: &(dyn Fn(&str) -> bool + Sync),
        panes: &[Pane],
        now: DateTime<Utc>,
    ) {
        self.refresh_as_each_returns(
            cfg,
            trackers,
            named,
            draws_trees,
            panes,
            now,
            &mut |collection, returned| {
                for Answered {
                    project,
                    answer,
                    asked_at,
                } in returned
                {
                    collection.take_in(&project, answer, asked_at);
                }
            },
        );
    }

    /// Keep what one refresh of `project` said.
    fn take_in(
        &mut self,
        project: &Project,
        answer: Result<Refresh, OpenFailure>,
        now: DateTime<Utc>,
    ) {
        match answer {
            Ok(Refresh::Unchanged { as_of }) => {
                self.found
                    .entry(project.name.clone())
                    .or_insert(Found::Unmoved);
                // A skipped read is a successful read: `bdi` knows the
                // tracker has not moved, so the project is as fresh as if
                // the cascade had run and the foot must not draw it as
                // stale.
                if let Some(standing) = self.read.get_mut(&project.name) {
                    standing.at = as_of.unwrap_or(now);
                    standing.vouched_elsewhere = as_of.is_some();
                }
            }
            Ok(Refresh::Read {
                at,
                work,
                as_of,
                journal,
            }) => {
                self.found.insert(project.name.clone(), Found::Moved);
                if let Some(journal) = journal {
                    self.journals
                        .entry(project.name.clone())
                        .or_default()
                        .read(journal);
                }
                self.reads_taken += 1;
                if self.reached.from.is_some() {
                    let was = self.read.get(&project.name);
                    match was.and_then(|read| read.work.as_ref().ok()) {
                        Some(was) => {
                            let nestings = [was, &*work].map(|work| work.nesting(&project.name));
                            self.reached.moved.count_in(nestings[0], nestings[1]);
                        }
                        None => self.reached.moved = Moved::everything(),
                    }
                }
                let was = self.read.insert(
                    project.name.clone(),
                    Read {
                        at: as_of.unwrap_or(now),
                        vouched_elsewhere: as_of.is_some(),
                        last_read: work.beads.clone(),
                        work: Ok(*work),
                        taken_at: at.map(|at| *at),
                    },
                );
                if self.last_drawn.is_some() {
                    self.replaced
                        .entry(project.name.clone())
                        .or_insert_with(|| was.and_then(|read| read.work.ok()));
                }
            }
            Err(failure) => {
                self.found.insert(project.name.clone(), Found::Moved);
                // Storing what the probe just read, or the standing read as
                // it was, would make this failure sticky: the next probe
                // would match it, and the read that would have recovered is
                // skipped.
                let (taken_at, last_read) = self
                    .read
                    .remove(&project.name)
                    .map(|read| (read.taken_at, read.last_read))
                    .unwrap_or_default();
                let taken_at = taken_at.map(ReadAt::after_a_failure);
                self.reads_taken += 1;
                if self.last_drawn.is_some() {
                    self.replaced.insert(project.name.clone(), None);
                }
                self.read.insert(
                    project.name.clone(),
                    Read {
                        at: now,
                        vouched_elsewhere: false,
                        last_read,
                        work: Err(open_failure(&failure)),
                        taken_at,
                    },
                );
            }
        }
    }

    /// One refresh of every project `named` names, made together rather
    /// than in turn, each handed to `returned` as soon as it has answered,
    /// with any others that answered while the last was being handed over.
    ///
    /// The trackers are independent and a read of one is a sequence of round
    /// trips, so the reads overlap. What is kept is keyed by project and
    /// drawn in config order, so which tracker answered first is not
    /// something the screen can see. A read that panics is resumed here, on
    /// the thread that asked for it, once every other read has returned.
    #[allow(clippy::too_many_arguments)]
    fn refresh_as_each_returns(
        &mut self,
        cfg: &Config,
        trackers: &dyn Trackers,
        named: &(dyn Fn(&str) -> bool + Sync),
        draws_trees: &(dyn Fn(&str) -> bool + Sync),
        panes: &[Pane],
        now: DateTime<Utc>,
        returned: &mut dyn FnMut(&mut Self, Vec<Answered>),
    ) {
        let reads = self.reads_of(cfg, named, draws_trees, &Arc::from(panes), now);
        std::thread::scope(|scope| {
            let (answered, answers) = mpsc::channel();
            let reading: Vec<_> = reads
                .into_iter()
                .map(|read| {
                    let answered = answered.clone();
                    scope.spawn(move || {
                        // The send fails only once whatever was taking the
                        // answers has panicked, and that panic is the one
                        // to report.
                        let _ = answered.send(read.made(trackers, cfg));
                    })
                })
                .collect();
            drop(answered);
            while let Ok(first) = answers.recv() {
                let together = std::iter::once(first).chain(answers.try_iter()).collect();
                returned(self, together);
            }
            for read in reading {
                read.join()
                    .unwrap_or_else(|panicked| std::panic::resume_unwind(panicked));
            }
        });
    }

    /// Assemble again each tree reaching into another project's answer that
    /// what has changed since may have altered.
    fn reach_across(&mut self, rooted: &Config) {
        let last = std::mem::take(&mut self.reached);
        let cfg = &self.widened(rooted);
        let answered: Vec<(&str, &ProjectWork)> = self.that_answered(cfg).collect();
        let not_read = not_read(cfg, &answered);
        let from = ReachedFrom {
            reads_taken: self.reads_taken,
            answered: answered
                .iter()
                .map(|(project, _)| (project.to_string(), rooted.reads(project)))
                .collect(),
            not_read: not_read
                .iter()
                .map(|(project, prefix)| (project.to_string(), prefix.map(str::to_string)))
                .collect(),
        };
        if last.from.as_ref() == Some(&from) {
            self.reached = last;
            return;
        }
        let standing = match &last.from {
            Some(was) if was.is_of_the_same_projects_as(&from) => last.trees,
            _ => ByRoot::new(),
        };
        let trees = assembled_across(&answered, &not_read, &rooted.scope, standing, &last.moved);
        self.reached = Reached {
            from: Some(from),
            trees,
            ..Reached::default()
        };
    }

    /// What the agents are to the beads of every tree standing. Where a
    /// project `cfg`'s scope would take in holds a drawn bead's blocker, it
    /// hands back those projects instead.
    fn attending(
        &self,
        cfg: &Config,
        from: &DrawnFrom,
        now: DateTime<Utc>,
    ) -> Result<Attending, BTreeSet<String>> {
        let Provided {
            panes,
            out_of_reach,
            provider: _,
            due_at: _,
        } = &from.listed;
        let rooted = cfg;
        let cfg = &self.widened(rooted);
        let answered: Vec<(&str, &ProjectWork)> = self.that_answered(cfg).collect();
        let drawn = reaching_across(&answered, &rooted.scope, &self.reached.trees);
        // Over every tree, focused or not, so that leaving the focus has
        // every blocker the other trees wait on in hand already.
        let needed = held_by_unread(&drawn, &cfg.scope);
        if !needed.is_empty() {
            return Err(needed);
        }

        // One resolve over every project's rows at once. A pane names its bead
        // by id alone, and only the whole set tells a match from a prefix
        // collision. A tree that reached into another project holds beads of
        // both, and each is that project's row. It joins against the projects
        // that root trees, so a pane in one read only for what they reach is
        // joined as a pane in a project left out would be. Every tree joins,
        // drawn or not, so a pane on a bead the focus leaves out is placed
        // rather than reported as on no bead.
        let reached: Vec<(&str, Vec<Arc<Bead>>)> = drawn
            .iter()
            .filter_map(|(project, _, read)| match read {
                Ok(Assembly::Across(assembled)) => Some(by_project(project, assembled)),
                _ => None,
            })
            .flatten()
            .collect();
        let rows: Vec<ProjectRows<'_>> = drawn
            .iter()
            .filter_map(|(project, _, read)| match read {
                Ok(Assembly::Own(assembled)) => Some(ProjectRows {
                    project,
                    rows: &assembled.beads,
                }),
                _ => None,
            })
            .chain(
                reached
                    .iter()
                    .map(|(project, rows)| ProjectRows { project, rows }),
            )
            .collect();
        let mut joined = join::resolve(
            &rows,
            Listed {
                panes,
                out_of_reach,
                places: &self.places,
            },
            rooted,
        );
        for (project, _, read) in &drawn {
            if let Ok(assembled) = read {
                joined.cover(project, assembled, now);
            }
        }

        let watching = cfg
            .read()
            .filter_map(|project| {
                let watches = from.watches.get(&project.name)?;
                let watchers = ProjectWatchers {
                    by_bead: watching::in_panes(watches.agent_sessions.clone(), panes),
                    whole: watches.whole,
                };
                Some((project.name.clone(), watchers))
            })
            .collect();
        Ok(Attending { joined, watching })
    }

    /// Whether `attending` says of the beads drawn now what it did as `last`
    /// was drawn.
    fn is_attended_as(&self, cfg: &Config, attending: &Attending, last: &LastDrawn) -> bool {
        let answered: Vec<(&str, &ProjectWork)> = self.that_answered(cfg).collect();
        let drawn = reaching_across(&answered, &cfg.scope, &self.reached.trees);
        let focused = drawn.iter().filter(|tree| drawn_under(&self.focus, tree));
        attending.says_as(&last.attending, &beads_of(focused))
    }

    /// The projects read only for what the trees of others reach in them.
    fn read_for_reach(&self, rooted: &Config) -> BTreeSet<String> {
        self.widened(rooted)
            .read()
            .filter(|project| !rooted.reads(&project.name))
            .map(|project| project.name.clone())
            .collect()
    }

    /// Everything standing, in config order, however much of it this
    /// collection just read, with the agents `attending` it.
    ///
    /// Only a project `cfg` reads contributes trees of its own. One read on
    /// demand draws only what those trees reach in it.
    fn draw(
        &self,
        cfg: &Config,
        from: DrawnFrom,
        attending: Attending,
        now: DateTime<Utc>,
    ) -> LastDrawn {
        let agents = &from.listed.provider;
        let Attending { joined, watching } = &attending;
        let rooted = cfg;
        let cfg = &self.widened(rooted);
        let answered: Vec<(&str, &ProjectWork)> = self.that_answered(cfg).collect();
        let drawn = reaching_across(&answered, &rooted.scope, &self.reached.trees);
        let edges = self
            .reached
            .edges
            .get_or_init(|| edges::crossed_in(&across(&answered, &[])));
        let (focused, left_out): (Vec<Drawn<'_>>, Vec<Drawn<'_>>) = drawn
            .iter()
            .copied()
            .partition(|tree| drawn_under(&self.focus, tree));
        let out_of_focus: BTreeSet<BeadKey> = left_out
            .iter()
            .map(|(project, root, _)| BeadKey {
                project: project.to_string(),
                id: root.to_string(),
            })
            .collect();

        let watched_by_unknown = cfg
            .read()
            .map(|project| &project.name)
            .filter(|name| !watching.get(name.as_str()).is_some_and(|said| said.whole))
            .cloned()
            .collect();
        let relations = self
            .reached
            .relations
            .get_or_init(|| relations_drawn(&focused, &answered));
        let said: BTreeMap<&str, Said> = answered
            .iter()
            .map(|(project, work)| {
                (
                    *project,
                    Said {
                        readiness: &work.readiness,
                        relations: &relations[*project],
                        waiting: edges.waiting.get(*project),
                        elsewhere: edges.elsewhere.get(*project),
                        watching: watching.get(*project),
                    },
                )
            })
            .collect();
        let trees = focused
            .iter()
            .map(|(project, root, read)| match read {
                Ok(assembled) => {
                    snapshot::build_tree(project, assembled, joined, &said, agents.state, cfg, now)
                }
                Err(why) => Tree::unread(project, root, TrackerState::from((*why).clone())),
            })
            .collect();

        let failed_projects = self.failed_projects(cfg);

        let speaks_until = self.speaks_until(cfg);

        let mut snapshot = snapshot::build(
            Collected {
                trees,
                failed_projects,
                read_at: self.read_at(cfg),
                vouched_elsewhere: self.vouched_elsewhere(cfg),
                speaks_until,
                read_for_reach: self.read_for_reach(rooted),
            },
            &from.listed.panes,
            joined,
            cfg,
            agents.clone(),
            from.filter,
            now,
        );
        snapshot.out_of_focus = Arc::new(out_of_focus);
        snapshot.watched_by_unknown = watched_by_unknown;
        let in_config_order = |named: &BTreeSet<String>| {
            cfg.read()
                .map(|project| &project.name)
                .filter(|name| named.contains(*name))
                .cloned()
                .collect()
        };
        snapshot.unanswered_by_the_watcher = in_config_order(&from.unanswered_by_the_watcher);
        snapshot.behind_the_journal = in_config_order(&from.behind_the_journal);
        snapshot.watcher_down = from.watcher_down;
        snapshot.agents_listed_at = self.asked_outright_at;
        snapshot.agents_due_at = from.listed.due_at;
        let bearing = if self.once {
            Bearing::default()
        } else {
            Bearing::of(
                &self.focus,
                focused
                    .iter()
                    .filter_map(|(project, _, read)| Some((*project, &**read.as_ref().ok()?))),
                self.reached.trees.values().flat_map(BTreeMap::values),
                &answered
                    .iter()
                    .map(|(project, work)| (*project, &**work.nesting(project)))
                    .collect(),
                &edges.waiting,
            )
        };
        let bearing = bearing.with_the_panes_of(&snapshot);
        LastDrawn {
            cfg: rooted.clone(),
            until: self.turns_over_at(rooted, &bearing, now),
            attending: attending.of_the_beads(&beads_of(&focused)),
            from,
            snapshot,
            bearing,
        }
    }

    /// What has been read, in the order the config names the projects. The
    /// order a snapshot draws in belongs to the config, not to how a
    /// collection happened to store what it read.
    fn standing<'a>(&'a self, cfg: &'a Config) -> impl Iterator<Item = (&'a str, &'a Read)> {
        cfg.read()
            .filter_map(|p| Some((p.name.as_str(), self.read.get(&p.name)?)))
    }

    fn read_at(&self, cfg: &Config) -> BTreeMap<String, DateTime<Utc>> {
        self.standing(cfg)
            .map(|(project, read)| (project.to_string(), read.at))
            .collect()
    }

    fn vouched_elsewhere(&self, cfg: &Config) -> BTreeMap<String, DateTime<Utc>> {
        self.standing(cfg)
            .filter(|(_, read)| read.vouched_elsewhere)
            .map(|(project, read)| (project.to_string(), read.at))
            .collect()
    }

    /// Every project whose tracker could not be reached, in config order.
    fn failed_projects(&self, cfg: &Config) -> Vec<FailedProject> {
        self.standing(cfg)
            .filter_map(|(project, read)| {
                read.work.as_ref().err().map(|failure| FailedProject {
                    project: project.to_string(),
                    tracker: failure.clone(),
                })
            })
            .collect()
    }

    /// When each project whose tracker answered stops speaking for it with
    /// nothing written, where it does.
    fn speaks_until(&self, cfg: &Config) -> BTreeMap<String, DateTime<Utc>> {
        self.that_answered(cfg)
            .filter_map(|(project, work)| Some((project.to_string(), work.speaks_until?)))
            .collect()
    }

    /// The projects whose trackers answered, in the same order.
    fn that_answered<'a>(
        &'a self,
        cfg: &'a Config,
    ) -> impl Iterator<Item = (&'a str, &'a ProjectWork)> {
        self.standing(cfg)
            .filter_map(|(project, read)| Some((project, read.work.as_ref().ok()?)))
    }

    /// Every pane as it stands now, with nothing kept from an earlier listing.
    fn every_pane_now(
        &mut self,
        agents: &dyn Agents,
        heard_before: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Provided {
        let listed = self.every_pane(agents, TimeDelta::zero(), heard_before, now);
        self.asked_outright_at = listed.provider.state.answered().then_some(now);
        listed
    }

    /// Every pane on the machine, how asking for them went, and the ids of the
    /// panes this run is missing.
    ///
    /// The provider is asked which sessions it runs, once, and outright where it
    /// has not been for `kept_for`. Each session is then asked for its panes, but
    /// for one whose last answer came since that outright ask and is known to have come from the server running now, which that answer
    /// stands for. A session that will not
    /// answer is a finding about that session and takes nothing from the others:
    /// its state is carried beside the panes of the sessions that did answer,
    /// which are drawn as they would be had it never existed. A provider that will
    /// not say which sessions it runs is the older, whole failure, and holds no
    /// session to report.
    ///
    /// It is still `Answering`, and that is the report rather than a gap in it.
    /// A partial answer is not a fact about the provider — the provider said
    /// which sessions it runs and then answered for most of them — it is a fact
    /// about each session, which `AgentProvider::sessions` carries one by one
    /// and the foot says one by one. Collapsing those into a fourth provider
    /// state would reach every reader of `ProviderState::answered()`: the live-
    /// agents filter would fall back to showing everything and the tail would
    /// refuse to read any pane on the machine, both because one session of five
    /// hiccuped. So what a partial answer costs is carried at the grain it
    /// happened at, and the third value here is that grain: what the
    /// missing sessions were holding when they last answered, which is what
    /// tells a claim this run cannot speak for from a seat that has died.
    ///
    /// A session drawn from a kept listing before it fell silent may have
    /// opened a pane meanwhile, and so may one that ran by `heard_before`, when
    /// the last collection asked which there were, and is first heard of now. A
    /// claim written since then is one this run cannot speak for either.
    ///
    /// Any other session that has never answered contributes nothing, so a
    /// claim naming a pane in one is reported as an orphan the way it was
    /// before this. That
    /// is bounded — a session that wedges while `bdi` watches is placed within
    /// one collection — but it never closes for `bdi --json`, which builds a
    /// collection per invocation and so has watched nothing. That divergence
    /// between the screen and the published snapshot is `bdi-0tp.15`.
    fn every_pane(
        &mut self,
        agents: &dyn Agents,
        kept_for: TimeDelta,
        heard_before: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Provided {
        // One instant for every listing, because sessions each due at a time
        // of their own would wake a view that reads nothing at each of them.
        // A clock put back says nothing about how long ago that was.
        let kept_since = self
            .sessions_asked_at
            .filter(|&at| agents.keeps_its_sessions() && at <= now && now - at < kept_for);
        let due_at = kept_since.map(|at| {
            at.checked_add_signed(kept_for)
                .unwrap_or(DateTime::<Utc>::MAX_UTC)
        });
        let sessions = if kept_since.is_some() {
            agents.sessions()
        } else {
            self.sessions_asked_at = Some(now);
            agents.sessions_now()
        };
        let sessions = match sessions {
            Ok(sessions) => sessions,
            Err(failure) => {
                for answered in self.last_answered.values_mut() {
                    answered.at = None;
                }
                return Provided {
                    panes: Vec::new(),
                    out_of_reach: OutOfReach::default(),
                    provider: AgentProvider {
                        provider: agents.name(),
                        state: unlistable(failure.kind),
                        sessions: Vec::new(),
                        pane_agents: BTreeMap::new(),
                    },
                    due_at: None,
                };
            }
        };
        self.last_answered
            .retain(|session, _| sessions.contains(session));

        let mut panes = Vec::new();
        let mut read = Vec::with_capacity(sessions.len());
        let mut out_of_reach = OutOfReach::default();
        self.sessions_heard_at = Some(now);
        for name in sessions {
            let server_started_at = agents.server_started_at(&name);
            let is_kept = kept_since.is_some() && server_started_at.is_some();
            let answered_at = self
                .last_answered
                .get(&name)
                .filter(|answered| is_kept && answered.server_started_at == server_started_at)
                .and_then(|answered| answered.at);
            let state = if let Some(at) = answered_at {
                if let Some(answered) = self.last_answered.get_mut(&name) {
                    answered.unseen_since = Some(at);
                    panes.extend(answered.panes.iter().cloned());
                }
                SessionState::Answering
            } else if let Ok(listed) = agents.list(&name) {
                let listed: Vec<Pane> = listed.into_iter().map(placed).collect();
                panes.extend(listed.iter().cloned());
                self.last_answered.insert(
                    name.clone(),
                    LastAnswered {
                        panes: listed,
                        at: Some(now),
                        server_started_at,
                        unseen_since: None,
                    },
                );
                SessionState::Answering
            } else {
                let ran_unseen_since = || {
                    server_started_at
                        .map(DateTime::<Utc>::from)
                        .filter(|&started| heard_before.is_some_and(|heard| started < heard))
                };
                let answered =
                    self.last_answered
                        .entry(name.clone())
                        .or_insert_with(|| LastAnswered {
                            panes: Vec::new(),
                            at: None,
                            server_started_at,
                            unseen_since: ran_unseen_since(),
                        });
                answered.at = None;
                out_of_reach.extend(&answered.panes);
                if let Some(since) = answered.unseen_since {
                    out_of_reach.unseen_from(since);
                }
                SessionState::NotAnswering
            };
            read.push(Session { name, state });
        }
        Provided {
            provider: AgentProvider::answering(agents.name(), read, &panes),
            panes,
            out_of_reach,
            due_at,
        }
    }
}

/// The beads `panes` name in each project, going by the project each sits in.
fn named_by<'a>(panes: &'a [Pane], places: &'a Places) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut named: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for pane in panes {
        let Some(bead) = pane.display_agent.as_deref() else {
            continue;
        };
        if let Some(project) = places.project_of(&pane.key()) {
            named.entry(project).or_default().insert(bead);
        }
    }
    named
}

/// The beads named in `project`, which its trees are found from: the ones
/// that panes name, as `by_panes` has them, and the ones the command line
/// does.
fn named_in(
    project: &Project,
    by_panes: &BTreeMap<&str, BTreeSet<&str>>,
    cfg: &Config,
) -> BTreeSet<String> {
    by_panes
        .get(project.name.as_str())
        .into_iter()
        .flatten()
        .copied()
        .chain(on_the_command_line(cfg, project))
        .map(str::to_string)
        .collect()
}

/// One project's read, taken out of a collection to be made on a thread of
/// its own: what it reads, and what the collection held of the project when
/// it was taken.
pub struct ProjectRead {
    project: Project,
    panes: Arc<[Pane]>,
    draws_trees: bool,
    standing: Option<ReadAt>,
    last_read: Vec<Arc<Bead>>,
    probing: bool,
    since: Option<u64>,
    now: DateTime<Utc>,
}

impl ProjectRead {
    /// The project this reads.
    pub fn project(&self) -> &str {
        &self.project.name
    }

    /// Make the read through `trackers`, as `cfg` says.
    pub fn made(self, trackers: &dyn Trackers, cfg: &Config) -> Answered {
        let answer = refresh_project(
            trackers,
            &self.project,
            cfg,
            &self.panes,
            self.draws_trees,
            self.standing.as_ref(),
            &self.last_read,
            self.probing,
            self.since,
            self.now,
        );
        Answered {
            project: self.project,
            answer,
            asked_at: self.now,
        }
    }
}

/// A project whose read has returned, and what its tracker answered.
pub struct Answered {
    project: Project,
    answer: Result<Refresh, OpenFailure>,
    /// When the read was asked of the tracker, which is after every report
    /// it answers was heard.
    asked_at: DateTime<Utc>,
}

impl Answered {
    /// The project that was read.
    pub fn project(&self) -> &str {
        &self.project.name
    }
}

/// One root's tree as a collection draws it: its project, its root, and the
/// tree, or why there is none.
type Drawn<'a> = (&'a str, &'a str, Result<Assembly<'a>, &'a RootUnread>);

/// A tree assembled from its own project's answer, or across every answer.
#[derive(Clone, Copy)]
enum Assembly<'a> {
    Own(&'a Assembled),
    Across(&'a Assembled),
}

impl Deref for Assembly<'_> {
    type Target = Assembled;

    fn deref(&self) -> &Assembled {
        match self {
            Assembly::Own(assembled) | Assembly::Across(assembled) => assembled,
        }
    }
}

/// Every root's tree in a project `rooted` reads, taking the one `reached`
/// assembled across every answer where there is one.
fn reaching_across<'a>(
    answered: &[(&'a str, &'a ProjectWork)],
    rooted: &Scope,
    reached: &'a ByRoot,
) -> Vec<Drawn<'a>> {
    answered
        .iter()
        .filter(|(project, _)| rooted.reads(project))
        .flat_map(|&(project, work)| {
            work.roots.iter().map(move |(root, read)| {
                let drawn = read.as_ref().map(|assembled| {
                    reached
                        .get(project)
                        .and_then(|trees| trees.get(root))
                        .map_or(Assembly::Own(assembled), Assembly::Across)
                });
                (project, root.as_str(), drawn)
            })
        })
        .collect()
}

/// The trees in a project `rooted` reads that reach into another project's
/// answer, each by its project and its root.
///
/// A project's read assembled its trees from its own answer alone, and a
/// bead waiting on work that answer does not hold is one each tree already
/// names as an orphaned dependency. So only a tree naming one is assembled again, across
/// every answer, and a run with none reads nothing twice. `not_read` is the
/// configured projects that gave no answer, each with the prefix its config
/// states.
///
/// One of `standing`, the trees last assembled so, is taken as it stands
/// unless what has `moved` since may have altered it.
fn assembled_across(
    answered: &[(&str, &ProjectWork)],
    not_read: &[(&str, Option<&str>)],
    rooted: &Scope,
    mut standing: ByRoot,
    moved: &Moved,
) -> ByRoot {
    let waiting: Vec<(&str, &str)> = answered
        .iter()
        .filter(|(project, _)| rooted.reads(project))
        .flat_map(|&(project, work)| {
            work.roots
                .iter()
                .filter(|(_, read)| {
                    read.as_ref()
                        .is_ok_and(|assembled| !assembled.orphaned_dependencies.is_empty())
                })
                .map(move |(root, _)| (project, root.as_str()))
        })
        .collect();
    if waiting.is_empty() {
        return ByRoot::new();
    }

    let across = across(answered, not_read);
    let mut trees = ByRoot::new();
    for (project, root) in waiting {
        let as_it_stands = standing
            .get_mut(project)
            .and_then(|trees| trees.remove(root))
            .filter(|tree| !moved.may_alter(tree));
        let assembled = match as_it_stands {
            Some(tree) => Ok(tree),
            None => across.assemble(project, root),
        };
        if let Ok(assembled) = assembled {
            trees
                .entry(project.to_string())
                .or_default()
                .insert(root.to_string(), assembled);
        }
    }
    trees
}

/// Every answer read as one, each project's nested once for as long as it
/// stands. `not_read` is as [`assembled_across`] takes it.
fn across<'a>(
    answered: &[(&'a str, &'a ProjectWork)],
    not_read: &[(&'a str, Option<&'a str>)],
) -> Across<'a> {
    Across::of(
        answered
            .iter()
            .map(|(project, work)| (*project, Arc::clone(work.nesting(project)))),
        not_read.iter().copied(),
    )
}

/// The projects `cfg` configures that gave no answer, each with the prefix
/// its config states.
fn not_read<'a>(
    cfg: &'a Config,
    answered: &[(&str, &ProjectWork)],
) -> Vec<(&'a str, Option<&'a str>)> {
    cfg.projects
        .iter()
        .map(|project| (project.name.as_str(), project.prefix.as_deref()))
        .filter(|(project, _)| !answered.iter().any(|(answering, _)| answering == project))
        .collect()
}

/// Whether a tree is drawn under `focus`: where it holds one of its beads,
/// or where `focus` is empty. A root no tree was read for is drawn under
/// any focus. It has nothing to build, and its report is how a bead
/// focused in it says why it is missing.
fn drawn_under(focus: &BTreeSet<BeadKey>, (project, _, read): &Drawn<'_>) -> bool {
    let holds = |project: &str, id: &str| {
        focus
            .iter()
            .any(|key| key.project == project && key.id == id)
    };
    focus.is_empty()
        || match read {
            Ok(assembled) => assembled.beads.iter().enumerate().any(|(at, bead)| {
                holds(
                    assembled.external.get(&at).map_or(project, String::as_str),
                    &bead.id,
                )
            }),
            Err(_) => true,
        }
}

/// Every bead of the trees `drawn`.
fn beads_of<'a: 't, 't>(drawn: impl IntoIterator<Item = &'t Drawn<'a>>) -> Beads<'t> {
    drawn
        .into_iter()
        .filter_map(|(project, _, read)| Some((*project, &**read.as_ref().ok()?)))
        .flat_map(|(project, assembled)| {
            assembled.beads.iter().enumerate().map(move |(at, bead)| {
                let own = assembled.external.get(&at).map_or(project, String::as_str);
                (own, bead.id.as_str())
            })
        })
        .collect()
}

/// What each bead of `drawn` is tied to, by the project whose answer holds it.
fn relations_drawn(
    drawn: &[Drawn<'_>],
    answered: &[(&str, &ProjectWork)],
) -> BTreeMap<String, BTreeMap<String, Relations>> {
    let mut ids: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (project, _, read) in drawn {
        let Ok(assembled) = read else { continue };
        for (at, bead) in assembled.beads.iter().enumerate() {
            let own = assembled.external.get(&at).map_or(*project, String::as_str);
            ids.entry(own).or_default().insert(&bead.id);
        }
    }
    answered
        .iter()
        .map(|(project, work)| {
            let relations = ids.get(project).map_or_else(BTreeMap::new, |ids| {
                edges::relations_in(ids, work.nesting(project))
            });
            (project.to_string(), relations)
        })
        .collect()
}

/// The projects holding a blocker some drawn bead waits on, where `scope`
/// would take them in.
fn held_by_unread(drawn: &[Drawn<'_>], scope: &Scope) -> BTreeSet<String> {
    drawn
        .iter()
        .filter_map(|(_, _, read)| read.as_ref().ok())
        .flat_map(|assembled| assembled.orphaned.values().flatten())
        .filter_map(|orphaned| match &orphaned.why {
            Unreachable::HeldByUnread { project } if scope.widens_to(project) => {
                Some(project.clone())
            }
            _ => None,
        })
        .collect()
}

/// bd's own readiness for bead `id` of `work`.
fn bd_readiness(work: &ProjectWork, id: &str) -> BeadReadiness {
    BeadReadiness {
        ready: work.readiness.ready.contains(id),
        blocked_by: work
            .readiness
            .blocked_by
            .get(id)
            .cloned()
            .unwrap_or_default(),
    }
}

/// The readiness of each bead of `project` where it differs from bd's own,
/// because of what the bead waits on in another project.
fn differing_readiness(
    project: &str,
    work: &ProjectWork,
    across: &tree::Answers<'_>,
) -> BTreeMap<String, BeadReadiness> {
    work.beads
        .iter()
        .filter(|bead| !bead.dependencies.is_empty())
        .filter_map(|bead| {
            let bd = bd_readiness(work, &bead.id);
            let (ready, blocked_by) = across
                .beyond(project, bead)
                .beside(bd.ready, bd.blocked_by.clone());
            let given = BeadReadiness { ready, blocked_by };
            (given != bd).then(|| (bead.id.clone(), given))
        })
        .collect()
}

/// Every bead of `work` as the watcher holds it, read `at`, each taking the
/// readiness `differing` gives it and bd's own otherwise.
fn held_by_watcher(
    work: &ProjectWork,
    differing: &BTreeMap<String, BeadReadiness>,
    at: DateTime<Utc>,
) -> watcher::Said {
    let beads = work
        .beads
        .iter()
        .map(|bead| {
            let bd = bd_readiness(work, &bead.id);
            let given = differing.get(&bead.id).unwrap_or(&bd);
            let held = Held {
                bead: Arc::clone(bead),
                ready: given.ready,
                blocked_by: given.blocked_by.clone(),
                bd,
            };
            (bead.id.clone(), held)
        })
        .collect();
    watcher::Said::Read { at, beads }
}

/// A tree's beads, gathered under the project whose answer holds each.
fn by_project<'a>(project: &'a str, assembled: &'a Assembled) -> Vec<(&'a str, Vec<Arc<Bead>>)> {
    let mut rows: BTreeMap<&str, Vec<Arc<Bead>>> = BTreeMap::new();
    for (at, bead) in assembled.beads.iter().enumerate() {
        let own = assembled.external.get(&at).map_or(project, String::as_str);
        rows.entry(own).or_default().push(Arc::clone(bead));
    }
    rows.into_iter().collect()
}

/// What a failed listing says about the provider that failed it.
///
/// `NotInstalled` is the one failure that means nothing was installed to
/// run, and it is the only one that is not a finding. A provider that is
/// there and would not start is something the reader had and lost, so it
/// stands with the ones that ran and did not answer.
fn unlistable(kind: FailureKind) -> ProviderState {
    match kind {
        FailureKind::NotInstalled => ProviderState::Absent,
        FailureKind::Unstartable
        | FailureKind::InstalledUnstartable
        | FailureKind::Auth
        | FailureKind::Unavailable
        | FailureKind::Gone
        | FailureKind::Busy
        | FailureKind::Parse
        | FailureKind::Unsupported
        | FailureKind::UnknownFlag
        | FailureKind::Pruned(_)
        | FailureKind::RateLimited
        | FailureKind::NoWindow
        | FailureKind::NoPane => ProviderState::NotAnswering,
    }
}

/// Read every configured tracker and the agent provider, and draw the
/// result, dated to the oldest of the reads it was drawn from.
///
/// A tracker read now is read as of `now`, so the date is the instant the
/// run asked. One answered from a watcher's read is as old as that read,
/// and the date is what tells a consumer so.
pub fn run(
    cfg: &Config,
    agents: &dyn Agents,
    trackers: &dyn Trackers,
    filter: Filter,
    now: DateTime<Utc>,
) -> Snapshot {
    let mut snapshot = Collection {
        once: true,
        ..Collection::default()
    }
    .collect(cfg, agents, trackers, &Wanted::Everything, filter, now);
    if let Some(oldest) = snapshot.read_at.values().min() {
        snapshot.generated_at = *oldest;
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::fixtures::*;
    use crate::app::watcher::Journal;
    use crate::collect::agents::testing::{
        holding_agent, in_session, named, pane, titled, Asked as AskedOfTheProvider,
        Fake as Provider, THE_FAKE,
    };
    use crate::collect::bd;
    use crate::collect::run::{Env, FailureKind, RunFailure, Runner};
    use crate::collect::tracker::testing::{Asked, Fake, Fakes};
    use crate::collect::tracker::Tracker;
    use crate::collect::worktree::testing::a_linked_worktree_written_by_hand;
    use crate::model::anomaly::Anomaly;
    use crate::model::edges::Related;
    use crate::model::join::{BeadKey, Conflict};
    use crate::model::snapshot::LoosePane;
    use crate::model::tree::Unreachable;
    use crate::model::types::testing::{key, A_SESSION};
    use crate::model::types::{Edge, PaneStatus, Status};
    use crate::model::watching::{Watching, WatchingAgent};
    use pretty_assertions::assert_eq;
    use serde_json::Value;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    /// Every way a collection can be asked for, named where a test that reads
    /// the sources can enumerate them.
    fn every_wanted() -> [&'static str; 2] {
        match Wanted::Everything {
            Wanted::Everything | Wanted::Project(_) => ["Wanted::Everything", "Wanted::Project"],
        }
    }

    /// The crate's own source, with each file's tests cut away and this file
    /// left out of it.
    ///
    /// This file is left out because it builds both kinds of `Wanted` itself,
    /// in `Wanted::names` and in `run`. Counting it would satisfy the
    /// assertion below with this file's own source and stop guarding anything.
    ///
    /// It names itself through `file!()` rather than by a spelling, and
    /// checks that it found itself. A spelling stops matching the moment the
    /// file is renamed or becomes a directory module — and the assertion
    /// would then pass for the wrong reason with nothing on screen to say so.
    fn source_outside_tests() -> String {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let itself = root.join(file!());
        let mut walking = vec![root.join("src")];
        let mut read = String::new();
        let mut left_itself_out = false;

        while let Some(path) = walking.pop() {
            for entry in std::fs::read_dir(&path).expect("the crate's own source") {
                let found = entry.expect("a directory entry").path();
                if found.is_dir() {
                    walking.push(found);
                } else if found.extension().is_some_and(|kind| kind == "rs") {
                    if found == itself {
                        left_itself_out = true;
                        continue;
                    }
                    let text = std::fs::read_to_string(&found).expect("a source file");
                    read.push_str(text.split("\n#[cfg(test)]\n").next().unwrap_or_default());
                }
            }
        }

        assert!(
            left_itself_out,
            "{} was never met while walking the source, so this file was \
             read into its own assertion and the check below proves nothing",
            itself.display()
        );
        read
    }

    /// Per-project refresh is built in `tui/mod.rs` and only consumed here, so a
    /// change that emptied that file would leave this one compiling, every
    /// test passing, and `bdi` reading every tracker on every message. That
    /// happened, in `8b227ab`, and stood for an hour behind a green suite: a
    /// test cannot catch its own deletion, so this one lives beside the type
    /// rather than beside the code it guards.
    #[test]
    fn something_that_is_not_a_test_asks_for_each_kind_of_collection() {
        let source = source_outside_tests();

        for wanted in every_wanted() {
            assert!(
                source.contains(wanted),
                "{wanted} is built nowhere but in tests"
            );
        }
    }

    /// The same tracker with nothing claimed in it: a root waiting on work
    /// elsewhere, over open tasks. No pane can be on it and no anomaly rule
    /// can fire on it, which is the one state the default filter folds away.
    const UNSTAFFED_TREE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"blocked",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"},
      {"id":"dun-7.2","title":"lay the feeder cable","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    fn tree_of<'a>(snap: &'a Snapshot, project: &str) -> &'a Tree {
        snap.trees
            .iter()
            .find(|t| t.project == project)
            .unwrap_or_else(|| panic!("{project} has a tree"))
    }

    // ---- degradation ---------------------------------------------------

    /// A provider that is installed and would not answer, which is the only
    /// state that costs the foot a notice.
    #[test]
    fn a_provider_that_will_not_answer_is_said_and_every_tree_still_draws() {
        let no_session = Provider::unlistable(RunFailure {
            kind: FailureKind::Unavailable,
            program: "a provider".to_string(),
            detail: "no such session".to_string(),
            unreadable: None,
            ran: None,
        });

        let snap = run(
            &one_project(),
            &no_session,
            &dunwich(),
            Filter::LiveAgents,
            now(),
        );

        assert_eq!(snap.agents.state, ProviderState::NotAnswering);
        assert_eq!(snap.trees.len(), 1, "trees draw without liveness");
        assert!(snap.trees[0].beads.iter().all(|n| n.agent.is_none()));
        assert!(snap.unattributed.is_empty());
    }

    /// A machine with nothing to provide agents. It draws exactly as the
    /// unanswering one does and says something else about why, because a
    /// provider nobody installed is not a provider that broke.
    #[test]
    fn a_provider_that_was_never_installed_is_absent_and_every_tree_still_draws() {
        let nothing = Provider::unlistable(RunFailure::not_installed(
            THE_FAKE,
            "No such file or directory",
        ));

        let snap = run(
            &one_project(),
            &nothing,
            &dunwich(),
            Filter::LiveAgents,
            now(),
        );

        assert_eq!(snap.agents.state, ProviderState::Absent);
        assert_eq!(snap.agents.provider, THE_FAKE);
        assert_eq!(snap.trees.len(), 1, "trees draw with no provider at all");
        assert!(snap.trees[0].beads.iter().all(|n| n.agent.is_none()));
        assert!(snap.unattributed.is_empty());
    }

    /// The state this bead exists for: a provider that is installed and
    /// would not start. It is not a machine that never had one, so it does
    /// not get that machine's silence — it is a finding, said at the foot,
    /// like every other provider that is there and did not answer.
    #[test]
    fn a_provider_that_is_installed_and_will_not_start_is_a_finding_not_an_absence() {
        let broken = Provider::unlistable(RunFailure::unstartable(
            THE_FAKE,
            "Permission denied (os error 13)",
        ));

        let snap = run(
            &one_project(),
            &broken,
            &dunwich(),
            Filter::LiveAgents,
            now(),
        );

        assert_eq!(snap.agents.state, ProviderState::NotAnswering);
        assert_eq!(snap.trees.len(), 1, "trees draw without liveness");
    }

    /// A provider that answered and holds no pane is neither of those: it
    /// answered, so the panes it gave are all the panes there are.
    #[test]
    fn a_provider_holding_no_pane_has_still_answered() {
        let snap = run(&one_project(), &no_panes(), &dunwich(), Filter::All, now());

        assert_eq!(snap.agents.state, ProviderState::Answering);
    }

    /// The agent a provider named in a pane reaches the snapshot under that
    /// pane, which is what the tail finds the pane's crop by. A pane it named
    /// no agent in has none.
    #[test]
    fn the_agent_a_provider_named_in_a_pane_is_kept_by_pane() {
        let mut claude = pane("w:p1", DUNWICH, PaneStatus::Working);
        claude.agent = Some("claude".to_string());
        let unnamed = pane("w:p2", DUNWICH, PaneStatus::Idle);

        let snap = run(
            &one_project(),
            &Provider::holding(vec![claude.clone(), unnamed.clone()]),
            &dunwich(),
            Filter::All,
            now(),
        );

        assert_eq!(snap.agents.agent_in(&claude.key()), Some("claude"));
        assert_eq!(snap.agents.agent_in(&unnamed.key()), None);
    }

    /// Every bead a run reported as a claim that has lost its agent.
    fn orphaned(snap: &Snapshot) -> Vec<&str> {
        snap.trees
            .iter()
            .flat_map(|tree| tree.beads.iter())
            .filter(|node| {
                node.anomalies
                    .iter()
                    .any(|fired| matches!(fired, Anomaly::OrphanClaim { .. }))
            })
            .map(|node| node.id.as_str())
            .collect()
    }

    /// Reading a claim's missing pane as an agent that died is only sound
    /// where something answered for panes, and the collection is what carries
    /// that from the provider it read to the rules. Both of dunwich's claims
    /// are orphaned where a provider answered and holds no pane, and neither
    /// is where nothing answered — a run that cannot tell reports the
    /// provider rather than the beads.
    #[test]
    fn a_claim_is_only_orphaned_against_a_provider_that_answered() {
        let answered = run(&one_project(), &no_panes(), &dunwich(), Filter::All, now());
        assert_eq!(orphaned(&answered), ["dun-7", "dun-7.1"]);

        for silent in [
            Provider::unlistable(RunFailure::not_installed(
                THE_FAKE,
                "No such file or directory",
            )),
            Provider::unlistable(RunFailure::unstartable(
                THE_FAKE,
                "Permission denied (os error 13)",
            )),
        ] {
            let snap = run(&one_project(), &silent, &dunwich(), Filter::All, now());

            assert_eq!(
                orphaned(&snap),
                Vec::<&str>::new(),
                "{:?} knows no more about panes than the other",
                snap.agents.state
            );
        }
    }

    /// Trackers whose watcher answers around `projects`.
    struct AnsweredAround {
        inner: Fakes,
        projects: BTreeSet<String>,
    }

    impl Trackers for AnsweredAround {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.inner.of(project)
        }

        fn unanswered_by_the_watcher(&self) -> BTreeSet<String> {
            self.projects.clone()
        }
    }

    /// In the config's order, and only the projects this run reads: a
    /// project a reloaded config dropped is still one the watcher was asked
    /// about.
    #[test]
    fn a_snapshot_names_the_projects_the_watcher_left_to_this_run() {
        let trackers = AnsweredAround {
            inner: colliding_trackers(),
            projects: ["ferry", "dunwich", "lighthouse"]
                .map(str::to_string)
                .into(),
        };

        let snap = run(&two_projects(), &no_panes(), &trackers, Filter::All, now());

        assert_eq!(snap.unanswered_by_the_watcher, ["dunwich", "ferry"]);
    }

    /// Trackers whose watcher has not caught up on `projects`.
    struct Behind {
        inner: Fakes,
        projects: BTreeSet<String>,
    }

    impl Trackers for Behind {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.inner.of(project)
        }

        fn behind_the_journal(&self) -> BTreeSet<String> {
            self.projects.clone()
        }
    }

    #[test]
    fn a_snapshot_names_the_projects_behind_their_journal() {
        let trackers = Behind {
            inner: Fakes::default()
                .with("dunwich", Fake::holding(Vec::new()))
                .with("ferry", Fake::holding(Vec::new())),
            projects: ["ferry".to_string()].into(),
        };

        let snap = run(&two_projects(), &no_panes(), &&trackers, Filter::All, now());

        assert_eq!(snap.behind_the_journal, ["ferry"]);
        assert_eq!(snap.unanswered_by_the_watcher, Vec::<String>::new());
    }

    /// Trackers whose watcher has gone.
    struct WatcherDown(Fakes);

    impl Trackers for WatcherDown {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.0.of(project)
        }

        fn the_watcher_is_down(&self) -> bool {
            true
        }
    }

    /// Trackers lent by reference say what they say of their watcher.
    #[test]
    fn trackers_lent_by_reference_say_whether_the_watcher_is_down() {
        let down = WatcherDown(colliding_trackers());
        let answering = colliding_trackers();
        let lent_down: &dyn Trackers = &&down;
        let lent_answering: &dyn Trackers = &&answering;

        assert!(lent_down.the_watcher_is_down());
        assert!(!lent_answering.the_watcher_is_down());
    }

    #[test]
    fn a_snapshot_says_the_watcher_is_down() {
        let down = run(
            &two_projects(),
            &no_panes(),
            &WatcherDown(colliding_trackers()),
            Filter::All,
            now(),
        );
        let answering = run(
            &two_projects(),
            &no_panes(),
            &colliding_trackers(),
            Filter::All,
            now(),
        );

        assert!(down.watcher_down);
        assert!(!answering.watcher_down);
    }

    /// Trackers whose watcher says which agent sessions watch dunwich's
    /// beads.
    struct WatchedBy {
        inner: Fakes,
        watches: BTreeMap<String, BTreeSet<String>>,
    }

    impl Trackers for WatchedBy {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.inner.of(project)
        }

        fn watches(&self, project: &str) -> Option<Watches> {
            (project == "dunwich").then(|| Watches {
                agent_sessions: self.watches.clone(),
                whole: true,
            })
        }
    }

    fn watching_of<'s>(snap: &'s Snapshot, id: &str) -> &'s Watching {
        &node(tree_of(snap, "dunwich"), id).watching
    }

    /// `w:p1` holds dun-7.1's claim and watches it too, which says nothing
    /// a reader does not already see. The ferry crew is placed by its agent
    /// session, and the session herdr reports in no pane is counted.
    #[test]
    fn a_bead_is_watched_by_each_agent_herdr_reports_watching_it_but_its_claim() {
        let keeper = holding_agent(
            titled(pane("w:p1", DUNWICH, PaneStatus::Working), "the dish"),
            "4f1c-keeper",
        );
        let crew = holding_agent(
            titled(
                named(pane("w:p3", DUNWICH, PaneStatus::Idle), "ferry crew"),
                "coiling rope",
            ),
            "9a2e-ferryman",
        );
        let trackers = WatchedBy {
            inner: dunwich(),
            watches: BTreeMap::from([
                (
                    "dun-7.1".to_string(),
                    ["4f1c-keeper", "9a2e-ferryman", "77d0-ghost"]
                        .map(str::to_string)
                        .into(),
                ),
                (
                    "dun-7.2".to_string(),
                    ["4f1c-keeper"].map(str::to_string).into(),
                ),
            ]),
        };

        let snap = run(
            &one_project(),
            &Provider::holding(vec![keeper, crew]),
            &trackers,
            Filter::All,
            now(),
        );

        assert_eq!(
            node(tree_of(&snap, "dunwich"), "dun-7.1")
                .agent
                .as_ref()
                .map(|agent| &agent.pane),
            Some(&key("w:p1"))
        );
        let crew_reported = WatchingAgent {
            agent: "claude".to_string(),
            display_agent: Some("ferry crew".to_string()),
            caption: Some("coiling rope".to_string()),
        };
        assert_eq!(
            watching_of(&snap, "dun-7.1"),
            &Watching::Known {
                agents: vec![crew_reported],
                unreported: 1
            }
        );
        let keeper_reported = WatchingAgent {
            agent: "claude".to_string(),
            display_agent: None,
            caption: Some("the dish".to_string()),
        };
        assert_eq!(
            watching_of(&snap, "dun-7.2"),
            &Watching::Known {
                agents: vec![keeper_reported],
                unreported: 0
            }
        );
        assert_eq!(watching_of(&snap, "dun-7"), &Watching::nobody());
    }

    /// Two questions and two gates waiting on someone. `w:p1` claims the
    /// first question; the second gate is watched from no pane herdr reports.
    const WAITING_ON_SOMEONE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"which dish to re-point","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","labels":["human"],
       "metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.2","title":"which mast to survey","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","labels":["human"]},
      {"id":"dun-7.3","title":"merge the dish change","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"gate","labels":["outcome","human-move"]},
      {"id":"dun-7.4","title":"merge the mast change","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"gate","labels":["outcome","human-move"]}
    ]"#;

    /// The agent on a bead's claim is left out of who else watches it, but
    /// it is woken when the bead moves, so its watch is enough.
    #[test]
    fn a_bead_the_config_wants_watched_is_unwatched_until_any_agent_watches_it() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[[anomalies.unwatched]]
when = {{ labels = "human" }}

[[anomalies.unwatched]]
when = {{ labels = "human-move", issue_type = "gate" }}
"#
        ))
        .expect("the config parses");
        let keeper = holding_agent(
            titled(pane("w:p1", DUNWICH, PaneStatus::Working), "the dish"),
            "4f1c-keeper",
        );
        let trackers = WatchedBy {
            inner: dunwich_with(dunwich_holding(WAITING_ON_SOMEONE)),
            watches: BTreeMap::from([
                (
                    "dun-7.1".to_string(),
                    ["4f1c-keeper"].map(str::to_string).into(),
                ),
                (
                    "dun-7.3".to_string(),
                    ["9a2e-ferryman"].map(str::to_string).into(),
                ),
            ]),
        };

        let snap = run(
            &cfg,
            &Provider::holding(vec![keeper]),
            &trackers,
            Filter::All,
            now(),
        );

        let unwatched: Vec<&str> = tree_of(&snap, "dunwich")
            .beads
            .iter()
            .filter(|n| n.anomalies.contains(&Anomaly::Unwatched))
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(unwatched, ["dun-7.2", "dun-7.4"]);
        assert_eq!(watching_of(&snap, "dun-7.1"), &Watching::nobody());
    }

    /// In the config's order. The watcher answers for dunwich alone.
    #[test]
    fn a_snapshot_names_the_projects_whose_watchers_no_watcher_wholly_said() {
        let trackers = WatchedBy {
            inner: colliding_trackers(),
            watches: BTreeMap::new(),
        };

        let snap = run(&two_projects(), &no_panes(), &trackers, Filter::All, now());

        assert_eq!(snap.watched_by_unknown, ["ferry"]);
    }

    #[test]
    fn who_watches_a_bead_is_unknown_where_no_watcher_answers_for_its_project() {
        let snap = run(&one_project(), &panes(), &dunwich(), Filter::All, now());

        for id in ["dun-7", "dun-7.1", "dun-7.2"] {
            assert_eq!(watching_of(&snap, id), &Watching::Unknown, "{id}");
        }
    }

    #[test]
    fn a_tree_with_no_live_agent_is_reported_rather_than_dropped() {
        let nobody = no_panes();
        let trackers = dunwich_with(
            Fake::holding(beads(UNSTAFFED_TREE))
                .ready(["dun-7.2"])
                .blocked("dun-7", &["dun-9"]),
        );

        let filtered = run(
            &one_project(),
            &nobody,
            &trackers,
            Filter::LiveAgents,
            now(),
        );
        assert!(filtered.trees.is_empty());
        assert_eq!(filtered.hidden_trees.len(), 1);
        assert_eq!(filtered.hidden_trees[0].root, "dun-7");

        let all = run(&one_project(), &nobody, &trackers, Filter::All, now());
        assert_eq!(all.trees.len(), 1);
        assert!(all.hidden_trees.is_empty());
    }

    #[test]
    fn a_pane_on_no_bead_is_reported_under_the_project_it_sits_in() {
        let snap = run(
            &one_project(),
            &panes(),
            &dunwich(),
            Filter::LiveAgents,
            now(),
        );

        let loose: Vec<&str> = snap
            .unattributed
            .iter()
            .map(|p| p.pane.id.as_str())
            .collect();
        assert_eq!(loose, vec!["w:p9"]);
        assert_eq!(snap.unattributed[0].project, "dunwich");
    }

    // ---- several projects at once --------------------------------------

    /// The join runs once over every project's rows, so a pane resolves
    /// against the tracker its directory sits in and no other.
    #[test]
    fn a_pane_joins_only_the_project_its_directory_sits_in() {
        let panes = Provider::holding(vec![named(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "x-1.1",
        )]);

        let snap = run(
            &two_projects(),
            &panes,
            &colliding_trackers(),
            Filter::All,
            now(),
        );

        assert!(
            node(tree_of(&snap, "dunwich"), "x-1.1").agent.is_some(),
            "the pane's own project"
        );
        assert!(
            node(tree_of(&snap, "ferry"), "x-1.1").agent.is_none(),
            "the same id in a tracker the pane is nowhere near"
        );
    }

    /// A pane on a bead in one project and a session on none in the other,
    /// so the join has both directions to do across both trackers.
    fn panes_in_both() -> Provider {
        Provider::holding(vec![
            named(pane("w:p1", DUNWICH, PaneStatus::Working), "x-1.1"),
            pane("w:p2", FERRY, PaneStatus::Idle),
        ])
    }

    /// How long a held fingerprint waits for the one it is waiting on before
    /// it is let go and its wait is written down as spent alone. A read in
    /// flight beside the one it waits for arrives within a thread spawn of
    /// it, so only reads made one after the other ever reach this.
    const ALONE: Duration = Duration::from_secs(5);

    /// Trackers that hold one project's fingerprint until another project's
    /// has been asked for, and remember each hold that was let go by the
    /// clock rather than by the arrival it waited for.
    ///
    /// The fingerprint is the one question every project's read asks exactly
    /// once, and first. Holding each project's until the other project's has
    /// arrived is what tells reads made together from reads made in turn,
    /// without asserting against a clock: two reads in flight together meet
    /// at their fingerprints, and one made after the other has finished waits
    /// alone. The deadline is only what a wait that would never end is
    /// reported in.
    struct Meeting {
        inner: Fakes,
        holds: Vec<(String, String)>,
        arrived: Mutex<BTreeSet<String>>,
        someone_arrived: Condvar,
        waited_alone: Mutex<Vec<String>>,
    }

    impl Meeting {
        fn at(inner: Fakes) -> Self {
            Self {
                inner,
                holds: Vec::new(),
                arrived: Mutex::new(BTreeSet::new()),
                someone_arrived: Condvar::new(),
                waited_alone: Mutex::new(Vec::new()),
            }
        }

        /// Hold `held`'s fingerprint until `until`'s has been asked for.
        fn holding(mut self, held: &str, until: &str) -> Self {
            self.holds.push((held.to_string(), until.to_string()));
            self
        }

        fn waited_alone(&self) -> Vec<String> {
            self.waited_alone.lock().unwrap().clone()
        }

        fn arrived(&self) -> BTreeSet<String> {
            self.arrived.lock().unwrap().clone()
        }

        /// `project`'s fingerprint has been asked for; wait here for whoever
        /// it was told to wait for.
        fn met_by(&self, project: &str) {
            let mut arrived = self.arrived.lock().unwrap();
            arrived.insert(project.to_string());
            self.someone_arrived.notify_all();
            for (_, until) in self.holds.iter().filter(|(held, _)| held == project) {
                let (still, waited) = self
                    .someone_arrived
                    .wait_timeout_while(arrived, ALONE, |arrived| !arrived.contains(until))
                    .unwrap();
                arrived = still;
                if waited.timed_out() {
                    self.waited_alone.lock().unwrap().push(project.to_string());
                }
            }
        }
    }

    impl Trackers for Meeting {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            Ok(Box::new(Held {
                meeting: self,
                project: project.name.clone(),
                inner: self.inner.of(project)?,
            }))
        }
    }

    /// One project's tracker as `Meeting` hands it out.
    struct Held<'m> {
        meeting: &'m Meeting,
        project: String,
        inner: Box<dyn Tracker + 'm>,
    }

    impl Tracker for Held<'_> {
        fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
            self.meeting.met_by(&self.project);
            self.inner.fingerprint()
        }

        fn all(&self) -> Result<Vec<Arc<crate::model::types::Bead>>, RunFailure> {
            self.inner.all()
        }

        fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
            self.inner.ready()
        }

        fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
            self.inner.blocked()
        }
    }

    /// The projects' trackers are independent, and a read of one is a
    /// sequence of round trips, so the reads are made together rather than
    /// in turn: the second project's tracker is asked while the first is
    /// still answering.
    #[test]
    fn the_projects_named_are_read_together_rather_than_in_turn() {
        let trackers = Meeting::at(colliding_trackers())
            .holding("dunwich", "ferry")
            .holding("ferry", "dunwich");

        collect(
            &mut Collection::default(),
            &panes_in_both(),
            &trackers,
            &Wanted::Everything,
        );

        assert_eq!(
            trackers.arrived(),
            BTreeSet::from(["dunwich".to_string(), "ferry".to_string()]),
            "both trackers were asked for a fingerprint, so a wait spent alone would have been recorded"
        );
        assert_eq!(
            trackers.waited_alone(),
            Vec::<String>::new(),
            "a fingerprint that waited alone was asked for after the other project's read had finished"
        );
    }

    // ---- reading one project at a time ---------------------------------

    fn collect(
        collection: &mut Collection,
        agents: &dyn Agents,
        trackers: &dyn Trackers,
        wanted: &Wanted,
    ) -> Snapshot {
        collection.collect(
            &two_projects(),
            agents,
            trackers,
            wanted,
            Filter::All,
            now(),
        )
    }

    fn dunwich_alone() -> Wanted {
        Wanted::Project("dunwich".to_string())
    }

    /// Every question `project`'s tracker was asked. What the refresh gate
    /// costs is counted in these and in nothing else.
    fn asked_of(trackers: &Fakes, project: &str) -> usize {
        trackers.tracker(project).asked().len()
    }

    /// The same tracker with its in-flight bead last touched 29 days before
    /// `now()`, so nothing is a stale claim at that instant and everything is
    /// two days later.
    const AGEING_TREE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic","metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.1","title":"re-point the dish","status":"in_progress",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "metadata":{"agent_pane":"w:p1"},
       "updated_at":"2026-08-01T12:00:00Z"},
      {"id":"dun-7.2","title":"lay the feeder cable","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// Whether anything on the screen is drawn as a claim that has gone
    /// stale, which is the one thing a node says that is derived from the
    /// clock rather than from what the tracker said.
    fn a_claim_is_drawn_as_stale(snap: &Snapshot) -> bool {
        snap.trees.iter().flat_map(|tree| &tree.beads).any(|node| {
            node.anomalies
                .iter()
                .any(|fired| matches!(fired, Anomaly::StaleClaim { .. }))
        })
    }

    /// The same tracker with one task bd is holding back until two hours
    /// after `now()`. `bd ready` does not name it before that instant and
    /// does after, and nothing is written when it passes.
    const DEFERRED_TREE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"in_progress",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.2","title":"lay the feeder cable","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "defer_until":"2026-08-30T14:00:00Z"}
    ]"#;

    /// The instant `DEFERRED_TREE`'s held bead is due, to the second.
    fn when_it_is_due() -> DateTime<Utc> {
        "2026-08-30T14:00:00Z".parse().expect("the instant parses")
    }

    /// A pane sitting in dunwich with a bead's id on it, which is a root the
    /// tracker was never asked about.
    fn pane_on_a_bead() -> Provider {
        Provider::holding(vec![named(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "dun-7.2",
        )])
    }

    // ---- the refresh gate ----------------------------------------------

    /// The whole trade: a tracker that has not moved is asked one question
    /// instead of four, and the one question is its fingerprint.
    #[test]
    fn a_project_whose_tracker_has_not_moved_is_asked_once() {
        let trackers = dunwich();
        let cfg = one_project();
        let mut standing = Collection::default();

        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let first = asked_of(&trackers, "dunwich");
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            now(),
        );

        assert_eq!(first, 4, "a project read for the first time costs both");
        assert_eq!(
            asked_of(&trackers, "dunwich") - first,
            1,
            "and a project that has not moved since costs the fingerprint alone"
        );
    }

    /// The other half of the trade, and not a regression to fix: a tracker
    /// that moved costs the fingerprint on top of the three rather than
    /// instead of them.
    #[test]
    fn a_project_whose_tracker_has_moved_is_read_in_full() {
        let cfg = one_project();
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &dunwich(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let moved = dunwich_with(dunwich_tracker().moved());
        let after = standing.collect(&cfg, &panes(), &moved, &dunwich_alone(), Filter::All, now());

        assert_eq!(asked_of(&moved, "dunwich"), 4);
        assert!(
            !trees_of(&after, "dunwich").is_empty(),
            "and everything it read is drawn"
        );
    }

    /// A project the reader has rewritten in the file is read again, however
    /// still its tracker has stood.
    ///
    /// The fingerprint cannot cover this and is not meant to: it answers for
    /// the tracker, and what changed is how the tracker is reached and what
    /// is asked of it. The rows in hand were taken under the settings the
    /// reader has just replaced, so a skip against them keeps a read nothing
    /// in the config now asks for — and keeps it for as long as the tracker
    /// stands still, which is the reader's own idle project.
    #[test]
    fn a_project_the_reader_has_rewritten_is_read_again_though_its_tracker_has_not_moved() {
        let trackers = dunwich();
        let mut standing = Collection::default();
        standing.collect(
            &one_project(),
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let first = asked_of(&trackers, "dunwich");

        let after = standing.collect(
            &one_project_reached_with_a_credential(),
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            asked_of(&trackers, "dunwich") - first,
            4,
            "the cascade ran again rather than being skipped against a read taken \
             under the settings the reader has just replaced"
        );
        assert!(
            !trees_of(&after, "dunwich").is_empty(),
            "and what it read under the new settings is drawn"
        );
    }

    /// A cascade only fails where one ran, so the sequence that can go wrong
    /// is a read that worked, a tracker that then moved, and the cascade that
    /// move triggered failing. The hash the probe took must not
    /// survive that: the interval after would match it, skip the cascade that
    /// recovers, and leave the project holding whatever the failure left,
    /// indefinitely.
    #[test]
    fn a_cascade_that_failed_leaves_nothing_for_the_next_interval_to_skip_against() {
        let cfg = one_project();
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &dunwich(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let refused = dunwich_with(
            dunwich_tracker()
                .moved()
                .failing(Asked::All, failing(FailureKind::Auth)),
        );
        let failed = standing.collect(
            &cfg,
            &panes(),
            &refused,
            &dunwich_alone(),
            Filter::All,
            now(),
        );
        assert_eq!(failed.failed_projects.len(), 1, "the cascade failed");

        // The tracker has not moved since the failure — the same fingerprint
        // the failure was taken at — and this time it answers the cascade.
        let recovered = dunwich_with(dunwich_tracker().moved());
        let after = standing.collect(
            &cfg,
            &panes(),
            &recovered,
            &dunwich_alone(),
            Filter::All,
            now(),
        );

        assert_eq!(
            asked_of(&recovered, "dunwich"),
            4,
            "the cascade ran again rather than being skipped against the fingerprint the failure was taken at"
        );
        assert_eq!(after.failed_projects, vec![], "so the project recovered");
    }

    /// Degrade, never disappear. A fingerprint that errors means "read it
    /// the slow way", never "nothing changed", every interval rather than
    /// only the first.
    #[test]
    fn a_tracker_that_cannot_answer_its_fingerprint_is_read_in_full_every_interval() {
        let cfg = one_project();
        let blind = dunwich_with(
            dunwich_tracker().failing(Asked::Fingerprint, failing(FailureKind::Unavailable)),
        );
        let mut standing = Collection::default();

        standing.collect(
            &cfg,
            &panes(),
            &blind,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let first = asked_of(&blind, "dunwich");
        let after = standing.collect(&cfg, &panes(), &blind, &dunwich_alone(), Filter::All, now());

        assert_eq!(
            first, 4,
            "the fingerprint was asked for and the cascade ran anyway"
        );
        assert_eq!(
            asked_of(&blind, "dunwich") - first,
            4,
            "and again, rather than settling into a skip against a fingerprint nobody established"
        );
        assert!(
            !trees_of(&after, "dunwich").is_empty(),
            "a tracker blind to its fingerprint still draws its trees"
        );
    }

    /// A tracker with nothing to fingerprint by says so rather than failing,
    /// and is read in full every interval the same way: `None` is not the
    /// answer "the read you hold is still current".
    #[test]
    fn a_tracker_with_no_fingerprint_is_read_in_full_every_interval() {
        let cfg = one_project();
        let unfingerprinted = dunwich_with(dunwich_tracker().without_a_fingerprint());
        let mut standing = Collection::default();

        standing.collect(
            &cfg,
            &panes(),
            &unfingerprinted,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let first = asked_of(&unfingerprinted, "dunwich");
        let after = standing.collect(
            &cfg,
            &panes(),
            &unfingerprinted,
            &dunwich_alone(),
            Filter::All,
            now(),
        );

        assert_eq!(first, 4);
        assert_eq!(asked_of(&unfingerprinted, "dunwich") - first, 4);
        assert!(!trees_of(&after, "dunwich").is_empty());
    }

    /// A tracker read once and answering, then stopping, is said not to
    /// answer rather than drawn as the read that stands. However many reads
    /// fail, the one that answers asks only for what changed since the last
    /// that did, whether or not anything has.
    #[test]
    fn a_tracker_that_stops_answering_is_read_by_what_changed_once_it_answers() {
        let cfg = one_project();
        let read = |standing: &mut Collection, trackers: &Fakes| {
            standing.collect(
                &cfg,
                &panes(),
                trackers,
                &dunwich_alone(),
                Filter::All,
                now(),
            )
        };
        for stopped_at in [
            Asked::Fingerprint,
            Asked::Changed,
            Asked::Uncommitted,
            Asked::Among,
            Asked::Ready,
            Asked::Blocked,
        ] {
            let unmoved = || dunwich_tracker().at_commit("c1").changing(&[]);
            let moved = || {
                dunwich_tracker()
                    .moved()
                    .at_commit("c2")
                    .changing(&["dun-7.2"])
            };
            for (why, recovered) in [("unmoved", unmoved()), ("moved", moved())] {
                let mut standing = Collection::default();
                read(&mut standing, &dunwich_with(unmoved()));
                let blind =
                    dunwich_with(moved().failing(stopped_at, failing(FailureKind::Unavailable)));
                let recovered = dunwich_with(recovered);

                for _ in 0..2 {
                    let failed = read(&mut standing, &blind);
                    assert_eq!(failed.failed_projects.len(), 1, "{stopped_at:?}, {why}");
                }
                let after = read(&mut standing, &recovered);

                assert_eq!(after.failed_projects, vec![], "{stopped_at:?}, {why}");
                assert!(
                    !trees_of(&after, "dunwich").is_empty(),
                    "{stopped_at:?}, {why}"
                );
                for trackers in [&blind, &recovered] {
                    let asked = trackers.tracker("dunwich").asked();
                    assert!(
                        !asked.contains(&Asked::All),
                        "{stopped_at:?}, {why}: {asked:?}"
                    );
                }
            }
        }
    }

    /// A skipped read is a successful read: `bdi` knows the tracker has not
    /// moved, so the project is as fresh as the collection that skipped it
    /// and the foot must not draw it as stale or as never-read.
    #[test]
    fn a_skipped_read_is_as_fresh_as_the_collection_that_skipped_it() {
        let cfg = one_project();
        let trackers = dunwich();
        let earlier = now();
        let later = earlier + chrono::Duration::seconds(30);
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            earlier,
        );

        let after = standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            later,
        );

        assert_eq!(after.read_at["dunwich"], later);
        assert!(
            !trees_of(&after, "dunwich").is_empty(),
            "and everything the skipped read stood on is still drawn"
        );
    }

    /// A tracker answering from what another process read is as fresh as
    /// that process last vouched for, whether the read was skipped or not.
    #[test]
    fn a_skipped_read_of_an_answer_read_elsewhere_is_as_fresh_as_that_answer() {
        let cfg = one_project();
        let earlier = now();
        let vouched = earlier + chrono::Duration::seconds(20);
        let later = earlier + chrono::Duration::seconds(30);
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &dunwich_with(dunwich_tracker().vouched_for(earlier)),
            &Wanted::Everything,
            Filter::All,
            earlier,
        );

        let trackers = dunwich_with(dunwich_tracker().vouched_for(vouched));
        let after = standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            later,
        );

        assert_eq!(trackers.tracker("dunwich").asked(), [Asked::Fingerprint]);
        assert_eq!(after.read_at["dunwich"], vouched);
        assert_eq!(
            after.vouched_elsewhere,
            BTreeMap::from([("dunwich".to_string(), vouched)])
        );
    }

    /// A tracker read as it is asked is vouched for by this run, so the
    /// snapshot names no other process vouching for it.
    #[test]
    fn a_tracker_read_as_it_is_asked_is_vouched_for_by_no_other_process() {
        let cfg = one_project();
        let mut standing = Collection::default();
        let first = standing.collect(
            &cfg,
            &panes(),
            &dunwich_with(dunwich_tracker()),
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let skipped = standing.collect(
            &cfg,
            &panes(),
            &dunwich_with(dunwich_tracker()),
            &dunwich_alone(),
            Filter::All,
            now(),
        );

        assert_eq!(first.vouched_elsewhere, BTreeMap::new());
        assert_eq!(skipped.vouched_elsewhere, BTreeMap::new());
    }

    /// Skipping the read must not skip the drawing. What a node says about
    /// its own age is derived from the clock at each collection rather than
    /// from what the tracker said, so a claim goes stale on the screen while
    /// the tracker it came from sits still — which is exactly when it matters.
    #[test]
    fn a_skipped_read_still_ages_what_the_screen_says_about_it() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(AGEING_TREE));
        let earlier = now();
        let later = earlier + chrono::Duration::days(2);
        let mut standing = Collection::default();

        let before = standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            earlier,
        );
        let after = standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            later,
        );

        assert!(
            !a_claim_is_drawn_as_stale(&before),
            "29 days is inside the window at the first collection"
        );
        assert!(
            a_claim_is_drawn_as_stale(&after),
            "and 31 days is outside it at the second, which read nothing"
        );
        assert_eq!(
            asked_of(&trackers, "dunwich"),
            5,
            "the second collection cost the fingerprint alone, so the ageing is the draw's and not the read's"
        );
    }

    // ---- the listing kept between collections ----------------------------

    /// A root over one bead, as `bead` writes its fields, which bdi draws
    /// beneath it.
    fn a_root_over(bead: &str) -> String {
        format!(
            r#"[
      {{"id":"dun-7","title":"lift the ground station","status":"open",
       "priority":1,"issue_type":"epic"}},
      {{"id":"dun-7.1","title":"re-point the dish","parent":"dun-7",
       "dependencies":[{{"depends_on_id":"dun-7","type":"parent-child"}}],
       "priority":2,"issue_type":"task",{bead}}}
    ]"#
        )
    }

    const UNCLAIMED: &str = r#""status":"open""#;
    const CLAIMED_IN_P1: &str = r#""status":"in_progress","metadata":{"agent_pane":"w:p1"}"#;

    fn in_p1() -> Provider {
        Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)]).listed_by_a_process()
    }

    fn nobody() -> Provider {
        no_panes().listed_by_a_process()
    }

    /// Two beads that are drawn only while a pane names them.
    const CLOSED: &str = r#"[
      {"id":"dun-3","title":"finished long ago","status":"closed",
       "priority":2,"issue_type":"task"},
      {"id":"dun-4","title":"finished since","status":"closed",
       "priority":2,"issue_type":"task"}
    ]"#;

    fn naming_the_closed() -> Provider {
        Provider::holding(vec![named(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "dun-3",
        )])
        .listed_by_a_process()
    }

    fn roots(snap: &Snapshot) -> Vec<&str> {
        let mut roots: Vec<&str> = snap.trees.iter().map(|tree| tree.root.as_str()).collect();
        roots.sort_unstable();
        roots
    }

    /// A view left open, collecting as time passes.
    struct Open {
        standing: Collection,
        cfg: Config,
        watches: BTreeMap<String, BTreeSet<String>>,
    }

    impl Open {
        fn reading(cfg: Config) -> Self {
            Self {
                standing: Collection::default(),
                cfg,
                watches: BTreeMap::new(),
            }
        }

        fn listing_every(seconds: u64) -> Self {
            let mut cfg = one_project();
            cfg.tui.agent_refresh_seconds = seconds;
            Self::reading(cfg)
        }

        /// What the view shows of `tree`, read `after` the first collection
        /// for news of its project.
        fn reads(&mut self, after: TimeDelta, tree: &str, agents: &Provider) -> Snapshot {
            self.collects(after, tree, agents, &dunwich_alone())
        }

        fn collects(
            &mut self,
            after: TimeDelta,
            tree: &str,
            agents: &Provider,
            wanted: &Wanted,
        ) -> Snapshot {
            let trackers = WatchedBy {
                inner: dunwich_with(dunwich_holding(tree).without_a_fingerprint()),
                watches: self.watches.clone(),
            };
            self.standing.collect(
                &self.cfg,
                agents,
                &trackers,
                wanted,
                Filter::All,
                now() + after,
            )
        }

        /// What the view shows of `tree` redrawn with no news of it, and how
        /// often its tracker was asked.
        fn redraws(
            &mut self,
            after: TimeDelta,
            tree: &str,
            agents: &Provider,
        ) -> (Snapshot, usize) {
            let trackers = dunwich_with(dunwich_holding(tree).without_a_fingerprint());
            let snap =
                self.standing
                    .redraw(&self.cfg, agents, &trackers, Filter::All, now() + after);
            (snap, asked_of(&trackers, "dunwich"))
        }

        /// What a look at the agents drew again of `tree`, with no news of
        /// it, or nothing where nothing drawn had moved.
        fn looks(&mut self, after: TimeDelta, tree: &str, agents: &Provider) -> Option<Snapshot> {
            match self.came_of_a_look(after, tree, agents) {
                CameBack::Anew(snap) => Some(*snap),
                CameBack::AsBefore(_) => None,
            }
        }

        fn came_of_a_look(&mut self, after: TimeDelta, tree: &str, agents: &Provider) -> CameBack {
            let trackers = dunwich_with(dunwich_holding(tree).without_a_fingerprint());
            self.standing
                .look(&self.cfg, agents, &trackers, Filter::All, now() + after)
        }

        /// The seconds of `during` at which a look each second drew again.
        fn drawn_at(
            &mut self,
            during: std::ops::RangeInclusive<i64>,
            tree: &str,
            agents: &Provider,
        ) -> Vec<i64> {
            during
                .filter(|second| self.looks(seconds(*second), tree, agents).is_some())
                .collect()
        }
    }

    fn listings(agents: &Provider) -> usize {
        agents
            .asked()
            .iter()
            .filter(|asked| matches!(asked, AskedOfTheProvider::List { .. }))
            .count()
    }

    fn seconds(count: i64) -> TimeDelta {
        TimeDelta::seconds(count)
    }

    fn flags_of(snap: &Snapshot, id: &str) -> Vec<Anomaly> {
        node(tree_of(snap, "dunwich"), id).anomalies.clone()
    }

    /// How many times a view collecting every second for `count` seconds
    /// lists the one session.
    fn listings_over(count: i64, view: &mut Open) -> usize {
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        for second in 0..=count {
            view.reads(seconds(second), &tree, &agents);
        }
        listings(&agents)
    }

    #[test]
    fn a_view_lists_a_session_at_most_every_ten_seconds() {
        let mut view = Open::reading(one_project());

        assert_eq!(listings_over(600, &mut view), 61);
    }

    #[test]
    fn a_view_lists_a_session_as_often_as_the_config_says() {
        assert_eq!(listings_over(60, &mut Open::listing_every(20)), 4);
        assert_eq!(listings_over(60, &mut Open::listing_every(60)), 2);
    }

    #[test]
    fn a_view_told_to_lists_at_every_collection() {
        assert_eq!(listings_over(60, &mut Open::listing_every(0)), 61);
    }

    /// Every collection between two listings draws the agents as they were
    /// last listed.
    #[test]
    fn a_collection_between_listings_draws_the_agents_last_listed() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let first = view.reads(seconds(0), &tree, &in_p1());
        let asleep =
            Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Idle)]).listed_by_a_process();

        let kept = view.reads(seconds(9), &tree, &asleep);
        let listed = view.reads(seconds(10), &tree, &asleep);

        let status = |snap: &Snapshot| {
            node(tree_of(snap, "dunwich"), "dun-7.1")
                .agent
                .as_ref()
                .map(|agent| agent.pane_status.clone())
        };
        assert_eq!(status(&first), Some(PaneStatus::Working));
        assert_eq!(status(&kept), Some(PaneStatus::Working));
        assert_eq!(status(&listed), Some(PaneStatus::Idle));
    }

    /// The refresh key asks for everything.
    #[test]
    fn a_view_asked_for_everything_lists_at_once() {
        let mut view = Open::reading(one_project());
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        view.reads(seconds(0), &tree, &agents);

        view.collects(seconds(1), &tree, &agents, &Wanted::Everything);

        assert_eq!(listings(&agents), 2);
    }

    /// An interval written while the view runs is the one its next collection
    /// goes by, whichever way it moved.
    #[test]
    fn an_edited_interval_is_in_force_at_the_next_collection() {
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        let mut view = Open::listing_every(10);
        view.reads(seconds(0), &tree, &agents);

        view.cfg.tui.agent_refresh_seconds = 30;
        view.reads(seconds(12), &tree, &agents);
        assert_eq!(listings(&agents), 1);

        view.cfg.tui.agent_refresh_seconds = 5;
        view.reads(seconds(13), &tree, &agents);
        assert_eq!(listings(&agents), 2);
    }

    /// A clock put back says nothing about how long ago a listing was.
    #[test]
    fn a_clock_put_back_has_the_agents_listed() {
        let mut view = Open::reading(one_project());
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        view.reads(seconds(0), &tree, &agents);

        view.reads(seconds(-60), &tree, &agents);

        assert_eq!(listings(&agents), 2);
    }

    /// Nothing starts a process to ask the herdr app, so nothing is saved by
    /// keeping what it said.
    #[test]
    fn a_session_listed_with_no_process_is_listed_at_every_collection() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let agents = Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)])
            .started_at(SystemTime::UNIX_EPOCH);

        view.reads(seconds(0), &tree, &agents);
        let snap = view.reads(seconds(1), &tree, &agents);

        assert_eq!(listings(&agents), 2);
        assert_eq!(snap.agents_due_at, None);
    }

    /// A seat that starts and claims a bead is in no listing kept from
    /// before, and is no seat that died.
    #[test]
    fn a_claim_by_an_agent_since_started_is_never_flagged() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());

        let agents = in_p1();
        let snap = view.reads(seconds(3), &a_root_over(CLAIMED_IN_P1), &agents);

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);
        assert!(node(tree_of(&snap, "dunwich"), "dun-7.1").agent.is_some());
        assert_eq!(listings(&agents), 1);
    }

    /// A claim nobody holds is flagged as soon as it is read, over agents
    /// listed for it, and lists them no more for being flagged still.
    #[test]
    fn a_flag_lists_the_agents_once_and_not_again_while_it_is_up() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());

        let agents = nobody();
        let flagged = view.reads(seconds(3), &a_root_over(CLAIMED_IN_P1), &agents);
        assert_eq!(
            flags_of(&flagged, "dun-7.1"),
            vec![Anomaly::OrphanClaim { refused: None }]
        );
        assert_eq!(listings(&agents), 1);

        let renamed = a_root_over(CLAIMED_IN_P1).replace("re-point", "realign");
        let still = view.reads(seconds(4), &renamed, &agents);
        assert_eq!(flags_of(&still, "dun-7.1"), flags_of(&flagged, "dun-7.1"));
        assert_eq!(listings(&agents), 1);
    }

    /// The next claim on a flagged bead is another claim, whose agent may be
    /// in no listing yet.
    #[test]
    fn a_flagged_claim_that_changes_hands_is_flagged_only_over_a_new_listing() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(CLAIMED_IN_P1), &nobody());

        let agents = Provider::holding(vec![pane("w:p2", DUNWICH, PaneStatus::Working)])
            .listed_by_a_process();
        let in_p2 = a_root_over(CLAIMED_IN_P1).replace("w:p1", "w:p2");
        let snap = view.reads(seconds(3), &in_p2, &agents);

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);
    }

    /// A seat that closes its bead and its pane together leaves its pane in
    /// the listing kept from before.
    #[test]
    fn a_closed_bead_whose_pane_has_since_closed_is_never_flagged() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(CLAIMED_IN_P1), &in_p1());

        let closed = a_root_over(&CLAIMED_IN_P1.replace("in_progress", "closed"));
        let snap = view.reads(seconds(3), &closed, &nobody());

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);

        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(CLAIMED_IN_P1), &in_p1());
        let agents = in_p1();
        let snap = view.reads(seconds(3), &closed, &agents);

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![Anomaly::StalePane]);
        assert_eq!(listings(&agents), 1);
    }

    /// The next pane a flagged closed bead names is another pane, which may
    /// have closed since it was listed.
    #[test]
    fn a_flagged_closed_bead_that_names_another_pane_is_flagged_only_over_a_new_listing() {
        let working = |id: &str| pane(id, DUNWICH, PaneStatus::Working);
        let holding = |panes| Provider::holding(panes).listed_by_a_process();
        let in_p1 = a_root_over(&CLAIMED_IN_P1.replace("in_progress", "closed"));
        let in_p2 = in_p1.replace("w:p1", "w:p2");
        let mut view = Open::reading(one_project());
        let both = holding(vec![working("w:p1"), working("w:p2")]);
        let snap = view.reads(seconds(0), &in_p1, &both);
        assert_eq!(flags_of(&snap, "dun-7.1"), vec![Anomaly::StalePane]);

        let snap = view.reads(seconds(3), &in_p2, &holding(vec![working("w:p1")]));

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);
    }

    /// A bead moved to the agent that has since taken over its pane is held
    /// by that agent, whatever agent the pane was last listed with.
    #[test]
    fn a_claim_by_an_agent_that_took_over_a_pane_is_never_flagged() {
        let holding = |session: &str| {
            Provider::holding(vec![holding_agent(
                pane("w:p1", DUNWICH, PaneStatus::Working),
                session,
            )])
            .listed_by_a_process()
        };
        let claimed_by = |session: &str| {
            a_root_over(&format!(
                r#""status":"in_progress","metadata":{{"agent_pane":"w:p1","agent_session":"{session}"}}"#
            ))
        };
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &claimed_by("first"), &holding("first"));

        let snap = view.reads(seconds(3), &claimed_by("second"), &holding("second"));

        assert_eq!(snap.conflicts, vec![]);
        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);

        let snap = view.reads(seconds(4), &claimed_by("third"), &holding("second"));
        assert!(
            matches!(
                snap.conflicts[..],
                [Conflict::PaneHoldsAnotherAgentSession { .. }]
            ),
            "{:?}",
            snap.conflicts
        );
    }

    /// A lease that runs out brings a flag with nothing written to the bead
    /// and nothing read again.
    #[test]
    fn a_claim_whose_lease_runs_out_is_flagged_only_over_a_new_listing() {
        let leased = a_root_over(
            r#""status":"in_progress","metadata":{"agent_pane":"w:p1"},
               "lease_expires_at":"2026-08-30T12:00:05Z""#,
        );
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &leased, &nobody());

        let agents = in_p1();
        let snap = view.reads(seconds(6), &leased, &agents);

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);
        assert_eq!(listings(&agents), 1);

        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &leased, &nobody());
        let snap = view.reads(seconds(6), &leased, &nobody());
        assert_eq!(
            flags_of(&snap, "dun-7.1"),
            vec![Anomaly::OrphanClaim { refused: None }]
        );
    }

    /// A seat above speaks for the claims beneath it, so one that lets go
    /// flags them, though none has changed.
    #[test]
    fn a_claim_whose_seat_above_lets_go_is_flagged_only_over_a_new_listing() {
        let seated_above =
            a_root_over(r#""status":"in_progress","metadata":{"agent_pane":"w:p2"}"#).replace(
                r#""priority":1"#,
                r#""metadata":{"agent_pane":"w:p1"},"priority":1"#,
            );
        let let_go = a_root_over(r#""status":"in_progress","metadata":{"agent_pane":"w:p2"}"#);
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &seated_above, &in_p1());

        let agents = Provider::holding(vec![pane("w:p2", DUNWICH, PaneStatus::Working)])
            .listed_by_a_process();
        let snap = view.reads(seconds(3), &let_go, &agents);

        assert_eq!(flags_of(&snap, "dun-7.1"), vec![]);
        assert_eq!(listings(&agents), 1);
    }

    /// An agent that starts and watches a bead is in no listing kept from
    /// before, and the bead is not watched from no pane.
    #[test]
    fn a_bead_watched_by_an_agent_since_started_is_not_said_to_be_watched_from_no_pane() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(UNCLAIMED);
        view.reads(seconds(0), &tree, &nobody());

        view.watches = BTreeMap::from([(
            "dun-7.1".to_string(),
            BTreeSet::from(["a-session".to_string()]),
        )]);
        let watching = Provider::holding(vec![holding_agent(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "a-session",
        )])
        .listed_by_a_process();
        let snap = view.reads(seconds(3), &tree, &watching);

        assert!(
            matches!(
                &node(tree_of(&snap, "dunwich"), "dun-7.1").watching,
                watching::Watching::Known { agents, unreported: 0 } if agents.len() == 1
            ),
            "{:?}",
            node(tree_of(&snap, "dunwich"), "dun-7.1").watching
        );
    }

    /// A pane can bring a tree onto the screen, by naming a bead of a project
    /// that was read since it was last listed. The next listing draws the
    /// tree, without waiting for the project's own next read.
    #[test]
    fn a_bead_a_pane_has_since_named_is_drawn_at_the_next_listing() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), CLOSED, &nobody());
        let kept = view.reads(seconds(9), CLOSED, &naming_the_closed());
        assert!(kept.trees.is_empty(), "{:?}", kept.trees);

        let (listed, _) = view.redraws(seconds(10), CLOSED, &naming_the_closed());
        assert_eq!(tree_of(&listed, "dunwich").root, "dun-3");
        let (_, asked) = view.redraws(seconds(10), CLOSED, &naming_the_closed());
        assert_eq!(asked, 0, "a listing naming the same beads reads nothing");
    }

    /// Nothing asked for a project read again because of what a pane names,
    /// so the drawing says that it was read.
    #[test]
    fn a_project_read_for_a_bead_a_pane_has_since_named_is_said_to_be() {
        let mut view = Open::reading(one_project());
        let first = view.reads(seconds(0), CLOSED, &nobody());
        let kept = view.reads(seconds(9), CLOSED, &naming_the_closed());
        let (listed, _) = view.redraws(seconds(10), CLOSED, &naming_the_closed());
        let (after, _) = view.redraws(seconds(10), CLOSED, &naming_the_closed());

        let said = [first, kept, listed, after].map(|drawn| drawn.read_for_a_pane);
        let dunwich = BTreeSet::from(["dunwich".to_string()]);
        assert_eq!(
            said,
            [BTreeSet::new(), BTreeSet::new(), dunwich, BTreeSet::new()]
        );
    }

    /// It is said whether the panes named the bead in the listing that was
    /// due, which flags nothing here, or in the one a new flag brought on.
    #[test]
    fn a_project_read_for_a_pane_is_said_to_be_whichever_listing_named_the_bead() {
        let claimed = a_root_over(CLAIMED_IN_P1);
        let naming_the_claimed = Provider::holding(vec![named(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "dun-7.1",
        )])
        .listed_by_a_process();
        let dunwich = BTreeSet::from(["dunwich".to_string()]);

        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &claimed, &in_p1());
        let (due, _) = view.redraws(seconds(10), &claimed, &naming_the_claimed);
        assert_eq!(due.read_for_a_pane, dunwich);

        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());
        let flagged = view.reads(seconds(3), &claimed, &naming_the_claimed);
        assert_eq!(flags_of(&flagged, "dun-7.1"), vec![]);
        assert_eq!(flagged.read_for_a_pane, dunwich);
    }

    /// A project read under panes listed for that very read is read again too.
    #[test]
    fn a_bead_a_pane_names_after_its_project_was_read_is_drawn_at_the_next_listing() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), CLOSED, &nobody());

        let (listed, _) = view.redraws(seconds(10), CLOSED, &naming_the_closed());
        assert_eq!(roots(&listed), ["dun-3"]);
    }

    /// Working out where a pane sits compares its directory with every working
    /// tree of every project, and an open view looks about once a second.
    #[test]
    fn a_collection_that_reads_no_project_places_each_pane_at_most_once() {
        let projects = ["dunwich", "ferry", "harbour"];
        let cfg = Config::from_toml(
            &projects
                .map(|name| {
                    format!("[[projects]]\nname = \"{name}\"\npath = \"/srv/work/{name}\"\n")
                })
                .concat(),
        )
        .expect("the config parses");
        let trackers = projects.into_iter().fold(Fakes::default(), |held, name| {
            held.with(name, Fake::holding(Vec::new()))
        });
        let with_a_pane_in = |places: [&str; 3]| {
            let panes = places.iter().enumerate().map(|(at, name)| {
                let cwd = format!("/srv/work/{name}");
                pane(&format!("w:p{at}"), &cwd, PaneStatus::Working)
            });
            Provider::holding(panes.collect()).listed_by_a_process()
        };
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &with_a_pane_in(projects),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let read = projects.map(|name| asked_of(&trackers, name));

        let mut placed = |after: TimeDelta, agents: Provider| {
            let before = join::placings_on_this_thread();
            standing.redraw(&cfg, &agents, &trackers, Filter::All, now() + after);
            join::placings_on_this_thread() - before
        };
        assert_eq!(placed(seconds(1), with_a_pane_in(projects)), 0);
        assert_eq!(
            placed(seconds(11), with_a_pane_in(["ferry", "harbour", "dunwich"])),
            3
        );
        assert_eq!(projects.map(|name| asked_of(&trackers, name)), read);
    }

    /// A pane stays where it was while the working trees its project is worked
    /// in are listed again.
    #[test]
    fn a_pane_is_placed_again_once_its_projects_working_trees_change() {
        let in_a_worktree = Provider::holding(vec![named(
            pane("w:p1", "/tmp/seat-a/wt", PaneStatus::Working),
            "dun-3",
        )])
        .listed_by_a_process();
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), CLOSED, &in_a_worktree);
        let (outside, _) = view.redraws(seconds(1), CLOSED, &in_a_worktree);
        assert_eq!(outside.unconfigured.len(), 1);

        view.cfg.projects[0].worktrees = vec![PathBuf::from("/tmp/seat-a/wt")];
        let (inside, _) = view.redraws(seconds(2), CLOSED, &in_a_worktree);
        assert_eq!(roots(&inside), ["dun-3"]);
        assert_eq!(inside.unconfigured.len(), 0);

        view.cfg.projects[0].worktrees.clear();
        let (outside, _) = view.redraws(seconds(3), CLOSED, &in_a_worktree);
        assert_eq!(roots(&outside), Vec::<&str>::new());
        assert_eq!(outside.unconfigured.len(), 1);
    }

    /// The listing a project was read under can be of every session heard of
    /// and still lack one started since the sessions were listed.
    #[test]
    fn a_bead_named_in_a_session_started_unseen_is_drawn_once_it_is_found() {
        let tree = a_root_over(CLAIMED_IN_P1).replace(
            "\n    ]",
            r#",{"id":"dun-3","title":"finished long ago","status":"closed",
                "priority":2,"issue_type":"task"}]"#,
        );
        let elsewhere = tree.replace("w:p1", "w:p9");
        let mut view = Open::reading(one_project());
        let before = view.reads(seconds(0), &tree, &in_p1());
        assert_eq!(roots(&before), ["dun-7"]);

        let only_in_kadath = Provider::holding(vec![in_session(
            named(pane("w:p2", DUNWICH, PaneStatus::Working), "dun-3"),
            "kadath",
        )])
        .listed_by_a_process()
        .starting_unseen("kadath");
        let found = view.reads(seconds(3), &elsewhere, &only_in_kadath);

        assert_eq!(orphaned(&found), ["dun-7.1"]);
        assert_eq!(roots(&found), ["dun-3", "dun-7"]);
    }

    /// A listing that failed says nothing of which beads the panes name, so
    /// the one that comes back is still held against what they named before.
    #[test]
    fn a_bead_a_pane_has_since_named_is_drawn_once_a_failed_listing_comes_back() {
        for failing in [
            Provider::unlistable(wedged()),
            nobody().not_answering_for(A_SESSION, wedged()),
        ] {
            let mut view = Open::reading(one_project());
            view.reads(seconds(0), CLOSED, &nobody());
            view.reads(seconds(9), CLOSED, &naming_the_closed());
            view.redraws(seconds(10), CLOSED, &failing);

            let (back, _) = view.redraws(seconds(11), CLOSED, &naming_the_closed());
            assert_eq!(tree_of(&back, "dunwich").root, "dun-3");
        }
    }

    /// The last session to stop takes the trees its panes brought with it,
    /// though it leaves no session to list.
    #[test]
    fn a_bead_only_a_stopped_session_named_is_drawn_no_longer() {
        let in_kadath = Provider::holding(vec![in_session(
            named(pane("w:p1", DUNWICH, PaneStatus::Working), "dun-3"),
            "kadath",
        )])
        .listed_by_a_process();
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), CLOSED, &in_kadath);
        let kept = view.reads(seconds(1), CLOSED, &in_kadath);
        assert_eq!(roots(&kept), ["dun-3"]);

        let (stopped, _) = view.redraws(seconds(2), CLOSED, &no_panes());
        assert_eq!(roots(&stopped), Vec::<&str>::new());
    }

    /// Reading a project again for a bead that one session names, while
    /// another does not answer, does not settle what the other names.
    #[test]
    fn a_bead_a_silent_session_names_is_drawn_once_it_answers() {
        let both = || {
            Provider::holding(vec![
                named(pane("w:p1", DUNWICH, PaneStatus::Working), "dun-4"),
                in_session(
                    named(pane("w:p2", DUNWICH, PaneStatus::Working), "dun-3"),
                    "kadath",
                ),
            ])
            .listed_by_a_process()
        };
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), CLOSED, &nobody());
        view.reads(seconds(9), CLOSED, &nobody());

        let silent = both().not_answering_for("kadath", wedged());
        let (one, _) = view.redraws(seconds(10), CLOSED, &silent);
        assert_eq!(roots(&one), ["dun-4"]);
        let (answered, _) = view.redraws(seconds(11), CLOSED, &both());
        assert_eq!(roots(&answered), ["dun-3", "dun-4"]);
    }

    /// A session that did not answer has not stopped naming its beads, so
    /// the trees they brought stand until the project's own next read.
    #[test]
    fn a_silent_session_takes_no_tree_before_its_projects_next_read() {
        let in_kadath = || {
            Provider::holding(vec![in_session(
                named(pane("w:p2", DUNWICH, PaneStatus::Working), "dun-3"),
                "kadath",
            )])
            .listed_by_a_process()
        };
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), CLOSED, &in_kadath());
        view.reads(seconds(9), CLOSED, &in_kadath());

        let silent = in_kadath().not_answering_for("kadath", wedged());
        let (snap, asked) = view.redraws(seconds(10), CLOSED, &silent);
        assert_eq!(roots(&snap), ["dun-3"]);
        assert_eq!(asked, 0);
    }

    #[test]
    fn a_session_that_did_not_answer_is_asked_again_at_the_next_collection() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.reads(seconds(0), &tree, &in_p1());

        let silent = || in_p1().not_answering_for(A_SESSION, wedged());
        let failing = silent();
        view.reads(seconds(10), &tree, &failing);
        view.reads(seconds(11), &tree, &failing);
        assert_eq!(listings(&failing), 2);

        let agents = in_p1();
        view.reads(seconds(12), &tree, &agents);
        view.reads(seconds(13), &tree, &agents);
        assert_eq!(listings(&agents), 1);
    }

    /// A listing asked for before the last is due can fail as well, and what
    /// the session said before it is not drawn as its answer again.
    #[test]
    fn a_session_that_did_not_answer_early_is_asked_again_at_the_next_collection() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.reads(seconds(0), &tree, &in_p1());
        let failing = in_p1().not_answering_for(A_SESSION, wedged());
        view.collects(seconds(1), &tree, &failing, &Wanted::Everything);

        let snap = view.reads(seconds(2), &tree, &failing);

        assert_eq!(listings(&failing), 2);
        assert_eq!(
            snap.agents.unanswered().collect::<Vec<_>>(),
            [A_SESSION],
            "a session that will not answer is said to be silent"
        );
    }

    /// A provider that would not say which sessions it runs is one that
    /// failed too, so what its sessions said before it is not kept past it.
    #[test]
    fn a_provider_that_comes_back_is_listed_at_once() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.reads(seconds(0), &tree, &in_p1());
        view.reads(seconds(1), &tree, &Provider::unlistable(wedged()));

        let agents = in_p1();
        view.reads(seconds(2), &tree, &agents);

        assert_eq!(listings(&agents), 1);
    }

    /// A session stopped and started again between two collections runs
    /// under the same name and holds none of the panes it did.
    #[test]
    fn a_session_restarted_under_the_same_name_is_listed_at_once() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let before = in_p1().started_at(SystemTime::UNIX_EPOCH);
        view.reads(seconds(0), &tree, &before);
        view.reads(seconds(1), &tree, &before);
        assert_eq!(listings(&before), 1);

        let after = in_p1().started_at(SystemTime::UNIX_EPOCH + Duration::from_secs(1));
        view.reads(seconds(2), &tree, &after);
        view.reads(seconds(3), &tree, &after);
        assert_eq!(listings(&after), 1);
    }

    /// Where the provider cannot say when a session's server started, nothing
    /// tells it from one restarted under the same name.
    #[test]
    fn a_session_whose_server_has_no_known_start_is_listed_at_every_collection() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let agents = in_p1().started_at_no_known_time();
        for after in 0..3 {
            view.reads(seconds(after), &tree, &agents);
        }
        assert_eq!(listings(&agents), 3);
    }

    /// A session that starts is listed at the next collection, and one that
    /// has stopped takes its panes with it at the next, as they were with
    /// every session listed each time.
    #[test]
    fn a_session_that_starts_or_stops_is_drawn_at_the_next_collection() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let both = Provider::holding(vec![
            pane("w:p1", DUNWICH, PaneStatus::Working),
            in_session(pane("w:p2", DUNWICH, PaneStatus::Working), "kadath"),
        ])
        .listed_by_a_process();
        let loose = |snap: &Snapshot| -> Vec<String> {
            let panes = snap.unattributed.iter();
            panes.map(|loose| loose.pane.id.clone()).collect()
        };

        view.reads(seconds(0), &tree, &in_p1());
        let started = view.reads(seconds(1), &tree, &both);
        assert_eq!(loose(&started), ["w:p2"]);
        assert_eq!(listings(&both), 1, "only the one that started");

        let stopped = view.reads(seconds(2), &tree, &in_p1());
        assert_eq!(loose(&stopped), Vec::<String>::new());
    }

    /// A session that starts between two listings joins the others at the
    /// next. Listed each at its own time, they would have a view that reads
    /// nothing woken again and again.
    #[test]
    fn sessions_first_listed_apart_are_next_listed_together() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let both = Provider::holding(vec![
            pane("w:p1", DUNWICH, PaneStatus::Working),
            in_session(pane("w:p2", DUNWICH, PaneStatus::Working), "kadath"),
        ])
        .listed_by_a_process();
        view.reads(seconds(0), &tree, &in_p1());
        let started = view.reads(seconds(5), &tree, &both);
        assert_eq!(listings(&both), 1);
        assert_eq!(started.agents_due_at, Some(now() + seconds(10)));

        let due = view.reads(seconds(10), &tree, &both);

        assert_eq!(listings(&both), 3);
        assert_eq!(due.agents_due_at, None);
    }

    /// A release rests on the claim having no live agent, so nothing kept
    /// stands for a listing while the bead window could offer one.
    #[test]
    fn a_view_that_could_offer_a_release_lists_at_every_collection() {
        let mut view = Open::reading(one_project());
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), nobody());
        view.reads(seconds(0), &tree, &agents);

        view.standing.told(Focused {
            on: BTreeSet::new(),
            on_a_release_since: Some(now()),
        });
        view.reads(seconds(1), &tree, &agents);
        let snap = view.reads(seconds(2), &tree, &agents);
        assert_eq!(listings(&agents), 3);
        assert_eq!(snap.agents_listed_at, Some(now() + seconds(2)));

        view.standing.told(Focused::default());
        view.reads(seconds(3), &tree, &agents);
        assert_eq!(listings(&agents), 3);
    }

    /// An agent in `kadath` that claims a bead, where herdr last listed that
    /// session as stopped and nothing has moved to say it started.
    fn in_a_session_started_unseen() -> Provider {
        Provider::holding(vec![in_session(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "kadath",
        )])
        .listed_by_a_process()
        .starting_unseen("kadath")
    }

    /// The view goes by the sessions it last heard of, which is not all of
    /// those running.
    #[test]
    fn a_claim_from_a_session_started_unseen_is_never_flagged() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());

        let agents = in_a_session_started_unseen();
        let snap = view.reads(seconds(3), &a_root_over(CLAIMED_IN_P1), &agents);

        assert_eq!(orphaned(&snap), Vec::<&str>::new());
    }

    /// Nothing else would have the view look again where no session it knows
    /// of has a listing to keep.
    #[test]
    fn a_session_started_unseen_is_drawn_once_the_sessions_are_due() {
        let starts_unseen_in = |mut view: Open| {
            let agents = in_a_session_started_unseen().started_at_no_known_time();
            view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());
            [3, 10].map(|after| {
                let snap = view.reads(seconds(after), &a_root_over(UNCLAIMED), &agents);
                (snap.unattributed.len(), snap.agents_due_at)
            })
        };

        assert_eq!(
            starts_unseen_in(Open::reading(one_project())),
            [(0, Some(now() + seconds(10))), (1, None)]
        );
        assert_eq!(
            starts_unseen_in(Open::listing_every(0)),
            [(1, None), (1, None)]
        );
    }

    #[test]
    fn a_reader_asking_for_everything_sees_a_session_started_unseen() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let flagged = view.reads(seconds(0), &tree, &nobody());
        assert_eq!(orphaned(&flagged), ["dun-7.1"]);

        let agents = in_a_session_started_unseen();
        let kept = view.reads(seconds(3), &tree, &agents);
        assert_eq!(orphaned(&kept), ["dun-7.1"], "the flag was up already");
        let snap = view.collects(seconds(4), &tree, &agents, &Wanted::Everything);

        assert_eq!(orphaned(&snap), Vec::<&str>::new());
    }

    /// A claim on `dun-7.1` naming a pane, written `after` the first
    /// collection.
    fn claimed(pane: &str, after: TimeDelta) -> String {
        let written = (now() + after).to_rfc3339();
        a_root_over(&format!(
            r#""status":"in_progress","updated_at":"{written}","metadata":{{"agent_pane":"{pane}"}}"#
        ))
    }

    /// One session running, which will not list its panes.
    fn kadath_silent() -> Provider {
        no_panes()
            .listed_by_a_process()
            .not_answering_for("kadath", wedged())
    }

    fn kadath_holding(panes: &[&str]) -> Provider {
        let panes = panes
            .iter()
            .map(|id| in_session(pane(id, DUNWICH, PaneStatus::Working), "kadath"));
        Provider::holding(panes.collect()).listed_by_a_process()
    }

    /// Its pane may have opened since the session was last listed, at a
    /// collection that went by the listing it had.
    #[test]
    fn a_claim_since_a_silent_sessions_last_listing_is_never_flagged() {
        let mut view = Open::reading(one_project());
        view.reads(
            seconds(0),
            &a_root_over(UNCLAIMED),
            &kadath_holding(&["w:p1"]),
        );
        let opened = kadath_holding(&["w:p1", "w:p2"]);
        view.reads(seconds(3), &a_root_over(UNCLAIMED), &opened);
        assert_eq!(listings(&opened), 0, "the pane opened unseen");

        for after in [5, 6, 40] {
            let snap = view.reads(
                seconds(after),
                &claimed("w:p2", seconds(4)),
                &kadath_silent(),
            );
            assert_eq!(orphaned(&snap), Vec::<&str>::new(), "after {after}s");
        }

        let answering = kadath_holding(&["w:p1"]);
        let snap = view.collects(
            seconds(41),
            &claimed("w:p2", seconds(4)),
            &answering,
            &Wanted::Everything,
        );
        assert_eq!(orphaned(&snap), ["dun-7.1"], "it answered without the pane");
    }

    /// A claim older than the last listing names a pane that was gone by
    /// then, so the session's silence hides nothing of it.
    #[test]
    fn a_claim_from_before_a_silent_sessions_last_listing_is_still_flagged() {
        let mut view = Open::reading(one_project());
        let answering = kadath_holding(&["w:p1"]);
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &answering);
        view.reads(seconds(3), &a_root_over(UNCLAIMED), &answering);

        let snap = view.reads(seconds(5), &claimed("w:p2", seconds(-60)), &kadath_silent());

        assert_eq!(orphaned(&snap), ["dun-7.1"]);
    }

    /// A session listed at every collection hides no pane but those opened
    /// once it was silent, which no collection could have seen.
    #[test]
    fn a_claim_naming_no_pane_of_a_session_always_listed_is_flagged_as_it_goes_silent() {
        let mut view = Open::listing_every(0);
        let answering = kadath_holding(&["w:p1"]);
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &answering);
        view.reads(seconds(3), &a_root_over(UNCLAIMED), &answering);

        let snap = view.reads(seconds(5), &claimed("w:p2", seconds(4)), &kadath_silent());

        assert_eq!(orphaned(&snap), ["dun-7.1"]);
    }

    /// A session that ran unseen at an earlier collection may have opened the
    /// pane then. One started since has never been there to list.
    #[test]
    fn a_silent_session_that_ran_unseen_may_hold_a_claims_agent() {
        let first_seen_silent = |started: TimeDelta| {
            let mut view = Open::reading(one_project());
            view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());
            view.reads(seconds(3), &a_root_over(UNCLAIMED), &nobody());
            let silent = kadath_silent().started_at((now() + started).into());
            let snap = view.reads(seconds(5), &claimed("w:p2", seconds(4)), &silent);
            orphaned(&snap).len()
        };

        assert_eq!(first_seen_silent(seconds(2)), 0);
        assert_eq!(first_seen_silent(seconds(4)), 1);
    }

    /// The same where only the second listing of a collection finds it.
    #[test]
    fn a_silent_session_started_since_the_last_collection_holds_no_claims_agent() {
        let found_for_a_flag = |started: TimeDelta| {
            let mut view = Open::reading(one_project());
            view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());
            view.reads(seconds(3), &a_root_over(UNCLAIMED), &nobody());
            let silent = kadath_silent()
                .starting_unseen("kadath")
                .started_at((now() + started).into());
            let snap = view.reads(seconds(5), &claimed("w:p2", seconds(4)), &silent);
            orphaned(&snap).len()
        };

        assert_eq!(found_for_a_flag(seconds(2)), 0);
        assert_eq!(found_for_a_flag(seconds(4)), 1);
    }

    /// A listing of the sessions known to be running does not settle whether
    /// a claim's agent is gone, so it is not one a release goes by.
    #[test]
    fn a_release_goes_by_every_session_running_now() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.collects(seconds(0), &tree, &nobody(), &Wanted::Everything);

        let agents = in_a_session_started_unseen();
        let kept = view.reads(seconds(3), &tree, &agents);
        assert_eq!(orphaned(&kept), ["dun-7.1"], "the flag was up already");
        assert_eq!(kept.agents_listed_at, Some(now()));

        view.standing.told(Focused {
            on: BTreeSet::new(),
            on_a_release_since: Some(now() + seconds(3)),
        });
        let settled = view.reads(seconds(4), &tree, &agents);
        assert_eq!(orphaned(&settled), Vec::<&str>::new());
        assert_eq!(settled.agents_listed_at, Some(now() + seconds(4)));
    }

    /// Nothing said which sessions there are, so nothing says a claim's agent
    /// is gone.
    #[test]
    fn a_release_does_not_go_by_an_ask_that_failed() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.collects(seconds(0), &tree, &nobody(), &Wanted::Everything);

        let failing = Provider::unlistable(wedged());
        let snap = view.collects(seconds(1), &tree, &failing, &Wanted::Everything);

        assert_eq!(snap.agents_listed_at, None);
    }

    /// The agents were listed as they stand now for this very drawing, so a
    /// flag it raises has nothing newer to be checked against.
    #[test]
    fn a_reader_asking_for_everything_has_the_agents_listed_once() {
        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());

        let agents = nobody();
        let snap = view.collects(
            seconds(3),
            &a_root_over(CLAIMED_IN_P1),
            &agents,
            &Wanted::Everything,
        );

        assert_eq!(orphaned(&snap), ["dun-7.1"]);
        assert_eq!(listings(&agents), 1);
    }

    /// So were they where nothing was young enough to keep.
    #[test]
    fn a_new_flag_over_agents_that_were_all_due_has_them_listed_once() {
        for (mut view, after) in [
            (Open::reading(one_project()), 10),
            (Open::listing_every(0), 3),
        ] {
            view.reads(seconds(0), &a_root_over(UNCLAIMED), &nobody());

            let agents = nobody();
            let snap = view.reads(seconds(after), &a_root_over(CLAIMED_IN_P1), &agents);

            assert_eq!(orphaned(&snap), ["dun-7.1"]);
            assert_eq!(listings(&agents), 1);
        }
    }

    /// A drawing over a kept listing says when the next is due, and a redraw
    /// made then lists, with no tracker read.
    #[test]
    fn a_drawing_over_a_kept_listing_says_when_the_next_is_due() {
        let mut view = Open::reading(one_project());
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        let first = view.reads(seconds(0), &tree, &agents);
        assert_eq!(first.agents_due_at, None);

        let kept = view.reads(seconds(4), &tree, &agents);
        assert_eq!(kept.agents_due_at, Some(now() + seconds(10)));

        let listed = view.standing.redraw(
            &view.cfg,
            &agents,
            &dunwich(),
            Filter::All,
            now() + seconds(10),
        );
        assert_eq!(listings(&agents), 2);
        assert_eq!(listed.agents_due_at, None);
    }

    // ---- a look, with no project having news -----------------------------

    /// `w:p1` as herdr lists it, in the state it is in.
    fn p1_in_herdr(status: PaneStatus) -> Provider {
        Provider::holding(vec![pane("w:p1", DUNWICH, status)]).listed_by_a_process()
    }

    /// `w:p1` as the herdr app lists it, which starts no process.
    fn in_the_app(pane: Pane) -> Provider {
        Provider::holding(vec![pane]).started_at_no_known_time()
    }

    /// However long nothing else is heard, an agent's change is drawn once
    /// its session's listing is due, counted from the last one, whatever made
    /// that.
    #[test]
    fn a_look_draws_an_agents_change_within_the_interval_every_time() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.collects(
            seconds(0),
            &tree,
            &p1_in_herdr(PaneStatus::Working),
            &Wanted::Everything,
        );

        let idle = p1_in_herdr(PaneStatus::Idle);
        assert_eq!(view.drawn_at(1..=12, &tree, &idle), [10]);
        let blocked = p1_in_herdr(PaneStatus::Blocked);
        assert_eq!(view.drawn_at(13..=40, &tree, &blocked), [20]);
        assert_eq!(listings(&blocked), 3, "at 20, 30 and 40 seconds");
    }

    /// A look says when the next listing is due once it draws over a kept
    /// one, and nothing of a tracker nobody asked for is read.
    #[test]
    fn a_look_that_finds_nothing_moved_says_when_the_agents_are_next_due() {
        let mut view = Open::reading(one_project());
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        view.reads(seconds(0), &tree, &agents);

        let trackers = dunwich_with(dunwich_holding(&tree).without_a_fingerprint());
        let came = view.standing.look(
            &view.cfg,
            &agents,
            &trackers,
            Filter::All,
            now() + seconds(1),
        );

        assert_eq!(
            came,
            CameBack::AsBefore(Looked {
                at: now() + seconds(1),
                agents_due_at: Some(now() + seconds(10)),
                agents_listed_at: None,
            })
        );
        assert_eq!(asked_of(&trackers, "dunwich"), 0);
        assert_eq!(listings(&agents), 1);
    }

    #[test]
    fn a_view_told_to_lists_at_every_look() {
        let mut view = Open::listing_every(0);
        let tree = a_root_over(CLAIMED_IN_P1);
        view.reads(seconds(0), &tree, &p1_in_herdr(PaneStatus::Working));

        let idle = p1_in_herdr(PaneStatus::Idle);

        assert_eq!(view.drawn_at(1..=5, &tree, &idle), [1]);
        assert_eq!(listings(&idle), 5);
    }

    /// A release waits for the agents to be listed since the bead window
    /// opened, so a look says when they were though it draws nothing.
    #[test]
    fn a_view_that_could_offer_a_release_lists_at_every_look_and_says_so() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        view.reads(seconds(0), &tree, &nobody());
        view.standing.told(Focused {
            on: BTreeSet::new(),
            on_a_release_since: Some(now() + seconds(1)),
        });

        let agents = nobody();
        for after in 1..=3 {
            let CameBack::AsBefore(looked) = view.came_of_a_look(seconds(after), &tree, &agents)
            else {
                panic!("nothing drawn moved");
            };
            assert_eq!(looked.agents_listed_at, Some(now() + seconds(after)));
        }
        assert_eq!(listings(&agents), 3);

        assert_eq!(
            view.drawn_at(4..=4, &tree, &in_p1()),
            [4],
            "its agent is back"
        );
    }

    /// Everything a pane in the herdr app says of itself that is drawn, at
    /// the next look.
    #[test]
    fn a_look_draws_a_change_in_the_app_at_once() {
        let working = || pane("w:p1", DUNWICH, PaneStatus::Working);
        let mut mooring = working();
        mooring
            .state_labels
            .insert("working".to_string(), "mooring".to_string());
        let changes = [
            ("its state", pane("w:p1", DUNWICH, PaneStatus::Blocked)),
            ("its title", titled(working(), "read the almanac")),
            ("its message", mooring),
            (
                "its directory",
                pane("w:p1", "/srv/elsewhere", PaneStatus::Working),
            ),
            ("its agent", holding_agent(working(), "77bf")),
        ];
        for (what, changed) in changes {
            let mut view = Open::reading(one_project());
            let tree = a_root_over(CLAIMED_IN_P1);
            view.reads(seconds(0), &tree, &in_the_app(working()));

            let agents = in_the_app(changed);
            assert_eq!(view.drawn_at(1..=3, &tree, &agents), [1], "{what}");
            assert_eq!(listings(&agents), 3, "{what}");
        }
    }

    /// A session that starts, stops, falls silent or answers again, and the
    /// provider doing the last two, are each drawn at the next look. The app
    /// is one session, which falls silent when it stops.
    #[test]
    fn a_look_draws_a_session_that_comes_or_goes_at_once() {
        let kadath_too = || {
            Provider::holding(vec![
                pane("w:p1", DUNWICH, PaneStatus::Working),
                in_session(pane("w:p2", DUNWICH, PaneStatus::Working), "kadath"),
            ])
            .listed_by_a_process()
        };
        let app = || in_the_app(pane("w:p1", DUNWICH, PaneStatus::Working));
        let silent_app = || {
            no_panes()
                .started_at_no_known_time()
                .not_answering_for(A_SESSION, wedged())
        };
        let changes: [(&str, Provider, Provider); 6] = [
            ("one that starts", in_p1(), kadath_too()),
            ("one that stops", kadath_too(), in_p1()),
            (
                "one that answers again",
                kadath_silent(),
                kadath_holding(&["w:p2"]),
            ),
            ("the app stopping", app(), silent_app()),
            ("the app starting", silent_app(), app()),
            (
                "the provider answering again",
                Provider::unlistable(wedged()),
                in_p1(),
            ),
        ];
        for (what, before, after) in changes {
            let mut view = Open::reading(one_project());
            let tree = a_root_over(UNCLAIMED);
            view.reads(seconds(0), &tree, &before);

            assert_eq!(view.drawn_at(1..=3, &tree, &after), [1], "{what}");
        }
    }

    /// Nothing says that a session was killed, or that one herdr called
    /// stopped was starting, so each is found when the sessions are due.
    #[test]
    fn a_look_draws_a_session_killed_or_started_unseen_at_the_next_listing() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(UNCLAIMED);
        view.reads(seconds(0), &tree, &kadath_holding(&["w:p2"]));
        let killed = kadath_silent().started_at(SystemTime::UNIX_EPOCH);
        assert_eq!(view.drawn_at(1..=12, &tree, &killed), [10]);

        let mut view = Open::reading(one_project());
        view.reads(seconds(0), &tree, &nobody());
        let starting = in_a_session_started_unseen();
        assert_eq!(view.drawn_at(1..=10, &tree, &starting), [10]);
    }

    /// Nothing would show that a session whose socket herdr does not name had
    /// restarted, so what it listed is never kept.
    #[test]
    fn a_look_lists_a_session_whose_server_has_no_known_start_every_time() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let unnamed = |status| p1_in_herdr(status).started_at_no_known_time();
        view.reads(seconds(0), &tree, &unnamed(PaneStatus::Working));

        let idle = unnamed(PaneStatus::Idle);

        assert_eq!(view.drawn_at(1..=3, &tree, &idle), [1]);
        assert_eq!(listings(&idle), 3);
    }

    /// Nothing is written when a lease runs out or a claim turns stale, so
    /// only the clock says that either is to be drawn.
    #[test]
    fn a_look_draws_what_the_clock_alone_has_moved() {
        for (what, tree, turns_at) in [
            ("a lease running out", LEASED_TREE, 300),
            ("a claim turning stale", AGEING_TREE, 2 * 24 * 3_600),
        ] {
            let mut view = Open::reading(one_project());
            let agents = no_panes().listed_by_a_process();
            let before = view.reads(seconds(0), tree, &agents);

            assert!(view.drawn_at(1..=3, tree, &agents).is_empty(), "{what}");
            let after = view
                .looks(seconds(turns_at), tree, &agents)
                .unwrap_or_else(|| panic!("{what} is drawn"));

            assert_ne!(after.collected, before.collected, "{what}");
        }
    }

    /// A clock put back leaves nothing drawn known to stand.
    #[test]
    fn a_look_after_the_clock_is_put_back_draws_again() {
        let mut view = Open::reading(one_project());
        let (tree, agents) = (a_root_over(CLAIMED_IN_P1), in_p1());
        view.reads(seconds(0), &tree, &agents);

        assert!(view.looks(seconds(-60), &tree, &agents).is_some());
        assert_eq!(listings(&agents), 2);
    }

    /// Where a repository moves with the pane's directory standing still,
    /// only the files git keeps there say so.
    #[test]
    fn a_look_places_a_pane_again_once_its_repository_has_moved() {
        for (listed_by_a_process, drawn) in [(true, 10), (false, 1)] {
            let fixture = a_linked_worktree_written_by_hand(&format!("look-moved-{drawn}"));
            let sitting = || {
                let agents = a_pane_sitting_in(&fixture.linked);
                match listed_by_a_process {
                    true => agents.listed_by_a_process(),
                    false => agents.started_at_no_known_time(),
                }
            };
            let cfg = dunwich_and_ferry_at(&fixture.checkout);
            let trackers = colliding_trackers();
            let mut standing = Collection::default();
            let before = standing.collect(
                &cfg,
                &sitting(),
                &trackers,
                &Wanted::Everything,
                Filter::All,
                now(),
            );
            assert_eq!(before.unattributed.len(), 1, "it is ferry's");

            std::fs::write(fixture.linked.join(".git"), "gitdir: /srv/moved/away\n")
                .expect("ours to write");
            let looked: Vec<(i64, CameBack)> = (1..=12)
                .map(|at| {
                    let at_the_time = now() + seconds(at);
                    let came = standing.look(&cfg, &sitting(), &trackers, Filter::All, at_the_time);
                    (at, came)
                })
                .filter(|(_, came)| matches!(came, CameBack::Anew(_)))
                .collect();

            let [(at, CameBack::Anew(after))] = &looked[..] else {
                panic!("drawn again once: {looked:?}");
            };
            assert_eq!(*at, drawn);
            assert_eq!(after.unattributed.len(), 0);
            assert_eq!(after.unconfigured.len(), 1, "no project holds it now");
        }
    }

    /// A pane can bring a tree onto the screen, so one that comes to name
    /// another bead has that bead's project read.
    #[test]
    fn a_look_that_finds_a_pane_naming_another_bead_reads_its_project() {
        let mut view = Open::reading(one_project());
        let tree = a_root_over(CLAIMED_IN_P1);
        let naming =
            |bead: &str| in_the_app(named(pane("w:p1", DUNWICH, PaneStatus::Working), bead));
        view.reads(seconds(0), &tree, &naming("dun-7.1"));

        let trackers = dunwich_with(dunwich_holding(&tree).without_a_fingerprint());
        let came = view.standing.look(
            &view.cfg,
            &naming("dun-7"),
            &trackers,
            Filter::All,
            now() + seconds(1),
        );

        let CameBack::Anew(snap) = came else {
            panic!("the pane names another bead");
        };
        assert_eq!(snap.read_for_a_pane, ["dunwich".to_string()].into());
        assert!(asked_of(&trackers, "dunwich") > 0);
    }

    /// A flag a look would raise goes by the agents as they stand, as one a
    /// collection would does.
    #[test]
    fn a_look_flags_nothing_from_a_kept_listing() {
        let mut view = Open::reading(one_project());
        let started = view.reads(seconds(0), LEASED_TREE, &nobody());
        assert_eq!(orphaned(&started), Vec::<&str>::new(), "its lease stands");

        let agents = Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)])
            .listed_by_a_process();
        assert!(view.looks(seconds(235), LEASED_TREE, &nobody()).is_none());
        let snap = view
            .looks(seconds(241), LEASED_TREE, &agents)
            .expect("the lease has run out");

        assert_eq!(listings(&agents), 1);
        assert_eq!(snap.unattributed.len(), 1, "listed as they stand");
    }

    // ---- the drawing nothing has moved under -----------------------------

    /// Everything a collection draws from besides the trackers' rows, as a
    /// test stages it.
    struct Drawing {
        cfg: Config,
        panes: Provider,
        trackers: WatchedBy,
        filter: Filter,
        focus: Option<BeadKey>,
        at: DateTime<Utc>,
    }

    impl Drawing {
        fn of(tree: &str) -> Self {
            Self {
                cfg: one_project(),
                panes: panes(),
                trackers: WatchedBy {
                    inner: dunwich_with(dunwich_holding(tree)),
                    watches: BTreeMap::new(),
                },
                filter: Filter::All,
                focus: None,
                at: now(),
            }
        }

        fn drawn_by(&self, standing: &mut Collection) -> Snapshot {
            standing.focus_on(self.focus.clone());
            standing.collect(
                &self.cfg,
                &self.panes,
                &self.trackers,
                &dunwich_alone(),
                self.filter,
                self.at,
            )
        }
    }

    fn hands_on_the_trees_of(later: &Snapshot, earlier: &Snapshot) -> bool {
        let trees = later.collected.iter().zip(&earlier.collected);
        later.collected.len() == earlier.collected.len()
            && trees
                .into_iter()
                .all(|(later, earlier)| Arc::ptr_eq(later, earlier))
    }

    /// Nearly every collection of a run left open finds nothing moved, so
    /// one that does builds no tree: it hands on the ones standing.
    #[test]
    fn a_collection_finding_nothing_moved_hands_on_the_trees_already_drawn() {
        let mut standing = Collection::default();
        let first = Drawing::of(DUNWICH_TREE);
        let later = Drawing {
            at: now() + TimeDelta::seconds(20),
            ..Drawing::of(DUNWICH_TREE)
        };

        let before = first.drawn_by(&mut standing);
        let after = later.drawn_by(&mut standing);

        assert!(hands_on_the_trees_of(&after, &before));
        assert_eq!(after, later.drawn_by(&mut Collection::default()));
        assert_eq!(after.read_at["dunwich"], later.at);
    }

    /// Whatever a drawing is made from can move with no tracker moving, and
    /// the next collection draws it as a run that had just started would.
    #[test]
    fn a_collection_finding_anything_moved_draws_what_a_fresh_run_would() {
        let working = |id: &str, status| titled(pane(id, DUNWICH, status), "the dish");
        let moved: [(&str, Drawing); 8] = [
            (
                "a pane's state",
                Drawing {
                    panes: Provider::holding(vec![working("w:p1", PaneStatus::Blocked)]),
                    ..Drawing::of(DUNWICH_TREE)
                },
            ),
            (
                "a session that stops answering",
                Drawing {
                    panes: panes().not_answering_for("standing-agents", wedged()),
                    ..Drawing::of(DUNWICH_TREE)
                },
            ),
            (
                "who watches a bead",
                Drawing {
                    trackers: WatchedBy {
                        inner: dunwich(),
                        watches: BTreeMap::from([(
                            "dun-7.2".to_string(),
                            ["9a2e-ferryman"].map(str::to_string).into(),
                        )]),
                    },
                    ..Drawing::of(DUNWICH_TREE)
                },
            ),
            (
                "the filter",
                Drawing {
                    filter: Filter::LiveAgents,
                    ..Drawing::of(DUNWICH_TREE)
                },
            ),
            (
                "the focus",
                Drawing {
                    focus: Some(BeadKey {
                        project: "dunwich".to_string(),
                        id: "dun-none".to_string(),
                    }),
                    ..Drawing::of(DUNWICH_TREE)
                },
            ),
            (
                "the config",
                Drawing {
                    cfg: Config {
                        badges: Config::from_toml(
                            "[[projects]]\nname = \"dunwich\"\npath = \"/srv/work/dunwich\"\n\
                             [[badges]]\nkey = \"priority\"\nmatch = \".*\"\nrender = \"p{0}\"\n",
                        )
                        .expect("the config parses")
                        .badges,
                        ..one_project()
                    },
                    ..Drawing::of(DUNWICH_TREE)
                },
            ),
            (
                "a claim turning stale",
                Drawing {
                    at: now() + TimeDelta::days(2),
                    ..Drawing::of(AGEING_TREE)
                },
            ),
            (
                "a lease running out",
                Drawing {
                    panes: no_panes(),
                    at: now() + TimeDelta::minutes(5),
                    ..Drawing::of(LEASED_TREE)
                },
            ),
        ];

        for (what, later) in moved {
            let tree = match what {
                "a claim turning stale" => AGEING_TREE,
                "a lease running out" => LEASED_TREE,
                _ => DUNWICH_TREE,
            };
            let mut standing = Collection::default();
            let earlier = match what {
                "a lease running out" => Drawing {
                    panes: no_panes(),
                    ..Drawing::of(tree)
                },
                _ => Drawing::of(tree),
            };

            let before = earlier.drawn_by(&mut standing);
            let after = later.drawn_by(&mut standing);
            let fresh = later.drawn_by(&mut Collection::default());

            assert!(
                before.collected != after.collected
                    || before.trees != after.trees
                    || before.agents != after.agents
                    || before.filter != after.filter,
                "{what} changes what is drawn"
            );
            let fresh = Snapshot {
                agents_listed_at: after.agents_listed_at,
                ..fresh
            };
            assert_eq!(after, fresh, "{what}");
        }
    }

    /// Trackers whose watcher says how far it can be relied on.
    struct WatcherSays {
        trackers: Fakes,
        unanswered: BTreeSet<String>,
        behind: BTreeSet<String>,
        is_down: bool,
    }

    impl WatcherSays {
        fn nothing() -> Self {
            Self {
                trackers: dunwich(),
                unanswered: BTreeSet::new(),
                behind: BTreeSet::new(),
                is_down: false,
            }
        }
    }

    impl Trackers for WatcherSays {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.trackers.of(project)
        }

        fn unanswered_by_the_watcher(&self) -> BTreeSet<String> {
            self.unanswered.clone()
        }

        fn behind_the_journal(&self) -> BTreeSet<String> {
            self.behind.clone()
        }

        fn the_watcher_is_down(&self) -> bool {
            self.is_down
        }
    }

    #[test]
    fn what_the_watcher_says_of_itself_is_drawn_at_once() {
        let named = || BTreeSet::from(["dunwich".to_string()]);
        let says = [
            WatcherSays {
                unanswered: named(),
                ..WatcherSays::nothing()
            },
            WatcherSays {
                behind: named(),
                ..WatcherSays::nothing()
            },
            WatcherSays {
                is_down: true,
                ..WatcherSays::nothing()
            },
        ];
        let drawn = |standing: &mut Collection, trackers: &WatcherSays| {
            let (cfg, wanted) = (one_project(), dunwich_alone());
            let drawn = standing.collect(&cfg, &panes(), trackers, &wanted, Filter::All, now());
            (
                drawn.unanswered_by_the_watcher,
                drawn.behind_the_journal,
                drawn.watcher_down,
            )
        };
        for later in says {
            let mut standing = Collection::default();
            let before = drawn(&mut standing, &WatcherSays::nothing());

            let after = drawn(&mut standing, &later);

            assert_ne!(after, before);
            assert_eq!(after, drawn(&mut Collection::default(), &later));
        }
    }

    /// Trackers whose watcher says something else of who watches dun-7.2 each
    /// time it is asked, and the last of it from then on.
    struct WatchedInTurn {
        inner: Fakes,
        watched: Mutex<Vec<bool>>,
    }

    impl WatchedInTurn {
        fn saying(watched: &[bool]) -> Self {
            Self {
                inner: dunwich(),
                watched: Mutex::new(watched.to_vec()),
            }
        }

        fn drawn_by(&self, standing: &mut Collection) -> Watching {
            let snap = standing.collect(
                &one_project(),
                &panes(),
                self,
                &dunwich_alone(),
                Filter::All,
                now(),
            );
            watching_of(&snap, "dun-7.2").clone()
        }
    }

    impl Trackers for WatchedInTurn {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.inner.of(project)
        }

        fn watches(&self, _: &str) -> Option<Watches> {
            let mut turns = self.watched.lock().unwrap();
            let watched = if turns.len() > 1 {
                turns.remove(0)
            } else {
                turns[0]
            };
            let by = ("dun-7.2".to_string(), ["9a2e-ferryman".to_string()].into());
            Some(Watches {
                agent_sessions: watched.then_some(by).into_iter().collect(),
                whole: true,
            })
        }
    }

    const WATCHED_BY_ONE: Watching = Watching::Known {
        agents: Vec::new(),
        unreported: 1,
    };

    #[test]
    fn what_the_watcher_says_after_a_drawing_is_begun_is_drawn_by_the_next_collection() {
        let trackers = WatchedInTurn::saying(&[false, true]);
        let mut standing = Collection::default();

        trackers.drawn_by(&mut standing);

        assert_eq!(trackers.drawn_by(&mut standing), WATCHED_BY_ONE);
    }

    /// A drawing holding what it was not drawn from would be handed on for as
    /// long as what it was drawn from stood.
    #[test]
    fn a_watch_come_and_gone_while_a_drawing_is_made_is_in_no_drawing() {
        let trackers = WatchedInTurn::saying(&[false, true, false]);
        let mut standing = Collection::default();

        assert_eq!(trackers.drawn_by(&mut standing), Watching::nobody());
        assert_eq!(trackers.drawn_by(&mut standing), WATCHED_BY_ONE);
        assert_eq!(trackers.drawn_by(&mut standing), Watching::nobody());
        assert_eq!(trackers.drawn_by(&mut standing), Watching::nobody());
    }

    /// A claim held on another machine, on a lease that runs out four
    /// minutes after `now()`.
    const LEASED_TREE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic","lease_expires_at":"2026-08-30T12:04:00Z"}
    ]"#;

    /// A claim a day older says so a day later, long after it turned stale.
    #[test]
    fn a_stale_claim_is_drawn_a_day_staler_each_day() {
        let mut standing = Collection::default();
        let stale_for = |days| {
            let drawn = Drawing {
                at: now() + TimeDelta::days(days),
                ..Drawing::of(AGEING_TREE)
            };
            move |standing: &mut Collection| {
                drawn
                    .drawn_by(standing)
                    .trees
                    .iter()
                    .flat_map(|tree| tree.beads.clone())
                    .flat_map(|node| node.anomalies)
                    .find_map(|fired| match fired {
                        Anomaly::StaleClaim { days } => Some(days),
                        _ => None,
                    })
            }
        };

        assert_eq!(stale_for(2)(&mut standing), Some(31));
        assert_eq!(stale_for(3)(&mut standing), Some(32));
    }

    /// A lease that had run out has not, once the machine's clock is put back.
    #[test]
    fn a_clock_put_back_draws_what_a_fresh_run_would() {
        let at_minute = |minute| Drawing {
            at: now() + TimeDelta::minutes(minute),
            ..Drawing::of(LEASED_TREE)
        };
        let mut standing = Collection::default();
        let run_out = at_minute(5).drawn_by(&mut standing);

        let put_back = at_minute(0).drawn_by(&mut standing);

        let fresh = at_minute(0).drawn_by(&mut Collection::default());
        assert_ne!(run_out.trees, fresh.trees);
        assert_eq!(put_back.trees, fresh.trees);
    }

    /// The last input to the cascade's answer that is neither the tracker nor
    /// the panes is the clock, and a gate may only skip work whose answer
    /// would have been the same. A read taken while bd was holding a bead
    /// back cannot speak for the tracker once that bead is due, however still
    /// the database has been in between.
    #[test]
    fn a_read_stops_speaking_for_the_tracker_once_a_held_bead_is_due() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(DEFERRED_TREE));
        let read_at = now();
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            read_at,
        );
        let first = asked_of(&trackers, "dunwich");

        let hour = chrono::Duration::hours(1);
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            read_at + hour,
        );
        let while_held = asked_of(&trackers, "dunwich");

        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            read_at + hour * 3,
        );
        let once_due = asked_of(&trackers, "dunwich");

        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            read_at + hour * 4,
        );

        assert_eq!(
            while_held - first,
            1,
            "the fingerprint alone while the tracker is still holding the bead back"
        );
        assert_eq!(
            once_due - while_held,
            4,
            "and the whole cascade at the first refresh past the instant it is due"
        );
        assert_eq!(
            asked_of(&trackers, "dunwich") - once_due,
            1,
            "after which nothing is held back, so the fingerprint alone again rather than for ever"
        );
    }

    /// The instant itself belongs to the refresh after it, not to the read
    /// before it. A read taken while a bead was held back has already stopped
    /// speaking for the tracker at the moment the bead is due, because that
    /// is the moment `bd ready` starts naming it — waiting for the interval
    /// after would draw one refresh's worth of an answer bd would no longer
    /// give.
    #[test]
    fn a_read_has_stopped_speaking_at_the_instant_a_held_bead_is_due_rather_than_after_it() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(DEFERRED_TREE));
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let first = asked_of(&trackers, "dunwich");

        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            when_it_is_due(),
        );

        assert_eq!(asked_of(&trackers, "dunwich") - first, 4);
    }

    /// The other side of the same instant. A bead due exactly as the read was
    /// taken has nothing left to turn over: the read already saw bd naming
    /// it, so recording that instant would have the project read in full for
    /// ever after against a change that had already happened.
    #[test]
    fn a_bead_due_as_the_read_was_taken_leaves_nothing_to_turn_over() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(DEFERRED_TREE));
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            when_it_is_due(),
        );
        let first = asked_of(&trackers, "dunwich");

        let hour = chrono::Duration::hours(1);
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            when_it_is_due() + hour,
        );

        assert_eq!(asked_of(&trackers, "dunwich") - first, 1);
    }

    /// What the loop arms a project's next ask from: the instant its standing
    /// read stops speaking for the tracker.
    #[test]
    fn a_collection_says_when_each_read_stops_speaking_for_its_tracker() {
        let trackers = dunwich_with(dunwich_holding(DEFERRED_TREE));

        let snap = Collection::default().collect(
            &one_project(),
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            snap.speaks_until,
            BTreeMap::from([("dunwich".to_string(), when_it_is_due())])
        );
    }

    /// A heartbeat renews a lease without moving the fingerprint, so a read
    /// that saw a lease can say whether the claim is live only until that
    /// lease runs out. After that the tracker is asked again.
    #[test]
    fn a_read_stops_speaking_for_its_tracker_when_a_lease_it_saw_runs_out() {
        let leased = r#"[
          {"id":"dun-7","title":"lift the ground station","status":"in_progress",
           "priority":1,"issue_type":"epic","assignee":"Rowan Ash",
           "lease_expires_at":"2026-08-30T12:05:00Z"}
        ]"#;
        let trackers = dunwich_with(dunwich_holding(leased));

        let snap = Collection::default().collect(
            &one_project(),
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            snap.speaks_until.get("dunwich"),
            Some(&"2026-08-30T12:05:00Z".parse().expect("the instant parses"))
        );
    }

    /// A claim with no live lease names no instant at which it changes, so
    /// its read stands until the tracker reports a change. A heartbeat that
    /// leases it without a journaled write shows only then.
    #[test]
    fn a_claim_without_a_live_lease_says_nothing_about_when_its_read_stops_speaking() {
        let unleased = r#"[
          {"id":"dun-7","title":"lift the ground station","status":"in_progress",
           "priority":1,"issue_type":"epic","assignee":"Rowan Ash"},
          {"id":"dun-8","title":"rig the mast","status":"in_progress",
           "priority":1,"issue_type":"task","assignee":"Rowan Ash",
           "lease_expires_at":"2026-08-30T11:55:00Z"},
          {"id":"dun-9","title":"stow the winch","status":"open",
           "priority":1,"issue_type":"task","assignee":"Rowan Ash"}
        ]"#;
        let trackers = dunwich_with(dunwich_holding(unleased));

        let snap = Collection::default().collect(
            &one_project(),
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(snap.speaks_until, BTreeMap::new());
    }

    /// A tracker with no fingerprint has no gate to skip a read at, but its
    /// held bead still falls due with nothing written, so the loop still has
    /// to be told when.
    #[test]
    fn a_tracker_with_no_fingerprint_still_says_when_its_read_stops_speaking() {
        let trackers = dunwich_with(dunwich_holding(DEFERRED_TREE).without_a_fingerprint());

        let snap = Collection::default().collect(
            &one_project(),
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(snap.speaks_until.get("dunwich"), Some(&when_it_is_due()));
    }

    /// A skipped read leaves the read that is standing, and that read stops
    /// speaking when it always would have.
    #[test]
    fn a_skipped_read_still_says_when_the_standing_read_stops_speaking() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(DEFERRED_TREE));
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let first = asked_of(&trackers, "dunwich");

        let snap = standing.collect(
            &cfg,
            &panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            now() + TimeDelta::hours(1),
        );

        assert_eq!(
            asked_of(&trackers, "dunwich") - first,
            1,
            "the read was skipped"
        );
        assert_eq!(snap.speaks_until.get("dunwich"), Some(&when_it_is_due()));
    }

    /// A tracker holding nothing back gives the loop nothing to ask at.
    #[test]
    fn a_tracker_holding_nothing_back_says_nothing_about_when_it_stops_speaking() {
        let snap = Collection::default().collect(
            &one_project(),
            &panes(),
            &dunwich(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(snap.speaks_until, BTreeMap::new());
    }

    /// Nor does a tracker that could not be read, whatever the read before
    /// it held back: its rows are gone, so there is nothing left to stop
    /// speaking.
    #[test]
    fn a_tracker_that_could_not_be_read_says_nothing_about_when_it_stops_speaking() {
        let cfg = one_project();
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &dunwich_with(dunwich_holding(DEFERRED_TREE)),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let snap = standing.collect(
            &cfg,
            &panes(),
            &dunwich_with(
                dunwich_holding(DEFERRED_TREE)
                    .moved()
                    .failing(Asked::All, failing(FailureKind::Auth)),
            ),
            &dunwich_alone(),
            Filter::All,
            now(),
        );

        assert_eq!(snap.speaks_until, BTreeMap::new());
    }

    /// A root can come from a pane rather than from the tracker, so what the
    /// panes name is part of what a read was taken against. A pane that
    /// starts naming a bead has the project read again even though nothing
    /// was written — otherwise that tree stays off the screen until some
    /// unrelated write moves the tracker, which is a disappearance with
    /// nothing said.
    #[test]
    fn a_pane_that_starts_naming_a_bead_has_the_project_read_again() {
        let cfg = one_project();
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &panes(),
            &dunwich(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let again = dunwich();
        standing.collect(
            &cfg,
            &pane_on_a_bead(),
            &again,
            &dunwich_alone(),
            Filter::All,
            now(),
        );

        assert_eq!(
            asked_of(&again, "dunwich"),
            4,
            "the tracker had not moved, but what the panes name had"
        );
    }

    /// Both trackers, with dunwich's refusing its credential. The fingerprint
    /// is refused as well, which is what a tracker that has stopped answering
    /// does: it is the same connection the cascade would have used. Refusing
    /// only the cascade would stage a tracker that answers one question and
    /// not the next, and the refresh would rightly never ask the second.
    fn dunwich_refusing() -> Fakes {
        Fakes::default()
            .with(
                "dunwich",
                colliding_tracker()
                    .failing(Asked::Fingerprint, failing(FailureKind::Auth))
                    .failing(Asked::All, failing(FailureKind::Auth)),
            )
            .with("ferry", colliding_tracker())
    }

    fn trees_of<'a>(snap: &'a Snapshot, project: &str) -> Vec<&'a Tree> {
        snap.trees
            .iter()
            .filter(|t| t.project == project)
            .map(Arc::as_ref)
            .collect()
    }

    /// The pane on ferry's desktop is neither drawn nor reported by a run
    /// scoped to dunwich, and in particular is not reported as unconfigured:
    /// the config still names ferry, and the pane is placed against the
    /// config as written.
    #[test]
    fn a_pane_under_a_project_the_scope_left_out_is_not_reported() {
        let scoped = two_projects()
            .scoped_to(&["dunwich".to_string()])
            .expect("dunwich is configured");

        let snap = Collection::default().collect(
            &scoped,
            &panes_in_both(),
            &colliding_trackers(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(snap.unconfigured, vec![]);
        assert!(
            !snap.unattributed.iter().any(|pane| pane.pane.id == "w:p2"),
            "ferry's pane was reported by a run reading dunwich: {:#?}",
            snap.unattributed
        );
        let named: Vec<&str> = scoped.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            named,
            ["dunwich", "ferry"],
            "the config as written is still reachable"
        );
    }

    /// dunwich, and a second project at a checkout that is really on disk so
    /// that a linked worktree of it can be too.
    fn dunwich_and_ferry_at(checkout: &Path) -> Config {
        Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[[projects]]
name = "ferry"
path = "{}"
"#,
            checkout.display()
        ))
        .expect("the config parses")
    }

    /// A provider answering with one idle pane sitting in `cwd`, with no
    /// main-tree place on it — which is every pane as a provider answers,
    /// and what the collection has to translate.
    fn a_pane_sitting_in(cwd: &Path) -> Provider {
        Provider::holding(vec![pane(
            "w:p2",
            &cwd.display().to_string(),
            PaneStatus::Idle,
        )])
    }

    /// A pane in a linked worktree, outside every configured path: nothing
    /// in the config holds where it sits, and where it sits in ferry's main
    /// working tree is what says it is ferry's.
    ///
    /// This is the only test that runs the read the way `bdi` does. Every
    /// pane in `tests/fixtures/` comes off the wire with no main-tree place
    /// at all, and the tests in `join` and `snapshot` fill the field by
    /// hand — so a run that never translated the listing would satisfy all
    /// of them and still report this pane as `unconfigured`.
    #[test]
    fn a_pane_in_a_linked_worktree_is_reported_in_the_project_its_main_working_tree_is_under() {
        let fixture = a_linked_worktree_written_by_hand("collection-linked-worktree");
        let cfg = dunwich_and_ferry_at(&fixture.checkout);

        let snap = run(
            &cfg,
            &a_pane_sitting_in(&fixture.linked),
            &colliding_trackers(),
            Filter::All,
            now(),
        );

        assert_eq!(
            snap.unattributed,
            vec![LoosePane {
                pane: key("w:p2"),
                project: "ferry".to_string(),
                cwd: fixture.linked.display().to_string(),
                pane_status: PaneStatus::Idle,
                display_agent: None,
                title: None,
                claim_refused: false,
            }],
            "reported where it sits, placed by where its main working tree is"
        );
        assert_eq!(snap.unconfigured, vec![]);
    }

    /// The same pane under a run scoped to dunwich. ferry is never asked
    /// where it is worked, so its linked worktrees are unknown and the pane
    /// is held by nothing as the config stands; placing it by its main
    /// working tree is what keeps another desktop's work off this screen
    /// instead of reporting it as a directory nobody configured.
    ///
    /// And nothing was asked to work that out beyond the listing. The
    /// collection is handed a provider and no runner, so what the provider
    /// recorded is the whole of what `bdi` put to anything.
    #[test]
    fn a_pane_in_an_excluded_projects_linked_worktree_is_placed_without_running_anything() {
        let fixture = a_linked_worktree_written_by_hand("collection-linked-worktree-excluded");
        let cfg = dunwich_and_ferry_at(&fixture.checkout)
            .scoped_to(&["dunwich".to_string()])
            .expect("dunwich is configured");
        let provider = a_pane_sitting_in(&fixture.linked);

        let snap = run(&cfg, &provider, &colliding_trackers(), Filter::All, now());

        assert_eq!(snap.unattributed, vec![]);
        assert_eq!(snap.unconfigured, vec![]);
        assert_eq!(provider.asked(), one_session_read());
    }

    /// What a collection asks a provider running the one session a test's
    /// panes are in: which sessions there are, and then that session's panes.
    fn one_session_read() -> Vec<AskedOfTheProvider> {
        vec![
            AskedOfTheProvider::Sessions,
            AskedOfTheProvider::List {
                session: A_SESSION.to_string(),
            },
        ]
    }

    /// The view draws one project line over each run of a project's trees, so
    /// a project split across two runs would draw two lines for it and a
    /// second run would look like a second project.
    ///
    /// The order is the config's because the loop is over `cfg.projects` and
    /// not over the `BTreeMap` beside it — iterating the map would keep every
    /// project's trees together and quietly re-order the projects themselves
    /// into alphabetical, which nothing else on the screen would show.
    #[test]
    fn every_projects_trees_arrive_together_and_in_the_order_the_config_names() {
        let snap = collect(
            &mut Collection::default(),
            &panes_in_both(),
            &colliding_trackers(),
            &Wanted::Everything,
        );

        let runs: Vec<&str> = snap
            .trees
            .chunk_by(|a, b| a.project == b.project)
            .map(|run| run[0].project.as_str())
            .collect();

        let distinct: BTreeSet<&str> = runs.iter().copied().collect();

        assert_eq!(runs, ["dunwich", "ferry"], "{:#?}", snap.trees);
        assert_eq!(
            runs.len(),
            distinct.len(),
            "a project in two runs draws two project lines: {:#?}",
            snap.trees
        );
    }

    /// The whole of the split, and the thing it would be worst to get wrong:
    /// reading one project on its own and rebuilding everything must not be
    /// able to disagree about what is on the screen.
    #[test]
    fn refreshing_one_project_gives_the_snapshot_a_whole_rebuild_would_have() {
        let panes = panes_in_both();
        let trackers = colliding_trackers();
        let mut standing = Collection::default();
        collect(&mut standing, &panes, &trackers, &Wanted::Everything);

        let refreshed = collect(&mut standing, &panes, &trackers, &dunwich_alone());
        let rebuilt = collect(
            &mut Collection::default(),
            &panes,
            &trackers,
            &Wanted::Everything,
        );

        assert_eq!(refreshed, rebuilt);
    }

    /// The saving the change channel exists for: a project nothing said had
    /// changed is not read again.
    #[test]
    fn refreshing_one_project_asks_no_other_projects_tracker() {
        let panes = panes_in_both();
        let trackers = colliding_trackers();
        let mut standing = Collection::default();
        collect(&mut standing, &panes, &trackers, &Wanted::Everything);
        let (dunwich, ferry) = (asked_of(&trackers, "dunwich"), asked_of(&trackers, "ferry"));

        collect(&mut standing, &panes, &trackers, &dunwich_alone());

        assert_eq!(
            asked_of(&trackers, "ferry"),
            ferry,
            "ferry was not named, so its tracker was not asked again"
        );
        assert!(
            asked_of(&trackers, "dunwich") > dunwich,
            "dunwich was named, so it was read"
        );
    }

    // ---- a bead waiting on another project's bead ----------------------

    /// Ferry's tracker, one bead waiting on dunwich's epic.
    const WAITING_ON_DUNWICH: &str = r#"[
      {"id":"fer-2","title":"moor the barge","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// How many answers drawing what `trackers` said reads the edges of,
    /// beyond the reads that asked for them.
    ///
    /// A project's read runs on a thread of its own and the drawing on this
    /// one, so this thread's count is the drawing's alone.
    fn nested_to_draw(trackers: &Fakes) -> usize {
        let before = crate::model::tree::nestings_on_this_thread();
        collect(
            &mut Collection::default(),
            &no_panes(),
            trackers,
            &Wanted::Everything,
        );
        crate::model::tree::nestings_on_this_thread() - before
    }

    /// A run draws the trees its reads assembled, and reads no answer's
    /// edges again.
    #[test]
    fn a_run_with_no_bead_waiting_elsewhere_reads_no_answer_twice() {
        assert_eq!(nested_to_draw(&colliding_trackers()), 0);
    }

    /// Reaching across projects is done from the edges each project's read
    /// read already.
    #[test]
    fn a_run_with_a_bead_waiting_elsewhere_reads_no_answer_twice() {
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH)));

        assert_eq!(nested_to_draw(&trackers), 0);
    }

    /// Ferry's run reads dunwich only for the blocker, so drawing is what
    /// first reads dunwich's edges. Ferry moving leaves them as they were
    /// read, and the blocker beneath ferry's bead.
    #[test]
    fn a_change_in_one_project_leaves_the_edges_read_of_the_others() {
        let cfg = reading_ferry_where_dunwich(STATES_ITS_PREFIX);
        let mut standing = Collection::default();
        let mut drawn_from = |trackers: &Fakes| {
            let before = crate::model::tree::nestings_on_this_thread();
            let snap = standing.collect(
                &cfg,
                &no_panes(),
                trackers,
                &Wanted::Project("ferry".to_string()),
                Filter::All,
                now(),
            );
            let nested = crate::model::tree::nestings_on_this_thread() - before;
            (nested, snap)
        };

        let (first, _) = drawn_from(&ferry_waiting_on_dunwich());
        let (after, snap) = drawn_from(&Fakes::default().with("dunwich", dunwich_tracker()).with(
            "ferry",
            Fake::holding(beads(RETITLED_WAITING_ON_DUNWICH)).moved(),
        ));

        assert_eq!((first, after), (1, 0));
        let tree = tree_of(&snap, "ferry");
        assert_eq!(node(tree, "fer-2").title, "warp the barge in");
        assert_eq!(node(tree, "dun-7").title, "lift the ground station");
    }

    /// Ferry's run reads dunwich only for the blocker ferry's bead waits on,
    /// a round after its own read. The edges crossing between the answers
    /// are looked for once, after that round has settled what is read.
    #[test]
    fn a_run_widening_to_read_a_blocker_looks_for_the_edges_across_once() {
        let before = crate::model::edges::crossings_on_this_thread();

        collected_under(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &ferry_waiting_on_dunwich(),
        );

        assert_eq!(crate::model::edges::crossings_on_this_thread() - before, 1);
    }

    /// A collection that reads nothing new draws with the edges across
    /// projects the last one found.
    #[test]
    fn a_collection_reading_nothing_new_looks_for_no_edges_across_again() {
        let trackers = ferry_waiting_on_dunwich();
        let mut standing = Collection::default();
        collect(&mut standing, &no_panes(), &trackers, &Wanted::Everything);

        let before = crate::model::edges::crossings_on_this_thread();
        collect(&mut standing, &no_panes(), &trackers, &Wanted::Everything);

        assert_eq!(crate::model::edges::crossings_on_this_thread() - before, 0);
    }

    /// A collection that reads nothing new draws the trees reaching across
    /// projects as the last one assembled them.
    #[test]
    fn a_collection_reading_nothing_new_reads_no_answer_again_to_reach_across() {
        let trackers = ferry_waiting_on_dunwich();
        let mut standing = Collection::default();
        collect(&mut standing, &no_panes(), &trackers, &Wanted::Everything);

        let before = crate::model::tree::nestings_on_this_thread();
        collect(&mut standing, &no_panes(), &trackers, &Wanted::Everything);

        assert_eq!(crate::model::tree::nestings_on_this_thread() - before, 0);
    }

    /// What ferry's `fer-2` is to the bead it waits on, as dunwich's window
    /// on `dun-7` names it.
    fn ferry_s_barge_waiting() -> Related {
        Related {
            id: "fer-2".to_string(),
            project: Some("ferry".to_string()),
            edge: Edge::Blocks,
            status: Some(Status::Open),
            title: Some("moor the barge".to_string()),
        }
    }

    /// Ferry's tracker holds the edge, and bd reads no edge to another
    /// project's bead, so dunwich's answer names no waiter. The window on
    /// the blocker lists the bead waiting on it all the same.
    #[test]
    fn a_bead_blocks_another_projects_bead_that_waits_on_it() {
        let snap = collect(
            &mut Collection::default(),
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
        );

        assert_eq!(
            node(tree_of(&snap, "dunwich"), "dun-7").blocks,
            vec![ferry_s_barge_waiting()]
        );
        assert_eq!(
            node(tree_of(&snap, "ferry"), "dun-7").blocks,
            vec![ferry_s_barge_waiting()],
            "the tree that reached the blocker from ferry draws it the same"
        );
    }

    /// Dunwich's epic under a new title.
    const RETITLED_IN_DUNWICH: &str = r#"[
      {"id":"dun-7","title":"lift the relay station","status":"in_progress",
       "priority":1,"issue_type":"epic"}
    ]"#;

    /// A tree reaching across projects is assembled again once an answer it
    /// reaches into has moved.
    #[test]
    fn a_tree_reaching_across_draws_the_blocker_as_its_project_last_said_it() {
        let mut standing = Collection::default();
        collect(
            &mut standing,
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
        );

        let retitled = Fakes::default()
            .with("dunwich", Fake::holding(beads(RETITLED_IN_DUNWICH)).moved())
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH)));
        let snap = collect(&mut standing, &no_panes(), &retitled, &dunwich_alone());

        assert_eq!(
            node(tree_of(&snap, "ferry"), "dun-7").title,
            "lift the relay station"
        );
    }

    /// Ferry's barge waiting on dunwich's epic, under a new title.
    const RETITLED_WAITING_ON_DUNWICH: &str = r#"[
      {"id":"fer-2","title":"warp the barge in","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// The window on a blocker lists a bead waiting on it from another
    /// project as that project last said it.
    #[test]
    fn a_blocker_lists_the_bead_waiting_on_it_as_its_project_last_said_it() {
        let mut standing = Collection::default();
        collect(
            &mut standing,
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
        );

        let retitled = Fakes::default().with("dunwich", dunwich_tracker()).with(
            "ferry",
            Fake::holding(beads(RETITLED_WAITING_ON_DUNWICH)).moved(),
        );
        let snap = collect(&mut standing, &no_panes(), &retitled, &ferry());

        assert_eq!(
            node(tree_of(&snap, "dunwich"), "dun-7").blocks,
            vec![Related {
                title: Some("warp the barge in".to_string()),
                ..ferry_s_barge_waiting()
            }]
        );
    }

    /// A board focused on a tree that reaches into another project draws
    /// what it reaches there, as that project last said it, and draws no
    /// other tree.
    #[test]
    fn a_focused_tree_draws_what_it_reaches_in_another_project_as_it_moves() {
        let mut board = Collection::default();
        board.focus_on(vec![BeadKey {
            project: "ferry".to_string(),
            id: "fer-2".to_string(),
        }]);
        let first = collect(
            &mut board,
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
        );

        let retitled = Fakes::default()
            .with("dunwich", Fake::holding(beads(RETITLED_IN_DUNWICH)).moved())
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH)));
        let snap = collect(&mut board, &no_panes(), &retitled, &dunwich_alone());

        for drawn in [&first, &snap] {
            assert_eq!(
                drawn
                    .trees
                    .iter()
                    .map(|tree| (tree.project.as_str(), tree.root.as_str()))
                    .collect::<Vec<_>>(),
                vec![("ferry", "fer-2")]
            );
        }
        assert_eq!(
            node(tree_of(&first, "ferry"), "dun-7").title,
            "lift the ground station"
        );
        assert_eq!(
            node(tree_of(&snap, "ferry"), "dun-7").title,
            "lift the relay station"
        );
    }

    #[test]
    fn a_board_focused_on_a_bead_reached_from_another_project_draws_the_tree_reaching_it() {
        let mut board = Collection::default();
        board.focus_on(vec![BeadKey {
            project: "dunwich".to_string(),
            id: "dun-7".to_string(),
        }]);

        let snap = collect(
            &mut board,
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
        );

        assert!(
            snap.trees
                .iter()
                .any(|tree| (tree.project.as_str(), tree.root.as_str()) == ("ferry", "fer-2")),
            "{:?}",
            snap.trees
                .iter()
                .map(|tree| (&tree.project, &tree.root))
                .collect::<Vec<_>>()
        );
    }

    /// The refresh gate reaches the trackers and stops there. A provider
    /// reports on the sessions on the machine rather than on a project, so a
    /// collection asks it which sessions there are once and each session for
    /// its panes once — reading two projects, and reading the one a refresh
    /// named.
    #[test]
    fn a_collection_asks_the_provider_for_its_sessions_once_and_each_session_once() {
        let panes = Provider::holding(vec![
            named(pane("w:p1", DUNWICH, PaneStatus::Working), "x-1.1"),
            in_session(pane("w:p2", FERRY, PaneStatus::Idle), "kadath"),
        ]);
        let trackers = colliding_trackers();
        let mut standing = Collection::default();
        let both_sessions_read = vec![
            AskedOfTheProvider::Sessions,
            AskedOfTheProvider::List {
                session: A_SESSION.to_string(),
            },
            AskedOfTheProvider::List {
                session: "kadath".to_string(),
            },
        ];

        collect(&mut standing, &panes, &trackers, &Wanted::Everything);

        assert_eq!(
            panes.asked(),
            both_sessions_read,
            "two projects were read, and each session on the machine was asked once"
        );

        collect(&mut standing, &panes, &trackers, &dunwich_alone());

        assert_eq!(
            panes.asked(),
            [both_sessions_read.clone(), both_sessions_read].concat(),
            "a refresh naming one project reads every session on the machine, once each"
        );
    }

    /// A session that will not answer takes nothing from the others: its
    /// panes are unknown and it is named as such, and every other session's
    /// seats are drawn as they would be had it never existed.
    #[test]
    fn a_session_that_will_not_answer_is_named_and_the_others_still_draw() {
        let panes = Provider::holding(vec![named(
            in_session(pane("w:p1", DUNWICH, PaneStatus::Working), "kadath"),
            "x-1.1",
        )])
        .not_answering_for("standing-agents", wedged());

        let snap = run(
            &two_projects(),
            &panes,
            &colliding_trackers(),
            Filter::All,
            now(),
        );

        assert_eq!(snap.agents.state, ProviderState::Answering);
        assert_eq!(
            snap.agents.sessions,
            vec![
                Session {
                    name: A_SESSION.to_string(),
                    state: SessionState::Answering,
                },
                Session {
                    name: "kadath".to_string(),
                    state: SessionState::Answering,
                },
                Session {
                    name: "standing-agents".to_string(),
                    state: SessionState::NotAnswering,
                },
            ]
        );
        assert_eq!(
            snap.agents.unanswered().collect::<Vec<_>>(),
            ["standing-agents"]
        );
        let seat = node(tree_of(&snap, "dunwich"), "x-1.1")
            .agent
            .as_ref()
            .expect("the seat in kadath is on its bead");
        assert_eq!(seat.pane.session, "kadath");
    }

    /// A session that is running and will not answer for its panes.
    fn wedged() -> RunFailure {
        RunFailure {
            kind: FailureKind::Unavailable,
            program: THE_FAKE.to_string(),
            detail: "no socket".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    /// Three claims, each naming the pane its seat sits in, so a collection
    /// over two sessions can be asked about each of them separately.
    const SEATED_TREE: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"open",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.2","title":"lay the feeder cable","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","metadata":{"agent_pane":"w:p2"}},
      {"id":"dun-7.3","title":"tune the receiver","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","metadata":{"agent_pane":"w:p3"}}
    ]"#;

    /// What a session that has gone quiet is allowed to take with it, and
    /// what it is not.
    ///
    /// A run holding no pane of a session cannot say whether the seat in it
    /// is alive, so the claim naming that seat keeps its silence. It can
    /// still say so about every other claim, and a seat that died in a
    /// session which answered is exactly what `orphan-claim` is for — so the
    /// two are asked in one collection, because a change that suppresses
    /// both is the whole rule going quiet on one session's hiccup.
    #[test]
    fn a_claim_whose_seat_is_in_a_session_that_went_quiet_is_not_orphaned_and_the_rest_still_are() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(SEATED_TREE));
        let mut standing = Collection::default();

        let seated = Provider::holding(vec![
            pane("w:p1", DUNWICH, PaneStatus::Working),
            in_session(pane("w:p2", DUNWICH, PaneStatus::Working), "kadath"),
            pane("w:p3", DUNWICH, PaneStatus::Working),
        ]);
        let before = standing.collect(
            &cfg,
            &seated,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        assert_eq!(
            orphaned(&before),
            Vec::<&str>::new(),
            "every seat is on its pane while both sessions answer"
        );

        // kadath stops answering, and `w:p3` leaves the session that still does.
        let quiet = Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)])
            .not_answering_for("kadath", wedged());
        let after = standing.collect(
            &cfg,
            &quiet,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            after.agents.unanswered().collect::<Vec<_>>(),
            ["kadath"],
            "the session that went quiet is still a finding of its own"
        );
        assert_eq!(
            orphaned(&after),
            ["dun-7.3"],
            "the seat that died in the session that answered is reported, and \
             the one in the session that did not is not"
        );
        assert!(
            node(tree_of(&after, "dunwich"), "dun-7.1").agent.is_some(),
            "the seat that answered is still drawn on its bead"
        );
    }

    /// The same for a claim naming only its agent session. It has no pane id
    /// to place, so what places it is the agent the quiet session's pane was
    /// holding when it last answered.
    #[test]
    fn a_claim_naming_only_an_agent_session_a_quiet_session_held_is_not_orphaned() {
        const BY_SESSION: &str = r#"[
          {"id":"dun-7","title":"lift the ground station","status":"open",
           "priority":1,"issue_type":"epic"},
          {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
           "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
           "priority":2,"issue_type":"task","metadata":{"agent_session":"sess-dish"}},
          {"id":"dun-7.2","title":"survey the mast","status":"in_progress","parent":"dun-7",
           "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
           "priority":2,"issue_type":"task","metadata":{"agent_session":"sess-mast"}}
        ]"#;
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(BY_SESSION));
        let mut standing = Collection::default();

        let seated = Provider::holding(vec![
            in_session(
                holding_agent(pane("w:p1", DUNWICH, PaneStatus::Working), "sess-dish"),
                "kadath",
            ),
            holding_agent(pane("w:p2", DUNWICH, PaneStatus::Working), "sess-mast"),
        ]);
        standing.collect(
            &cfg,
            &seated,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        // kadath stops answering, and the mast's agent leaves the session
        // that still does.
        let quiet = Provider::holding(Vec::new()).not_answering_for("kadath", wedged());
        let after = standing.collect(
            &cfg,
            &quiet,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            orphaned(&after),
            ["dun-7.2"],
            "the agent in the session that went quiet is out of reach, and the \
             one that left the session that answered is an orphan"
        );
    }

    /// The bound on that, said as a test rather than only in prose: a session
    /// that has never answered has left nothing behind to place its panes, so
    /// a claim naming one is reported as an orphan exactly as it was before.
    ///
    /// A session that wedges while `bdi` watches is placed within one
    /// collection, so on the screen this is a frame. A run that has watched
    /// nothing never places one at all, which is `bdi --json` every time it
    /// is invoked — tracked as `bdi-0tp.15`.
    #[test]
    fn a_claim_in_a_session_that_has_never_answered_is_orphaned_as_before() {
        let quiet = Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)])
            .not_answering_for("kadath", wedged());

        let snap = run(
            &one_project(),
            &quiet,
            &dunwich_with(dunwich_holding(SEATED_TREE)),
            Filter::All,
            now(),
        );

        assert_eq!(orphaned(&snap), ["dun-7.2", "dun-7.3"]);
    }

    /// What a session that stops being run takes with it. A name the provider
    /// no longer lists holds no pane, and a session running under that name
    /// later is not the one that went: what the old one was holding says
    /// nothing about the new one's seats, so it goes when the name does.
    #[test]
    fn a_session_the_provider_has_stopped_running_takes_what_it_was_holding() {
        let cfg = one_project();
        let trackers = dunwich_with(dunwich_holding(SEATED_TREE));
        let mut standing = Collection::default();

        let both = Provider::holding(vec![
            pane("w:p1", DUNWICH, PaneStatus::Working),
            in_session(pane("w:p2", DUNWICH, PaneStatus::Working), "kadath"),
        ]);
        standing.collect(
            &cfg,
            &both,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        // kadath stops being run at all, and starts again under the same name.
        let alone = Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)]);
        standing.collect(
            &cfg,
            &alone,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let quiet = Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)])
            .not_answering_for("kadath", wedged());
        let after = standing.collect(
            &cfg,
            &quiet,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            orphaned(&after),
            ["dun-7.2", "dun-7.3"],
            "the pane list of the session that went is not the new one's"
        );
    }

    /// A pane id names a pane only within its session, and a seat writes the
    /// id alone. Where one session holds it the bead gets that pane; where two
    /// do, the bead gets neither and the disagreement says which sessions.
    #[test]
    fn a_pane_id_two_sessions_hold_is_awarded_to_nobody_and_reported() {
        let panes = Provider::holding(vec![
            titled(pane("w:p1", DUNWICH, PaneStatus::Working), "in default"),
            titled(
                in_session(pane("w:p1", DUNWICH, PaneStatus::Idle), "kadath"),
                "in kadath",
            ),
        ]);

        let snap = run(&one_project(), &panes, &dunwich(), Filter::All, now());

        let claimed = node(tree_of(&snap, "dunwich"), "dun-7.1");
        assert_eq!(claimed.agent, None, "neither pane is awarded");
        assert_eq!(
            claimed.anomalies,
            vec![Anomaly::OrphanClaim {
                refused: Some(Conflict::PaneIdInSeveralSessions {
                    bead: BeadKey {
                        project: "dunwich".to_string(),
                        id: "dun-7.1".to_string(),
                    },
                    pane_id: "w:p1".to_string(),
                    sessions: vec![A_SESSION.to_string(), "kadath".to_string()],
                }),
            }]
        );
        assert_eq!(snap.conflicts.len(), 1);
        let loose: Vec<(&str, &str)> = snap
            .unattributed
            .iter()
            .map(|pane| (pane.pane.session.as_str(), pane.pane.id.as_str()))
            .collect();
        assert_eq!(
            loose,
            vec![(A_SESSION, "w:p1"), ("kadath", "w:p1")],
            "both panes are still drawn, each under its session"
        );
    }

    /// The property scoping exists for, one layer up from the refresh: a
    /// project the config no longer names is a project whose tracker is never
    /// asked, however whole the collection asking is.
    #[test]
    fn a_project_a_scope_left_out_has_its_tracker_unasked() {
        let trackers = colliding_trackers();
        let scoped = two_projects()
            .scoped_to(&["dunwich".to_string()])
            .expect("dunwich is configured");

        Collection::default().collect(
            &scoped,
            &panes_in_both(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            asked_of(&trackers, "ferry"),
            0,
            "ferry was scoped out, so nothing should have gone near its tracker"
        );
        assert!(
            asked_of(&trackers, "dunwich") > 0,
            "dunwich was scoped in, so it was read"
        );
    }

    /// Degrade, never disappear, with further to reach than the whole-snapshot
    /// path ever had to: the projects already drawn are not the ones being
    /// read, so a tracker that fails mid-refresh cannot cost them anything.
    #[test]
    fn a_tracker_that_fails_while_one_project_refreshes_leaves_the_others_drawn() {
        let panes = panes_in_both();
        let mut standing = Collection::default();
        let before = collect(
            &mut standing,
            &panes,
            &colliding_trackers(),
            &Wanted::Everything,
        );

        let after = collect(&mut standing, &panes, &dunwich_refusing(), &dunwich_alone());

        assert_eq!(
            after.failed_projects,
            vec![FailedProject {
                project: "dunwich".to_string(),
                tracker: TrackerFailure::Auth { command: None },
            }]
        );
        assert!(
            trees_of(&after, "dunwich").is_empty(),
            "dunwich's trees went with the tracker that could not be read"
        );
        assert_eq!(
            trees_of(&after, "ferry"),
            trees_of(&before, "ferry"),
            "ferry is exactly what it was before dunwich's outage"
        );
    }

    /// A project something reports for is never polled, so a refresh naming
    /// it is the only chance the agent join gets. The provider is read
    /// again whatever a refresh names — it is one local call, and the join it
    /// feeds runs across every project by design. What a refresh leaves alone
    /// is the trackers it did not name, not the panes.
    #[test]
    fn a_refresh_naming_one_project_still_reads_the_provider() {
        let trackers = colliding_trackers();
        let mut standing = Collection::default();
        let before = collect(&mut standing, &no_panes(), &trackers, &Wanted::Everything);
        assert!(node(tree_of(&before, "ferry"), "x-1.1").agent.is_none());

        let arrived = Provider::holding(vec![named(
            pane("w:p2", FERRY, PaneStatus::Working),
            "x-1.1",
        )]);
        let after = collect(&mut standing, &arrived, &trackers, &dunwich_alone());

        assert!(
            node(tree_of(&after, "ferry"), "x-1.1").agent.is_some(),
            "the pane reached the project the refresh did not name"
        );
    }

    /// `generated_at` is when a snapshot was drawn, and a refresh naming one
    /// project draws every project — including the ones it did not read. So
    /// the freshness of a project's rows is its own fact, and reading it off
    /// the snapshot's own clock would date rows nothing touched to a read
    /// that never happened.
    #[test]
    fn a_refresh_naming_one_project_dates_that_project_and_leaves_the_rest_alone() {
        let panes = panes_in_both();
        let trackers = colliding_trackers();
        let mut standing = Collection::default();
        let cfg = two_projects();
        let earlier = now();
        let later = earlier + chrono::Duration::seconds(30);

        standing.collect(
            &cfg,
            &panes,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            earlier,
        );
        let after = standing.collect(
            &cfg,
            &panes,
            &trackers,
            &dunwich_alone(),
            Filter::All,
            later,
        );

        assert_eq!(
            after.read_at,
            BTreeMap::from([
                ("dunwich".to_string(), later),
                ("ferry".to_string(), earlier),
            ]),
            "only the project the refresh named was read again"
        );
        assert_eq!(
            after.generated_at, later,
            "the snapshot is still drawn at the later instant"
        );
    }

    /// A read that failed is stamped like any other, because a tracker that
    /// refused takes its trees down with it — `after` has no rows of
    /// dunwich's left to be stale. Keeping the last read that *worked* would
    /// drag the whole view's freshness back to it over rows nothing on the
    /// screen came from, which is the same false claim as `generated_at` in
    /// the other direction.
    #[test]
    fn a_read_that_failed_is_still_dated_by_the_attempt_that_failed() {
        let panes = panes_in_both();
        let mut standing = Collection::default();
        let cfg = two_projects();
        let earlier = now();
        let later = earlier + chrono::Duration::seconds(30);
        standing.collect(
            &cfg,
            &panes,
            &colliding_trackers(),
            &Wanted::Everything,
            Filter::All,
            earlier,
        );

        let after = standing.collect(
            &cfg,
            &panes,
            &dunwich_refusing(),
            &dunwich_alone(),
            Filter::All,
            later,
        );

        assert!(
            trees_of(&after, "dunwich").is_empty(),
            "nothing dunwich's earlier read produced is still drawn"
        );
        assert_eq!(after.read_at["dunwich"], later);
    }

    // ---- a blocker in a project the run is not reading -----------------

    const STATES_ITS_PREFIX: &str = r#"prefix = "dun""#;
    const STATES_NO_PREFIX: &str = "";

    /// dunwich, with `dunwich_states` written into its entry, and ferry — as
    /// a run started in ferry's checkout reads them.
    fn reading_ferry_where_dunwich(dunwich_states: &str) -> Config {
        Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
{dunwich_states}

[[projects]]
name = "ferry"
path = "{FERRY}"
"#
        ))
        .expect("the config parses")
        .scoped_to_the_project_holding(Path::new(FERRY))
    }

    fn ferry_waiting_on_dunwich() -> Fakes {
        Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH)))
    }

    fn collected_under(cfg: &Config, trackers: &Fakes) -> Snapshot {
        Collection::default().collect(
            cfg,
            &no_panes(),
            trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        )
    }

    /// Why ferry's bead says each blocker it waits on is not drawn.
    fn unreachable_from_ferry(snap: &Snapshot) -> Vec<(&str, &Unreachable)> {
        node(tree_of(snap, "ferry"), "fer-2")
            .orphaned_dependencies
            .iter()
            .map(|orphaned| (orphaned.id.as_str(), &orphaned.why))
            .collect()
    }

    #[test]
    fn a_blocker_a_project_the_run_is_not_reading_holds_is_read_and_drawn_as_the_bead_it_is() {
        let snap = collected_under(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &ferry_waiting_on_dunwich(),
        );

        let blocker = node(tree_of(&snap, "ferry"), "dun-7");
        assert_eq!(
            (
                blocker.project.as_str(),
                blocker.title.as_str(),
                &blocker.status
            ),
            ("dunwich", "lift the ground station", &Status::InProgress)
        );
        assert_eq!(unreachable_from_ferry(&snap), vec![]);
        assert_eq!(snap.projects, ["dunwich", "ferry"]);
    }

    /// Ferry holding the barge waiting on dunwich, and a second root of its
    /// own waiting on nothing.
    const WAITING_ON_DUNWICH_AND_NOT: &str = r#"[
      {"id":"fer-2","title":"moor the barge","status":"open",
       "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}],
       "priority":2,"issue_type":"task"},
      {"id":"fer-3","title":"paint the hull","status":"open",
       "priority":2,"issue_type":"task"}
    ]"#;

    /// A board focused away from the tree waiting on a project the run is
    /// not reading still reads that project for it, so leaving the focus
    /// draws the tree without asking any tracker.
    #[test]
    fn leaving_a_focus_draws_a_blocker_in_a_project_the_run_is_not_reading_without_a_read() {
        let cfg = reading_ferry_where_dunwich(STATES_ITS_PREFIX);
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH_AND_NOT)));
        let mut board = Collection::default();
        board.focus_on([BeadKey {
            project: "ferry".to_string(),
            id: "fer-3".to_string(),
        }]);
        collected(&mut board, &cfg, &trackers);
        let asked_while_focused = asked_of(&trackers, "dunwich");

        board.focus_on(Vec::new());
        let left = board.redraw(&cfg, &no_panes(), &trackers, Filter::All, now());

        assert_eq!(asked_of(&trackers, "dunwich"), asked_while_focused);
        assert_eq!(
            node(tree_of(&left, "ferry"), "dun-7").title,
            "lift the ground station"
        );
    }

    /// `dun-3` is in flight beneath both roots, with the seat on `dun-1`.
    const ONE_STEP_UNDER_TWO_ROOTS: &str = r#"[
      {"id":"dun-1","title":"lift the ground station","status":"in_progress",
       "dependencies":[{"depends_on_id":"dun-3","type":"blocks"}],
       "priority":1,"issue_type":"task","metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-2","title":"survey the ridge","status":"open",
       "dependencies":[{"depends_on_id":"dun-3","type":"blocks"}],
       "priority":2,"issue_type":"task"},
      {"id":"dun-3","title":"re-point the dish","status":"in_progress",
       "priority":2,"issue_type":"task"}
    ]"#;

    /// A focused board draws the claim as an unfocused one does, so a seat in
    /// a tree the focus leaves out still covers it.
    #[test]
    fn a_seat_in_a_tree_the_focus_left_out_still_covers_a_claim_in_the_focus() {
        let mut board = Collection::default();
        board.focus_on([BeadKey {
            project: "dunwich".to_string(),
            id: "dun-2".to_string(),
        }]);

        let snap = board.collect(
            &one_project(),
            &Provider::holding(vec![pane("w:p1", DUNWICH, PaneStatus::Working)]),
            &dunwich_with(Fake::holding(beads(ONE_STEP_UNDER_TWO_ROOTS))),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            snap.trees
                .iter()
                .map(|tree| tree.root.as_str())
                .collect::<Vec<_>>(),
            ["dun-2"]
        );
        assert_eq!(orphaned(&snap), Vec::<&str>::new());
    }

    fn collected(board: &mut Collection, cfg: &Config, trackers: &Fakes) -> Snapshot {
        board.collect(
            cfg,
            &no_panes(),
            trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        )
    }

    /// How many trees each project's standing read assembled.
    fn trees_assembled(standing: &Collection) -> BTreeMap<&str, usize> {
        standing
            .read
            .iter()
            .filter_map(|(project, read)| {
                Some((project.as_str(), read.work.as_ref().ok()?.roots.len()))
            })
            .collect()
    }

    /// Only a project the run reads draws trees of its own, so one read for
    /// what those trees reach in it has none assembled.
    #[test]
    fn a_project_read_only_for_what_another_reaches_in_it_assembles_no_trees() {
        let mut standing = Collection::default();
        standing.collect(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            trees_assembled(&standing),
            BTreeMap::from([("dunwich", 0), ("ferry", 1)])
        );
    }

    #[test]
    fn a_project_read_on_demand_is_named_when_the_watcher_leaves_it_to_this_run() {
        let trackers = AnsweredAround {
            inner: ferry_waiting_on_dunwich(),
            projects: ["dunwich".to_string()].into(),
        };

        let snap = Collection::default().collect(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(snap.unanswered_by_the_watcher, ["dunwich"]);
    }

    /// A project the run comes to read for itself has its trees assembled,
    /// though its tracker has not moved since it was read on demand.
    #[test]
    fn a_project_read_on_demand_and_then_for_itself_has_its_trees_assembled() {
        let trackers = ferry_waiting_on_dunwich();
        let mut standing = Collection::default();
        standing.collect(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let both = reading_ferry_where_dunwich(STATES_ITS_PREFIX)
            .scoped_to(&["dunwich".to_string(), "ferry".to_string()])
            .expect("both are configured");
        standing.collect(
            &both,
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_ne!(trees_assembled(&standing)["dunwich"], 0);
    }

    /// dunwich's bead holds a child waiting on kadath's, so reading dunwich
    /// for ferry's blocker is what says kadath is needed too. Reach runs from
    /// a bead to its children and its blockers, whichever project holds
    /// them, and never up to a parent or out to what a blocker blocks.
    #[test]
    fn a_chain_of_blockers_across_projects_is_followed_through_blockers_and_children_only() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
prefix = "dun"

[[projects]]
name = "ferry"
path = "{FERRY}"

[[projects]]
name = "kadath"
path = "/srv/work/kadath"
prefix = "kad"
"#
        ))
        .expect("the config parses")
        .scoped_to_the_project_holding(Path::new(FERRY));
        let trackers = Fakes::default()
            .with(
                "dunwich",
                Fake::holding(beads(
                    r#"[
                  {"id":"dun-1","title":"chart the fens","status":"open",
                   "priority":2,"issue_type":"epic"},
                  {"id":"dun-7","title":"lift the ground station","status":"in_progress",
                   "dependencies":[{"depends_on_id":"dun-1","type":"parent-child"}],
                   "priority":1,"issue_type":"epic"},
                  {"id":"dun-8","title":"raise the mast","status":"open",
                   "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"},
                                   {"depends_on_id":"kad-1","type":"blocks"}],
                   "priority":2,"issue_type":"task"},
                  {"id":"dun-3","title":"survey the moor","status":"in_progress",
                   "priority":1,"issue_type":"task"}
                ]"#,
                )),
            )
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH)))
            .with(
                "kadath",
                Fake::holding(beads(
                    r#"[
                  {"id":"kad-1","title":"survey the plateau","status":"open",
                   "priority":2,"issue_type":"epic"},
                  {"id":"kad-2","title":"stake the plateau","status":"open",
                   "dependencies":[{"depends_on_id":"kad-1","type":"parent-child"}],
                   "priority":2,"issue_type":"task"},
                  {"id":"kad-5","title":"build on the plateau","status":"open",
                   "dependencies":[{"depends_on_id":"kad-1","type":"blocks"}],
                   "priority":2,"issue_type":"task"},
                  {"id":"kad-9","title":"climb the peaks","status":"open",
                   "priority":2,"issue_type":"task"}
                ]"#,
                )),
            );

        let snap = collected_under(&cfg, &trackers);

        assert_eq!(node(tree_of(&snap, "ferry"), "kad-1").project, "kadath");
        assert_eq!(snap.projects, ["dunwich", "ferry", "kadath"]);
        assert_eq!(roots_drawn(&snap), ["fer-2"]);
        let drawn: BTreeSet<&str> = tree_of(&snap, "ferry")
            .beads
            .iter()
            .map(|node| node.id.as_str())
            .collect();
        assert_eq!(
            drawn,
            BTreeSet::from(["dun-7", "dun-8", "fer-2", "kad-1", "kad-2"])
        );
    }

    /// Every tree's root, shown or hidden.
    fn roots_drawn(snap: &Snapshot) -> Vec<&str> {
        snap.trees
            .iter()
            .map(|tree| tree.root.as_str())
            .chain(snap.hidden_trees.iter().map(|tree| tree.root.as_str()))
            .collect()
    }

    /// A seat in dunwich shows through a bead a drawn tree reaches, and one on
    /// a bead nothing reaches is no more reported than it would be had dunwich
    /// not been read. A seat in ferry on no bead is the control: it says the
    /// panes were listed and a loose one is reported.
    #[test]
    fn a_pane_in_a_project_read_for_a_blocker_shows_only_through_a_bead_the_reach_drew() {
        let trackers = Fakes::default()
            .with(
                "dunwich",
                Fake::holding(beads(
                    r#"[
                  {"id":"dun-7","title":"lift the ground station","status":"in_progress",
                   "priority":1,"issue_type":"epic"},
                  {"id":"dun-3","title":"survey the moor","status":"in_progress",
                   "priority":1,"issue_type":"task"}
                ]"#,
                )),
            )
            .with("ferry", Fake::holding(beads(WAITING_ON_DUNWICH)));
        let panes = Provider::holding(vec![
            named(pane("w:p1", DUNWICH, PaneStatus::Working), "dun-7"),
            named(pane("w:p2", DUNWICH, PaneStatus::Working), "dun-3"),
            pane("w:p3", FERRY, PaneStatus::Working),
        ]);

        let snap = Collection::default().collect(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &panes,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            node(tree_of(&snap, "ferry"), "dun-7")
                .agent
                .as_ref()
                .map(|agent| agent.pane.id.as_str()),
            Some("w:p1")
        );
        let loose: Vec<&str> = snap
            .unattributed
            .iter()
            .map(|loose| loose.pane.id.as_str())
            .collect();
        assert_eq!(loose, ["w:p3"]);
    }

    /// A seat in dunwich naming a bead nothing reaches is on dunwich's work,
    /// so ferry's bead of the same id, which uncoordinated prefixes allow, is
    /// no bead of the seat's.
    #[test]
    fn a_pane_in_a_project_read_for_a_blocker_is_not_joined_across_to_a_drawn_bead_of_its_id() {
        let trackers = Fakes::default()
            .with(
                "dunwich",
                Fake::holding(beads(
                    r#"[
                  {"id":"dun-7","title":"lift the ground station","status":"in_progress",
                   "priority":1,"issue_type":"epic"},
                  {"id":"fer-4","title":"dredge the channel","status":"open",
                   "priority":2,"issue_type":"task"}
                ]"#,
                )),
            )
            .with(
                "ferry",
                Fake::holding(beads(
                    r#"[
                  {"id":"fer-2","title":"moor the barge","status":"open",
                   "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}],
                   "priority":2,"issue_type":"task"},
                  {"id":"fer-4","title":"caulk the hull","status":"open",
                   "priority":2,"issue_type":"task"}
                ]"#,
                )),
            );
        let panes = Provider::holding(vec![named(
            pane("w:p2", DUNWICH, PaneStatus::Working),
            "fer-4",
        )]);

        let snap = Collection::default().collect(
            &reading_ferry_where_dunwich(STATES_ITS_PREFIX),
            &panes,
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(roots_drawn(&snap), ["fer-2", "fer-4"]);
        assert_eq!(node(tree_of(&snap, "ferry"), "dun-7").project, "dunwich");
        assert!(
            snap.trees
                .iter()
                .flat_map(|tree| &tree.beads)
                .all(|node| node.agent.is_none()),
            "the seat is joined to a bead it is not on"
        );
        assert_eq!(snap.conflicts, []);
        assert!(snap.unattributed.is_empty());
    }

    #[test]
    fn blockers_in_two_unread_projects_are_each_read_on_demand() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
prefix = "dun"

[[projects]]
name = "ferry"
path = "{FERRY}"

[[projects]]
name = "kadath"
path = "/srv/work/kadath"
prefix = "kad"
"#
        ))
        .expect("the config parses")
        .scoped_to_the_project_holding(Path::new(FERRY));
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with(
                "ferry",
                Fake::holding(beads(
                    r#"[
                  {"id":"fer-2","title":"moor the barge","status":"open","priority":2,
                   "issue_type":"task","dependencies":[
                     {"depends_on_id":"dun-7","type":"blocks"},
                     {"depends_on_id":"kad-1","type":"blocks"}]}
                ]"#,
                )),
            )
            .with(
                "kadath",
                Fake::holding(beads(
                    r#"[
                  {"id":"kad-1","title":"survey the plateau","status":"open",
                   "priority":2,"issue_type":"task"}
                ]"#,
                )),
            );

        let snap = collected_under(&cfg, &trackers);

        let ferry = tree_of(&snap, "ferry");
        assert_eq!(node(ferry, "dun-7").project, "dunwich");
        assert_eq!(node(ferry, "kad-1").project, "kadath");
    }

    #[test]
    fn a_project_nothing_drawn_needs_is_still_not_read() {
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", colliding_tracker());

        let snap = collected_under(&reading_ferry_where_dunwich(STATES_ITS_PREFIX), &trackers);

        assert_eq!(asked_of(&trackers, "dunwich"), 0);
        assert_eq!(snap.projects, ["ferry"]);
    }

    #[test]
    fn a_project_read_on_demand_is_read_again_when_a_refresh_names_it() {
        let cfg = reading_ferry_where_dunwich(STATES_ITS_PREFIX);
        let trackers = ferry_waiting_on_dunwich();
        let mut standing = Collection::default();
        let later = now() + chrono::Duration::seconds(30);
        standing.collect(
            &cfg,
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let asked_before = asked_of(&trackers, "dunwich");

        let after = standing.collect(
            &cfg,
            &no_panes(),
            &trackers,
            &dunwich_alone(),
            Filter::All,
            later,
        );

        assert!(asked_of(&trackers, "dunwich") > asked_before);
        assert_eq!(after.read_at["dunwich"], later);
    }

    /// Watched from then on, as a project the run was started reading is,
    /// rather than dropped the moment its beads stop being needed.
    #[test]
    fn a_project_read_on_demand_goes_on_being_read_once_nothing_needs_it() {
        let cfg = reading_ferry_where_dunwich(STATES_ITS_PREFIX);
        let mut standing = Collection::default();
        standing.collect(
            &cfg,
            &no_panes(),
            &ferry_waiting_on_dunwich(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        let no_longer_waiting = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", colliding_tracker());

        let after = standing.collect(
            &cfg,
            &no_panes(),
            &no_longer_waiting,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert!(asked_of(&no_longer_waiting, "dunwich") > 0);
        assert_eq!(after.projects, ["dunwich", "ferry"]);
    }

    #[test]
    fn a_blocker_in_a_project_stating_no_prefix_is_reported_as_it_was() {
        let trackers = ferry_waiting_on_dunwich();

        let snap = collected_under(&reading_ferry_where_dunwich(STATES_NO_PREFIX), &trackers);

        assert_eq!(asked_of(&trackers, "dunwich"), 0);
        assert_eq!(
            unreachable_from_ferry(&snap),
            vec![(
                "dun-7",
                &Unreachable::NotRead {
                    projects: vec!["dunwich".to_string()]
                }
            )]
        );
    }

    #[test]
    fn a_blocker_no_configured_project_states_the_prefix_of_is_reported_as_it_was() {
        let trackers = Fakes::default().with("dunwich", dunwich_tracker()).with(
            "ferry",
            Fake::holding(beads(&WAITING_ON_DUNWICH.replace("dun-7", "kad-1"))),
        );

        let snap = collected_under(&reading_ferry_where_dunwich(STATES_ITS_PREFIX), &trackers);

        assert_eq!(asked_of(&trackers, "dunwich"), 0);
        assert_eq!(
            unreachable_from_ferry(&snap),
            vec![("kad-1", &Unreachable::Unconfigured)]
        );
    }

    /// `--project` is the reader saying which projects to read, so a
    /// blocker outside it is reported rather than read.
    #[test]
    fn a_blocker_outside_the_projects_the_reader_named_is_reported_rather_than_read() {
        let cfg = reading_ferry_where_dunwich(STATES_ITS_PREFIX)
            .scoped_to(&["ferry".to_string()])
            .expect("ferry is configured");
        let trackers = ferry_waiting_on_dunwich();

        let snap = collected_under(&cfg, &trackers);

        assert_eq!(asked_of(&trackers, "dunwich"), 0);
        assert_eq!(
            unreachable_from_ferry(&snap),
            vec![(
                "dun-7",
                &Unreachable::HeldByUnread {
                    project: "dunwich".to_string()
                }
            )]
        );
    }

    // ---- what a watcher is told ----------------------------------------

    /// The one bead of a project's answer to a watcher named `id`.
    fn held<'a>(answers: &'a [Answer], project: &str, id: &str) -> &'a watcher::Held {
        let answer = answers
            .iter()
            .find(|answer| answer.project == project)
            .unwrap_or_else(|| panic!("{project} is answered for"));
        match &answer.said {
            watcher::Said::Read { beads, .. } => beads
                .get(id)
                .unwrap_or_else(|| panic!("{id} is among {project}'s beads")),
            said => panic!("{project} was read, and the answer says {said:?}"),
        }
    }

    /// Both projects read, ferry's bead waiting on dunwich's epic, which bd
    /// cannot see and so calls the bead ready.
    fn both_read_with_ferry_waiting() -> (Collection, Snapshot) {
        let trackers = Fakes::default().with("dunwich", dunwich_tracker()).with(
            "ferry",
            Fake::holding(beads(WAITING_ON_DUNWICH)).ready(["fer-2"]),
        );
        let mut collection = Collection::default();
        let snapshot = collection.collect(
            &two_projects(),
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        (collection, snapshot)
    }

    #[test]
    fn a_watcher_is_told_each_beads_readiness_as_the_listing_gives_it() {
        let (mut collection, _) = both_read_with_ferry_waiting();

        let answers = collection.answers(&two_projects());

        let waiting = held(&answers, "ferry", "fer-2");
        assert_eq!(
            (waiting.ready, waiting.blocked_by.as_slice()),
            (false, ["dun-7".to_string()].as_slice()),
            "a blocker in another project holds the bead back"
        );
        assert!(held(&answers, "dunwich", "dun-7.2").ready);
        assert_eq!(held(&answers, "dunwich", "dun-7.1").blocked_by, ["dun-9"]);
    }

    /// The watcher works a bead's readiness out from its edges and a tree from
    /// what hangs beneath it, and a view reads through whichever is there.
    #[test]
    fn a_watcher_is_told_the_readiness_the_trees_give_every_bead() {
        const WAITING: &str = r#"[
          {"id":"fer-2","title":"one held","status":"open","priority":2,
           "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}]},
          {"id":"fer-3","title":"several, one finished","status":"open","priority":2,
           "dependencies":[{"depends_on_id":"dun-7.2","type":"blocks"},
                           {"depends_on_id":"dun-7.1","type":"blocks"},
                           {"depends_on_id":"dunwich:dun-7","type":"blocks"},
                           {"depends_on_id":"fer-2","type":"blocks"}]},
          {"id":"fer-4","title":"held by nobody","status":"open","priority":2,
           "dependencies":[{"depends_on_id":"dun-404","type":"blocks"},
                           {"depends_on_id":"dunwich:dun-405","type":"blocks"},
                           {"depends_on_id":"elsewhere:els-1","type":"blocks"}]},
          {"id":"fer-5","title":"finished","status":"closed","priority":2,
           "dependencies":[{"depends_on_id":"dun-7","type":"blocks"}]},
          {"id":"fer-6","title":"named by its own project","status":"open","priority":2,
           "dependencies":[{"depends_on_id":"ferry:fer-2","type":"blocks"}]},
          {"id":"fer-7","title":"related, not blocked","status":"open","priority":2,
           "dependencies":[{"depends_on_id":"dun-7","type":"related"}]}
        ]"#;
        let ferry = || {
            Fake::holding(beads(WAITING))
                .ready(["fer-2", "fer-4", "fer-7"])
                .blocked("fer-3", &["fer-2"])
                .blocked("fer-6", &["fer-2"])
        };
        for (trackers, dunwich_answers) in [
            (
                Fakes::default()
                    .with("dunwich", dunwich_tracker())
                    .with("ferry", ferry()),
                true,
            ),
            (dunwich_refusing().with("ferry", ferry()), false),
        ] {
            let mut collection = Collection::default();
            let snapshot = collection.collect(
                &two_projects(),
                &no_panes(),
                &trackers,
                &Wanted::Everything,
                Filter::All,
                now(),
            );

            let answers = collection.answers(&two_projects());

            let nodes: Vec<&snapshot::Node> = snapshot
                .collected
                .iter()
                .flat_map(|tree| &tree.beads)
                .collect();
            assert!(nodes.iter().any(|node| node.id == "fer-3"));
            assert_eq!(
                nodes.iter().any(|node| node.project == "dunwich"),
                dunwich_answers
            );
            for node in nodes {
                let told = held(&answers, &node.project, &node.id);
                assert_eq!(
                    (told.ready, &told.blocked_by),
                    (node.ready, &node.blocked_by),
                    "{} with dunwich answering: {dunwich_answers}",
                    node.id
                );
            }
        }
    }

    #[test]
    fn a_watcher_is_told_each_beads_readiness_as_bd_gives_it_too() {
        let (mut collection, _) = both_read_with_ferry_waiting();

        let answers = collection.answers(&two_projects());

        let waiting = &held(&answers, "ferry", "fer-2").bd;
        assert_eq!(
            (waiting.ready, waiting.blocked_by.len()),
            (true, 0),
            "bd cannot see a blocker in another project"
        );
        assert_eq!(
            held(&answers, "dunwich", "dun-7.1").bd.blocked_by,
            ["dun-9"]
        );
    }

    /// A bead no tree reaches is still a bead the tracker holds.
    #[test]
    fn a_watcher_is_told_every_bead_whether_a_tree_reaches_it_or_not() {
        let trackers = dunwich_with(dunwich_holding(
            r#"[{"id":"dun-1","title":"retire the old mast","status":"closed",
                 "priority":3,"issue_type":"task"}]"#,
        ));
        let mut collection = Collection::default();
        collection.collect(
            &one_project(),
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let answers = collection.answers(&one_project());

        let finished = held(&answers, "dunwich", "dun-1");
        assert_eq!((finished.ready, finished.blocked_by.len()), (false, 0));
    }

    #[test]
    fn a_watcher_is_told_a_tracker_could_not_be_read_and_when_one_was() {
        let mut collection = Collection::default();
        collection.collect(
            &two_projects(),
            &no_panes(),
            &dunwich_refusing(),
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let answers = collection.answers(&two_projects());

        let said: Vec<(&str, bool)> = answers
            .iter()
            .map(|answer| {
                let read = matches!(answer.said, watcher::Said::Read { at, .. } if at == now());
                (answer.project.as_str(), read)
            })
            .collect();
        assert_eq!(said, [("dunwich", false), ("ferry", true)]);
        assert!(matches!(
            answers[0].said,
            watcher::Said::Unreachable {
                failure: TrackerFailure::Auth { command: None },
                ..
            }
        ));
    }

    // ---- what a watcher is told after the first collection --------------

    /// Ferry's tracker holding its bead waiting on dunwich's epic, which bd
    /// cannot see and so calls the bead ready.
    fn ferry_waiting() -> Fake {
        Fake::holding(beads(WAITING_ON_DUNWICH)).ready(["fer-2"])
    }

    /// Both projects read once, as a watcher starts.
    fn watching_ferry_wait() -> Collection {
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", ferry_waiting());
        let mut collection = Collection::default();
        watched(&mut collection, &trackers, &Wanted::Everything);
        collection
    }

    /// Everything one collection told a watcher, in the order it told it,
    /// and what it handed back once it was done.
    struct Told {
        watched: Watched,
        answers: Vec<Answer>,
    }

    fn told_by(
        collection: &mut Collection,
        cfg: &Config,
        trackers: &dyn Trackers,
        wanted: &Wanted,
        now: DateTime<Utc>,
    ) -> Told {
        let mut answers = Vec::new();
        let watched = collection.watched(cfg, trackers, wanted, now, &mut |answer| {
            answers.push(answer);
        });
        Told { watched, answers }
    }

    fn watched(collection: &mut Collection, trackers: &Fakes, wanted: &Wanted) -> Told {
        told_by(collection, &two_projects(), trackers, wanted, now())
    }

    /// What each project was last told, in project order: read, vouched
    /// for, found unmoved or unreachable. The last is what a watcher holds.
    /// The order the trackers returned in decides whether a project waiting
    /// on another is told once or twice, and is not something these tests
    /// decide.
    fn said_of(told: &Told) -> Vec<(&str, &'static str)> {
        let last: BTreeMap<&str, &'static str> = told
            .answers
            .iter()
            .map(|answer| {
                let said = match answer.said {
                    watcher::Said::Read { .. } => "read",
                    watcher::Said::Vouched { .. } => "vouched",
                    watcher::Said::Unmoved { .. } => "unmoved",
                    watcher::Said::Unreachable { .. } => "unreachable",
                    watcher::Said::Lapsed => "lapsed",
                };
                (answer.project.as_str(), said)
            })
            .collect();
        last.into_iter().collect()
    }

    #[test]
    fn a_watcher_starts_with_every_project_read() {
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", ferry_waiting());

        let first = watched(&mut Collection::default(), &trackers, &Wanted::Everything);

        assert_eq!(said_of(&first), [("dunwich", "read"), ("ferry", "read")]);
        assert_eq!(first.watched.projects, ["dunwich", "ferry"]);
    }

    /// A bd that answers every tracker with nothing, and keeps each call
    /// running until one more is running than bd's CLI allows at once or a
    /// moment has passed. A watcher that would break the bound breaks it here
    /// every time rather than when its threads happen to overlap.
    #[derive(Default)]
    struct CrowdedServer {
        running: Mutex<usize>,
        most_running: Mutex<usize>,
        changed: Condvar,
    }

    impl CrowdedServer {
        const A_MOMENT: Duration = Duration::from_millis(20);

        fn most_running(&self) -> usize {
            *self.most_running.lock().unwrap()
        }
    }

    impl Runner for CrowdedServer {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            _cwd: Option<&Path>,
            _env: &Env,
        ) -> Result<String, RunFailure> {
            assert_eq!(program, "bd", "asked to run {program} {args:?}");
            let mut running = self.running.lock().unwrap();
            *running += 1;
            let mut most = self.most_running.lock().unwrap();
            *most = (*most).max(*running);
            drop(most);
            self.changed.notify_all();
            let (mut running, _) = self
                .changed
                .wait_timeout_while(running, Self::A_MOMENT, |running| {
                    *running <= bd::MOST_AT_ONCE
                })
                .unwrap();
            *running -= 1;
            Ok("[]".to_string())
        }
    }

    /// Three times as many projects as bd's CLI runs bd for at once.
    fn more_projects_than_run_at_once() -> Config {
        let projects: String = (0..3 * bd::MOST_AT_ONCE)
            .map(|n| format!("[[projects]]\nname = \"p{n:02}\"\npath = \"/srv/work/p{n:02}\"\n"))
            .collect();
        Config::from_toml(&projects).expect("the config parses")
    }

    #[test]
    fn a_watcher_of_many_projects_starts_within_the_bound_and_reads_every_project() {
        let cfg = more_projects_than_run_at_once();
        let server = CrowdedServer::default();

        let first = told_by(
            &mut Collection::default(),
            &cfg,
            &bd::Cli::new(&server),
            &Wanted::Everything,
            now(),
        );

        assert!(
            server.most_running() <= bd::MOST_AT_ONCE,
            "{} bd ran at once",
            server.most_running()
        );
        assert_eq!(first.watched.failed_projects, []);
        let read: Vec<_> = cfg.read().map(|p| (p.name.as_str(), "read")).collect();
        assert_eq!(said_of(&first), read);
    }

    /// A tracker slow to answer holds back no other. Ferry's read is let go
    /// only once the watcher has been told of dunwich, so a collection that
    /// waited for every read before telling the watcher anything would leave
    /// ferry held until the clock let it go.
    #[test]
    fn a_watcher_is_told_of_each_project_as_its_own_read_returns() {
        let trackers = HeldBack::holding(
            Fakes::default()
                .with("dunwich", dunwich_tracker())
                .with("ferry", ferry_waiting()),
            "ferry",
        );
        let mut told = Vec::new();

        Collection::default().watched(
            &two_projects(),
            &trackers,
            &Wanted::Everything,
            now(),
            &mut |answer| {
                if answer.project == "dunwich" {
                    trackers.let_go();
                }
                told.push(answer.project);
            },
        );

        assert!(
            !trackers.waited_alone(),
            "the watcher was told of dunwich only once ferry's read had returned"
        );
        assert_eq!(told, ["dunwich", "ferry"]);
    }

    /// Ferry's bead waits on dunwich's epic, and bd, which cannot see the
    /// epic, calls it ready. Until dunwich's tracker answers, nothing read
    /// says the epic is finished, so the watcher is told the bead is not
    /// ready. Once dunwich answers with the epic closed, it is told the bead
    /// is ready.
    #[test]
    fn a_bead_whose_blocker_is_in_a_project_not_yet_answered_is_never_told_as_ready() {
        let closed = DUNWICH_TREE.replacen(r#""status":"in_progress""#, r#""status":"closed""#, 1);
        let trackers = HeldBack::holding(
            Fakes::default()
                .with("dunwich", dunwich_holding(&closed))
                .with("ferry", ferry_waiting()),
            "dunwich",
        );
        let mut fer_2_ready = Vec::new();

        Collection::default().watched(
            &two_projects(),
            &trackers,
            &Wanted::Everything,
            now(),
            &mut |answer| {
                if answer.project == "ferry" {
                    fer_2_ready.push(held(std::slice::from_ref(&answer), "ferry", "fer-2").ready);
                    trackers.let_go();
                }
            },
        );

        assert!(
            !trackers.waited_alone(),
            "the watcher was told of ferry only once dunwich's read had returned"
        );
        assert_eq!(fer_2_ready, [false, true]);
    }

    /// The probe found nothing, so there is nothing to draw and nothing new
    /// to say of any bead: the project read is vouched for, and no other is
    /// spoken of.
    #[test]
    fn a_watcher_is_told_only_that_a_project_nothing_moved_in_is_current() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", ferry_waiting());
        let nested = crate::model::tree::nestings_on_this_thread();

        let again = watched(&mut collection, &trackers, &dunwich_alone());

        assert_eq!(said_of(&again), [("dunwich", "unmoved")]);
        assert_eq!(
            crate::model::tree::nestings_on_this_thread() - nested,
            0,
            "nothing moved, so nothing was drawn"
        );
        assert_eq!(again.watched.projects, ["dunwich", "ferry"]);
    }

    /// Dunwich moved without changing anything ferry's bead waits on, so
    /// ferry has nothing new to say.
    #[test]
    fn a_watcher_is_told_of_a_project_that_moved_and_not_of_one_it_left_alone() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker().moved())
            .with("ferry", ferry_waiting());

        let again = watched(&mut collection, &trackers, &dunwich_alone());

        assert_eq!(said_of(&again), [("dunwich", "read")]);
    }

    /// Closing dunwich's epic frees ferry's bead, which ferry's own tracker
    /// cannot see, so ferry is answered again though it was not read.
    #[test]
    fn a_watcher_is_told_of_a_bead_a_read_of_another_project_freed() {
        let mut collection = watching_ferry_wait();
        let closed = DUNWICH_TREE.replacen(r#""status":"in_progress""#, r#""status":"closed""#, 1);
        let trackers = Fakes::default()
            .with("dunwich", dunwich_holding(&closed).moved())
            .with("ferry", ferry_waiting());

        let again = watched(&mut collection, &trackers, &dunwich_alone());

        assert_eq!(said_of(&again), [("dunwich", "read"), ("ferry", "read")]);
        let freed = held(&again.answers, "ferry", "fer-2");
        assert_eq!((freed.ready, freed.blocked_by.len()), (true, 0));
    }

    /// A bead of ferry's own that carries dunwich's prefix.
    const DUNWICHS_CRANE: &str = r#"[
      {"id":"dun-1","title":"borrow dunwich's crane","status":"open",
       "priority":3,"issue_type":"task"}
    ]"#;

    /// A bead with no edge to another project's bead.
    const SPARE_MAST: &str = r#"[
      {"id":"dun-20","title":"order a spare mast","status":"open",
       "priority":3,"issue_type":"task"}
    ]"#;

    /// Dunwich gained a bead that no edge ties to ferry, so the watcher is
    /// told of dunwich alone, and no tree is drawn to say so.
    #[test]
    fn a_read_that_moved_no_bead_tied_to_another_project_is_told_without_drawing_a_tree() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker().also(beads(SPARE_MAST)).moved())
            .with("ferry", ferry_waiting());
        let nested = crate::model::tree::nestings_on_this_thread();

        let told = watched(&mut collection, &trackers, &dunwich_alone());

        assert_eq!(crate::model::tree::nestings_on_this_thread() - nested, 0);
        assert_eq!(said_of(&told), [("dunwich", "read")]);
        let spare = held(&told.answers, "dunwich", "dun-20");
        assert_eq!((spare.ready, spare.blocked_by.len()), (false, 0));
        let waiting = held(&told.answers, "dunwich", "dun-7.1");
        assert_eq!(
            waiting.blocked_by,
            ["dun-9"],
            "bd's word on the rest stands"
        );
    }

    /// Closing dunwich's epic frees ferry's bead, so ferry is told of it
    /// together with dunwich, and never as waiting on an epic dunwich says is
    /// closed.
    #[test]
    fn a_read_that_moved_a_bead_another_project_waits_on_is_told_with_that_project() {
        let mut collection = watching_ferry_wait();
        let closed = DUNWICH_TREE.replacen(r#""status":"in_progress""#, r#""status":"closed""#, 1);
        let trackers = Fakes::default()
            .with("dunwich", dunwich_holding(&closed).moved())
            .with("ferry", ferry_waiting());
        let nested = crate::model::tree::nestings_on_this_thread();

        let told = watched(&mut collection, &trackers, &dunwich_alone());

        assert_eq!(crate::model::tree::nestings_on_this_thread() - nested, 0);
        let projects: Vec<&str> = told
            .answers
            .iter()
            .map(|answer| answer.project.as_str())
            .collect();
        assert_eq!(projects, ["dunwich", "ferry"]);
        assert!(held(&told.answers, "ferry", "fer-2").ready);
    }

    /// Dunwich cannot be reached, so whether the epic ferry's bead waits on
    /// may block it turns on which prefixes the answers carry. Ferry losing
    /// its one bead of dunwich's prefix moves that without moving any edge.
    #[test]
    fn a_read_while_a_project_is_unanswered_is_told_what_its_silence_means() {
        let refused = || {
            dunwich_tracker()
                .failing(Asked::Fingerprint, failing(FailureKind::Auth))
                .failing(Asked::All, failing(FailureKind::Auth))
        };
        let mut collection = Collection::default();
        let before = watched(
            &mut collection,
            &Fakes::default()
                .with("dunwich", refused())
                .with("ferry", ferry_waiting().also(beads(DUNWICHS_CRANE))),
            &Wanted::Everything,
        );
        let trackers = Fakes::default()
            .with("dunwich", refused())
            .with("ferry", ferry_waiting().moved());

        let after = watched(&mut collection, &trackers, &ferry());

        assert!(last_held(&before.answers, "ferry", "fer-2").ready);
        assert!(!held(&after.answers, "ferry", "fer-2").ready);
    }

    /// Dunwich is outside the projects the reader named, so it is never
    /// read, and whether the epic ferry's bead waits on may block it turns on
    /// which prefixes the answers carry. Ferry losing its one bead of
    /// dunwich's prefix moves that without moving any edge.
    #[test]
    fn a_read_while_a_project_outside_the_scope_is_unread_is_told_what_that_means() {
        let cfg = reading_ferry_where_dunwich(STATES_ITS_PREFIX)
            .scoped_to(&["ferry".to_string()])
            .expect("ferry is configured");
        let mut collection = Collection::default();
        let before = told_by(
            &mut collection,
            &cfg,
            &Fakes::default().with("ferry", ferry_waiting().also(beads(DUNWICHS_CRANE))),
            &Wanted::Everything,
            now(),
        );
        let trackers = Fakes::default().with("ferry", ferry_waiting().moved());

        let after = told_by(&mut collection, &cfg, &trackers, &ferry(), now());

        assert!(held(&before.answers, "ferry", "fer-2").ready);
        assert!(!held(&after.answers, "ferry", "fer-2").ready);
    }

    /// Whoever was told of a bead holds it until it changes, so a tracker read
    /// in full again, and one read again after it could not be reached, hands
    /// back the same bead and not a second copy of it.
    #[test]
    fn a_bead_that_has_not_changed_is_the_same_one_however_its_tracker_is_read_again() {
        let retitled = DUNWICH_TREE.replacen("lift the", "raise the", 1);
        let with_ferry = |dunwich: Fake| {
            Fakes::default()
                .with("dunwich", dunwich)
                .with("ferry", ferry_waiting())
        };
        let mut collection = Collection::default();
        let first = watched(
            &mut collection,
            &with_ferry(dunwich_tracker()),
            &Wanted::Everything,
        );
        watched(
            &mut collection,
            &with_ferry(
                dunwich_tracker()
                    .failing(Asked::Fingerprint, failing(FailureKind::Auth))
                    .failing(Asked::All, failing(FailureKind::Auth)),
            ),
            &dunwich_alone(),
        );

        let again = watched(
            &mut collection,
            &with_ferry(dunwich_holding(&retitled).moved()),
            &dunwich_alone(),
        );

        let is_the_same = |id: &str| {
            Arc::ptr_eq(
                &held(&first.answers, "dunwich", id).bead,
                &held(&again.answers, "dunwich", id).bead,
            )
        };
        assert!(is_the_same("dun-7.1"));
        assert!(is_the_same("dun-7.2"));
        assert!(!is_the_same("dun-7"));
    }

    /// Ferry gained a bead nothing ties to dunwich, and its bead waiting on
    /// dunwich's epic is still told it waits, as the trees last said.
    #[test]
    fn a_read_that_moved_no_bead_tied_across_keeps_what_the_trees_said_of_the_rest() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default().with("dunwich", dunwich_tracker()).with(
            "ferry",
            Fake::holding(beads(WAITING_ON_DUNWICH_AND_NOT))
                .ready(["fer-2", "fer-3"])
                .moved(),
        );

        let again = watched(&mut collection, &trackers, &ferry());

        let waiting = held(&again.answers, "ferry", "fer-2");
        assert_eq!(
            (waiting.ready, waiting.blocked_by.as_slice()),
            (false, ["dun-7".to_string()].as_slice())
        );
        assert!(held(&again.answers, "ferry", "fer-3").ready);
    }

    /// What the watcher was last told of bead `id` of `project`.
    fn last_held<'a>(answers: &'a [Answer], project: &str, id: &str) -> &'a watcher::Held {
        let last = answers
            .iter()
            .rev()
            .find(|answer| answer.project == project)
            .unwrap_or_else(|| panic!("{project} is answered for"));
        held(std::slice::from_ref(last), project, id)
    }

    /// Dunwich cannot be reached, so the epic ferry's bead waits on is read
    /// as one an unread project may hold, until ferry holds a bead of
    /// dunwich's prefix itself. Nothing tied across moved, but what the trees
    /// say of ferry's bead did, and the watcher is told what they now say.
    #[test]
    fn a_read_that_moved_only_what_a_tree_infers_is_told_what_the_trees_now_say() {
        let refused = || {
            dunwich_tracker()
                .failing(Asked::Fingerprint, failing(FailureKind::Auth))
                .failing(Asked::All, failing(FailureKind::Auth))
        };
        let gained = || {
            Fakes::default()
                .with("dunwich", refused())
                .with("ferry", ferry_waiting().also(beads(DUNWICHS_CRANE)).moved())
        };
        let mut collection = Collection::default();
        watched(
            &mut collection,
            &Fakes::default()
                .with("dunwich", refused())
                .with("ferry", ferry_waiting()),
            &Wanted::Everything,
        );

        let again = watched(&mut collection, &gained(), &ferry());
        let fresh = watched(&mut Collection::default(), &gained(), &Wanted::Everything);

        let told = last_held(&again.answers, "ferry", "fer-2");
        let drawn = last_held(&fresh.answers, "ferry", "fer-2");
        assert_eq!(
            (told.ready, &told.blocked_by),
            (drawn.ready, &drawn.blocked_by)
        );
    }

    /// A bead in dunwich waiting on ferry's bead, which dunwich's bd cannot
    /// see and so calls ready.
    const WAITING_ON_FERRY: &str = r#"[
      {"id":"dun-21","title":"rig the barge's winch","status":"open",
       "dependencies":[{"depends_on_id":"fer-2","type":"blocks"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    #[test]
    fn a_read_that_gained_a_bead_waiting_on_another_project_is_told_it_waits() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default()
            .with(
                "dunwich",
                dunwich_holding(DUNWICH_TREE)
                    .also(beads(WAITING_ON_FERRY))
                    .ready(["dun-7.2", "dun-21"])
                    .moved(),
            )
            .with("ferry", ferry_waiting());

        let again = watched(&mut collection, &trackers, &dunwich_alone());

        let waiting = held(&again.answers, "dunwich", "dun-21");
        assert_eq!(
            (waiting.ready, waiting.blocked_by.as_slice()),
            (false, ["fer-2".to_string()].as_slice())
        );
    }

    /// Ferry's bead waits on dunwich's epic, so the epic going changes what
    /// ferry's bead waits on, though ferry was not read.
    #[test]
    fn a_read_that_lost_a_bead_another_project_waits_on_tells_that_project() {
        let mut collection = watching_ferry_wait();
        let without_the_epic: Vec<Bead> = beads(DUNWICH_TREE)
            .into_iter()
            .filter(|bead| bead.id != "dun-7")
            .collect();
        let trackers = Fakes::default()
            .with(
                "dunwich",
                Fake::holding(without_the_epic)
                    .ready(["dun-7.2"])
                    .blocked("dun-7.1", &["dun-9"])
                    .moved(),
            )
            .with("ferry", ferry_waiting());

        let again = watched(&mut collection, &trackers, &dunwich_alone());

        assert_eq!(said_of(&again), [("dunwich", "read"), ("ferry", "read")]);
    }

    /// dun-21 waits on ferry's bead and on dun-22 in its own project. bd
    /// sees only dun-22, so closing dun-22 moves what bd says of dun-21, and
    /// what the watcher is told of it has to move with it.
    #[test]
    fn a_read_that_moved_bds_word_on_a_bead_waiting_on_another_project_is_told_it() {
        fn winch(dun_22: &str) -> Vec<Bead> {
            beads(&format!(
                r#"[
                  {{"id":"dun-21","title":"rig the barge's winch","status":"open",
                   "dependencies":[{{"depends_on_id":"fer-2","type":"blocks"}},
                                   {{"depends_on_id":"dun-22","type":"blocks"}}],
                   "priority":2,"issue_type":"task"}},
                  {{"id":"dun-22","title":"buy the winch","status":"{dun_22}",
                   "priority":2,"issue_type":"task"}}
                ]"#
            ))
        }
        let with_ferry = |dunwich: Fake| {
            Fakes::default()
                .with("dunwich", dunwich)
                .with("ferry", ferry_waiting())
        };
        let mut collection = Collection::default();
        watched(
            &mut collection,
            &with_ferry(
                dunwich_holding(DUNWICH_TREE)
                    .also(winch("open"))
                    .ready(["dun-7.2", "dun-22"])
                    .blocked("dun-21", &["dun-22"]),
            ),
            &Wanted::Everything,
        );

        let again = watched(
            &mut collection,
            &with_ferry(
                dunwich_holding(DUNWICH_TREE)
                    .also(winch("closed"))
                    .ready(["dun-7.2", "dun-21"])
                    .moved(),
            ),
            &dunwich_alone(),
        );

        let waiting = held(&again.answers, "dunwich", "dun-21");
        assert_eq!(
            (waiting.ready, waiting.blocked_by.as_slice()),
            (false, ["fer-2".to_string()].as_slice())
        );
    }

    /// A project the collection was not asked to read, and whose beads it
    /// left as they were, is not spoken of.
    #[test]
    fn a_watcher_is_not_told_of_a_project_the_collection_did_not_read() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", ferry_waiting().moved());

        let again = watched(&mut collection, &trackers, &ferry());

        assert_eq!(said_of(&again), [("ferry", "read")]);
    }

    /// A tracker the watcher has been told it cannot reach is not said to be
    /// unreachable again by a collection that never asked it.
    #[test]
    fn a_watcher_is_not_told_again_of_a_tracker_the_collection_did_not_ask() {
        let unreachable = |dunwich| {
            Fakes::default().with("dunwich", dunwich).with(
                "ferry",
                ferry_waiting().failing(Asked::All, failing(FailureKind::Auth)),
            )
        };
        let mut collection = Collection::default();
        let first = watched(
            &mut collection,
            &unreachable(dunwich_tracker()),
            &Wanted::Everything,
        );

        let again = watched(
            &mut collection,
            &unreachable(dunwich_tracker().moved()),
            &dunwich_alone(),
        );

        assert_eq!(
            said_of(&first),
            [("dunwich", "read"), ("ferry", "unreachable")]
        );
        assert_eq!(said_of(&again), [("dunwich", "read")]);
    }

    /// The instant a project nothing moved in is current as of travels with
    /// it, so a consumer's freshness moves on.
    #[test]
    fn a_project_vouched_for_is_current_as_of_the_collection() {
        let mut collection = watching_ferry_wait();
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", ferry_waiting());
        let later = now() + TimeDelta::seconds(30);

        let again = told_by(
            &mut collection,
            &two_projects(),
            &trackers,
            &dunwich_alone(),
            later,
        );

        assert!(matches!(
            again.answers[0].said,
            watcher::Said::Unmoved { at } if at == later
        ));
    }

    // ---- bd's events journal ----------------------------------------------

    fn record(seq: u64, op: &str, id: &str) -> Value {
        serde_json::json!({ "seq": seq, "op": op, "issue_id": id })
    }

    /// Dunwich's tracker with a journal holding `records`, read in full on
    /// every refresh because it offers nothing to compare against.
    fn dunwich_journalling(records: Vec<Value>) -> Fakes {
        dunwich_with(
            dunwich_tracker()
                .without_a_fingerprint()
                .journalling(records),
        )
    }

    /// What one more collection of dunwich says of its journal.
    fn journal_after_reading(collection: &mut Collection, trackers: &Fakes) -> Option<Journal> {
        collection.collect(
            &one_project(),
            &no_panes(),
            trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        collection
            .answers(&one_project())
            .into_iter()
            .find(|answer| answer.project == "dunwich")
            .and_then(|answer| answer.journal)
    }

    /// A consumer is sent the records from when it watches, so the ones
    /// written before the first read are not news, and a journal of any
    /// length costs the first read one question.
    #[test]
    fn the_first_read_of_a_journal_finds_its_end_without_reading_its_records() {
        let trackers = dunwich_journalling(vec![
            record(1, "create", "dun-7"),
            record(2, "comment", "dun-7"),
        ]);
        let mut collection = Collection::default();

        let journal = journal_after_reading(&mut collection, &trackers);
        trackers
            .tracker("dunwich")
            .writes(record(3, "close", "dun-7"));
        let after = journal_after_reading(&mut collection, &trackers);

        let asked = trackers.tracker("dunwich").asked();
        assert_eq!(
            journal,
            Some(Journal::Read {
                records: Vec::new(),
                seq: 2
            })
        );
        assert_eq!(
            after,
            Some(Journal::Read {
                records: vec![record(3, "close", "dun-7")],
                seq: 3
            })
        );
        let journal_reads: Vec<&Asked> = asked
            .iter()
            .filter(|was| matches!(was, Asked::Events(_) | Asked::EventsHead))
            .collect();
        assert_eq!(journal_reads, [&Asked::EventsHead, &Asked::Events(2)]);
    }

    /// A journal whose end bd cannot give is never read in full instead,
    /// because the records read would be thrown away and a journal can be
    /// long enough to hold up every other project's answer.
    #[test]
    fn a_journal_whose_end_will_not_answer_is_said_to_and_its_end_asked_for_again() {
        let refusing = dunwich_with(
            dunwich_tracker()
                .without_a_fingerprint()
                .journalling(vec![record(1, "create", "dun-7")])
                .failing(Asked::EventsHead, RunFailure::parse("bd", "a torn line")),
        );
        let mut collection = Collection::default();

        let journal = journal_after_reading(&mut collection, &refusing);
        let answering = dunwich_journalling(vec![record(1, "create", "dun-7")]);
        let after = journal_after_reading(&mut collection, &answering);

        assert!(matches!(
            journal,
            Some(Journal::Unreadable(TrackerFailure::Parse(_)))
        ));
        assert_eq!(
            after,
            Some(Journal::Read {
                records: Vec::new(),
                seq: 1
            })
        );
        assert!(!refusing
            .tracker("dunwich")
            .asked()
            .iter()
            .any(|was| matches!(was, Asked::Events(_))));
        assert_eq!(
            answering
                .tracker("dunwich")
                .asked()
                .iter()
                .filter(|was| matches!(was, Asked::Events(_) | Asked::EventsHead))
                .collect::<Vec<_>>(),
            [&Asked::EventsHead]
        );
    }

    #[test]
    fn a_journal_is_read_from_where_the_last_read_ended_and_what_it_adds_is_passed_on() {
        let trackers = dunwich_journalling(vec![record(1, "create", "dun-7")]);
        let mut collection = Collection::default();
        journal_after_reading(&mut collection, &trackers);

        trackers
            .tracker("dunwich")
            .writes(record(2, "comment", "dun-7"));
        trackers
            .tracker("dunwich")
            .writes(record(3, "close", "dun-7.2"));
        let journal = journal_after_reading(&mut collection, &trackers);

        assert_eq!(
            journal,
            Some(Journal::Read {
                records: vec![record(2, "comment", "dun-7"), record(3, "close", "dun-7.2")],
                seq: 3
            })
        );
        assert!(trackers
            .tracker("dunwich")
            .asked()
            .contains(&Asked::Events(1)));
    }

    #[test]
    fn a_journal_read_that_finds_no_new_record_says_it_still_reaches_the_last_one() {
        let trackers = dunwich_journalling(vec![record(1, "create", "dun-7")]);
        let mut collection = Collection::default();
        journal_after_reading(&mut collection, &trackers);
        trackers
            .tracker("dunwich")
            .writes(record(2, "close", "dun-7"));
        journal_after_reading(&mut collection, &trackers);

        assert_eq!(
            journal_after_reading(&mut collection, &trackers),
            Some(Journal::Read {
                records: Vec::new(),
                seq: 2
            })
        );
    }

    /// So every record passed on has a bead read at least as new as it.
    #[test]
    fn a_journal_is_read_before_the_beads_are() {
        let trackers = dunwich_journalling(Vec::new());
        let mut collection = Collection::default();

        journal_after_reading(&mut collection, &trackers);
        journal_after_reading(&mut collection, &trackers);

        let asked = trackers.tracker("dunwich").asked();
        let at = |question: Asked, from: usize| {
            from + asked[from..]
                .iter()
                .position(|was| *was == question)
                .unwrap_or_else(|| panic!("{question:?} is asked: {asked:?}"))
        };
        let first_all = at(Asked::All, 0);
        assert!(at(Asked::EventsHead, 0) < first_all, "{asked:?}");
        let second_journal = at(Asked::Events(0), first_all);
        assert!(second_journal < at(Asked::All, first_all + 1), "{asked:?}");
    }

    #[test]
    fn records_are_passed_on_once() {
        let trackers = dunwich_journalling(Vec::new());
        let mut collection = Collection::default();
        journal_after_reading(&mut collection, &trackers);
        trackers
            .tracker("dunwich")
            .writes(record(1, "comment", "dun-7"));
        collection.collect(
            &one_project(),
            &no_panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        let first = collection.answers(&one_project());
        let again = collection.answers(&one_project());

        assert!(
            matches!(&first[0].journal, Some(Journal::Read { records, .. }) if records.len() == 1)
        );
        assert_eq!(again[0].journal, None);
    }

    /// The records are read again from where the last good read ended, so a
    /// journal that comes back loses nothing.
    #[test]
    fn a_journal_that_will_not_answer_is_said_to_and_read_again_from_where_it_was() {
        let trackers = dunwich_journalling(vec![record(1, "create", "dun-7")]);
        let mut collection = Collection::default();
        journal_after_reading(&mut collection, &trackers);
        let refusing = dunwich_with(
            dunwich_tracker()
                .without_a_fingerprint()
                .failing(Asked::Events(0), RunFailure::parse("bd", "a torn line")),
        );

        let journal = journal_after_reading(&mut collection, &refusing);
        let answering = dunwich_journalling(vec![
            record(1, "create", "dun-7"),
            record(2, "close", "dun-7"),
        ]);
        let after = journal_after_reading(&mut collection, &answering);

        assert!(matches!(
            journal,
            Some(Journal::Unreadable(TrackerFailure::Parse(_)))
        ));
        assert_eq!(
            after,
            Some(Journal::Read {
                records: vec![record(2, "close", "dun-7")],
                seq: 2
            })
        );
    }

    /// bd's head is the last `seq` it handed out, which pruning leaves where
    /// it was.
    #[test]
    fn a_journal_pruned_before_its_first_read_is_read_from_where_bd_says_it_ends() {
        let trackers = dunwich_journalling(vec![
            record(1, "create", "dun-7"),
            record(2, "comment", "dun-7"),
            record(3, "update", "dun-7"),
        ]);
        trackers.tracker("dunwich").prunes(1);
        let mut collection = Collection::default();

        let first = journal_after_reading(&mut collection, &trackers);
        trackers
            .tracker("dunwich")
            .writes(record(4, "close", "dun-7"));
        let after = journal_after_reading(&mut collection, &trackers);

        assert_eq!(
            first,
            Some(Journal::Read {
                records: Vec::new(),
                seq: 3
            })
        );
        assert_eq!(
            after,
            Some(Journal::Read {
                records: vec![record(4, "close", "dun-7")],
                seq: 4
            })
        );
        assert!(trackers
            .tracker("dunwich")
            .asked()
            .contains(&Asked::Events(3)));
    }

    /// The records bd pruned before they were read are gone, so the journal
    /// is said to be unreadable once, and the records bd kept are passed on.
    #[test]
    fn a_journal_pruned_past_the_last_read_is_said_to_have_lost_records_and_read_on() {
        let trackers = dunwich_journalling(vec![record(1, "create", "dun-7")]);
        let mut collection = Collection::default();
        journal_after_reading(&mut collection, &trackers);
        for seq in 2..=4 {
            trackers
                .tracker("dunwich")
                .writes(record(seq, "comment", "dun-7"));
        }
        trackers.tracker("dunwich").prunes(2);

        let gap = journal_after_reading(&mut collection, &trackers);
        let after = journal_after_reading(&mut collection, &trackers);

        assert_eq!(
            gap,
            Some(Journal::Unreadable(TrackerFailure::Unavailable {
                command: None,
                said: None,
                unanswered: false,
            }))
        );
        assert_eq!(
            after,
            Some(Journal::Read {
                records: vec![record(3, "comment", "dun-7"), record(4, "comment", "dun-7")],
                seq: 4
            })
        );
    }

    #[test]
    fn a_tracker_opened_without_its_journal_says_nothing_of_one() {
        let mut collection = Collection::default();

        assert_eq!(journal_after_reading(&mut collection, &dunwich()), None);
    }
}
