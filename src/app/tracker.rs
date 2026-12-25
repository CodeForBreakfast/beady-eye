//! Everything one project's tracker is asked for, and what each answer means.
//!
//! The call sequence is the whole of it: the project's environment, the roots
//! discovery names, readiness, every bead, the top of each root's chain, and
//! the trees assembled from them. Nothing here knows that a read is kept
//! between collections, or that other projects exist.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::collect::run::{together, FailureKind, RunFailure};
use crate::collect::tracker::{OpenFailure, Tracker, Trackers};
use crate::config::{Config, Project};
use crate::model::join;
use crate::model::snapshot::{Readiness, TrackerFailure, TrackerState};
use crate::model::tree::{Assembled, Nesting};
use crate::model::types::{Bead, Dependency, Pane, Unreadable};

/// One project's roots in id order, each either read or unreadable, and when
/// the answer stops speaking for the tracker with nothing written.
///
/// The answer itself is kept too, for the trees of other projects: a bead
/// waiting on one of this project's beads draws it, and everything beneath
/// it, from here.
pub(super) struct ProjectWork {
    pub(super) beads: Vec<Arc<Bead>>,
    pub(super) readiness: Readiness,
    pub(super) roots: Vec<(String, Result<Assembled, RootUnread>)>,
    pub(super) speaks_until: Option<DateTime<Utc>>,
    nesting: OnceLock<Arc<Nesting>>,
}

impl ProjectWork {
    /// How this answer's beads nest, worked out once and kept for as long as
    /// the answer stands. `project` is the one it is the answer of.
    pub(super) fn nesting(&self, project: &str) -> &Arc<Nesting> {
        self.nesting
            .get_or_init(|| nesting_of(&self.beads, project))
    }
}

fn nesting_of(beads: &[Arc<Bead>], project: &str) -> Arc<Nesting> {
    Arc::new(Nesting::of(&with_own_edges_unprefixed(beads, project)))
}

/// Why a root drew no rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RootUnread {
    /// The tracker could not be read.
    Tracker(TrackerFailure),
    /// The tracker answered, and holds no bead of this id.
    NotFound,
}

impl From<RootUnread> for TrackerState {
    fn from(why: RootUnread) -> Self {
        match why {
            RootUnread::Tracker(failure) => TrackerState::Unreachable(failure),
            RootUnread::NotFound => TrackerState::RootNotFound,
        }
    }
}

/// What a project's rows were last read against, and when they stop speaking
/// for the tracker whatever anyone writes.
///
/// A skip is only allowed where the cascade would have answered the same, so
/// this has to cover every input to that answer and not only the tracker.
///
/// The panes are one of the others: a root can come from a pane rather than
/// from the tracker, because `panes_naming_a_bead_here` reaches beads
/// discovery never names. Gating on the tracker alone would keep such a tree
/// off the screen until some unrelated write moved the tracker, and the panes
/// cost nothing to compare — they are already in hand when the refresh starts.
///
/// The project's own entry is another. A config the reader has rewritten
/// reaches the tracker differently and asks it for different things, and the
/// fingerprint answers for the tracker rather than for the way in — so a
/// read taken under the entry that has just been replaced would otherwise
/// stand for as long as the tracker stood still, which on an idle project is
/// for ever.
///
/// The roots the config names for it are the same argument one step further
/// out: they change nothing about what the tracker is asked and everything
/// about which trees its answer is assembled into. Same rows, drawn
/// differently — which is precisely what a fingerprint cannot see.
///
/// The clock is the last of them. `bd ready` does not name a bead before its
/// `defer_until` and does after, and nothing is written when that instant
/// passes — measured 2026-09-01 against this project's own tracker, a bead
/// left `open` with `defer_until` two minutes out went from absent to present
/// across it with its row untouched. A claim's lease is the same: a heartbeat
/// renews it without moving the fingerprint, and a lease that ran out is a
/// claim no longer live. So a read carries the soonest instant at which it
/// stops being able to speak for the tracker.
///
/// The commit the tracker stood at and the beads the read found are kept as
/// well, so that a read once the tracker moves asks only for what changed.
/// They are kept through every refresh that fails, so that a tracker too slow
/// to answer is not asked for everything it holds once it does.
#[derive(Clone)]
pub(super) struct ReadAt {
    project: Project,
    fingerprint: String,
    stood_at: Option<StoodAt>,
    named: BTreeSet<String>,
    roots: BTreeSet<String>,
    draws_trees: bool,
    speaks_until: Option<DateTime<Utc>>,
    beads: Vec<Arc<Bead>>,
    /// A refresh since has failed, or this read's journal did, so the next
    /// one reads again though nothing has moved.
    must_read_again: bool,
}

impl ReadAt {
    /// This read, once a refresh made over it has failed.
    pub(super) fn after_a_failure(self) -> Self {
        Self {
            must_read_again: true,
            ..self
        }
    }

    /// Whether what `project`'s tracker holds now can be had from this read
    /// and what changed since.
    fn can_be_moved_on(&self, project: &Project) -> bool {
        self.stood_at.is_some() && self.project == *project
    }

    /// Whether a read taken against this still says what the tracker would
    /// say now.
    fn still_speaks_for(
        &self,
        project: &Project,
        fingerprint: &str,
        named: &BTreeSet<String>,
        roots: &BTreeSet<String>,
        draws_trees: bool,
        now: DateTime<Utc>,
    ) -> bool {
        !self.must_read_again
            && self.project == *project
            && self.fingerprint == fingerprint
            && self.named == *named
            && self.roots == *roots
            && self.draws_trees == draws_trees
            && self.speaks_until.is_none_or(|until| now < until)
    }

    /// Every bead the tracker says may have changed since this read, where it
    /// can say.
    fn changed_since(
        &self,
        tracker: &dyn Tracker,
        project: &Project,
    ) -> Result<Option<BTreeSet<String>>, RunFailure> {
        match &self.stood_at {
            Some(then) if self.project == *project => {
                tracker.changed_since(&then.commit, &self.fingerprint)
            }
            _ => Ok(None),
        }
    }

    /// Every bead the tracker holds now, as this read with each of `changed`
    /// read again, or `None` where this read cannot be moved on. A bead apart
    /// from either commit is read again too, since a diff between the commits
    /// and the working set says nothing of a change made and undone there.
    fn moved_on(
        &self,
        tracker: &dyn Tracker,
        mut changed: BTreeSet<String>,
        now: &StoodAt,
    ) -> Option<Result<Vec<Arc<Bead>>, RunFailure>> {
        let then = self.stood_at.as_ref()?;
        changed.extend(then.uncommitted.iter().cloned());
        changed.extend(now.uncommitted.iter().cloned());
        Some(tracker.among(&changed).map(|read_again| {
            self.beads
                .iter()
                .filter(|bead| !changed.contains(&bead.id) && !bead.is_wisp())
                .cloned()
                .chain(read_again)
                .collect()
        }))
    }
}

/// The commit a tracker stood at, and every bead whose rows in the working set
/// differed from it.
#[derive(Clone)]
struct StoodAt {
    commit: String,
    uncommitted: BTreeSet<String>,
}

impl StoodAt {
    /// Where `tracker` stood when it was last probed, where it can say.
    fn of(tracker: &dyn Tracker) -> Result<Option<Self>, RunFailure> {
        let Some(commit) = tracker.commit() else {
            return Ok(None);
        };
        Ok(tracker.uncommitted()?.map(|uncommitted| Self {
            commit,
            uncommitted,
        }))
    }
}

/// What `answer` says of a tracker, where a failure to answer is not one to
/// end the refresh for.
///
/// Over a read that can be moved on, every failure ends it, because the next
/// refresh asks only for what changed since that read, and the whole tracker
/// is the heaviest thing to ask of a server that has just failed at something
/// small. Otherwise the whole tracker has to be read whatever this says, so
/// only a server that did not answer ends it.
fn said<T>(
    answer: Result<Option<T>, RunFailure>,
    can_be_moved_on: bool,
) -> Result<Option<T>, RunFailure> {
    match answer {
        Err(failure) if !can_be_moved_on && !failure.went_unanswered() => Ok(None),
        answer => answer,
    }
}

/// The soonest instant after `read_at` at which this tracker would answer
/// differently with nothing written, or `None` where it holds nothing back.
fn speaks_until(beads: &[Arc<Bead>], read_at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    beads
        .iter()
        .flat_map(|bead| [bead.defer_until, bead.lease_expires_at])
        .flatten()
        .filter(|until| *until > read_at)
        .min()
}

/// What one refresh of one project did.
pub(super) enum Refresh {
    /// Nothing has moved since the read that is standing, so there is nothing
    /// to replace it with. `as_of` is as `Read` gives it.
    Unchanged { as_of: Option<DateTime<Utc>> },
    /// What the tracker says now, and what it was read against. `None` where
    /// the tracker has no probe or its answer could not be read, which has
    /// every later refresh read in full rather than compare against a state
    /// nobody established. `as_of` is when another process last vouched for
    /// what it says, where the tracker answered from what that process read,
    /// and nothing where it was read as it was asked.
    ///
    /// `at` and `work` are behind a box because `Unchanged` is the usual
    /// answer and carries only its date: a project that has not moved would
    /// otherwise be handed back on the stack as the size of one that had.
    /// `ReadAt` holds a whole `Project`, so it grows whenever a project entry
    /// gains a field.
    Read {
        at: Option<Box<ReadAt>>,
        work: Box<ProjectWork>,
        as_of: Option<DateTime<Utc>>,
        /// What the journal said just before `work` was read, where the
        /// tracker was opened with its journal.
        journal: Option<Result<Tailed, RunFailure>>,
    },
}

/// What one refresh read of a project's events journal.
#[derive(Debug)]
pub(super) enum Tailed {
    /// Where the journal ends, which is all a first read asks for.
    Head(u64),
    /// bd's event records after where the last read ended, oldest first.
    Records(Vec<Value>),
}

/// One project's refresh: what it looks like now, and the cascade only if
/// that differs from what the standing read was taken against.
///
/// The fingerprint cannot come first. It goes to the tracker, and reaching
/// the tracker is opening it — so an unchanged project costs one question,
/// plus whatever opening the tracker costs, against the four a changed one
/// still costs on top of them.
///
/// A tracker with no fingerprint to offer says so with `None` and is read the
/// slow way every time. One that failed to answer is never taken for one that
/// has not moved, and `said` gives when the failure ends the refresh. A
/// refresh nothing will be compared with later does not ask for a fingerprint
/// at all.
///
/// The journal is read after `since` before the beads are, so every record
/// read has a bead read at least as new as it. The diffs naming the beads to
/// read again are asked beside the journal, so a write can land in the
/// journal with no diff naming its bead, and each bead a record names is read
/// again as well. Until a read has found where the journal ends, `since` is
/// `None` and the journal is asked only for its end.
///
/// A bead that is as `last_read` held it is that same bead, however the
/// tracker was read.
///
/// A project that `draws_trees` has its trees assembled. One read only for
/// what other projects' trees reach in it has none.
#[allow(clippy::too_many_arguments)]
pub(super) fn refresh_project(
    trackers: &dyn Trackers,
    project: &Project,
    cfg: &Config,
    panes: &[Pane],
    draws_trees: bool,
    standing: Option<&ReadAt>,
    last_read: &[Arc<Bead>],
    probing: bool,
    since: Option<u64>,
    now: DateTime<Utc>,
) -> Result<Refresh, OpenFailure> {
    let tracker = trackers.of(project)?;
    let as_of = tracker.as_of();

    let can_be_moved_on = standing.is_some_and(|standing| standing.can_be_moved_on(project));
    let probed = said(
        probing.then(|| tracker.fingerprint()).flatten().transpose(),
        can_be_moved_on,
    )?;
    let named: BTreeSet<String> = beads_named_here(panes, project, cfg)
        .map(str::to_string)
        .collect();
    let roots = roots_named(cfg, project);

    if let (Some(fingerprint), Some(standing)) = (probed.as_deref(), standing) {
        if standing.still_speaks_for(project, fingerprint, &named, &roots, draws_trees, now) {
            return Ok(Refresh::Unchanged { as_of });
        }
    }

    let laid_over = standing.filter(|_| probed.is_some());
    let ((stood_at, changed), journal) = together(
        || {
            together(
                || match probed {
                    Some(_) => StoodAt::of(tracker.as_ref()),
                    None => Ok(None),
                },
                || match laid_over {
                    Some(standing) => standing.changed_since(tracker.as_ref(), project),
                    None => Ok(None),
                },
            )
        },
        || match since {
            Some(since) => tracker.events(since).map(|read| read.map(Tailed::Records)),
            None => tracker.events_head().map(|read| read.map(Tailed::Head)),
        },
    );
    let stood_at = said(stood_at, can_be_moved_on)?;
    let changed = said(changed, can_be_moved_on)?.map(|mut changed| {
        changed.extend(journalled(&journal));
        changed
    });
    let work = read_project(
        tracker.as_ref(),
        || {
            match laid_over.zip(stood_at.as_ref()).zip(changed).and_then(
                |((standing, now), changed)| standing.moved_on(tracker.as_ref(), changed, now),
            ) {
                Some(moved_on) => moved_on,
                None => tracker.all(),
            }
            .map(|read| sharing(last_read, read))
        },
        project,
        cfg,
        panes,
        draws_trees,
        now,
    )?;
    let journal_failed = matches!(journal, Some(Err(_)));
    let at = probed.map(|fingerprint| {
        Box::new(ReadAt {
            project: project.clone(),
            fingerprint,
            stood_at,
            named,
            roots,
            draws_trees,
            speaks_until: work.speaks_until,
            beads: work.beads.clone(),
            must_read_again: journal_failed,
        })
    });
    Ok(Refresh::Read {
        at,
        work: Box::new(work),
        as_of,
        journal,
    })
}

/// `read`, with each bead that is as `last_read` held it the one held there.
/// Whoever was told of a bead goes on holding it until it changes, so a second
/// copy of one that has not would last as long.
fn sharing(last_read: &[Arc<Bead>], read: Vec<Arc<Bead>>) -> Vec<Arc<Bead>> {
    let held: BTreeMap<&str, &Arc<Bead>> = last_read
        .iter()
        .map(|bead| (bead.id.as_str(), bead))
        .collect();
    read.into_iter()
        .map(|bead| match held.get(bead.id.as_str()) {
            Some(&same) if *same == bead => Arc::clone(same),
            _ => bead,
        })
        .collect()
}

/// Each bead a record the journal answered with names: the bead it is about,
/// and the far end of a dependency it adds or removes, whose row counts its
/// dependents.
fn journalled(journal: &Option<Result<Tailed, RunFailure>>) -> BTreeSet<String> {
    let Some(Ok(Tailed::Records(records))) = journal else {
        return BTreeSet::new();
    };
    records
        .iter()
        .flat_map(|record| [&record["issue_id"], &record["dep"]["target"]])
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// The beads with each edge that names the project they are in, and a bead
/// that project holds, read as any unprefixed edge, which the project's own
/// answer resolves. An edge naming a bead the project lacks keeps its project,
/// so no other project's bead of that id stands in for it.
pub(super) fn with_own_edges_unprefixed(beads: &[Arc<Bead>], project: &str) -> Vec<Arc<Bead>> {
    let held: BTreeSet<&str> = beads.iter().map(|bead| bead.id.as_str()).collect();
    let own = |dependency: &Dependency| {
        dependency.project.as_deref() == Some(project) && held.contains(dependency.on.as_str())
    };
    beads
        .iter()
        .map(|bead| {
            if !bead.dependencies.iter().any(own) {
                return Arc::clone(bead);
            }
            let mut bead = Bead::clone(bead);
            for dependency in bead.dependencies.iter_mut().filter(|d| own(d)) {
                dependency.project = None;
            }
            Arc::new(bead)
        })
        .collect()
}

/// Everything one project's tracker is asked for, read at `now`.
///
/// A failure before the roots are known has no root to name, so it becomes
/// the project's own failure rather than a tree; a failure on one root
/// afterwards is that root's.
fn read_project(
    tracker: &dyn Tracker,
    every_bead: impl FnOnce() -> Result<Vec<Arc<Bead>>, RunFailure>,
    project: &Project,
    cfg: &Config,
    panes: &[Pane],
    draws_trees: bool,
    now: DateTime<Utc>,
) -> Result<ProjectWork, RunFailure> {
    let (beads, (ready, blocked_by)) = together(every_bead, || {
        together(|| tracker.ready(), || tracker.blocked())
    });
    let beads = beads?;

    // An empty readiness set reads as "nothing here is ready", so a tracker
    // that cannot answer must not leave one behind.
    let readiness = Readiness {
        ready: ready?,
        blocked_by: blocked_by?,
    };

    let mut work = ProjectWork {
        readiness,
        roots: Vec::new(),
        speaks_until: speaks_until(&beads, now),
        beads,
        nesting: OnceLock::new(),
    };
    if draws_trees {
        work.roots = trees(
            &with_own_edges_unprefixed(&work.beads, &project.name),
            work.nesting(&project.name),
            project,
            cfg,
            panes,
        );
    }
    Ok(work)
}

/// Each root's tree in one project's answer, in id order, or why it has
/// none.
fn trees(
    beads: &[Arc<Bead>],
    nesting: &Nesting,
    project: &Project,
    cfg: &Config,
    panes: &[Pane],
) -> Vec<(String, Result<Assembled, RootUnread>)> {
    // Every bead this read of the tracker turned up, and the bead each one
    // hangs under. A parent chain that leaves it has run off the end of what
    // `bdi` read, and there is no tree to draw from where it went — so the
    // walk stops below that.
    let parents: BTreeMap<&str, Option<&str>> = beads
        .iter()
        .map(|bead| (bead.id.as_str(), bead.parent.as_deref()))
        .collect();

    let mut roots = roots_named(cfg, project);
    let mut ancestors: BTreeMap<String, Climbed> = BTreeMap::new();
    let mut climbed: BTreeSet<Climbed> = BTreeSet::new();
    for bead in unfinished(beads) {
        climbed.extend(root_of(bead, &parents, &mut ancestors));
    }
    for named in beads_named_here(panes, project, cfg) {
        climbed.extend(root_of(named, &parents, &mut ancestors));
    }
    roots.extend(climbed.into_iter().flat_map(|end| drawn_from(end, nesting)));
    // The view focuses a bead the command line names, and one the tracker
    // does not hold has no tree to be focused in. It is named as a root so
    // that its tree reports it missing.
    roots.extend(
        on_the_command_line(cfg, project)
            .filter(|id| !parents.contains_key(id))
            .map(str::to_string),
    );

    // A root the answer does not hold is one config or the command line
    // named: every other root came out of the answer itself, so a tree
    // cannot fail to assemble on it.
    let mut read: Vec<(String, Result<Assembled, RootUnread>)> = roots
        .into_iter()
        .map(|root| {
            let read = nesting.assemble(&root).map_err(|_| RootUnread::NotFound);
            (root, read)
        })
        .collect();
    read.extend(what_no_root_reached(nesting, &read));
    read.sort_by(|(one, _), (two, _)| one.cmp(two));
    read
}

/// The beads the discovered roots left off the screen, each drawn from the
/// top of its own component.
///
/// A bead depending on work the tracker no longer holds keeps no way down to
/// it, and discovery only ever names the roots of unfinished work — so a bead
/// that lost its place is drawn by no tree unless a rule reaches it, and a
/// tree reports what it drew: absent from the picture and absent from the
/// report both. Drawing its component is what leaves it somewhere to be
/// reported from, and the top is where a tree that reaches it has to start:
/// the edge it kept may nest it under a bead nothing discovered, and that bead
/// lost nothing of its own to be found by.
///
/// Which is why `drawn` filters the bead and not the top. A bead a tree
/// already draws needs nothing standing up over it.
fn what_no_root_reached(
    nesting: &Nesting,
    read: &[(String, Result<Assembled, RootUnread>)],
) -> Vec<(String, Result<Assembled, RootUnread>)> {
    let drawn: BTreeSet<&str> = read
        .iter()
        .filter_map(|(_, read)| read.as_ref().ok())
        .flat_map(|assembled| assembled.beads.iter().map(|bead| bead.id.as_str()))
        .collect();

    let tops: BTreeSet<String> = nesting
        .adrift()
        .into_iter()
        .filter(|id| !drawn.contains(id.as_str()))
        .flat_map(|id| nesting.top_of(&id))
        .collect();

    tops.into_iter()
        .map(|id| {
            let read = nesting.assemble(&id).map_err(|missing| {
                RootUnread::Tracker(TrackerFailure::Parse(Unreadable {
                    read: "list".to_string(),
                    cause: missing.to_string(),
                }))
            });
            (id, read)
        })
        .collect()
}

/// Every bead that marks unfinished work: the beads discovery climbs to a
/// root from, read off the listing rather than asked of bd, which would
/// answer with a subset of the rows already in hand.
///
/// Unfinished rather than claimed: an effort holds the work it has left after
/// its last seat stands down, and a rule that noticed only a claim lost the
/// whole tree at that moment. `closed` and `pinned` are the statuses bd
/// stores that this leaves out, and that is the whole of the rule.
///
/// Wisps are in the listing too, and one with no parent is a root of its own:
/// every step of a bd molecule hangs under it, so the one rootless row is the
/// whole run.
fn unfinished(beads: &[Arc<Bead>]) -> impl Iterator<Item = &str> {
    beads
        .iter()
        .filter(|bead| !bead.status.is_finished())
        .map(|bead| bead.id.as_str())
}

/// The trees the config names for this project, drawn beside the ones
/// discovery finds.
///
/// One place, because a refresh compares what it would read against what the
/// standing read was taken under: two readings of the same table would agree
/// until somebody changed one of them, and what that costs is a project that
/// never reads again or one that never skips.
fn roots_named(cfg: &Config, project: &Project) -> BTreeSet<String> {
    cfg.roots
        .explicit
        .get(&project.name)
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

/// The beads the command line names in this project, which the view starts
/// focused on.
fn on_the_command_line<'a>(cfg: &'a Config, project: &Project) -> impl Iterator<Item = &'a str> {
    cfg.roots
        .named_on_the_command_line
        .get(&project.name)
        .into_iter()
        .flatten()
        .map(String::as_str)
}

/// The beads named in this project that discovery climbs to the root of: the
/// ones the live panes name and the ones the command line does.
fn beads_named_here<'a>(
    panes: &'a [Pane],
    project: &'a Project,
    cfg: &'a Config,
) -> impl Iterator<Item = &'a str> {
    panes_naming_a_bead_here(panes, project, cfg).chain(on_the_command_line(cfg, project))
}

/// What the live panes in this project's directory name. A pane placed in no
/// configured project has no tracker to ask, and one placed in another
/// project names an id in that tracker's namespace, not this one's.
fn panes_naming_a_bead_here<'a>(
    panes: &'a [Pane],
    project: &'a Project,
    cfg: &'a Config,
) -> impl Iterator<Item = &'a str> {
    panes
        .iter()
        .filter(|pane| {
            join::project_of(pane, &cfg.projects).is_some_and(|p| p.name == project.name)
        })
        .filter_map(|pane| pane.display_agent.as_deref())
}

/// Where a bead's parent chain ran out, and whether that settles where the
/// bead is drawn.
///
/// The chain runs out for two kinds of reason and they want opposite answers,
/// which is why the end of the climb is a value rather than an id.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Climbed {
    /// The chain ended at a bead with no parent at all. Nothing above it
    /// claims it, so whatever nests it says where it belongs.
    Rootless(String),
    /// The chain stopped where this read cannot follow it: a parent the
    /// answer does not hold, or a chain that came back round. Either way the
    /// bead has something wrong with it that its own tree is there to report,
    /// so it stands for itself wherever else it is also drawn.
    Stopped(String),
}

/// The roots a climb's end is drawn from.
///
/// A bead that simply has no parent takes its place under whatever nests it.
/// Asking `top_of` rather than "is anything nesting it" is what keeps the
/// component on the screen: the bead that places it may be one nothing
/// discovers — a closed bead is in the answer's edges and in no rule of
/// unfinished work — and naming that bead is what leaves the whole thing
/// somewhere to be drawn from. Where nothing nests the bead at all, `top_of`
/// answers with the bead itself, which is the rule this replaced.
fn drawn_from(climbed: Climbed, nesting: &Nesting) -> Vec<String> {
    match climbed {
        Climbed::Stopped(id) => vec![id],
        Climbed::Rootless(id) => nesting.top_of(&id),
    }
}

/// Where a bead's parent-child chain ran out, or `None` for an id this read
/// does not hold.
///
/// `bd dep tree` cannot answer this: `--direction=up` walks dependents, so
/// whatever bead it is asked about comes back as its own root. The rows can —
/// every one carries the bead's own `parent` — so the climb is answered from
/// `parents`, the read already in hand, and asks the tracker nothing.
/// `ancestors` carries what earlier walks found, so a parent many beads
/// share is climbed past once.
///
/// The climb stops below a parent `parents` does not hold. A row can name one
/// the answer lacks — three were measured against a real tracker on 2026-08-31
/// — and climbing to it names a root there is no tree to draw from, which
/// reported a tracker that had answered every call as one whose answer could
/// not be read. Nothing goes missing by stopping: the bead below still names
/// the parent the answer lost, and its own tree reports that as work the
/// tracker no longer holds.
///
/// A miss on `id` itself is the other side of the same rule. Every id
/// discovery names is in `parents`; the one that need not be is the free text
/// a pane's `display_agent` may hold, and a sentence has no chain to climb.
fn root_of<'a>(
    id: &'a str,
    parents: &BTreeMap<&'a str, Option<&'a str>>,
    ancestors: &mut BTreeMap<String, Climbed>,
) -> Option<Climbed> {
    if !parents.contains_key(id) {
        return None;
    }
    let mut climbed: Vec<&str> = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut current = id;

    let end = loop {
        if let Some(known) = ancestors.get(current) {
            break known.clone();
        }
        // A parent chain that loops has no top. Stopping where it repeats
        // keeps the bead visible rather than hanging on it.
        if !seen.insert(current) {
            break Climbed::Stopped(current.to_string());
        }
        climbed.push(current);
        match parents[current] {
            Some(parent) if parents.contains_key(parent) => current = parent,
            Some(_) => break Climbed::Stopped(current.to_string()),
            None => break Climbed::Rootless(current.to_string()),
        }
    };

    for climbed in climbed {
        ancestors.insert(climbed.to_string(), end.clone());
    }
    Some(end)
}

/// The kinds bd's collector can produce, in the model's own vocabulary.
/// `RunFailure.detail` stops here: bd names the database and the SQL user
/// when it refuses a credential, and the words for a failure belong to
/// whatever draws it.
///
/// `Gone` and `Busy` are herdr's, and a tracker cannot answer with either.
/// `TrackerFailure` stays as it is rather than learning a word for a pane.
/// Why a project drew nothing, as the screen says it.
///
/// The two ways opening fails are the project's own failure and say so: they
/// are the halves of `tracker_env`, and no bd has run at either, so a sentence
/// about bd would send the reader to a program that was never asked anything.
/// Only the third is a program that ran and would not answer, and it is the
/// only one whose kind the screen reads.
pub(super) fn open_failure(failure: &OpenFailure) -> TrackerFailure {
    match failure {
        OpenFailure::NoEnvironment { error } => TrackerFailure::NoEnvironment {
            error: error.clone(),
        },
        OpenFailure::NoCredential => TrackerFailure::NoCredential,
        OpenFailure::StillReading => TrackerFailure::StillReading,
        OpenFailure::Refused(refusal) => tracker_failure(refusal),
    }
}

pub(super) fn tracker_failure(failure: &RunFailure) -> TrackerFailure {
    let command = failure.ran.as_ref().map(|ran| ran.command.clone());
    let why = failure.ran.as_ref().and_then(|ran| ran.why.clone());
    match failure.kind {
        FailureKind::Auth => TrackerFailure::Auth { command },
        FailureKind::Unavailable
        | FailureKind::Gone
        | FailureKind::Busy
        | FailureKind::Unsupported
        | FailureKind::Pruned(_)
        | FailureKind::RateLimited
        | FailureKind::NoWindow
        | FailureKind::NoPane => TrackerFailure::Unavailable {
            command,
            said: why,
            unanswered: failure.ran.as_ref().is_some_and(|ran| ran.unanswered),
        },
        FailureKind::NotInstalled => TrackerFailure::NotInstalled { command },
        FailureKind::Unstartable => TrackerFailure::Unstartable {
            command,
            error: why,
        },
        FailureKind::InstalledUnstartable => TrackerFailure::InstalledUnstartable {
            command,
            error: why,
        },
        // `RunFailure::parse` fills both halves, so the fallback is only
        // reached by a failure built by hand.
        FailureKind::Parse => {
            TrackerFailure::Parse(failure.unreadable.as_deref().cloned().unwrap_or_default())
        }
        FailureKind::UnknownFlag => TrackerFailure::UnknownFlag { command },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::fixtures::*;
    use crate::app::run;
    use crate::app::{Collection, Wanted};
    use crate::collect::agents::testing::{named, pane, Fake as Provider};
    use crate::collect::run::testing::{a_failed_dial, Rendezvous};
    use crate::collect::run::{Ran, Retained};
    use crate::collect::tracker::testing::{Asked, Fake, Fakes};
    use crate::model::snapshot::{FailedProject, Filter, Snapshot, TrackerState, Tree};
    use crate::model::tree::nestings_on_this_thread;
    use crate::model::types::PaneStatus;
    use pretty_assertions::assert_eq;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A second root, reached only because config or a pane names it: closed,
    /// so no status does.
    const MAST_TREE: &str = r#"[
      {"id":"dun-4","title":"survey the mast","status":"closed",
       "priority":2,"issue_type":"task"}
    ]"#;

    /// The dunwich tracker with its epic finished and its tasks not: the
    /// shape discovery never sees the top of.
    const CLOSED_OVER_OPEN_WORK: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"closed",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.2","title":"lay the feeder cable","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// Five beads with no parent, each blocking the next: the shape the
    /// tracker Graeme photographed was full of, with the chain short enough
    /// to read. Every one of them tops its own parent chain and every one but
    /// the first is placed by the bead above it.
    const CHAIN_OF_PARENTLESS: &str = r#"[
      {"id":"dun-c1","title":"the hub nothing depends on","status":"open",
       "priority":2,"issue_type":"task",
       "dependencies":[{"depends_on_id":"dun-c2","type":"blocks"}]},
      {"id":"dun-c2","title":"the second link","status":"open",
       "priority":2,"issue_type":"task",
       "dependencies":[{"depends_on_id":"dun-c3","type":"blocks"}]},
      {"id":"dun-c3","title":"the third link","status":"open",
       "priority":2,"issue_type":"task",
       "dependencies":[{"depends_on_id":"dun-c4","type":"blocks"}]},
      {"id":"dun-c4","title":"the fourth link","status":"open",
       "priority":2,"issue_type":"task",
       "dependencies":[{"depends_on_id":"dun-c5","type":"blocks"}]},
      {"id":"dun-c5","title":"the bead everything waits on","status":"open",
       "priority":2,"issue_type":"task"}
    ]"#;

    fn rooted_at<'a>(snap: &'a Snapshot, root: &str) -> &'a Tree {
        snap.trees
            .iter()
            .find(|t| t.root == root)
            .unwrap_or_else(|| panic!("{root} is drawn"))
    }

    /// Whether any tree draws the bead at all. The question a count cannot
    /// ask: a bead drawn nowhere and a bead drawn once are the two sides of
    /// this change, and only one of them is on the screen.
    fn drawn(snap: &Snapshot, id: &str) -> bool {
        snap.trees
            .iter()
            .any(|tree| tree.beads.iter().any(|bead| bead.id == id))
    }

    /// How many trees draw the bead. A tree holds each bead once, so this is
    /// the count of places the forest puts it.
    fn drawings(snap: &Snapshot, id: &str) -> usize {
        snap.trees
            .iter()
            .filter(|tree| tree.beads.iter().any(|bead| bead.id == id))
            .count()
    }

    // ---- discovery ----------------------------------------------------

    /// The same edges nest the same beads whichever root is walked, so one
    /// read of a tracker reads them once, however many trees it draws from
    /// them — three here: the discovered epic, a root only config names, and
    /// the top of a component no root reached.
    #[test]
    fn one_read_nests_the_tracker_once_however_many_roots_it_draws() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["dun-4"]
"#
        ))
        .expect("the config parses");
        let lost = r#"[{"id":"dun-3","title":"its parent was deleted","status":"closed",
                        "dependencies":[{"depends_on_id":"dun-404","type":"parent-child"}],
                        "priority":2,"issue_type":"task"}]"#;
        let tracker = dunwich_tracker().also(beads(MAST_TREE)).also(beads(lost));

        let before = nestings_on_this_thread();
        let work = read_project(
            &tracker,
            || tracker.all(),
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            now(),
        )
        .expect("the tracker answers every call");

        let roots: Vec<&str> = work.roots.iter().map(|(root, _)| root.as_str()).collect();
        assert_eq!(roots, vec!["dun-3", "dun-4", "dun-7"]);
        assert_eq!(nestings_on_this_thread() - before, 1);
    }

    /// The whole point of the ancestor walk: an in-flight task is drawn as
    /// the tree it hangs under, not as a root of its own.
    #[test]
    fn a_discovered_bead_is_drawn_as_the_tree_it_hangs_under() {
        let snap = run(
            &one_project(),
            &panes(),
            &dunwich(),
            Filter::LiveAgents,
            now(),
        );

        assert_eq!(snap.trees.len(), 1);
        assert_eq!(snap.trees[0].root, "dun-7");
        assert_eq!(snap.trees[0].title, "lift the ground station");
        assert_eq!(snap.trees[0].beads.len(), 3);
    }

    /// The shapes this project's own tracker held on 2026-09-02, drawn from
    /// the one listing: a closed epic over open work, an epic finished whole,
    /// a deferred bead, a wisp left open under no parent, a wisp closed, and
    /// a closed bead still carrying a `working_topic` — and a pinned bead,
    /// which bd keeps indefinitely and never counts as work, beside a hooked
    /// one, which bd counts as work in flight.
    #[test]
    fn discovery_names_every_unfinished_bead_and_wisp_and_nothing_finished() {
        let listing = r#"[
          {"id":"dun-7","title":"lift the ground station","status":"closed",
           "priority":1,"issue_type":"epic"},
          {"id":"dun-7.1","title":"re-point the dish","status":"open","parent":"dun-7",
           "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
           "priority":2,"issue_type":"task"},
          {"id":"dun-8","title":"decommission the old mast","status":"closed",
           "priority":1,"issue_type":"epic"},
          {"id":"dun-8.1","title":"cut the guy lines","status":"closed","parent":"dun-8",
           "dependencies":[{"depends_on_id":"dun-8","type":"parent-child"}],
           "priority":2,"issue_type":"task",
           "metadata":{"working_topic":"dunwich/v1-dun-8.1"}},
          {"id":"dun-9","title":"wait for the permit","status":"deferred",
           "priority":3,"issue_type":"task"},
          {"id":"dun-10","title":"the site survey notes","status":"pinned",
           "priority":3,"issue_type":"task"},
          {"id":"dun-11","title":"calibrate the receiver","status":"hooked",
           "priority":2,"issue_type":"task"}
        ]"#;
        let wisps = r#"[
          {"id":"dun-wisp-a1","title":"heartbeat","status":"open",
           "priority":2,"issue_type":"task"},
          {"id":"dun-wisp-b2","title":"a run that finished","status":"closed",
           "priority":2,"issue_type":"molecule"}
        ]"#;
        let trackers = dunwich_with(dunwich_holding(listing).also(beads(wisps)));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        assert!(
            snap.failed_projects.is_empty(),
            "{:?}",
            snap.failed_projects
        );
        let roots: BTreeSet<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            BTreeSet::from(["dun-7", "dun-9", "dun-11", "dun-wisp-a1"]),
            "the open task climbs to its closed epic; the deferred bead, the hooked bead and the open wisp are roots of their own"
        );
    }

    /// The digest case measured against a real tracker on 2026-08-31: a bead
    /// names a parent that `bd list --all` does not hold. The chain stops at
    /// the last bead this read holds, which is a missing ancestor and not a
    /// tracker outage — every call was answered, so no tree calls the tracker
    /// unreadable, and the bead is top of its own tree, which is where the
    /// parent the answer lost is reported from.
    ///
    /// Climbing to the parent named a root no tree could be drawn from, and
    /// the project grew a tree reported as a tracker that had answered with
    /// something `bdi` could not read.
    #[test]
    fn a_bead_whose_parent_the_answer_has_lost_is_top_of_its_own_tree() {
        let orphan_bead = r#"[{"id":"dun-7.9","title":"its parent is a digest",
                               "status":"open","parent":"dun-404",
                               "dependencies":[{"depends_on_id":"dun-404","type":"parent-child"}],
                               "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(orphan_bead)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert!(
            snap.failed_projects.is_empty(),
            "one bead the read cannot place must not take the tracker down: {:?}",
            snap.failed_projects
        );
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7", "dun-7.9"],
            "the chain stops at the last bead this read holds, and names no root above it"
        );
        for tree in &snap.trees {
            assert_eq!(
                tree.tracker,
                TrackerState::Ok,
                "{} answered every call, so no tree of its calls it unreadable",
                tree.root
            );
        }
        assert_eq!(
            rooted_at(&snap, "dun-7").orphaned_dependencies,
            Vec::<String>::new(),
            "the tree that never reached it does not report it"
        );
        assert_eq!(
            rooted_at(&snap, "dun-7.9").orphaned_dependencies,
            vec!["dun-7.9".to_string()],
            "its own tree names the work the tracker no longer holds"
        );
    }

    /// A chain of parentless beads, each blocking the next. Every one of them
    /// is the top of its own parent chain, and every one but the first is
    /// placed by the bead above it — so discovery named five roots and the
    /// deepest bead was drawn in all five of them.
    ///
    /// Presence is asserted before the count, and the two are separate
    /// assertions on purpose: drawn five times is the defect, and drawn no
    /// times is what a rule that stops promoting parentless beads without
    /// asking what places them gives instead. A count alone passes both.
    #[test]
    fn a_chain_of_parentless_beads_is_drawn_as_one_tree() {
        let trackers = dunwich_with(dunwich_holding(CHAIN_OF_PARENTLESS));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        for link in ["dun-c1", "dun-c2", "dun-c3", "dun-c4", "dun-c5"] {
            assert!(drawn(&snap, link), "{link} is on the screen");
        }
        assert_eq!(
            drawings(&snap, "dun-c5"),
            1,
            "and the deepest is drawn once, rather than under every bead that blocks it"
        );
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-c1"],
            "the one bead nothing places stands for the whole chain"
        );
    }

    /// The other half of the same rule, and the half that goes silently
    /// wrong. A parentless bead nothing nests is a root exactly as it was —
    /// and it has no orphaned-dependency edge for `what_no_root_reached` to find it by,
    /// so a rule that only stopped promoting parentless beads would leave it
    /// off the screen with nothing in the foot to say so.
    #[test]
    fn a_parentless_bead_nothing_places_is_still_a_root() {
        let alone = r#"[{"id":"dun-lone","title":"nothing depends on it","status":"open",
                         "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(alone)));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        assert!(drawn(&snap, "dun-lone"), "it is on the screen");
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-lone"]);
    }

    /// A parentless bead whose only placer is closed. Nothing discovers a
    /// closed bead, so "it is placed, therefore it is not a root" draws
    /// neither of them — and the answer has lost nothing, so no rule for a
    /// bead that lost its place reaches it either.
    ///
    /// Asking where a tree that drew it would have to start answers it: the
    /// closed bead becomes the root, which is what a component nothing
    /// discovered has always been drawn from.
    #[test]
    fn a_parentless_bead_placed_only_by_a_closed_bead_is_drawn_under_it() {
        let under_a_closed_bead = r#"[
          {"id":"dun-5","title":"finished, and still standing over work",
           "status":"closed","priority":2,"issue_type":"task",
           "dependencies":[{"depends_on_id":"dun-5.1","type":"blocks"}]},
          {"id":"dun-5.1","title":"open, with no parent and one blocker",
           "status":"open","priority":2,"issue_type":"task"}
        ]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(under_a_closed_bead)));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        assert!(drawn(&snap, "dun-5.1"), "the open bead is on the screen");
        assert_eq!(drawings(&snap, "dun-5.1"), 1);
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7", "dun-5"],
            "the closed bead that places it is where the tree drawing it starts"
        );
    }

    /// A dependency cycle with no parent anywhere in it. Every bead in it is
    /// placed by another bead in it, so nothing in it is unplaced — and a
    /// loop has no top, so the component would be drawn nowhere unless one of
    /// its own beads stood for it. `top_of` picks one, the same one every
    /// time, and `assemble` cuts the loop where it comes back round.
    #[test]
    fn a_cycle_of_parentless_beads_is_drawn_once_from_a_stable_top() {
        let looping = r#"[
          {"id":"dun-l1","title":"blocked by the other","status":"open",
           "priority":2,"issue_type":"task",
           "dependencies":[{"depends_on_id":"dun-l2","type":"blocks"}]},
          {"id":"dun-l2","title":"and blocked by the first","status":"open",
           "priority":2,"issue_type":"task",
           "dependencies":[{"depends_on_id":"dun-l1","type":"blocks"}]}
        ]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(looping)));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        for bead in ["dun-l1", "dun-l2"] {
            assert!(drawn(&snap, bead), "{bead} is on the screen");
            assert_eq!(drawings(&snap, bead), 1, "{bead} is drawn in one tree");
        }
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-l1"]);
        assert_eq!(
            rooted_at(&snap, "dun-l1").cycles,
            vec!["dun-l1".to_string()],
            "and the loop is reported where it was cut"
        );
    }

    /// A wisp with no parent has every step of its run hanging under it, so
    /// nothing places the wisp and it stays a root of its own. That was the
    /// argument; this is the reading.
    #[test]
    fn a_wisp_with_no_parent_is_still_a_root_of_its_own() {
        let a_run_in_flight = r#"[
          {"id":"dun-wisp-a1","title":"a run in flight","status":"open",
           "priority":2,"issue_type":"molecule"},
          {"id":"dun-wisp-a1.1","title":"its first step","status":"open",
           "parent":"dun-wisp-a1",
           "dependencies":[{"depends_on_id":"dun-wisp-a1","type":"parent-child"}],
           "priority":2,"issue_type":"task"}
        ]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(a_run_in_flight)));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-wisp-a1"]);
        assert_eq!(
            rooted_at(&snap, "dun-wisp-a1")
                .beads
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dun-wisp-a1", "dun-wisp-a1.1"],
            "and its steps hang under it"
        );
    }

    /// A bead whose parent this read cannot resolve stays a root even where
    /// an edge places it, and is drawn in both places. The parent the answer
    /// lost is what its tree is there to report, and a reader who has to find
    /// it under whatever happens to block it does not find it.
    #[test]
    fn a_bead_whose_parent_is_lost_stays_a_root_even_where_an_edge_places_it() {
        let placed_and_orphaned = r#"[
          {"id":"dun-2","title":"blocked by the orphan","status":"open",
           "priority":2,"issue_type":"task",
           "dependencies":[{"depends_on_id":"dun-7.9","type":"blocks"}]},
          {"id":"dun-7.9","title":"its parent is a digest","status":"open",
           "parent":"dun-404",
           "dependencies":[{"depends_on_id":"dun-404","type":"parent-child"}],
           "priority":2,"issue_type":"task"}
        ]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(placed_and_orphaned)));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-2", "dun-7.9"]);
        assert_eq!(
            rooted_at(&snap, "dun-7.9").orphaned_dependencies,
            vec!["dun-7.9".to_string()],
            "and the parent the answer lost is still reported"
        );
    }

    /// A tree the reader has just named is drawn, however still the tracker
    /// has stood.
    ///
    /// The fingerprint answers for the tracker, and what a `[roots.explicit]`
    /// edit changes is which trees the rows are assembled into — the same
    /// rows, drawn differently. So a skip against the read taken before the
    /// edit keeps a forest the config no longer describes, and keeps it for
    /// as long as the tracker stands still, which on an idle project is for
    /// ever. `bdi` would accept the edit, tell the collector about it, and
    /// draw nothing for it.
    #[test]
    fn a_root_the_reader_has_just_named_is_drawn_though_the_tracker_has_not_moved() {
        let trackers = dunwich();
        let before = one_project();
        let after = one_project_with_a_root_named();

        let first = refresh_project(
            &trackers,
            &before.projects[0],
            &before,
            &[],
            true,
            None,
            &[],
            true,
            None,
            now(),
        )
        .expect("the tracker answers every call");
        let Refresh::Read { at, .. } = first else {
            panic!("a project nothing has read is read in full")
        };

        let refreshed = refresh_project(
            &trackers,
            &after.projects[0],
            &after,
            &[],
            true,
            at.as_deref(),
            &[],
            true,
            None,
            now(),
        )
        .expect("the tracker answers every call");

        let Refresh::Read { work, .. } = refreshed else {
            panic!("the cascade was skipped against a read taken before the reader named the root")
        };
        let roots: Vec<&str> = work.roots.iter().map(|(root, _)| root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7", "dun-7.1"],
            "and the tree the reader asked for is one of them"
        );
    }

    /// A root config names is a root whether or not an edge places it. The
    /// rule reads what the tracker said, and config is not the tracker.
    #[test]
    fn a_root_config_names_is_a_root_even_where_an_edge_places_it() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["dun-c3"]
"#
        ))
        .expect("the config parses");
        let tracker = dunwich_holding(CHAIN_OF_PARENTLESS);

        let work = read_project(
            &tracker,
            || tracker.all(),
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            now(),
        )
        .expect("the tracker answers every call");

        let roots: Vec<&str> = work.roots.iter().map(|(root, _)| root.as_str()).collect();
        assert_eq!(roots, vec!["dun-c1", "dun-c3"]);
    }

    /// A pane naming a bead the chain buries. Its climb ends at a parentless
    /// bead like any other, so it takes its place in the tree rather than
    /// being stood up beside it — and standing it up is the duplication
    /// Graeme pointed at, because the bead a pane names is exactly the one he
    /// saw drawn under every ancestor as well.
    ///
    /// What keeps it on the screen is the fold: a line rests open when
    /// something live is beneath it. What stops being true is that the bead
    /// being worked is near the top of the forest, which is a rule of its own
    /// if it is wanted.
    #[test]
    fn a_pane_naming_a_buried_bead_draws_it_where_the_tree_puts_it() {
        let watching = Provider::holding(vec![named(
            pane("w:p1", DUNWICH, PaneStatus::Working),
            "dun-c5",
        )]);
        let trackers = dunwich_with(dunwich_holding(CHAIN_OF_PARENTLESS));

        let snap = run(&one_project(), &watching, &trackers, Filter::All, now());

        assert!(drawn(&snap, "dun-c5"), "the bead the pane names is drawn");
        assert_eq!(drawings(&snap, "dun-c5"), 1);
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-c1"],
            "a pane on a buried bead does not stand it up beside its own tree"
        );
    }

    /// The gap `codex review` found in `bdi-7ao.49`, and the other end of the
    /// same shortfall. A closed bead hangs under two parents: one the answer
    /// has lost, one it holds. The edge it kept places it, so nothing nests
    /// it *nowhere* — and the parent that kept it is closed, so no rule of
    /// unfinished work discovers that either. The whole component sat off the
    /// screen, drawn in no tree and reported in none.
    #[test]
    fn a_component_nothing_discovered_is_drawn_from_its_top() {
        let component = r#"[{"id":"dun-5","title":"the parent it was moved to","status":"closed",
                             "priority":2,"issue_type":"task"},
                            {"id":"dun-5.1","title":"moved off a parent that is gone",
                             "status":"closed",
                             "dependencies":[{"depends_on_id":"dun-404","type":"parent-child"},
                                             {"depends_on_id":"dun-5","type":"parent-child"}],
                             "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(component)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-5"]);
        let component = rooted_at(&snap, "dun-5");
        assert_eq!(
            component
                .beads
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dun-5", "dun-5.1"],
            "the bead that lost its place is drawn where its surviving edge puts it"
        );
        assert_eq!(
            component.orphaned_dependencies,
            vec!["dun-5.1".to_string()],
            "and the tree that draws it is the one that reports it"
        );
    }

    /// The same component, with a loop in it above the bead that lost its
    /// place. A loop has no top, and the bead the climb started from is not
    /// one: a tree rooted there draws what is under it and leaves the loop it
    /// hangs from off the screen — the whole thing this rule exists to stop.
    #[test]
    fn a_component_whose_top_is_a_loop_is_drawn_from_inside_the_loop() {
        let looping = r#"[{"id":"dun-9","title":"each other's parent","status":"closed",
                           "dependencies":[{"depends_on_id":"dun-9b","type":"parent-child"}],
                           "priority":2,"issue_type":"epic"},
                          {"id":"dun-9b","title":"and the other way round","status":"closed",
                           "dependencies":[{"depends_on_id":"dun-9","type":"parent-child"}],
                           "priority":2,"issue_type":"epic"},
                          {"id":"dun-9.1","title":"under the loop, and off a parent that is gone",
                           "status":"closed",
                           "dependencies":[{"depends_on_id":"dun-9","type":"parent-child"},
                                           {"depends_on_id":"dun-404","type":"parent-child"}],
                           "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(looping)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-9"]);
        let component = rooted_at(&snap, "dun-9");
        assert_eq!(
            component
                .beads
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dun-9", "dun-9.1", "dun-9b"],
            "every bead in the component is drawn, loop included"
        );
        assert_eq!(
            component.cycles,
            vec!["dun-9".to_string()],
            "and the loop is reported where it was cut"
        );
        assert_eq!(component.orphaned_dependencies, vec!["dun-9.1".to_string()]);
    }

    /// The same again, where the bead hangs under a loop *and* under
    /// something with a top of its own. The top draws the bead, so the bead
    /// is placed and reported — and the loop it also hangs from is still
    /// nowhere, because a tree only ever walks downward. Every bead the climb
    /// reached has to end up on the screen, not just the one it started at.
    #[test]
    fn a_loop_over_a_bead_is_drawn_even_where_another_parent_has_a_top() {
        let both_ways = r#"[{"id":"dun-6","title":"a top of its own","status":"closed",
                             "priority":2,"issue_type":"epic"},
                            {"id":"dun-6c","title":"each other's parent","status":"closed",
                             "dependencies":[{"depends_on_id":"dun-6d","type":"parent-child"}],
                             "priority":2,"issue_type":"epic"},
                            {"id":"dun-6d","title":"and the other way round","status":"closed",
                             "dependencies":[{"depends_on_id":"dun-6c","type":"parent-child"}],
                             "priority":2,"issue_type":"epic"},
                            {"id":"dun-6.1","title":"under both, and off a parent that is gone",
                             "status":"closed",
                             "dependencies":[{"depends_on_id":"dun-6","type":"parent-child"},
                                             {"depends_on_id":"dun-6c","type":"parent-child"},
                                             {"depends_on_id":"dun-404","type":"parent-child"}],
                             "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(both_ways)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let ids = |root: &str| {
            rooted_at(&snap, root)
                .beads
                .iter()
                .map(|n| n.id.to_string())
                .collect::<Vec<_>>()
        };
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-6", "dun-6c"]);
        assert_eq!(ids("dun-6"), vec!["dun-6", "dun-6.1"]);
        assert_eq!(
            ids("dun-6c"),
            vec!["dun-6c", "dun-6.1", "dun-6d"],
            "the loop the top could not reach is drawn from inside itself"
        );
    }

    /// And no more of them than that. Reaching a loop means standing a bead
    /// up for it, and the bead the loop stands over can be the one reached
    /// first — leaving two roots where the second's tree already draws the
    /// first, and every bead in it on the screen twice.
    #[test]
    fn a_top_another_top_already_draws_is_not_a_root_as_well() {
        let under_a_loop = r#"[{"id":"dun-2a","title":"under the loop, off a parent that is gone",
                                "status":"closed",
                                "dependencies":[{"depends_on_id":"dun-2c","type":"parent-child"},
                                                {"depends_on_id":"dun-404","type":"parent-child"}],
                                "priority":2,"issue_type":"task"},
                               {"id":"dun-2c","title":"each other's parent","status":"closed",
                                "dependencies":[{"depends_on_id":"dun-2d","type":"parent-child"}],
                                "priority":2,"issue_type":"epic"},
                               {"id":"dun-2d","title":"and the other way round","status":"closed",
                                "dependencies":[{"depends_on_id":"dun-2c","type":"parent-child"}],
                                "priority":2,"issue_type":"epic"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(under_a_loop)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7", "dun-2c"],
            "one root draws the whole component, so it is the only one"
        );
        assert_eq!(
            rooted_at(&snap, "dun-2c")
                .beads
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dun-2c", "dun-2a", "dun-2d"]
        );
    }

    /// An edge kind `bdi` does not know nests nothing, so a target it names
    /// and the answer has lost takes no place away. The bead is where it
    /// always was — nowhere, if nothing discovered it — and standing it up as
    /// a root for having named a lost id would put a bead no rule found on
    /// the screen.
    #[test]
    fn a_bead_whose_absent_dependency_would_have_nested_nothing_is_not_a_root() {
        let unrelated = r#"[{"id":"dun-2","title":"found by work that is gone","status":"closed",
                             "dependencies":[{"depends_on_id":"dun-404","type":"discovered-by"}],
                             "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(unrelated)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7"]);
    }

    /// A blocker the answer has lost would have been drawn *under* the bead
    /// waiting on it, not over it. So nothing about where that bead is drawn
    /// went missing with it, and it is where it always was.
    #[test]
    fn a_bead_whose_absent_dependency_would_have_hung_beneath_it_is_not_a_root() {
        let waiting = r#"[{"id":"dun-2","title":"waiting on work that is gone","status":"closed",
                           "dependencies":[{"depends_on_id":"dun-404","type":"blocks"}],
                           "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(waiting)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7"]);
    }

    /// The narrowing this rule turns on. A bead that lost one edge and kept
    /// another is placed by the one it kept, and a tree already draws it —
    /// so drawing it again as a root of its own would put it on the screen
    /// twice and count it twice.
    #[test]
    fn a_bead_a_tree_already_draws_is_not_made_a_root_as_well() {
        let also_waiting = r#"[{"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
                                "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"},
                                                {"depends_on_id":"dun-404","type":"parent-child"}],
                                "priority":2,"issue_type":"task",
                                "metadata":{"agent_pane":"w:p1"}}]"#;
        let trackers = dunwich_with(dunwich_holding(&DUNWICH_TREE.replace(
            r#"{"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task",
       "metadata":{"agent_pane":"w:p1"}}"#,
            also_waiting
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']'),
        )));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7"],
            "one tree draws it, so one tree reports it"
        );
        assert_eq!(
            snap.trees[0].orphaned_dependencies,
            vec!["dun-7.1".to_string()]
        );
    }

    /// A bead the lost bead's own tree draws is not a second root either,
    /// however many edges it lost of its own.
    #[test]
    fn a_bead_under_a_lost_bead_is_drawn_under_it_rather_than_beside_it() {
        let lost = r#"[{"id":"dun-3","title":"its parent was deleted","status":"closed",
                        "dependencies":[{"depends_on_id":"dun-404","type":"parent-child"}],
                        "priority":2,"issue_type":"task"},
                       {"id":"dun-3.1","title":"under it, waiting on more","status":"closed",
                        "dependencies":[{"depends_on_id":"dun-3","type":"parent-child"},
                                        {"depends_on_id":"dun-405","type":"parent-child"}],
                        "priority":2,"issue_type":"task"}]"#;
        let trackers = dunwich_with(dunwich_tracker().also(beads(lost)));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7", "dun-3"]);
        let lost = rooted_at(&snap, "dun-3");
        assert_eq!(
            lost.beads.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            vec!["dun-3", "dun-3.1"]
        );
        assert_eq!(
            lost.orphaned_dependencies,
            vec!["dun-3".to_string(), "dun-3.1".to_string()]
        );
    }

    /// A closed bead above unfinished children is the normal healthy shape of
    /// this tree, and discovery never sees one. Every row carries the bead's
    /// own parent, so the climb past it is answered from the read already in
    /// hand: one read is its three questions and nothing more, however many
    /// beads share the parent.
    #[test]
    fn a_closed_parent_over_open_work_costs_the_tracker_no_further_question() {
        let trackers = dunwich_with(dunwich_holding(CLOSED_OVER_OPEN_WORK));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert_eq!(snap.trees[0].root, "dun-7");
        let mut asked = trackers.tracker("dunwich").asked();
        asked.sort();
        assert_eq!(
            asked,
            vec![Asked::All, Asked::Ready, Asked::Blocked],
            "a parent the listing already carries is not asked for again"
        );
    }

    /// Dunwich's tree after a write: the feeder cable retitled, a third task
    /// filed, and the dish retitled too, which the tracker's diff does not
    /// name so that a read laid over the standing one keeps the old title.
    const DUNWICH_MOVED: &str = r#"[
      {"id":"dun-7","title":"lift the ground station","status":"in_progress",
       "priority":1,"issue_type":"epic"},
      {"id":"dun-7.1","title":"the dish as nobody said it changed","status":"in_progress",
       "parent":"dun-7","dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task","metadata":{"agent_pane":"w:p1"}},
      {"id":"dun-7.2","title":"bury the feeder cable","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"},
      {"id":"dun-7.3","title":"paint the mast","status":"open","parent":"dun-7",
       "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
       "priority":2,"issue_type":"task"}
    ]"#;

    /// One wisp under the epic, which bd keeps apart from its other beads.
    const DUNWICH_WISP: &str = r#"[
      {"id":"dun-wisp-1","title":"check the dish","status":"open","ephemeral":true,
       "priority":2,"issue_type":"task"}
    ]"#;

    /// The read a refresh of `tracker` leaves standing, for the next refresh
    /// to be compared against.
    fn standing_after(trackers: &Fakes) -> ReadAt {
        let cfg = one_project();
        let Refresh::Read { at, .. } = refresh_project(
            trackers,
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            None,
            &[],
            true,
            None,
            now(),
        )
        .expect("the tracker answers every call") else {
            panic!("a project nothing has read is read in full")
        };
        *at.expect("a probed read stands")
    }

    /// What a refresh of `trackers` reads over `standing`.
    fn read_over(trackers: &Fakes, standing: &ReadAt) -> ProjectWork {
        let cfg = one_project();
        let Refresh::Read { work, .. } = refresh_project(
            trackers,
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            Some(standing),
            &[],
            true,
            None,
            now(),
        )
        .expect("the tracker answers every call") else {
            panic!("a moved tracker is read")
        };
        *work
    }

    /// One refresh of `trackers` over `standing`, its journal asked only for
    /// its end.
    fn refreshed_over(trackers: &Fakes, standing: Option<&ReadAt>) -> Result<Refresh, OpenFailure> {
        let cfg = one_project();
        refresh_project(
            trackers,
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            standing,
            &[],
            true,
            None,
            now(),
        )
    }

    fn torn() -> RunFailure {
        RunFailure::parse("bd", "a torn line")
    }

    fn titles(work: &ProjectWork) -> BTreeMap<&str, &str> {
        work.beads
            .iter()
            .map(|bead| (bead.id.as_str(), bead.title.as_str()))
            .collect()
    }

    /// A moved tracker that can say which beads changed since the standing
    /// read is asked for those beads alone, and the rest stand as read.
    #[test]
    fn a_moved_tracker_is_asked_only_for_the_beads_that_changed() {
        let standing = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
        let trackers = dunwich_with(
            dunwich_holding(DUNWICH_MOVED)
                .moved()
                .at_commit("c2")
                .changing(&["dun-7.2", "dun-7.3"]),
        );

        let work = read_over(&trackers, &standing);

        assert_eq!(
            titles(&work),
            BTreeMap::from([
                ("dun-7", "lift the ground station"),
                ("dun-7.1", "re-point the dish"),
                ("dun-7.2", "bury the feeder cable"),
                ("dun-7.3", "paint the mast"),
            ])
        );
        let mut asked = trackers.tracker("dunwich").asked();
        asked.sort();
        assert_eq!(
            asked,
            vec![
                Asked::Fingerprint,
                Asked::Ready,
                Asked::Blocked,
                Asked::Changed,
                Asked::Uncommitted,
                Asked::Among
            ],
            "the whole tracker was not asked for"
        );
    }

    /// A changed bead the tracker no longer holds was deleted, and a wisp
    /// stands only as long as the tracker still answers with it.
    #[test]
    fn a_changed_bead_or_a_wisp_the_tracker_no_longer_holds_is_gone() {
        let standing = standing_after(&dunwich_with(
            dunwich_tracker().also(beads(DUNWICH_WISP)).at_commit("c1"),
        ));
        let trackers = dunwich_with(
            Fake::holding(beads(DUNWICH_TREE).into_iter().take(2).collect())
                .moved()
                .at_commit("c2")
                .changing(&["dun-7.2"]),
        );

        let work = read_over(&trackers, &standing);

        assert_eq!(
            titles(&work).into_keys().collect::<Vec<_>>(),
            vec!["dun-7", "dun-7.1"]
        );
    }

    /// A bead that differed from its commit when it was read, or differs from
    /// the commit the tracker now stands at, is read again though the diff
    /// from the standing read's commit no longer names it: a change undone
    /// before it was committed, or a lease let go, leaves no diff behind.
    #[test]
    fn a_bead_apart_from_its_commit_is_read_again_once_the_tracker_moves() {
        let cases = [
            (
                "apart when read",
                dunwich_tracker()
                    .at_commit("c1")
                    .with_uncommitted(&["dun-7.1"]),
                dunwich_holding(DUNWICH_MOVED)
                    .moved()
                    .at_commit("c1")
                    .changing(&[]),
            ),
            (
                "apart now",
                dunwich_tracker().at_commit("c1"),
                dunwich_holding(DUNWICH_MOVED)
                    .moved()
                    .at_commit("c2")
                    .changing(&[])
                    .with_uncommitted(&["dun-7.1"]),
            ),
        ];
        for (why, before, after) in cases {
            let standing = standing_after(&dunwich_with(before));
            let trackers = dunwich_with(after);

            let work = read_over(&trackers, &standing);

            assert_eq!(
                titles(&work)["dun-7.1"],
                "the dish as nobody said it changed",
                "{why}"
            );
            assert!(
                !trackers.tracker("dunwich").asked().contains(&Asked::All),
                "{why}"
            );
        }
    }

    /// What a refresh of `trackers` reads over `standing`, with the journal
    /// read after `since`.
    fn read_over_since(trackers: &dyn Trackers, standing: &ReadAt, since: u64) -> Refresh {
        let cfg = one_project();
        refresh_project(
            trackers,
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            Some(standing),
            &[],
            true,
            Some(since),
            now(),
        )
        .expect("the tracker answers every call")
    }

    /// The diff is asked beside the journal rather than after it, so a write
    /// landing between the two is journalled with no diff naming its bead.
    /// Each bead a record names is read again all the same, which keeps every
    /// record passed on with a bead read at least as new as it. A dependency
    /// moves the row at both its ends, so a record of one names both.
    #[test]
    fn a_bead_the_journal_names_is_read_again_though_no_diff_names_it() {
        let cases = [
            (
                "the bead a record is about",
                serde_json::json!({ "seq": 4, "op": "update", "issue_id": "dun-7.1" }),
            ),
            (
                "the bead a dependency record points at",
                serde_json::json!({ "seq": 4, "op": "dep_add", "issue_id": "dun-7",
                                    "dep": { "kind": "blocks", "target": "dun-7.1" } }),
            ),
            (
                "the bead a removed dependency pointed at",
                serde_json::json!({ "seq": 4, "op": "dep_remove", "issue_id": "dun-7",
                                    "dep": { "kind": "blocks", "target": "dun-7.1" } }),
            ),
        ];
        for (why, record) in cases {
            let standing = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
            let trackers = dunwich_with(
                dunwich_holding(DUNWICH_MOVED)
                    .moved()
                    .at_commit("c2")
                    .changing(&[])
                    .journalling(vec![record]),
            );

            let Refresh::Read { work, .. } = read_over_since(&trackers, &standing, 3) else {
                panic!("a moved tracker is read")
            };

            assert_eq!(
                titles(&work)["dun-7.1"],
                "the dish as nobody said it changed",
                "{why}"
            );
            let asked = trackers.tracker("dunwich").asked();
            assert!(!asked.contains(&Asked::All), "{why}: {asked:?}");
            let at = |question: Asked| {
                asked
                    .iter()
                    .position(|was| *was == question)
                    .unwrap_or_else(|| panic!("{why}: {question:?} is asked: {asked:?}"))
            };
            for bead_read in [Asked::Among, Asked::Ready, Asked::Blocked] {
                assert!(at(Asked::Events(3)) < at(bead_read), "{why}: {asked:?}");
            }
        }
    }

    /// The journal and both diffs need nothing from each other, so a moved
    /// read pays for the slowest of them rather than all three.
    #[test]
    fn a_moved_read_asks_its_journal_and_its_diffs_together() {
        let standing = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
        let trackers = Meeting {
            inner: dunwich_holding(DUNWICH_MOVED)
                .moved()
                .at_commit("c2")
                .changing(&["dun-7.2"])
                .journalling(Vec::new()),
            at: Rendezvous::of(["events", "changed_since", "uncommitted"]),
        };

        read_over_since(&trackers, &standing, 0);

        assert_eq!(trackers.at.waited_alone(), Vec::<String>::new());
    }

    /// A write the journal does not carry, landing after the diffs and before
    /// the bead reads, is missed by that read. The read stands at the commit
    /// its probe found, which is before the write, so the next read's diff
    /// names the bead and that read shows it.
    #[test]
    fn a_write_the_journal_misses_between_the_diffs_and_the_bead_reads_shows_on_the_next_read() {
        let standing = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
        let trackers = WrittenBehind {
            before: dunwich_tracker(),
            after: dunwich_holding(DUNWICH_MOVED),
            written: AtomicBool::new(false),
            probed_since: AtomicBool::new(false),
        };

        let Refresh::Read { at, work, .. } = read_over_since(&trackers, &standing, 0) else {
            panic!("a moved tracker is read")
        };
        assert_eq!(titles(&work)["dun-7.1"], "re-point the dish");

        let at = at.expect("a probed read stands");
        let Refresh::Read { work, .. } = read_over_since(&trackers, &at, 0) else {
            panic!("a tracker moved by the write is read")
        };
        assert_eq!(
            titles(&work)["dun-7.1"],
            "the dish as nobody said it changed"
        );
        assert!(!trackers.after.asked().contains(&Asked::All));
    }

    /// Dunwich's tracker, moved from the standing read's `c1` to `c2`, which
    /// a writer that keeps no journal writes to once a read has asked its
    /// diffs and before it reads its beads: it retitles the dish and commits
    /// `c3`.
    ///
    /// As bd's does, it stands at the commit its last probe found, and its
    /// diff names the dish only from a commit before the write.
    struct WrittenBehind {
        before: Fake,
        after: Fake,
        written: AtomicBool,
        probed_since: AtomicBool,
    }

    impl WrittenBehind {
        fn now(&self) -> &Fake {
            if self.written.load(Ordering::SeqCst) {
                &self.after
            } else {
                &self.before
            }
        }
    }

    impl Tracker for WrittenBehind {
        fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
            let written = self.written.load(Ordering::SeqCst);
            self.probed_since.store(written, Ordering::SeqCst);
            let fingerprint = if written { "c3c3" } else { "c2c2" };
            Some(Ok(fingerprint.to_string()))
        }

        fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
            Tracker::all(self.now())
        }

        fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
            Tracker::ready(self.now())
        }

        fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
            Tracker::blocked(self.now())
        }

        fn commit(&self) -> Option<String> {
            let commit = if self.probed_since.load(Ordering::SeqCst) {
                "c3"
            } else {
                "c2"
            };
            Some(commit.to_string())
        }

        fn changed_since(
            &self,
            commit: &str,
            _fingerprint: &str,
        ) -> Result<Option<BTreeSet<String>>, RunFailure> {
            let before_the_write = ["c1", "c2"].contains(&commit);
            Ok(Some(
                (self.written.load(Ordering::SeqCst) && before_the_write)
                    .then(|| "dun-7.1".to_string())
                    .into_iter()
                    .collect(),
            ))
        }

        fn uncommitted(&self) -> Result<Option<BTreeSet<String>>, RunFailure> {
            Ok(Some(BTreeSet::new()))
        }

        fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
            self.written.store(true, Ordering::SeqCst);
            Tracker::among(self.now(), ids)
        }

        fn events(&self, since: u64) -> Option<Result<Vec<Value>, RunFailure>> {
            Tracker::events(self.now(), since)
        }

        fn events_head(&self) -> Option<Result<u64, RunFailure>> {
            Tracker::events_head(self.now())
        }
    }

    impl Trackers for WrittenBehind {
        fn of(&self, _: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            Ok(Box::new(self))
        }
    }

    /// Whatever stops the tracker saying what changed has it read in full.
    #[test]
    fn a_tracker_that_cannot_say_what_changed_is_read_in_full() {
        let cases = [
            (
                "no commit stood",
                dunwich_tracker(),
                dunwich_tracker().moved().changing(&[]),
            ),
            (
                "the tracker could not say",
                dunwich_tracker().at_commit("c1"),
                dunwich_tracker().moved().at_commit("c2"),
            ),
            (
                "the tracker could not say what differs from its commit",
                dunwich_tracker().at_commit("c1"),
                dunwich_tracker()
                    .moved()
                    .at_commit("c2")
                    .changing(&[])
                    .without_a_diff_from_its_commit(),
            ),
            (
                "the standing read could not say what differed from its commit",
                dunwich_tracker()
                    .at_commit("c1")
                    .without_a_diff_from_its_commit(),
                dunwich_tracker().moved().at_commit("c2").changing(&[]),
            ),
        ];
        for (why, before, after) in cases {
            let standing = standing_after(&dunwich_with(before));
            let trackers = dunwich_with(after);

            read_over(&trackers, &standing);

            let asked = trackers.tracker("dunwich").asked();
            assert!(asked.contains(&Asked::All), "{why}: {asked:?}");
            assert!(!asked.contains(&Asked::Among), "{why}: {asked:?}");
        }
    }

    /// A server too slow to answer a small question is not asked the largest
    /// one instead.
    #[test]
    fn a_call_that_fails_over_a_standing_read_ends_the_read() {
        for question in [
            Asked::Fingerprint,
            Asked::Changed,
            Asked::Uncommitted,
            Asked::Among,
        ] {
            let standing = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
            let failure = failing(FailureKind::Unavailable);
            let trackers = dunwich_with(
                dunwich_tracker()
                    .moved()
                    .at_commit("c2")
                    .changing(&["dun-7.1"])
                    .failing(question, failure.clone()),
            );

            let ended = refreshed_over(&trackers, Some(&standing)).err();

            assert_eq!(ended, Some(OpenFailure::Refused(failure)), "{question:?}");
            let asked = trackers.tracker("dunwich").asked();
            assert!(!asked.contains(&Asked::All), "{question:?}: {asked:?}");
        }
    }

    /// Read whole here, the tracker would leave nothing to compare with and
    /// be read whole again at the next refresh.
    #[test]
    fn a_first_read_whose_server_does_not_answer_a_small_question_is_not_made() {
        for question in [Asked::Fingerprint, Asked::Uncommitted] {
            let unanswered = a_failed_dial("bd sql");
            let trackers = dunwich_with(
                dunwich_tracker()
                    .at_commit("c1")
                    .failing(question, unanswered.clone()),
            );

            let ended = refreshed_over(&trackers, None).err();

            assert_eq!(
                ended,
                Some(OpenFailure::Refused(unanswered)),
                "{question:?}"
            );
            let asked = trackers.tracker("dunwich").asked();
            assert!(!asked.contains(&Asked::All), "{question:?}: {asked:?}");
        }
    }

    /// A tracker that answers the diff with something `bdi` cannot read is
    /// read whole each time it moves, and never lost for want of the diff.
    #[test]
    fn a_tracker_whose_diff_cannot_be_read_is_read_in_full_each_time_it_moves() {
        let unreadable = |tracker: Fake| dunwich_with(tracker.failing(Asked::Uncommitted, torn()));
        let first = unreadable(dunwich_tracker().at_commit("c1"));
        let Ok(Refresh::Read { at, .. }) = refreshed_over(&first, None) else {
            panic!("a project nothing has read is read in full")
        };

        let moved = unreadable(dunwich_tracker().moved().at_commit("c2").changing(&[]));
        let again = refreshed_over(&moved, at.as_deref());

        assert!(matches!(again, Ok(Refresh::Read { .. })));
        for trackers in [first, moved] {
            assert!(trackers.tracker("dunwich").asked().contains(&Asked::All));
        }
    }

    /// A read of the tracker the config named before says nothing of the one
    /// it names now, so that one's first read is judged as any first read is.
    #[test]
    fn a_project_moved_to_another_tracker_is_read_in_full_where_its_diff_cannot_be_read() {
        let mut elsewhere = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
        elsewhere.project.path = "/srv/elsewhere".into();
        let trackers = dunwich_with(
            dunwich_tracker()
                .at_commit("c2")
                .failing(Asked::Uncommitted, torn()),
        );

        let read = refreshed_over(&trackers, Some(&elsewhere));

        assert!(matches!(read, Ok(Refresh::Read { .. })));
        assert!(trackers.tracker("dunwich").asked().contains(&Asked::All));
    }

    /// The beads were read, so the next refresh asks for what changed since
    /// them, and asks the journal again though nothing has moved.
    #[test]
    fn a_read_whose_journal_would_not_answer_is_compared_with_and_never_stood_on() {
        let standing = standing_after(&dunwich_with(dunwich_tracker().at_commit("c1")));
        let at_c2 = || {
            dunwich_holding(DUNWICH_MOVED)
                .moved()
                .at_commit("c2")
                .changing(&["dun-7.2"])
        };
        let unread = dunwich_with(at_c2().failing(Asked::Events(3), torn()));
        let Refresh::Read { at, journal, .. } = read_over_since(&unread, &standing, 3) else {
            panic!("a moved tracker is read")
        };
        assert!(matches!(journal, Some(Err(_))));

        let answering = dunwich_with(at_c2().journalling(Vec::new()));
        let again = read_over_since(&answering, &at.expect("the beads were read"), 3);

        assert!(matches!(
            again,
            Refresh::Read {
                journal: Some(Ok(_)),
                ..
            }
        ));
        for trackers in [unread, answering] {
            let asked = trackers.tracker("dunwich").asked();
            assert!(!asked.contains(&Asked::All), "{asked:?}");
        }
    }

    /// The same for a first read, whose journal is asked only for its end.
    #[test]
    fn a_first_read_whose_journal_would_not_answer_is_not_stood_on() {
        let trackers = dunwich_with(
            dunwich_tracker()
                .at_commit("c1")
                .changing(&[])
                .failing(Asked::EventsHead, torn()),
        );
        let Ok(Refresh::Read { at, journal, .. }) = refreshed_over(&trackers, None) else {
            panic!("a project nothing has read is read in full")
        };
        assert!(matches!(journal, Some(Err(_))));

        let again = refreshed_over(&trackers, at.as_deref());

        assert!(matches!(again, Ok(Refresh::Read { .. })));
        let asked = trackers.tracker("dunwich").asked();
        let in_full = asked.iter().filter(|was| **was == Asked::All).count();
        assert_eq!(in_full, 1, "{asked:?}");
    }

    /// The defect this rule replaces. Every seat stood down, so nothing was
    /// `in_progress` or `blocked`, so discovery found no bead, so no root, so
    /// the effort was not drawn at all — and whichever epic held the one bead
    /// still claimed was drawn in its place.
    #[test]
    fn an_effort_is_drawn_from_the_open_work_under_it_with_nobody_on_it() {
        let trackers = dunwich_with(dunwich_holding(
            r#"[{"id":"dun-7","title":"lift the ground station","status":"open",
                 "priority":1,"issue_type":"epic"},
                {"id":"dun-7.2","title":"lay the feeder cable","status":"open","parent":"dun-7",
                 "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
                 "priority":2,"issue_type":"task"}]"#,
        ));

        let snap = run(&one_project(), &no_panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7"]);
    }

    /// A parent chain that loops has no top. Stopping where it repeats keeps
    /// the bead visible rather than hanging on it.
    #[test]
    fn a_parent_chain_that_loops_stops_where_it_repeats() {
        // Both ends of the loop, because a climb stops below a parent this
        // read does not hold — and then the cycle guard, not the cycle,
        // would be what this test never reaches.
        let trackers = dunwich_with(dunwich_holding(
            r#"[{"id":"dun-7","title":"lift the ground station","status":"closed","parent":"dun-7.1",
                 "priority":1,"issue_type":"epic"},
                {"id":"dun-7.1","title":"re-point the dish","status":"in_progress","parent":"dun-7",
                 "priority":2,"issue_type":"task"}]"#,
        ));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert_eq!(snap.trees.len(), 1);
        assert_eq!(snap.trees[0].root, "dun-7.1");
    }

    #[test]
    fn a_root_named_in_config_joins_the_discovered_ones_without_duplicating_them() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["dun-7", "dun-4"]
"#
        ))
        .expect("the config parses");
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));

        let snap = run(&cfg, &panes(), &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7", "dun-4"],
            "the root config and discovery both name is drawn once"
        );
    }

    /// An edge naming the project it sits in, and a bead there, is the
    /// project's own as an unprefixed edge is. One naming another project, or
    /// a bead its own project lacks, keeps the name.
    #[test]
    fn an_edge_naming_its_own_project_is_read_as_an_unprefixed_edge() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
"#
        ))
        .expect("the config parses");
        let rows = r#"[{"id":"dun-1","title":"t","status":"open","dependencies":[
          {"depends_on_id":"ferry:fer-1","type":"blocks"},
          {"depends_on_id":"dunwich:dun-2","type":"blocks"},
          {"depends_on_id":"dunwich:dun-9","type":"blocks"}]},
          {"id":"dun-2","title":"u","status":"open"}]"#;
        let beads = crate::collect::bd::parse_shared_beads(rows).expect("the rows parse");

        let read = with_own_edges_unprefixed(&beads, &cfg.projects[0].name);

        let named: Vec<(&str, Option<&str>)> = read[0]
            .dependencies
            .iter()
            .map(|dependency| (dependency.on.as_str(), dependency.project.as_deref()))
            .collect();
        assert_eq!(
            named,
            vec![
                ("fer-1", Some("ferry")),
                ("dun-2", None),
                ("dun-9", Some("dunwich"))
            ]
        );
    }

    /// The standing read is reused by the next refresh, so it keeps each edge
    /// as the tracker wrote it.
    #[test]
    fn a_read_keeps_an_edge_naming_its_own_project_as_the_tracker_wrote_it() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"
"#
        ))
        .expect("the config parses");
        let rows = r#"[{"id":"dun-1","title":"t","status":"open","dependencies":[
          {"depends_on_id":"dunwich:dun-2","type":"blocks"}]},
          {"id":"dun-2","title":"u","status":"open"}]"#;
        let tracker = dunwich_tracker().also(beads(rows));

        let work = read_project(
            &tracker,
            || tracker.all(),
            &cfg.projects[0],
            &cfg,
            &[],
            true,
            now(),
        )
        .expect("the tracker answers every call");

        let waiting = work.beads.iter().find(|bead| bead.id == "dun-1");
        assert_eq!(
            waiting.map(|bead| bead.dependencies[0].project.as_deref()),
            Some(Some("dunwich"))
        );
    }

    /// The key is `(project, id)`: a root named in config belongs to one
    /// tracker, and no other draws a tree for an id it was never given.
    /// Asking them all drew a tree per project claiming a healthy tracker was
    /// unreachable. That no tracker is *asked* about the id is the seam's
    /// shape: none of its four questions takes one.
    #[test]
    fn a_root_named_in_config_is_read_only_from_the_project_it_is_named_under() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[[projects]]
name = "ferry"
path = "{FERRY}"

[roots.explicit]
dunwich = ["dun-4"]
"#
        ))
        .expect("the config parses");
        let trackers = Fakes::default()
            .with("dunwich", colliding_tracker().also(beads(MAST_TREE)))
            .with("ferry", colliding_tracker());

        let snap = run(&cfg, &no_panes(), &trackers, Filter::All, now());

        let roots: Vec<(&str, &str)> = snap
            .trees
            .iter()
            .map(|t| (t.project.as_str(), t.root.as_str()))
            .collect();
        assert_eq!(
            roots,
            vec![("dunwich", "x-1"), ("dunwich", "dun-4"), ("ferry", "x-1")],
            "ferry draws no tree for a root dunwich was given"
        );
    }

    /// What this project's own tracker answered `bd list --all --json` with,
    /// captured rather than written: the ids a root is checked against are
    /// the ones a real answer carries.
    const A_CAPTURED_ANSWER: &str = include_str!("../../tests/fixtures/bd_list.json");

    /// The tracker answered every call and holds no bead of that id. That is
    /// a fact about the config, and a reader sent to look at the tracker is
    /// sent to the one thing that did nothing wrong.
    #[test]
    fn a_root_named_in_config_that_the_answer_does_not_hold_is_not_an_unreadable_tracker() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["bdi-404"]
"#
        ))
        .expect("the config parses");
        let trackers = dunwich_with(Fake::holding(beads(A_CAPTURED_ANSWER)));

        let snap = run(&cfg, &panes(), &trackers, Filter::All, now());

        assert!(
            snap.failed_projects.is_empty(),
            "the project's own tracker answered: {:?}",
            snap.failed_projects
        );
        assert_eq!(
            rooted_at(&snap, "bdi-404").tracker,
            TrackerState::RootNotFound
        );
        assert!(
            snap.trees.iter().all(|tree| !matches!(
                tree.tracker,
                TrackerState::Unreachable(TrackerFailure::Parse(_))
            )),
            "no tree blames the tracker's answer: {:?}",
            snap.trees
                .iter()
                .map(|tree| (tree.root.as_str(), tree.tracker.clone()))
                .collect::<Vec<_>>()
        );
    }

    // ---- a root named on the command line ------------------------------

    fn with_roots_on_the_command_line(cfg: Config, named: &[&str]) -> Config {
        let named: Vec<String> = named.iter().map(|root| root.to_string()).collect();
        cfg.with_roots_named_on_the_command_line(&named)
            .expect("every root names a project being read")
    }

    fn drawn_roots(snap: &Snapshot) -> Vec<(&str, &str)> {
        snap.trees
            .iter()
            .map(|t| (t.project.as_str(), t.root.as_str()))
            .collect()
    }

    /// A board started on the beads the command line names, focused on them
    /// as the screen is.
    fn focused_on_the_named(cfg: &Config) -> Collection {
        let mut board = Collection::default();
        board.focus_on(cfg.roots.named_beads());
        board
    }

    /// `bdi dunwich:dun-4` asks to be shown that tree, and the board focuses
    /// it. The read is the one an unnamed start makes, with the named tree in
    /// it even where nothing is open in it for discovery to find, and only
    /// the named tree is drawn until the focus is left.
    #[test]
    fn a_root_named_on_the_command_line_is_read_beside_the_ones_discovery_finds() {
        let cfg = with_roots_on_the_command_line(one_project(), &["dunwich:dun-4"]);
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));
        let mut board = focused_on_the_named(&cfg);

        let focused = board.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        board.focus_on(Vec::new());
        let left = board.redraw(&cfg, &panes(), &trackers, Filter::All, now());

        assert_eq!(drawn_roots(&focused), vec![("dunwich", "dun-4")]);
        assert_eq!(
            focused.out_of_focus,
            BTreeSet::from([crate::model::join::BeadKey {
                project: "dunwich".to_string(),
                id: "dun-7".to_string(),
            }])
        );
        assert_eq!(
            drawn_roots(&left),
            vec![("dunwich", "dun-7"), ("dunwich", "dun-4")]
        );
        assert!(left.out_of_focus.is_empty());
    }

    /// A board focused on one tree still reports a root that config names
    /// and the tracker lacks. The root has no tree to build, and the report
    /// is how a bead focused in it says why it is missing.
    #[test]
    fn a_root_config_names_that_the_tracker_lacks_is_reported_under_any_focus() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["dun-404"]
"#
        ))
        .expect("the config parses");
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));
        let mut board = Collection::default();
        board.focus_on([crate::model::join::BeadKey {
            project: "dunwich".to_string(),
            id: "dun-4".to_string(),
        }]);

        let snap = board.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(
            rooted_at(&snap, "dun-404").tracker,
            TrackerState::RootNotFound
        );
    }

    /// The bare form is the same root where only one project is read.
    #[test]
    fn a_bare_root_named_on_the_command_line_is_read_as_the_qualified_one_is() {
        let cfg = with_roots_on_the_command_line(one_project(), &["dun-4"]);
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));

        let snap = run(&cfg, &panes(), &trackers, Filter::All, now());

        assert_eq!(
            drawn_roots(&snap),
            vec![("dunwich", "dun-7"), ("dunwich", "dun-4")]
        );
    }

    /// The config's own roots are still read, so leaving the focus the named
    /// root starts in puts back the forest an unnamed start draws, and every
    /// collection after it keeps that forest current.
    #[test]
    fn a_root_named_on_the_command_line_leaves_the_roots_the_config_names() {
        let cfg = with_roots_on_the_command_line(one_project_with_a_root_named(), &["dun-4"]);
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));
        let unnamed = run(
            &one_project_with_a_root_named(),
            &panes(),
            &trackers,
            Filter::All,
            now(),
        );
        let mut board = focused_on_the_named(&cfg);

        let focused = board.collect(
            &cfg,
            &panes(),
            &trackers,
            &Wanted::Everything,
            Filter::All,
            now(),
        );
        board.focus_on(Vec::new());
        let left = board.redraw(&cfg, &panes(), &trackers, Filter::All, now());
        let retitled = dunwich_with(
            dunwich_holding(
                &DUNWICH_TREE.replace("lift the ground station", "lift the relay station"),
            )
            .also(beads(MAST_TREE))
            .moved(),
        );
        let later = board.collect(
            &cfg,
            &panes(),
            &retitled,
            &Wanted::Everything,
            Filter::All,
            now(),
        );

        assert_eq!(drawn_roots(&focused), vec![("dunwich", "dun-4")]);
        assert_eq!(
            focused.unattributed, unnamed.unattributed,
            "a pane on a bead in a tree the focus left out is still placed"
        );
        let mut expected = drawn_roots(&unnamed);
        expected.push(("dunwich", "dun-4"));
        expected.sort();
        let mut drawn = drawn_roots(&left);
        drawn.sort();
        assert_eq!(drawn, expected);
        assert_eq!(
            node(rooted_at(&later, "dun-7"), "dun-7").title,
            "lift the relay station"
        );
    }

    /// A bead below a root is focused where its root draws it, so what is read
    /// is the tree it is in rather than a second tree starting at the bead.
    #[test]
    fn a_bead_below_a_root_named_on_the_command_line_reads_the_tree_it_is_in() {
        let cfg = with_roots_on_the_command_line(one_project(), &["dun-7.1"]);
        let trackers = dunwich_with(dunwich_tracker());

        let snap = run(&cfg, &panes(), &trackers, Filter::All, now());

        assert_eq!(drawn_roots(&snap), vec![("dunwich", "dun-7")]);
    }

    /// A bead the tracker does not hold has no tree to focus, and is reported
    /// where its tree would be rather than dropped.
    #[test]
    fn a_root_named_on_the_command_line_that_the_tracker_lacks_is_reported() {
        let cfg = with_roots_on_the_command_line(one_project(), &["dun-404"]);
        let trackers = dunwich_with(dunwich_tracker());

        let snap = run(&cfg, &panes(), &trackers, Filter::All, now());

        assert_eq!(
            rooted_at(&snap, "dun-404").tracker,
            TrackerState::RootNotFound
        );
        assert!(drawn_roots(&snap).contains(&("dunwich", "dun-7")));
    }

    /// A root named under one project changes nothing about how another is
    /// read.
    #[test]
    fn a_project_the_command_line_names_no_root_in_is_read_as_before() {
        let cfg = with_roots_on_the_command_line(two_projects(), &["dunwich:dun-4"]);
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker().also(beads(MAST_TREE)))
            .with("ferry", colliding_tracker());

        let snap = run(&cfg, &no_panes(), &trackers, Filter::All, now());

        assert_eq!(
            drawn_roots(&snap),
            vec![("dunwich", "dun-7"), ("dunwich", "dun-4"), ("ferry", "x-1")]
        );
    }

    /// `--json` has no focus to start in, so it writes only the trees the
    /// named beads are in, where the root or a bead beneath it is named. A
    /// named bead the tracker lacks keeps the tree reporting it missing, and
    /// a project named nowhere is written as an unnamed run reads it.
    #[test]
    fn narrowing_to_the_named_beads_keeps_only_the_trees_they_are_in() {
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker().also(beads(MAST_TREE)))
            .with("ferry", colliding_tracker());
        for (named, kept) in [
            (
                vec!["dunwich:dun-4", "dunwich:dun-404"],
                vec![
                    ("dunwich", "dun-4"),
                    ("dunwich", "dun-404"),
                    ("ferry", "x-1"),
                ],
            ),
            (
                vec!["dunwich:dun-7.1"],
                vec![("dunwich", "dun-7"), ("ferry", "x-1")],
            ),
        ] {
            let cfg = with_roots_on_the_command_line(two_projects(), &named);
            let mut snap = run(&cfg, &no_panes(), &trackers, Filter::All, now());

            snap.narrow_to(&cfg.roots.named_beads());

            let mut drawn = drawn_roots(&snap);
            drawn.sort();
            assert_eq!(drawn, kept, "named {named:?}");
        }
    }

    /// `--project` decides which trackers are read and names no root, so the
    /// project it keeps is discovered as it always was.
    #[test]
    fn a_project_named_only_by_project_keeps_discovery() {
        let cfg = two_projects()
            .scoped_to(&["dunwich".to_string()])
            .expect("dunwich is configured");
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));

        let snap = run(&cfg, &panes(), &trackers, Filter::All, now());

        assert_eq!(drawn_roots(&snap), vec![("dunwich", "dun-7")]);
    }

    // ---- discovery rule 3: a root only a live pane names ----------------

    /// The only root a pane contributes, and the reason it exists: an agent
    /// working off-tree still appears, on a bead no bd status and no
    /// configured key reached. Such a tree has a live agent by construction,
    /// so the live-agent filter can never be what hides it.
    #[test]
    fn a_bead_named_only_by_a_live_pane_becomes_a_root() {
        let panes = Provider::holding(vec![
            pane("w:p1", DUNWICH, PaneStatus::Working),
            named(pane("w:p4", DUNWICH, PaneStatus::Working), "dun-4"),
        ]);
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));

        let snap = run(&one_project(), &panes, &trackers, Filter::LiveAgents, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7", "dun-4"],
            "the pane's bead joins the roots bd's own statuses found"
        );
        assert!(snap.hidden_trees.is_empty());
        let of_the_pane = snap
            .trees
            .iter()
            .find(|t| t.root == "dun-4")
            .expect("the pane's bead roots a tree");
        assert!(node(of_the_pane, "dun-4").agent.is_some());
    }

    /// `display_agent` is free text, so reading it as a bead id is a guess.
    /// A sentence is an id the read does not hold, so the guess names no
    /// root: the pane belongs in `unattributed`, and taking the whole tracker
    /// down for one is the opposite of degrading. The label is looked up in
    /// the read and never sent to the tracker, which the seam's shape holds:
    /// none of its four questions takes an id.
    #[test]
    fn a_pane_labelled_with_something_that_is_not_a_bead_costs_the_project_nothing() {
        let panes = Provider::holding(vec![named(
            pane("w:p4", DUNWICH, PaneStatus::Working),
            "reviewing the docs",
        )]);

        let snap = run(&one_project(), &panes, &dunwich(), Filter::All, now());

        assert!(
            snap.failed_projects.is_empty(),
            "a mislabelled pane is not a tracker outage"
        );
        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7"], "rules 1 and 2 are untouched");
        let loose: Vec<&str> = snap
            .unattributed
            .iter()
            .map(|p| p.pane.id.as_str())
            .collect();
        assert_eq!(loose, vec!["w:p4"], "the pane is reported, not dropped");
    }

    /// The pane names a bead, not a root. What joins the root set is the top
    /// of that bead's parent-child chain, so a pane sitting on a task deep in
    /// a tree draws the tree rather than a stray one-node root beside it.
    #[test]
    fn a_pane_naming_a_bead_inside_a_tree_contributes_that_tree_not_the_bead() {
        let panes = Provider::holding(vec![named(
            pane("w:p4", DUNWICH, PaneStatus::Working),
            "dun-7.3",
        )]);
        // Closed, so discovery never saw it — a seat writing up the bead it
        // has just finished still sits on one.
        let trackers = dunwich_with(dunwich_tracker().also(beads(
            r#"[{"id":"dun-7.3","title":"written up","status":"closed","parent":"dun-7",
                 "dependencies":[{"depends_on_id":"dun-7","type":"parent-child"}],
                 "priority":2,"issue_type":"task"}]"#,
        )));

        let snap = run(&one_project(), &panes, &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(
            roots,
            vec!["dun-7"],
            "climbed to its root, and deduped there"
        );
    }

    /// A pane names its bead by id alone, and prefixes are uncoordinated
    /// across trackers — so the root it contributes belongs to the project
    /// its directory sits in, and no other tracker's read is asked about the
    /// id. Both trackers hold a bead of that id, because a tracker that did
    /// not would draw no root for it whichever project the pane was put in.
    #[test]
    fn a_pane_contributes_its_root_only_to_the_project_it_sits_in() {
        let panes = Provider::holding(vec![named(
            pane("w:p4", DUNWICH, PaneStatus::Working),
            "dun-4",
        )]);
        let trackers = Fakes::default()
            .with("dunwich", colliding_tracker().also(beads(MAST_TREE)))
            .with("ferry", colliding_tracker().also(beads(MAST_TREE)));

        let snap = run(&two_projects(), &panes, &trackers, Filter::All, now());

        let roots: Vec<(&str, &str)> = snap
            .trees
            .iter()
            .map(|t| (t.project.as_str(), t.root.as_str()))
            .collect();
        assert_eq!(
            roots,
            vec![("dunwich", "dun-4"), ("dunwich", "x-1"), ("ferry", "x-1")],
            "ferry draws no tree for a bead no pane of its own named"
        );
    }

    /// A pane has to resolve to a project before the id it names means
    /// anything, because there is no tracker to ask otherwise. The tracker
    /// holds a bead of that id, so a pane wrongly placed in the project
    /// would draw a root for it.
    #[test]
    fn a_pane_under_no_configured_project_contributes_no_root() {
        let panes = Provider::holding(vec![named(
            pane("w:p4", "/srv/elsewhere", PaneStatus::Working),
            "dun-4",
        )]);
        let trackers = dunwich_with(dunwich_tracker().also(beads(MAST_TREE)));

        let snap = run(&one_project(), &panes, &trackers, Filter::All, now());

        let roots: Vec<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, vec!["dun-7"]);
    }

    // ---- what the tracker knows that the tree does not -------------------

    #[test]
    fn readiness_and_blockers_come_from_the_tracker_rather_than_from_status() {
        let snap = run(
            &one_project(),
            &panes(),
            &dunwich(),
            Filter::LiveAgents,
            now(),
        );
        let tree = &snap.trees[0];

        assert!(node(tree, "dun-7.2").ready, "the tracker named it ready");
        assert!(!node(tree, "dun-7.1").ready);
        assert_eq!(
            node(tree, "dun-7.1").blocked_by,
            vec!["dun-9".to_string()],
            "a blocker outside the tree still reaches the node"
        );
        assert!(node(tree, "dun-7.2").blocked_by.is_empty());
    }

    /// Dunwich's tracker, holding each question the rendezvous names until
    /// the rest of them have been asked as well.
    struct Meeting {
        inner: Fake,
        at: Rendezvous,
    }

    impl Tracker for Meeting {
        fn fingerprint(&self) -> Option<Result<String, RunFailure>> {
            Tracker::fingerprint(&self.inner)
        }

        fn all(&self) -> Result<Vec<Arc<Bead>>, RunFailure> {
            self.at.arrive("all");
            Tracker::all(&self.inner)
        }

        fn ready(&self) -> Result<BTreeSet<String>, RunFailure> {
            self.at.arrive("ready");
            Tracker::ready(&self.inner)
        }

        fn blocked(&self) -> Result<BTreeMap<String, Vec<String>>, RunFailure> {
            self.at.arrive("blocked");
            Tracker::blocked(&self.inner)
        }

        fn commit(&self) -> Option<String> {
            Tracker::commit(&self.inner)
        }

        fn changed_since(
            &self,
            commit: &str,
            fingerprint: &str,
        ) -> Result<Option<BTreeSet<String>>, RunFailure> {
            self.at.arrive("changed_since");
            Tracker::changed_since(&self.inner, commit, fingerprint)
        }

        fn uncommitted(&self) -> Result<Option<BTreeSet<String>>, RunFailure> {
            self.at.arrive("uncommitted");
            Tracker::uncommitted(&self.inner)
        }

        fn among(&self, ids: &BTreeSet<String>) -> Result<Vec<Arc<Bead>>, RunFailure> {
            self.at.arrive("among");
            Tracker::among(&self.inner, ids)
        }

        fn events(&self, since: u64) -> Option<Result<Vec<Value>, RunFailure>> {
            self.at.arrive("events");
            Tracker::events(&self.inner, since)
        }

        fn events_head(&self) -> Option<Result<u64, RunFailure>> {
            self.at.arrive("events_head");
            Tracker::events_head(&self.inner)
        }
    }

    impl Trackers for Meeting {
        fn of(&self, _: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            Ok(Box::new(self))
        }
    }

    /// The listing, the readiness and the blockers are round trips that need
    /// nothing from each other, so a read pays for the slowest of them rather
    /// than all three.
    #[test]
    fn a_read_asks_its_three_questions_together() {
        let trackers = Meeting {
            inner: dunwich_tracker(),
            at: Rendezvous::of(["all", "ready", "blocked"]),
        };

        run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert_eq!(trackers.at.waited_alone(), Vec::<String>::new());
    }

    // ---- degradation ---------------------------------------------------

    #[test]
    fn every_way_a_tracker_fails_keeps_its_own_kind() {
        let kinds = [
            (FailureKind::Auth, TrackerFailure::Auth { command: None }),
            (
                FailureKind::Unavailable,
                TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            ),
            (
                FailureKind::NotInstalled,
                TrackerFailure::NotInstalled { command: None },
            ),
            (
                FailureKind::Unstartable,
                TrackerFailure::Unstartable {
                    command: None,
                    error: None,
                },
            ),
            (
                FailureKind::InstalledUnstartable,
                TrackerFailure::InstalledUnstartable {
                    command: None,
                    error: None,
                },
            ),
            (
                FailureKind::Parse,
                TrackerFailure::Parse(Unreadable::default()),
            ),
            (
                FailureKind::Unsupported,
                TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            ),
            (
                FailureKind::UnknownFlag,
                TrackerFailure::UnknownFlag { command: None },
            ),
            (
                FailureKind::Pruned(Retained { floor: 5, head: 6 }),
                TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            ),
        ];

        for (kind, expected) in kinds {
            let trackers = dunwich_with(dunwich_tracker().failing(Asked::All, failing(kind)));

            let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

            assert_eq!(snap.failed_projects[0].tracker, expected, "on {kind:?}");
        }
    }

    /// And the one kind that knows more than its kind keeps what it knows.
    ///
    /// The row above proves a parse failure arrives as a parse failure. It
    /// cannot prove the read and the parser's account survive the crossing,
    /// because the failure it is given carries neither.
    #[test]
    fn a_tracker_whose_answer_would_not_parse_keeps_what_would_not_parse() {
        let would_not_parse =
            RunFailure::parse("bd", "invalid type: null, expected a string").reading("list");
        let trackers = dunwich_with(dunwich_tracker().failing(Asked::All, would_not_parse));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert_eq!(
            snap.failed_projects[0].tracker,
            TrackerFailure::Parse(Unreadable {
                read: "list".to_string(),
                cause: "invalid type: null, expected a string".to_string(),
            })
        );
    }

    /// Every failed run of bd keeps the command it ran. A
    /// failure bd gave and `bdi` cannot place keeps what bd said too, and so
    /// does a tracker that did not answer, still told apart from the first.
    /// A bd that never started keeps the system's error, because each is
    /// all its reader has.
    #[test]
    fn a_tracker_failing_keeps_the_command_bd_failed_on_and_why() {
        let command = || Some("--readonly list --json".to_string());
        let said = || Some("Error: the ledger is sealed".to_string());
        for (kind, why, unanswered, reported) in [
            (
                FailureKind::Unavailable,
                None,
                false,
                TrackerFailure::Unavailable {
                    command: command(),
                    said: None,
                    unanswered: false,
                },
            ),
            (
                FailureKind::Unavailable,
                said(),
                false,
                TrackerFailure::Unavailable {
                    command: command(),
                    said: said(),
                    unanswered: false,
                },
            ),
            (
                FailureKind::Unavailable,
                said(),
                true,
                TrackerFailure::Unavailable {
                    command: command(),
                    said: said(),
                    unanswered: true,
                },
            ),
            (
                FailureKind::Auth,
                None,
                false,
                TrackerFailure::Auth { command: command() },
            ),
            (
                FailureKind::InstalledUnstartable,
                said(),
                false,
                TrackerFailure::InstalledUnstartable {
                    command: command(),
                    error: said(),
                },
            ),
            (
                FailureKind::Unstartable,
                said(),
                false,
                TrackerFailure::Unstartable {
                    command: command(),
                    error: said(),
                },
            ),
            (
                FailureKind::NotInstalled,
                None,
                false,
                TrackerFailure::NotInstalled { command: command() },
            ),
            (
                FailureKind::UnknownFlag,
                None,
                false,
                TrackerFailure::UnknownFlag { command: command() },
            ),
        ] {
            let failure = RunFailure {
                ran: Some(Box::new(Ran {
                    command: command().expect("a command"),
                    why,
                    unanswered,
                    at_cap: false,
                })),
                ..failing(kind)
            };
            let trackers = dunwich_with(dunwich_tracker().failing(Asked::All, failure));

            let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

            assert_eq!(snap.failed_projects[0].tracker, reported, "on {kind:?}");
        }
    }

    /// A project that asked to be read in a captured environment and did not
    /// get one is reported as that, and not as anything about bd.
    ///
    /// Every other row above is a program that ran and would not answer. Here
    /// nothing ran: `bdi` would have had to reach for the bd on its own
    /// `PATH`, which is not the bd this project asked to be read with, and
    /// opening a tracker with the wrong bd migrates its schema wherever that bd
    /// is older than 1.3.0. So the project keeps its place on the screen with
    /// the one fact its reader can act on, and none of the seven sentences that
    /// would send them to bd.
    #[test]
    fn a_project_with_no_environment_is_its_own_failure_rather_than_bds() {
        let trackers = dunwich().without_the_environment_it_asked_for("dunwich");

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert_eq!(
            snap.failed_projects[0].tracker,
            TrackerFailure::NoEnvironment { error: None }
        );
        assert_eq!(snap.failed_projects[0].project, "dunwich");
    }

    /// A root config names that the answer does not hold keeps its id, which
    /// is what sends a reader to the right config entry, and the filter has
    /// no agent count to hide it by. It is the one root that can be unheld:
    /// every other comes out of the answer itself.
    #[test]
    fn a_root_the_answer_does_not_hold_keeps_its_id_and_is_never_hidden() {
        let cfg = Config::from_toml(&format!(
            r#"
[[projects]]
name = "dunwich"
path = "{DUNWICH}"

[roots.explicit]
dunwich = ["dun-404"]
"#
        ))
        .expect("the config parses");

        let snap = run(&cfg, &panes(), &dunwich(), Filter::LiveAgents, now());

        assert!(
            snap.failed_projects.is_empty(),
            "the project's own tracker answered"
        );
        let roots: BTreeSet<&str> = snap.trees.iter().map(|t| t.root.as_str()).collect();
        assert_eq!(roots, BTreeSet::from(["dun-404", "dun-7"]));
        assert_eq!(
            rooted_at(&snap, "dun-404").tracker,
            TrackerState::RootNotFound
        );
        assert!(snap.hidden_trees.is_empty());
    }

    /// A project's whole forest is drawn from one read, so that read failing
    /// is the project's failure and not any one root's. It is named with its
    /// reason rather than drawn empty, and the panes working in it are still
    /// recovered.
    #[test]
    fn the_one_tracker_read_failing_takes_the_project_down_by_name() {
        let trackers =
            dunwich_with(dunwich_tracker().failing(Asked::All, failing(FailureKind::Unavailable)));

        let snap = run(
            &one_project(),
            &panes(),
            &trackers,
            Filter::LiveAgents,
            now(),
        );

        assert_eq!(
            snap.failed_projects,
            vec![FailedProject {
                project: "dunwich".to_string(),
                tracker: TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
            }]
        );
        assert!(snap.trees.is_empty());
        assert!(snap.hidden_trees.is_empty());
        assert_eq!(
            snap.unattributed
                .iter()
                .map(|pane| pane.pane.id.as_str())
                .collect::<Vec<&str>>(),
            vec!["w:p1", "w:p9"],
            "the panes working in it are recovered rather than lost with it"
        );
    }

    /// A tracker holding no bead answers `[]`, and that is an empty forest
    /// rather than a failure: every root is read off the answer, so there is
    /// nothing to draw and nothing whose absence to report.
    #[test]
    fn a_tracker_holding_no_bead_draws_nothing_and_fails_nothing() {
        let trackers = dunwich_with(dunwich_holding("[]"));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

        assert!(snap.trees.is_empty());
        assert!(
            snap.failed_projects.is_empty(),
            "{:?}",
            snap.failed_projects
        );
    }

    /// A tracker names its database and the user it authenticated as when it
    /// refuses a credential, and none of that belongs on the screen.
    #[test]
    fn a_trackers_own_words_never_reach_the_snapshot() {
        let trackers = dunwich_with(dunwich_tracker().failing(
            Asked::All,
            RunFailure {
                kind: FailureKind::Auth,
                program: "bd".to_string(),
                detail: "Access denied for user 'dunwich' at db.example.invalid:3306".to_string(),
                unreadable: None,
                ran: None,
            },
        ));

        let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());
        let json = serde_json::to_string(&snap).expect("the snapshot serialises");

        for leak in ["Access denied", "db.example.invalid", "'dunwich'", "3306"] {
            assert!(!json.contains(leak), "{leak:?} survived into {json}");
        }
    }

    /// An empty readiness set is indistinguishable from nothing being ready,
    /// so a tracker that cannot answer must not leave one behind.
    #[test]
    fn a_tracker_that_cannot_answer_readiness_fails_rather_than_calling_every_bead_unready() {
        for question in [Asked::Ready, Asked::Blocked] {
            let trackers = dunwich_with(
                dunwich_tracker().failing(question, failing(FailureKind::Unavailable)),
            );

            let snap = run(&one_project(), &panes(), &trackers, Filter::All, now());

            assert!(snap.trees.is_empty(), "on {question:?}");
            assert_eq!(
                snap.failed_projects[0].tracker,
                TrackerFailure::Unavailable {
                    command: None,
                    said: None,
                    unanswered: false,
                },
                "on {question:?}"
            );
        }
    }

    // ---- several projects at once --------------------------------------

    /// Each project is drawn from the tracker opened for it and no other:
    /// two trackers holding different work draw different trees under their
    /// own project names. How a tracker is opened for a project — its
    /// directory, its credential — is the adapter's, held on its side of the
    /// seam.
    #[test]
    fn each_project_is_drawn_from_the_tracker_opened_for_it() {
        let trackers = Fakes::default()
            .with("dunwich", dunwich_tracker())
            .with("ferry", colliding_tracker());

        let snap = run(&two_projects(), &no_panes(), &trackers, Filter::All, now());

        let roots: Vec<(&str, &str)> = snap
            .trees
            .iter()
            .map(|t| (t.project.as_str(), t.root.as_str()))
            .collect();
        assert_eq!(roots, vec![("dunwich", "dun-7"), ("ferry", "x-1")]);
    }

    /// Opening a tracker is where a project's credential command runs, and one
    /// that would not run fails that project before its tracker is asked
    /// anything — by name, as its own failure, and with every other project
    /// still drawn.
    #[test]
    fn a_project_whose_tracker_cannot_be_opened_is_named_with_that_failure() {
        let trackers = Fakes::default()
            .without_the_credential_it_asked_for("dunwich")
            .with("ferry", colliding_tracker());

        let snap = run(&two_projects(), &no_panes(), &trackers, Filter::All, now());

        assert_eq!(
            snap.failed_projects,
            vec![FailedProject {
                project: "dunwich".to_string(),
                tracker: TrackerFailure::NoCredential,
            }]
        );
        let roots: Vec<(&str, &str)> = snap
            .trees
            .iter()
            .map(|t| (t.project.as_str(), t.root.as_str()))
            .collect();
        assert_eq!(roots, vec![("ferry", "x-1")]);
    }
}
