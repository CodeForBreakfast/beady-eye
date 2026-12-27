//! Whether a project's new answer, or a new listing of the panes, bears on
//! anything the last drawing drew.
//!
//! A view reads every project its trees could reach into, and nearly every
//! change to one of those is to a bead its trees reach nothing of. So the
//! drawing says once what it was made from, bead by bead, and an answer that
//! moved is compared with the one before it. Only the beads that changed are
//! looked at, so telling costs far less than drawing again does.
//!
//! It errs towards drawing. Beads are told apart by id alone, though two
//! projects can hold beads of one id, and a change nothing here can place is
//! one that bears.
//!
//! The panes are told the same way. Every agent on the machine says over and
//! over how it is getting on, and the trees show few of them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};

use crate::config::Join;
use crate::model::anomaly;
use crate::model::edges::Related;
use crate::model::join::{BeadKey, Conflict, OutOfReach};
use crate::model::snapshot::Snapshot;
use crate::model::tree::{Assembled, Nesting};
use crate::model::types::{Bead, Dependency, Pane, PaneKey, Status};

use super::tracker::{ProjectWork, RootUnread};

/// How far something that moved can reach into a drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Touch {
    /// Nothing drawn can differ, but for the row of an agent on no bead.
    Nothing,
    /// The agents may be on other beads, watch others or say otherwise of
    /// themselves. Joining them again says whether anything drawn differs.
    Agents,
    /// Anything drawn may differ.
    Trees,
}

/// Every bead a drawing was made from, by the part it played.
#[derive(Default)]
pub(super) struct Bearing {
    /// The beads drawn, of which every word is on the screen or a key away.
    drawn: HashSet<String>,
    /// Each bead a drawn one names by an edge, and `above`.
    near: HashSet<String>,
    /// The beads drawn, and every bead in any project one of them hangs
    /// beneath, however far up. A new way down to a drawn bead ends at one,
    /// and a seat on one covers the drawn bead, whichever tree it is in.
    above: HashSet<String>,
    /// The beads any tree, drawn or left out, reaches in a project other than
    /// its own, and every bead beneath one, which may be back in the tree's
    /// own project and in no other tree. An agent on one is joined for the
    /// tree that reached it.
    borrowed: HashSet<String>,
    /// The ids any tree waits on that no project holds a bead for, or that
    /// several do, and every id a borrowed bead names. Its own project may yet
    /// file a bead under one of those that another project answers for now.
    awaited: HashSet<String>,
    /// The panes a tree or a conflict says how the agent in it is getting on:
    /// each on a drawn bead or in a conflict. One on no bead has a row of its
    /// own, which is said again without either.
    panes: HashSet<PaneKey>,
    /// The agent sessions that watch a drawn bead, which says the same of the
    /// pane each is live in.
    watching: HashSet<String>,
}

/// Where a drawing found a bead: its project, and its id there.
type Placed<'a> = (&'a str, &'a str);

impl Bearing {
    /// What bears on a drawing of `drawn`, each tree with its project, for a
    /// board focused on `focus`. A bead focused on bears on it whether or not
    /// any tree holds it yet.
    ///
    /// `reaching` is every tree that reaches into another project, whether
    /// drawn or not. `nestings` is each project's answer, and `waiting` the
    /// beads in other projects waiting on each of a project's.
    pub(super) fn of<'a>(
        focus: impl IntoIterator<Item = &'a BeadKey>,
        drawn: impl IntoIterator<Item = (&'a str, &'a Assembled)>,
        reaching: impl IntoIterator<Item = &'a Assembled>,
        nestings: &BTreeMap<&'a str, &'a Nesting>,
        waiting: &'a BTreeMap<String, BTreeMap<String, Vec<Related>>>,
    ) -> Self {
        let mut bearing = Bearing::default();
        let mut climbing: Vec<Placed<'a>> = Vec::new();
        let mut climbed: HashSet<Placed<'a>> = HashSet::new();
        for key in focus {
            let at = (key.project.as_str(), key.id.as_str());
            climbed.insert(at);
            climbing.push(at);
        }
        for (project, tree) in drawn {
            for (at, bead) in tree.beads.iter().enumerate() {
                let own = tree.external.get(&at).map_or(project, String::as_str);
                bearing.drawn.insert(bead.id.clone());
                bearing.near.extend(names(bead).map(str::to_string));
                if climbed.insert((own, &bead.id)) {
                    climbing.push((own, &bead.id));
                }
            }
        }
        while let Some((project, id)) = climbing.pop() {
            bearing.above.insert(id.to_string());
            let own = nestings
                .get(project)
                .into_iter()
                .flat_map(|nesting| nesting.over(id))
                .map(|over| (project, over.id.as_str()));
            let elsewhere = waiting
                .get(project)
                .and_then(|waiting| waiting.get(id))
                .into_iter()
                .flatten()
                .filter_map(|over| Some((over.project.as_deref()?, over.id.as_str())));
            climbing.extend(own.chain(elsewhere).filter(|over| climbed.insert(*over)));
        }
        bearing.near.extend(bearing.above.iter().cloned());

        for tree in reaching {
            let mut reached: BTreeSet<usize> = tree.external.keys().copied().collect();
            let mut descending: Vec<usize> = reached.iter().copied().collect();
            while let Some(at) = descending.pop() {
                let bead = &tree.beads[at];
                bearing.borrowed.insert(bead.id.clone());
                bearing.awaited.extend(names(bead).map(str::to_string));
                let beneath = tree.children[at].iter().map(|link| link.bead);
                descending.extend(beneath.filter(|bead| reached.insert(*bead)));
            }
            let awaited = tree.orphaned.values().flatten();
            bearing
                .awaited
                .extend(awaited.map(|awaited| awaited.id.clone()));
        }
        bearing
    }

    /// The same, for what the trees and the conflicts of `snapshot` draw of
    /// the panes.
    pub(super) fn with_the_panes_of(mut self, snapshot: &Snapshot) -> Self {
        let drawn = || snapshot.collected.iter().flat_map(|tree| &tree.beads);
        let on_beads = drawn().filter_map(|bead| Some(bead.agent.as_ref()?.pane.clone()));
        let contested = snapshot.conflicts.iter().flat_map(Conflict::refused_panes);
        self.panes = on_beads.chain(contested).collect();
        self.watching = drawn()
            .filter_map(|bead| bead.watched_by.as_ref())
            .flatten()
            .cloned()
            .collect();
        self
    }

    /// How far the panes going from `was` to `now` reaches into the trees and
    /// the conflicts: nowhere, where they differ only in what the agents of
    /// some that neither shows say of themselves. A pane that came or went, or
    /// changed hands or place, may join another bead.
    pub(super) fn touched_by_panes(&self, was: &[Pane], now: &[Pane]) -> Touch {
        let is_untouched = was.len() == now.len()
            && was
                .iter()
                .zip(now)
                .all(|(was, now)| was == now || was.is_held_as(now) && !self.shows(now));
        match is_untouched {
            true => Touch::Nothing,
            false => Touch::Agents,
        }
    }

    fn shows(&self, pane: &Pane) -> bool {
        self.panes.contains(&pane.key())
            || pane
                .live_agent_session()
                .is_some_and(|session| self.watching.contains(session))
    }

    /// The soonest instant after `now` at which `bead` alters what is drawn
    /// with nothing written: where it is drawn, as its lease runs out or its
    /// claim ages, and where it is only above a drawn bead, as its lease stops
    /// covering what is beneath it.
    pub(super) fn turns_over_at(&self, bead: &Bead, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        if self.drawn.contains(&bead.id) {
            anomaly::turns_over_at(bead, now)
        } else {
            bead.lease_expires_at
                .filter(|at| *at > now && self.above.contains(&bead.id))
        }
    }

    /// How far a change from `was` to `now` can reach into what is drawn.
    pub(super) fn touched_by(&self, was: &ProjectWork, now: &ProjectWork, by: &Reader) -> Touch {
        let changed = changed(&was.beads, &now.beads);
        let mut touch = Touch::Nothing;
        let (mut regrown, mut rejoined) = (false, false);
        for (was_bead, now_bead) in &changed {
            let either = || was_bead.iter().chain(now_bead);
            let named_in = |ids: &HashSet<String>| {
                either()
                    .any(|bead| ids.contains(&bead.id) || names(bead).any(|on| ids.contains(on)))
            };
            let moved = edges(*was_bead) != edges(*now_bead);
            let is_linked =
                either().any(|bead| self.near.contains(&bead.id)) || named_in(&self.above);
            if either().any(|bead| self.drawn.contains(&bead.id))
                || is_linked && (moved || linked(*was_bead) != linked(*now_bead))
                || moved && named_in(&self.borrowed)
            {
                return Touch::Trees;
            }
            let agent_moved = was_bead.and_then(|bead| by.agent_of(bead))
                != now_bead.and_then(|bead| by.agent_of(bead));
            if agent_moved && either().any(|bead| self.borrowed.contains(&bead.id)) {
                touch = Touch::Agents;
            }
            let lacking = match (was_bead, now_bead) {
                (None, _) => Some(was),
                (_, None) => Some(now),
                _ => None,
            };
            if lacking.is_some_and(|work| {
                let holds_none_like = |bead: &Arc<Bead>| {
                    self.awaited.contains(&bead.id)
                        || !work.nesting(by.project).carries_the_prefix_of(&bead.id)
                };
                either().any(|bead| holds_none_like(bead))
            }) {
                return Touch::Trees;
            }
            if by.is_rooted {
                if by.abroad(*was_bead, was) != by.abroad(*now_bead, now) {
                    return Touch::Trees;
                }
                regrown |= moved;
                rejoined |= agent_moved;
            }
        }
        if self.is_touched_by_readiness(was, now) {
            return Touch::Trees;
        }
        match by.is_rooted {
            true => touch.max(self.touched_by_the_trees(was, now, [regrown, rejoined], by)),
            false => touch,
        }
    }

    /// How far the roots that came or went can reach into what is drawn, with
    /// what the trees left out hold for the agents to be joined to, there and
    /// in the projects they reach into. `regrown` is whether a bead moved, and
    /// `rejoined` whether an agent moved on one.
    fn touched_by_the_trees(
        &self,
        was: &ProjectWork,
        now: &ProjectWork,
        [regrown, rejoined]: [bool; 2],
        by: &Reader,
    ) -> Touch {
        let (before, after) = (rooted(was), rooted(now));
        let how = |read: Option<&&Rooted>| {
            read.map(|read| read.as_ref().map(|_| ()).map_err(Clone::clone))
        };
        let moved: Vec<&Rooted> = before
            .keys()
            .chain(after.keys())
            .filter(|root| how(before.get(*root)) != how(after.get(*root)))
            .flat_map(|root| before.get(root).into_iter().chain(after.get(root)))
            .copied()
            .collect();
        // A root with no tree is said under any focus.
        let is_drawn = |read: &Rooted| {
            !by.is_focused
                || read.as_ref().map_or(true, |tree| {
                    tree.beads.iter().any(|bead| self.near.contains(&bead.id))
                })
        };
        let regrown = regrown || !moved.is_empty();
        if moved.iter().any(|read| is_drawn(read))
            || regrown && by.reached_from(was) != by.reached_from(now)
        {
            Touch::Trees
        } else if (regrown || rejoined) && by.agents_in(was) != by.agents_in(now) {
            Touch::Agents
        } else {
            Touch::Nothing
        }
    }

    /// Whether bd says anything else of whether a bead drawn, or one a drawn
    /// bead names, is ready. That can turn on a bead far from both.
    fn is_touched_by_readiness(&self, was: &ProjectWork, now: &ProjectWork) -> bool {
        self.near.iter().any(|id| {
            was.readiness.ready.contains(id) != now.readiness.ready.contains(id)
                || was.readiness.blocked_by.get(id) != now.readiness.blocked_by.get(id)
        })
    }
}

/// The project an answer is of, and what the drawing makes of it.
pub(super) struct Reader<'a> {
    project: &'a str,
    /// Whether the project's own trees are drawn, rather than only what
    /// others reach in it.
    is_rooted: bool,
    /// Whether the board is focused, so that a tree holding none of the beads
    /// focused on is left out.
    is_focused: bool,
    join: &'a Join,
    /// The ids of the panes there are, or that a session gone quiet had.
    panes: HashSet<&'a str>,
    /// The agent sessions live in one of them.
    sessions: HashSet<&'a str>,
    /// The ids the panes name as their bead.
    named_by_a_pane: HashSet<&'a str>,
    out_of_reach: &'a OutOfReach,
}

/// The pane and the agent session a bead names, and whether that agent may be
/// in a pane a silent session opened unseen, which goes by when the bead was
/// written.
type Agent<'b> = (Option<&'b String>, Option<&'b String>, bool);

impl<'a> Reader<'a> {
    pub(super) fn of(
        project: &'a str,
        is_rooted: bool,
        is_focused: bool,
        join: &'a Join,
        panes: &'a [Pane],
        out_of_reach: &'a OutOfReach,
    ) -> Self {
        Self {
            project,
            is_rooted,
            is_focused,
            join,
            panes: panes
                .iter()
                .map(|pane| pane.pane_id.as_str())
                .chain(out_of_reach.pane_ids.iter().map(String::as_str))
                .collect(),
            sessions: panes
                .iter()
                .filter_map(Pane::live_agent_session)
                .chain(out_of_reach.agent_sessions.iter().map(String::as_str))
                .collect(),
            named_by_a_pane: panes
                .iter()
                .filter_map(|pane| pane.display_agent.as_deref())
                .collect(),
            out_of_reach,
        }
    }

    /// The agent `bead` names, where the join would make anything of it: one
    /// on a pane that is there or that may have opened unseen, or on a bead a
    /// pane names.
    fn agent_of<'b>(&self, bead: &'b Bead) -> Option<Agent<'b>> {
        let pane = bead.metadata.get(&self.join.pane_key);
        let session = bead.metadata.get(&self.join.agent_session_key);
        let is_hidden = self.out_of_reach.may_hide_the_agent_of(bead);
        let is_joined = pane.is_some_and(|pane| self.panes.contains(pane.as_str()))
            || session.is_some_and(|session| self.sessions.contains(session.as_str()))
            || self.named_by_a_pane.contains(bead.id.as_str())
            || is_hidden;
        is_joined.then_some((pane, session, is_hidden))
    }

    /// The agent named by each bead of the trees `work` roots that names one.
    fn agents_in<'b>(&self, work: &'b ProjectWork) -> BTreeMap<&'b str, Agent<'b>> {
        work.roots
            .iter()
            .filter_map(|(_, read)| read.as_ref().ok())
            .flat_map(|tree| &tree.beads)
            .filter_map(|bead| Some((bead.id.as_str(), self.agent_of(bead)?)))
            .collect()
    }

    /// What each bead of the trees `work` roots names that `work` does not
    /// hold, where it names anything so.
    fn reached_from<'b>(&self, work: &'b ProjectWork) -> BTreeMap<&'b str, Vec<&'b Dependency>> {
        work.roots
            .iter()
            .filter_map(|(_, read)| read.as_ref().ok())
            .flat_map(|tree| &tree.beads)
            .map(|bead| (bead.id.as_str(), self.abroad(Some(bead), work)))
            .filter(|(_, abroad)| !abroad.is_empty())
            .collect()
    }

    /// The edges of `bead` that name something `work` does not hold.
    fn abroad<'b>(&self, bead: Option<&'b Arc<Bead>>, work: &ProjectWork) -> Vec<&'b Dependency> {
        let held = work.nesting(self.project);
        bead.into_iter()
            .flat_map(|bead| &bead.dependencies)
            .filter(|edge| {
                edge.project.as_deref().is_some_and(|to| to != self.project)
                    || held.bead(&edge.on).is_none()
            })
            .collect()
    }
}

/// A root's tree, or why it has none.
type Rooted = Result<Assembled, RootUnread>;

/// Each root of `work`, with its tree.
fn rooted(work: &ProjectWork) -> BTreeMap<&str, &Rooted> {
    work.roots
        .iter()
        .map(|(root, read)| (root.as_str(), read))
        .collect()
}

/// Every id `bead` names by an edge.
fn names(bead: &Bead) -> impl Iterator<Item = &str> {
    bead.dependencies
        .iter()
        .map(|edge| edge.on.as_str())
        .chain(bead.parent.as_deref())
}

/// What places `bead` among the others: every edge of its own, or nothing
/// where there is no bead.
fn edges(bead: Option<&Arc<Bead>>) -> Option<(&[Dependency], Option<&str>)> {
    bead.map(|bead| (bead.dependencies.as_slice(), bead.parent.as_deref()))
}

/// What a drawing says of a bead from another it is tied to: its status and
/// its title, and for how long its claim covers what is beneath it.
fn linked(bead: Option<&Arc<Bead>>) -> Option<(&Status, &str, Option<DateTime<Utc>>)> {
    bead.map(|bead| (&bead.status, bead.title.as_str(), bead.lease_expires_at))
}

/// A bead as it was and as it is, with nothing on the side that lacks it.
type Changed<'a> = (Option<&'a Arc<Bead>>, Option<&'a Arc<Bead>>);

/// Each bead `was` and `now` differ on. A read hands on the very bead it was
/// handed where that has not changed, so most are told by where they are held.
fn changed<'a>(was: &'a [Arc<Bead>], now: &'a [Arc<Bead>]) -> Vec<Changed<'a>> {
    let held =
        |beads: &[Arc<Bead>]| -> HashSet<*const Bead> { beads.iter().map(Arc::as_ptr).collect() };
    let (before, after) = (held(was), held(now));
    let mut gone: HashMap<&str, &Arc<Bead>> = was
        .iter()
        .filter(|bead| !after.contains(&Arc::as_ptr(bead)))
        .map(|bead| (bead.id.as_str(), bead))
        .collect();
    let mut changed: Vec<Changed<'a>> = now
        .iter()
        .filter(|bead| !before.contains(&Arc::as_ptr(bead)))
        .map(|bead| (gone.remove(bead.id.as_str()), Some(bead)))
        .collect();
    changed.extend(gone.into_values().map(|bead| (Some(bead), None)));
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::collection::{CameBack, Collection};
    use crate::app::fixtures::{beads, now, DUNWICH, FERRY};
    use crate::app::flags::{self, Flag};
    use crate::app::Wanted;
    use crate::collect::agents::testing::{
        holding_agent, in_session, named, pane, Fake as Provider,
    };
    use crate::collect::run::{FailureKind, RunFailure};
    use crate::collect::tracker::testing::{Fake, Fakes};
    use crate::collect::tracker::{OpenFailure, Tracker, Trackers, Watches};
    use crate::config::{Config, Project};
    use crate::model::anomaly::Anomaly;
    use crate::model::snapshot::Filter;
    use crate::model::types::PaneStatus;
    use crate::model::watching::Watching;
    use chrono::TimeDelta;
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};
    use std::path::Path;

    // ---- any change at all ----------------------------------------------

    /// Numbers that look like chance and come out the same every run.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 16) as usize % sides
        }

        /// Whether one roll in `sides` came up.
        fn once_in(&mut self, sides: usize) -> bool {
            self.roll(sides) == 0
        }

        fn one_of<T: Copy>(&mut self, of: &[T]) -> T {
            of[self.roll(of.len())]
        }
    }

    /// The projects of a world, each with the prefix its beads carry. Two
    /// chose the same one, so that one id can name a bead of each.
    const PROJECTS: [(&str, &str, &str); 4] = [
        ("dunwich", DUNWICH, "dun-"),
        ("ferry", FERRY, "fer-"),
        ("kadath", "/srv/work/kadath", "kad-"),
        ("lander", "/srv/work/lander", "dun-"),
    ];

    /// The panes a world's beads name, the project each starts in, and the
    /// agent session live in it where there is one.
    const PANES: [(&str, usize, Option<&str>); 4] = [
        ("w:p1", 0, None),
        ("w:p2", 1, Some("9a2e")),
        ("w:p3", 2, Some("77bf")),
        ("w:p4", 0, None),
    ];

    /// Trackers whose watcher says who watches each bead as well.
    struct WatchedBy {
        trackers: Fakes,
        watches: BTreeMap<String, Watches>,
    }

    impl Trackers for WatchedBy {
        fn of(&self, project: &Project) -> Result<Box<dyn Tracker + '_>, OpenFailure> {
            self.trackers.of(project)
        }

        fn watches(&self, project: &str) -> Option<Watches> {
            self.watches.get(project).cloned()
        }
    }

    /// What four trackers hold and say, and the panes, written over at random.
    ///
    /// Half the worlds are small, so that beads hang together and an id is
    /// often held by two projects, and half are knotted, with one edge in two
    /// naming another project.
    struct World {
        dice: Dice,
        ids: usize,
        own_edges: usize,
        /// The beads its shapes turn on, each by its project and its id.
        pivots: Vec<(usize, String)>,
        beads: [Vec<Value>; 4],
        ready: [BTreeSet<String>; 4],
        blocked: [BTreeSet<(String, String)>; 4],
        panes: Vec<Pane>,
        /// The agent sessions that watch each bead.
        watched: [BTreeMap<String, BTreeSet<String>>; 4],
        /// Whether a watcher says who watches each project's beads, and says
        /// it of every one.
        watcher_says: [Option<bool>; 4],
        /// Whether each tracker answers nothing.
        is_down: [bool; 4],
    }

    impl World {
        fn of(seed: u64) -> Self {
            let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut world = World {
                ids: dice.one_of(&[5, 9]),
                own_edges: dice.one_of(&[2, 6]),
                pivots: Vec::new(),
                dice,
                beads: Default::default(),
                ready: Default::default(),
                blocked: Default::default(),
                panes: Vec::new(),
                watched: Default::default(),
                watcher_says: [Some(true), Some(true), Some(true), Some(false)],
                is_down: Default::default(),
            };
            for (id, project, session) in PANES {
                let pane = pane(id, PROJECTS[project].1, PaneStatus::Working);
                world.panes.push(match session {
                    Some(session) => holding_agent(pane, session),
                    None => pane,
                });
            }
            world.panes[0].display_agent = Some(world.any_id());
            let nowhere = pane("w:p5", "/srv/elsewhere", PaneStatus::Working);
            world.panes.push(nowhere);
            for project in 0..PROJECTS.len() {
                for _ in 0..4 + world.dice.roll(4) {
                    world.adds_a_bead(project);
                }
            }
            if world.dice.once_in(2) {
                world.goes_there_and_back();
            }
            if world.dice.once_in(2) {
                world.shares_an_id();
            }
            world
        }

        /// A bead of one project waiting on another's, which waits on a
        /// finished bead of the first. That one is in no tree but by this way,
        /// and has little else to do with the beads of its own project.
        fn goes_there_and_back(&mut self) {
            let home = self.dice.one_of(&[0, 0, 1, 3]);
            let away = (home + 1 + self.dice.roll(PROJECTS.len() - 1)) % PROJECTS.len();
            let [first, last] = self.two_ids_of(home);
            let between = self.any_id_of(away);
            let to = |project: usize, id: &str| format!("{}:{id}", PROJECTS[project].0);
            self.holds_instead(home, &first, "open", &[&to(away, &between)]);
            self.holds_instead(away, &between, "open", &[&to(home, &last)]);
            self.holds_instead(home, &last, "closed", &[]);
            self.pivots.push((home, last));
        }

        /// An id that two projects hold, which a bead of one waits on without
        /// saying whose. An agent is on the other's, and is reached only while
        /// the first project does not hold the id. The bead waiting names
        /// something no project holds as well, whichever way that goes.
        fn shares_an_id(&mut self) {
            let [home, away] = self.dice.one_of(&[[0, 3], [0, 3], [3, 0]]);
            let [waiting, shared] = self.two_ids_of(home);
            self.holds_instead(home, &waiting, "open", &[&shared, "zog-1"]);
            self.holds_instead(home, &shared, "closed", &[]);
            self.holds_instead(away, &shared, "open", &[]);
            let pane = self.dice.one_of(&PANES).0;
            let held = self.beads[away].last_mut().expect("the bead just held");
            held["metadata"] = json!({ "agent_pane": pane });
            self.pivots.push((home, shared));
        }

        fn two_ids_of(&mut self, project: usize) -> [String; 2] {
            let one = self.dice.roll(self.ids);
            let other = (one + 1 + self.dice.roll(self.ids - 1)) % self.ids;
            [one, other].map(|at| format!("{}{at}", PROJECTS[project].2))
        }

        /// `project` holds this under `id`, and nothing else.
        fn holds_instead(&mut self, project: usize, id: &str, status: &str, on: &[&str]) {
            let edge = |on: &&str| json!({"depends_on_id": on, "type": "blocks"});
            self.beads[project].retain(|bead| bead["id"] != id);
            self.beads[project].push(json!({
                "id": id, "title": "as filed", "status": status,
                "dependencies": on.iter().map(edge).collect::<Vec<_>>(), "metadata": {},
            }));
        }

        /// A change to a bead that a shape of this world turns on: it goes, or
        /// is filed again, or its agent or an edge of it changes.
        fn a_shape_turns(&mut self) {
            let (project, id) = self.pivots[self.dice.roll(self.pivots.len())].clone();
            let Some(at) = self.beads[project]
                .iter()
                .position(|bead| bead["id"] == *id)
            else {
                return self.holds_instead(project, &id, "closed", &[]);
            };
            match self.dice.roll(4) {
                0 | 1 => drop(self.beads[project].remove(at)),
                2 => self.changes_the_agent(project, at),
                _ => self.changes_an_edge(project, at),
            }
        }

        fn any_id_of(&mut self, project: usize) -> String {
            format!("{}{}", PROJECTS[project].2, self.dice.roll(self.ids))
        }

        fn any_id(&mut self) -> String {
            let project = self.dice.roll(PROJECTS.len());
            self.any_id_of(project)
        }

        /// An edge from a bead of `project`, mostly to another of its own.
        fn any_edge(&mut self, project: usize) -> Value {
            let on = match self.dice.roll(2 + self.own_edges) {
                0 => self.any_id(),
                1 => {
                    let to = self.dice.roll(PROJECTS.len());
                    format!("{}:{}", PROJECTS[to].0, self.any_id_of(to))
                }
                _ => self.any_id_of(project),
            };
            let edge = self
                .dice
                .one_of(&["blocks", "parent-child", "blocks", "related"]);
            json!({"depends_on_id": on, "type": edge})
        }

        /// Every id an edge of this world names, as often as one does.
        fn named(&self) -> Vec<String> {
            self.beads
                .iter()
                .flatten()
                .flat_map(|bead| bead["dependencies"].as_array().expect("the edges"))
                .map(|edge| edge["depends_on_id"].as_str().expect("an id"))
                .map(|on| on.rsplit(':').next().expect("the last part").to_string())
                .collect()
        }

        /// A bead of `project` by its place, as often as not one that an edge
        /// names, because what a bead is tied to is what a change to it
        /// reaches.
        fn any_place_in(&mut self, project: usize) -> usize {
            let named = self.named();
            let tied: Vec<usize> = (0..self.beads[project].len())
                .filter(|at| {
                    named
                        .iter()
                        .any(|id| self.beads[project][*at]["id"] == **id)
                })
                .collect();
            if tied.is_empty() || self.dice.once_in(2) {
                return self.dice.roll(self.beads[project].len().max(1));
            }
            tied[self.dice.roll(tied.len())]
        }

        /// A bead filed under an id of its project's own, or under one that
        /// something waits on, whichever project's prefix that carries.
        fn adds_a_bead(&mut self, project: usize) {
            let named = self.named();
            let id = match named.is_empty() || self.dice.once_in(2) {
                true => self.any_id_of(project),
                false => named[self.dice.roll(named.len())].clone(),
            };
            if self.beads[project].iter().any(|bead| bead["id"] == id) {
                return;
            }
            self.beads[project].push(json!({
                "id": id, "title": "as filed", "status": "open", "dependencies": [], "metadata": {},
            }));
            let at = self.beads[project].len() - 1;
            for _ in 0..self.dice.roll(3) {
                self.changes_an_edge(project, at);
            }
            if self.dice.once_in(3) {
                self.changes_the_agent(project, at);
            }
            if self.dice.once_in(4) {
                self.changes_the_lease(project, at);
            }
            if self.dice.once_in(4) {
                self.changes_the_age(project, at);
            }
            if self.dice.once_in(3) {
                self.changes_the_status(project, at);
            }
        }

        fn changes_an_edge(&mut self, project: usize, at: usize) {
            let edge = self.any_edge(project);
            let lets_go = self.dice.once_in(2);
            let bead = &mut self.beads[project][at];
            let edges = bead["dependencies"].as_array_mut().expect("the edges");
            if lets_go {
                edges.pop();
            } else if edge["type"] != "parent-child"
                || edges.iter().all(|edge| edge["type"] != "parent-child")
            {
                edges.push(edge);
            }
            let parent = edges
                .iter()
                .find(|edge| edge["type"] == "parent-child")
                .map(|edge| edge["depends_on_id"].clone());
            bead["parent"] = parent.unwrap_or(Value::Null);
        }

        fn changes_the_status(&mut self, project: usize, at: usize) {
            let statuses = ["open", "in_progress", "closed", "closed", "blocked"];
            self.beads[project][at]["status"] = self.dice.one_of(&statuses).into();
        }

        /// What a bead says that places it nowhere.
        fn changes_a_word(&mut self, project: usize, at: usize) {
            let word = self.dice.roll(4);
            let bead = &mut self.beads[project][at];
            match self.dice.roll(4) {
                0 => bead["title"] = format!("said again {word}").into(),
                1 => bead["priority"] = word.into(),
                2 => bead["labels"] = json!([format!("label-{word}")]),
                _ => bead["description"] = format!("more of it {word}").into(),
            }
        }

        /// A claim's lease, which covers every bead beneath the one claimed
        /// until it runs out, and may within the world's own few seconds.
        fn changes_the_lease(&mut self, project: usize, at: usize) {
            let left = [-60, 3, 8, 3_600][self.dice.roll(4)];
            let bead = &mut self.beads[project][at];
            if bead["lease_expires_at"].is_null() {
                bead["status"] = "in_progress".into();
                bead["assignee"] = "Mira Vance".into();
                bead["lease_expires_at"] = (now() + TimeDelta::seconds(left)).to_rfc3339().into();
            } else {
                bead["lease_expires_at"] = Value::Null;
            }
        }

        /// A claim left untouched since so long ago that it goes another day
        /// so, or turns stale, within the world's own few seconds.
        fn changes_the_age(&mut self, project: usize, at: usize) {
            let days = [29, 30, 31][self.dice.roll(3)];
            let more = [-60, 3, 8][self.dice.roll(3)];
            let bead = &mut self.beads[project][at];
            let untouched_since = now() - TimeDelta::days(days) + TimeDelta::seconds(more);
            bead["status"] = "in_progress".into();
            bead["updated_at"] = untouched_since.to_rfc3339().into();
        }

        fn changes_the_agent(&mut self, project: usize, at: usize) {
            let mut metadata = json!({});
            match self
                .dice
                .one_of(&["w:p1", "w:p2", "w:p3", "w:p4", "w:gone", ""])
            {
                "" => {}
                pane => metadata["agent_pane"] = pane.into(),
            }
            if self.dice.once_in(3) {
                let session = self.dice.one_of(&["9a2e", "77bf", "gone"]);
                metadata["agent_session"] = session.into();
            }
            self.beads[project][at]["metadata"] = metadata;
        }

        fn changes_who_watches(&mut self, project: usize) {
            if self.dice.once_in(6) {
                self.watcher_says[project] = self.dice.one_of(&[None, Some(true), Some(false)]);
                return;
            }
            let id = self.any_id_of(project);
            let session = self.dice.one_of(&["9a2e", "77bf", "gone"]).to_string();
            let watching = self.watched[project].entry(id).or_default();
            if !watching.remove(&session) {
                watching.insert(session);
            }
            self.watched[project].retain(|_, watching| !watching.is_empty());
        }

        /// What an agent says of how it is getting on, over and over.
        fn an_agent_says_something(&mut self) {
            let at = self.dice.roll(self.panes.len());
            let says = format!("line {}", self.dice.roll(1000));
            let pane = &mut self.panes[at];
            match self.dice.roll(3) {
                0 => pane.title = Some(says),
                1 => {
                    let state = self.dice.one_of(&["working", "working", "idle", "blocked"]);
                    pane.state_labels.insert(state.to_string(), says);
                }
                _ => {
                    let states = [PaneStatus::Working, PaneStatus::Idle, PaneStatus::Blocked];
                    pane.agent_status = states[self.dice.roll(3)].clone();
                }
            }
        }

        /// A pane ends, starts, moves, or passes to another agent or none.
        fn a_pane_changes_hands(&mut self) {
            let at = self.dice.roll(self.panes.len());
            match self.dice.roll(5) {
                0 if self.panes.len() > 2 => drop(self.panes.remove(at)),
                1 => {
                    let id = format!("w:p{}", 1 + self.dice.roll(6));
                    if self.panes.iter().all(|pane| pane.pane_id != id) {
                        let project = self.dice.roll(PROJECTS.len());
                        let started = pane(&id, PROJECTS[project].1, PaneStatus::Working);
                        self.panes.push(started);
                    }
                }
                2 => {
                    let named = self.dice.once_in(2).then(|| self.any_id());
                    self.panes[at].display_agent = named;
                }
                3 => {
                    let mut places = PROJECTS.map(|(_, path, _)| path).to_vec();
                    places.push("/srv/elsewhere");
                    self.panes[at].cwd = self.dice.one_of(&places).into();
                }
                _ => {
                    let mut held = self.panes.remove(at);
                    match self.dice.one_of(&["9a2e", "77bf", ""]) {
                        "" => held.agent = None,
                        session => held = holding_agent(held, session),
                    }
                    self.panes.insert(at, held);
                }
            }
        }

        /// One change, as anybody at work on any project makes.
        fn moves(&mut self) {
            if !self.pivots.is_empty() && self.dice.once_in(4) {
                return self.a_shape_turns();
            }
            let project = self.dice.roll(PROJECTS.len());
            let at = self.any_place_in(project);
            match self.dice.roll(9) {
                0 | 1 => return self.an_agent_says_something(),
                2 => return self.a_pane_changes_hands(),
                3 => return self.changes_who_watches(project),
                _ => {}
            }
            let change = self.dice.roll(11);
            if self.beads[project].is_empty() || change == 0 {
                return self.adds_a_bead(project);
            }
            let id = self.beads[project][at]["id"]
                .as_str()
                .expect("an id")
                .to_string();
            match change {
                1 => drop(self.beads[project].remove(at)),
                2 => self.changes_an_edge(project, at),
                3 => self.changes_the_agent(project, at),
                9 => self.changes_the_lease(project, at),
                10 => self.changes_the_age(project, at),
                4 => {
                    if !self.ready[project].remove(&id) {
                        self.ready[project].insert(id);
                    }
                }
                5 => {
                    let by = (id, self.any_id_of(project));
                    if !self.blocked[project].remove(&by) {
                        self.blocked[project].insert(by);
                    }
                }
                6 | 7 => self.changes_the_status(project, at),
                _ => self.changes_a_word(project, at),
            }
        }

        /// A bead `project` holds, or now and then one it does not yet.
        fn any_bead_of(&mut self, project: usize) -> BeadKey {
            let held: Vec<String> = self.beads[project]
                .iter()
                .filter_map(|bead| bead["id"].as_str().map(str::to_string))
                .collect();
            let id = match self.dice.once_in(8) {
                true => self.any_id_of(project),
                false => held[self.dice.roll(held.len())].clone(),
            };
            BeadKey {
                project: PROJECTS[project].0.to_string(),
                id,
            }
        }

        fn trackers(&self) -> WatchedBy {
            let watches = (0..PROJECTS.len()).filter_map(|at| {
                let watches = Watches {
                    agent_sessions: self.watched[at].clone(),
                    whole: self.watcher_says[at]?,
                };
                Some((PROJECTS[at].0.to_string(), watches))
            });
            WatchedBy {
                trackers: self.fakes(),
                watches: watches.collect(),
            }
        }

        fn fakes(&self) -> Fakes {
            (0..PROJECTS.len()).fold(Fakes::default(), |trackers, at| {
                let rows = Value::Array(self.beads[at].clone()).to_string();
                let ready = self.ready[at].iter().map(String::as_str);
                let mut fake = Fake::holding(beads(&rows))
                    .ready(ready)
                    .without_a_fingerprint();
                for (id, _) in &self.blocked[at] {
                    let by: Vec<&str> = self.blocked[at]
                        .iter()
                        .filter(|(blocked, _)| blocked == id)
                        .map(|(_, by)| by.as_str())
                        .collect();
                    fake = fake.blocked(id, &by);
                }
                if self.is_down[at] {
                    let why = crate::app::fixtures::failing(FailureKind::Unavailable);
                    fake = fake.failing(crate::collect::tracker::testing::Asked::All, why);
                }
                trackers.with(PROJECTS[at].0, fake)
            })
        }

        fn panes(&self) -> Provider {
            Provider::holding(self.panes.clone())
        }
    }

    fn every_project() -> Config {
        let projects: String = PROJECTS
            .iter()
            .map(|(name, path, _)| format!("[[projects]]\nname = \"{name}\"\npath = \"{path}\"\n"))
            .collect();
        Config::from_toml(&projects).expect("the config parses")
    }

    fn hands_on_the_trees_of(later: &Snapshot, earlier: &Snapshot) -> bool {
        later.collected.len() == earlier.collected.len()
            && later
                .collected
                .iter()
                .zip(&earlier.collected)
                .all(|(later, earlier)| Arc::ptr_eq(later, earlier))
    }

    /// Each view over a run of worlds, drawn beside one that forgets its last
    /// drawing before each change: whatever moves in any project, the two
    /// draw the same.
    ///
    /// How often the first built nothing is held as well, because a view that
    /// always built would pass the rest.
    fn draws_as_building_every_tree_again_would(cfg: &Config, is_focused: bool, at_least: usize) {
        const WORLDS: u64 = 60;
        const CHANGES: i64 = 12;

        let mut built_nothing = 0;
        for seed in 1..=WORLDS {
            let mut world = World::of(seed);
            let focus = is_focused.then(|| world.any_bead_of(0));
            let (mut kept, mut rebuilt) = (Collection::default(), Collection::default());
            kept.focus_on(focus.clone());
            rebuilt.focus_on(focus);
            let filter = [Filter::All, Filter::LiveAgents][world.dice.roll(2)];
            let mut last: Option<Snapshot> = None;
            for change in 0..=CHANGES {
                let (trackers, panes) = (world.trackers(), world.panes());
                let at = now() + TimeDelta::seconds(change);
                let drawn_by = |collection: &mut Collection| {
                    let wanted = &Wanted::Everything;
                    collection.collect(cfg, &panes, &trackers, wanted, filter, at)
                };
                rebuilt.forget_every_tree();
                let drawn = drawn_by(&mut kept);
                assert_eq!(
                    drawn,
                    drawn_by(&mut rebuilt),
                    "world {seed}, change {change}"
                );
                if let Some(last) = &last {
                    built_nothing += usize::from(hands_on_the_trees_of(&drawn, last));
                }
                last = Some(drawn);
                for _ in 0..world.dice.one_of(&[1, 1, 1, 2, 4]) {
                    world.moves();
                }
            }
        }
        let share = built_nothing * 100 / (WORLDS as usize * CHANGES as usize);
        assert!(share >= at_least, "only {share}% of changes built nothing");
    }

    /// A view that looks each second at agents who come, go and talk, drawn
    /// beside one that builds every tree again. Now and then a project has
    /// news, and both collect. Whatever the first last drew says what the
    /// second does.
    ///
    /// How often a look drew nothing is held as well, because one that always
    /// drew would pass the rest. So is how often one drew over the trees that
    /// stood.
    fn looks_as_building_every_tree_again_would(is_focused: bool, at_least: [usize; 2]) {
        const WORLDS: u64 = 60;
        const CHANGES: i64 = 12;

        let mut cfg = every_project();
        cfg.tui.agent_refresh_seconds = 0;
        let (mut looks, mut drew_nothing, mut built_nothing) = (0, 0, 0);
        for seed in 1..=WORLDS {
            let mut world = World::of(seed);
            let focus = is_focused.then(|| world.any_bead_of(0));
            let (mut view, mut rebuilt) = (Collection::default(), Collection::default());
            view.focus_on(focus.clone());
            rebuilt.focus_on(focus);
            let filter = [Filter::All, Filter::LiveAgents][world.dice.roll(2)];
            let mut shown: Option<Snapshot> = None;
            for change in 0..=CHANGES {
                let has_news = shown.is_none() || world.dice.once_in(4);
                if has_news {
                    world.moves();
                } else if world.dice.once_in(3) {
                    world.a_pane_changes_hands();
                } else {
                    world.an_agent_says_something();
                }
                let (trackers, panes) = (world.trackers(), world.panes());
                let at = now() + TimeDelta::seconds(change);
                let wanted = &Wanted::Everything;
                rebuilt.forget_every_tree();
                let drawn = rebuilt.collect(&cfg, &panes, &trackers, wanted, filter, at);
                if has_news {
                    shown = Some(view.collect(&cfg, &panes, &trackers, wanted, filter, at));
                } else {
                    looks += 1;
                    match view.look(&cfg, &panes, &trackers, filter, at) {
                        CameBack::Anew(snapshot) => {
                            let last = shown.as_ref().expect("the first is collected");
                            let is_kept = !last.collected.is_empty()
                                && hands_on_the_trees_of(&snapshot, last);
                            built_nothing += usize::from(is_kept);
                            shown = Some(*snapshot);
                        }
                        CameBack::AsBefore(_) => drew_nothing += 1,
                    }
                }
                let shown = shown.as_ref().expect("the first is collected");
                assert_eq!(shown.trees, drawn.trees, "world {seed}, change {change}");
                assert_eq!(
                    shown.hidden_trees, drawn.hidden_trees,
                    "world {seed}, change {change}"
                );
                assert_eq!(
                    shown.unattributed, drawn.unattributed,
                    "world {seed}, change {change}"
                );
                assert_eq!(
                    shown.conflicts, drawn.conflicts,
                    "world {seed}, change {change}"
                );
                assert!(
                    shown.says_the_same_as(&drawn),
                    "world {seed}, change {change}"
                );
            }
        }
        let shares = [drew_nothing, built_nothing].map(|of| of * 100 / looks);
        assert!(
            shares[0] >= at_least[0],
            "only {}% of looks drew nothing",
            shares[0]
        );
        assert!(
            shares[1] >= at_least[1],
            "only {}% of looks drew over the trees that stood",
            shares[1]
        );
    }

    #[test]
    fn a_view_of_one_bead_that_looks_draws_every_change_in_the_panes() {
        looks_as_building_every_tree_again_would(true, [20, 30]);
    }

    #[test]
    fn a_view_of_every_tree_that_looks_draws_every_change_in_the_panes() {
        looks_as_building_every_tree_again_would(false, [20, 25]);
    }

    fn one_project_of_every() -> Config {
        every_project().scoped_to_the_project_holding(Path::new(DUNWICH))
    }

    #[test]
    fn a_view_of_one_bead_draws_every_change_in_every_project() {
        draws_as_building_every_tree_again_would(&every_project(), true, 40);
    }

    #[test]
    fn a_view_of_every_tree_draws_every_change_in_every_project() {
        draws_as_building_every_tree_again_would(&every_project(), false, 15);
    }

    #[test]
    fn a_view_of_one_bead_draws_every_change_its_project_reaches() {
        draws_as_building_every_tree_again_would(&one_project_of_every(), true, 65);
    }

    #[test]
    fn a_view_of_one_project_draws_every_change_its_trees_reach() {
        draws_as_building_every_tree_again_would(&one_project_of_every(), false, 52);
    }

    // ---- the trees kept across projects ---------------------------------

    /// What a config says of the projects of a world, written over at random.
    struct Says {
        /// The projects by their place in `PROJECTS`, in the order named.
        order: [usize; 4],
        states_its_prefix: [bool; 4],
        /// The one project the run is of, where it is not of every one.
        alone: Option<usize>,
        /// A bead of dunwich's named as a root.
        root: Option<String>,
    }

    impl Says {
        fn of(dice: &mut Dice) -> Self {
            let mut says = Says {
                order: [0, 1, 2, 3],
                states_its_prefix: [false; 4],
                alone: None,
                root: None,
            };
            for _ in 0..3 {
                says.changes(dice);
            }
            says
        }

        fn changes(&mut self, dice: &mut Dice) {
            let project = dice.roll(4);
            match dice.roll(5) {
                0 => self.order.swap(project, dice.roll(4)),
                1 | 2 => self.states_its_prefix[project] ^= true,
                3 => self.alone = [None, None, Some(0), Some(1)][project],
                _ => self.root = [None, Some(format!("dun-{}", dice.roll(9)))][project % 2].clone(),
            }
        }

        fn config(&self) -> Config {
            let mut said: String = self
                .order
                .iter()
                .map(|&at| {
                    let (name, path, prefix) = PROJECTS[at];
                    let prefix = match self.states_its_prefix[at] {
                        true => format!("prefix = \"{}\"\n", prefix.trim_end_matches('-')),
                        false => String::new(),
                    };
                    format!("[[projects]]\nname = \"{name}\"\npath = \"{path}\"\n{prefix}")
                })
                .collect();
            if let Some(root) = &self.root {
                said += &format!("[roots.explicit]\ndunwich = [\"{root}\"]\n");
            }
            let cfg = Config::from_toml(&said).expect("the config parses");
            match self.alone {
                Some(at) => cfg.scoped_to_the_project_holding(Path::new(PROJECTS[at].1)),
                None => cfg,
            }
        }
    }

    impl World {
        /// Two trees across projects that each turn on beads they do not hold,
        /// and those beads. A bead of ferry's waits on kadath's and is related
        /// to another of ferry's. One of kadath's waits on ferry's, and on an
        /// id that dunwich and lander each hold a finished bead under.
        fn turns_on_beads_no_tree_holds(&mut self) -> [(usize, String); 3] {
            let [related, aside] = self.two_ids_of(1);
            let [waiting, beyond] = self.two_ids_of(2);
            let shared = self.any_id_of(0);
            self.holds_instead(2, &beyond, "open", &[]);
            self.holds_instead(1, &aside, "open", &[]);
            self.holds_instead(1, &related, "open", &[&format!("kadath:{beyond}")]);
            let held = self.beads[1].last_mut().expect("the bead just held");
            let edges = held["dependencies"].as_array_mut().expect("the edges");
            edges.push(json!({"depends_on_id": aside, "type": "related"}));
            self.holds_instead(2, &waiting, "open", &[&format!("ferry:{aside}"), &shared]);
            for project in [0, 3] {
                self.holds_instead(project, &shared, "closed", &[]);
            }
            [(1, aside), (0, shared.clone()), (3, shared)]
        }

        /// `project`'s bead `id` goes, finishes or reopens, or is filed again.
        fn comes_goes_or_finishes(&mut self, project: usize, id: &str) {
            let mut held = self.beads[project].iter().filter(|bead| bead["id"] == id);
            let status = match held.next().map(|bead| bead["status"] == "closed") {
                Some(_) if self.dice.once_in(2) => {
                    return self.beads[project].retain(|bead| bead["id"] != id);
                }
                Some(true) => "open",
                _ => "closed",
            };
            self.holds_instead(project, id, status, &[]);
        }
    }

    /// A view beside one that keeps no tree, over worlds whose beads, panes,
    /// trackers and config change. Whatever moves, the two draw the same and
    /// hold the same trees across projects, and the first holds no copy of a
    /// bead but the one last read.
    ///
    /// Half the time the view would draw again whatever moved, so that more
    /// trees are looked over. The other half, what moves while it draws
    /// nothing has to count once it does.
    ///
    /// How many trees it assembled is held as well, because a view that kept
    /// none would pass the rest.
    #[test]
    fn a_view_keeping_trees_across_projects_draws_as_one_that_keeps_none() {
        const WORLDS: u64 = 300;
        const CHANGES: i64 = 16;

        let assembled = crate::model::tree::assembled_across_projects;
        let (mut kept, mut built, mut looked_over) = (0, 0, 0);
        for seed in 1..=WORLDS {
            let mut world = World::of(seed);
            let mut says = Says::of(&mut world.dice);
            let focus = world.dice.once_in(2).then(|| world.any_bead_of(0));
            let turned_on = world.turns_on_beads_no_tree_holds();
            let [mut view, mut rebuilt] = std::array::from_fn(|_| {
                let mut collection = Collection::default();
                collection.focus_on(focus.clone());
                collection
            });
            for change in 0..=CHANGES {
                let (cfg, trackers, panes) = (says.config(), world.trackers(), world.panes());
                let at = now() + TimeDelta::seconds(change);
                let drawn_by = |collection: &mut Collection| {
                    let wanted = &Wanted::Everything;
                    collection.collect(&cfg, &panes, &trackers, wanted, Filter::All, at)
                };
                let when = format!("world {seed}, change {change}");
                if world.dice.once_in(2) {
                    view.draw_again();
                }
                rebuilt.forget_every_tree();
                assembled();
                let drawn = drawn_by(&mut view);
                let by_the_view = assembled().len();
                assert_eq!(drawn, drawn_by(&mut rebuilt), "{when}");
                let by_the_other = assembled().len();

                if let Some(trees) = view.trees_across() {
                    assert_eq!(Some(trees), rebuilt.trees_across(), "{when}");
                    assert!(view.trees_across_hold_beads_as_last_read(), "{when}");
                    looked_over += by_the_other;
                    built += by_the_view;
                    kept += by_the_other.saturating_sub(by_the_view);
                }
                for _ in 0..world.dice.one_of(&[1, 1, 1, 2, 4]) {
                    match world.dice.roll(12) {
                        0 => says.changes(&mut world.dice),
                        1 => {
                            let project = world.dice.roll(4);
                            world.is_down[project] ^= true;
                        }
                        2 | 3 => {
                            let (project, id) = &turned_on[world.dice.roll(turned_on.len())];
                            world.comes_goes_or_finishes(*project, id);
                        }
                        _ => world.moves(),
                    }
                }
            }
        }
        assert!(
            kept * 100 >= looked_over * 40,
            "of {looked_over} trees, {built} were assembled again"
        );
    }

    type Rows = BTreeMap<&'static str, Vec<Value>>;

    /// Four trees across projects, each on a bead of dunwich's. `dun-1` waits
    /// on ferry's `fer-2`, on `shr-1`, which ferry and kadath both hold, and
    /// on `zog-1` and `fer-10`, which nobody does. It names `fer-9` and
    /// `dun-30` by an edge of another kind, and nobody holds `dun-30`. `dun-5`
    /// waits on kadath's `kad-1` and is related to `dun-9`. `dun-8` waits on
    /// ferry's `fer-20`, beneath which `fer-21` is. `dun-7` waits on `dun-31`
    /// and is related to `dun-32`, which its edges say are dunwich's and
    /// nobody holds.
    fn four_trees_across() -> Rows {
        let bead = |id: &str, on: &[(&str, &str)]| {
            let edges: Vec<Value> = on
                .iter()
                .map(|(kind, on)| json!({"depends_on_id": on, "type": kind}))
                .collect();
            let mut bead = json!({
                "id": id, "title": "as filed", "status": "open", "priority": 2,
                "dependencies": edges, "metadata": {},
            });
            hangs(&mut bead);
            bead
        };
        let mut finished = bead("shr-1", &[]);
        finished["status"] = "closed".into();
        let of_dun_1 = [
            ("blocks", "fer-2"),
            ("blocks", "shr-1"),
            ("blocks", "zog-1"),
            ("blocks", "fer-10"),
            ("related", "ferry:fer-9"),
            ("related", "dun-30"),
        ];
        BTreeMap::from([
            (
                "dunwich",
                vec![
                    bead("dun-1", &of_dun_1),
                    bead("dun-5", &[("blocks", "kad-1"), ("related", "dun-9")]),
                    bead(
                        "dun-7",
                        &[("blocks", "dunwich:dun-31"), ("related", "dunwich:dun-32")],
                    ),
                    bead("dun-8", &[("blocks", "fer-20")]),
                    bead("dun-9", &[]),
                    bead("fer-90", &[]),
                ],
            ),
            (
                "ferry",
                vec![
                    bead("fer-2", &[]),
                    bead("fer-4", &[]),
                    bead("fer-9", &[]),
                    bead("fer-20", &[]),
                    bead("fer-21", &[("parent-child", "fer-20")]),
                    bead("shr-1", &[]),
                ],
            ),
            (
                "kadath",
                vec![bead("kad-1", &[]), bead("kad-2", &[]), finished],
            ),
        ])
    }

    fn holding(rows: &Rows) -> Fakes {
        rows.iter()
            .fold(Fakes::default(), |trackers, (name, rows)| {
                let rows = beads(&Value::Array(rows.clone()).to_string());
                trackers.with(name, Fake::holding(rows).without_a_fingerprint())
            })
    }

    fn three_projects() -> Config {
        Config::from_toml(&format!(
            "[[projects]]\nname = \"dunwich\"\npath = \"{DUNWICH}\"\n\
             [[projects]]\nname = \"ferry\"\npath = \"{FERRY}\"\n\
             [[projects]]\nname = \"kadath\"\npath = \"/srv/work/kadath\"\n"
        ))
        .expect("the config parses")
    }

    /// The bead `id` of `project`, to be written over.
    fn held_in<'b>(rows: &'b mut Rows, project: &str, id: &str) -> &'b mut Value {
        rows.get_mut(project)
            .and_then(|rows| rows.iter_mut().find(|bead| bead["id"] == id))
            .expect("the bead is there")
    }

    fn filed(rows: &mut Rows, project: &str, id: &str) {
        let bead = json!({
            "id": id, "title": "filed since", "status": "open", "priority": 2,
            "dependencies": [], "metadata": {},
        });
        rows.get_mut(project).expect("the project").push(bead);
    }

    fn gone(rows: &mut Rows, project: &str, id: &str) {
        let rows = rows.get_mut(project).expect("the project");
        rows.retain(|bead| bead["id"] != id);
    }

    /// One view that is drawn as things move, beside one that keeps no tree.
    struct Beside {
        view: Collection,
        rebuilt: Collection,
    }

    impl Beside {
        fn drawing(cfg: &Config, trackers: &Fakes) -> Self {
            let mut beside = Beside {
                view: Collection::default(),
                rebuilt: Collection::default(),
            };
            beside.draws(cfg, trackers, &[]);
            beside
        }

        /// Draw both over what `trackers` say now, and hand back the root of
        /// each tree across projects the view assembled for it.
        fn draws(&mut self, cfg: &Config, trackers: &Fakes, panes: &[Pane]) -> Vec<String> {
            let panes = Provider::holding(panes.to_vec());
            let drawn_by = |collection: &mut Collection| {
                let wanted = &Wanted::Everything;
                collection.collect(cfg, &panes, trackers, wanted, Filter::All, now())
            };
            self.rebuilt.forget_every_tree();
            crate::model::tree::assembled_across_projects();
            let drawn = drawn_by(&mut self.view);
            let assembled = crate::model::tree::assembled_across_projects();
            assert_eq!(drawn, drawn_by(&mut self.rebuilt));
            if let Some(trees) = self.view.trees_across() {
                assert_eq!(Some(trees), self.rebuilt.trees_across());
                assert!(self.view.trees_across_hold_beads_as_last_read());
            }
            assembled
        }
    }

    const EVERY_TREE_ACROSS: [&str; 4] = ["dun-1", "dun-5", "dun-7", "dun-8"];

    /// Each kind of move that can alter a tree across projects assembles that
    /// tree again, and leaves the others as they stand.
    #[test]
    fn a_move_assembles_again_the_trees_across_projects_that_it_could_alter() {
        type Move = (&'static str, fn(&mut Rows), &'static [&'static str]);
        let moves: [Move; 21] = [
            (
                "a bead a tree holds says something else",
                |rows| held_in(rows, "ferry", "fer-2")["title"] = "said again".into(),
                &["dun-1"],
            ),
            (
                "a bead further down does",
                |rows| held_in(rows, "ferry", "fer-21")["priority"] = 0.into(),
                &["dun-8"],
            ),
            (
                "a bead a tree holds goes",
                |rows| gone(rows, "ferry", "fer-2"),
                &["dun-1"],
            ),
            (
                "one is filed under an id a tree waits on",
                |rows| filed(rows, "ferry", "fer-10"),
                &["dun-1"],
            ),
            (
                "one is filed in the waiting bead's project",
                |rows| filed(rows, "dunwich", "fer-2"),
                &["dun-1"],
            ),
            (
                "one is filed under an id a tree names by another edge",
                |rows| filed(rows, "dunwich", "dun-30"),
                &["dun-1"],
            ),
            (
                "one that a tree only names by another edge goes",
                |rows| gone(rows, "dunwich", "dun-9"),
                &["dun-5"],
            ),
            (
                "one an edge says is of its own project is filed",
                |rows| filed(rows, "dunwich", "dun-31"),
                &["dun-7"],
            ),
            (
                "a bead comes to hang beneath one a tree holds",
                |rows| {
                    let edge = json!([{"depends_on_id": "fer-2", "type": "parent-child"}]);
                    held_in(rows, "ferry", "fer-4")["dependencies"] = edge;
                    hangs(held_in(rows, "ferry", "fer-4"));
                },
                &["dun-1"],
            ),
            (
                "one hangs there no longer",
                |rows| {
                    held_in(rows, "ferry", "fer-21")["dependencies"] = json!([]);
                    hangs(held_in(rows, "ferry", "fer-21"));
                },
                &["dun-8"],
            ),
            (
                "the unfinished one of two sharing an id finishes",
                |rows| held_in(rows, "ferry", "shr-1")["status"] = "closed".into(),
                &["dun-1"],
            ),
            (
                "the finished one of two sharing an id reopens",
                |rows| held_in(rows, "kadath", "shr-1")["status"] = "open".into(),
                &["dun-1"],
            ),
            (
                "one of two sharing an id goes",
                |rows| gone(rows, "kadath", "shr-1"),
                &EVERY_TREE_ACROSS,
            ),
            (
                "a project gains its first bead of a prefix",
                |rows| filed(rows, "kadath", "zog-7"),
                &EVERY_TREE_ACROSS,
            ),
            (
                "a project stops answering",
                |rows| drop(rows.remove("kadath")),
                &EVERY_TREE_ACROSS,
            ),
            (
                "a bead that no tree across projects holds or names moves",
                |rows| held_in(rows, "kadath", "kad-2")["title"] = "said again".into(),
                &[],
            ),
            (
                "one is filed that none names",
                |rows| filed(rows, "ferry", "fer-30"),
                &[],
            ),
            (
                "one that a tree only names by another edge moves",
                |rows| held_in(rows, "ferry", "fer-9")["title"] = "said again".into(),
                &[],
            ),
            (
                "a bead comes to wait on one a tree holds",
                |rows| waits_on(held_in(rows, "ferry", "fer-4"), "fer-2"),
                &[],
            ),
            (
                "a tree across projects comes to be",
                |rows| waits_on(held_in(rows, "dunwich", "dun-9"), "kad-2"),
                &["dun-9"],
            ),
            (
                "one finishes",
                |rows| held_in(rows, "dunwich", "dun-5")["status"] = "closed".into(),
                &[],
            ),
        ];
        let cfg = three_projects();
        for (what, moving, altered) in moves {
            let first = four_trees_across();
            let mut later = four_trees_across();
            moving(&mut later);
            let down = |rows: &Rows| match rows.contains_key("kadath") {
                true => holding(rows),
                false => holding(rows).without_the_credential_it_asked_for("kadath"),
            };
            for (from, to) in [(&first, &later), (&later, &first)] {
                let mut beside = Beside::drawing(&cfg, &down(from));
                let assembled = beside.draws(&cfg, &down(to), &[]);
                if std::ptr::eq(from, &first) {
                    assert_eq!(assembled, altered, "{what}");
                }
            }
        }
    }

    /// Each thing the config says that a tree across projects turns on has
    /// every one assembled again.
    #[test]
    fn a_config_that_could_alter_a_tree_across_projects_assembles_them_all_again() {
        let config = |projects: &str| Config::from_toml(projects).expect("the config parses");
        let project = |name: &str, more: &str| {
            format!("[[projects]]\nname = \"{name}\"\npath = \"/srv/work/{name}\"\n{more}")
        };
        let [dunwich, ferry, kadath] = ["dunwich", "ferry", "kadath"].map(|name| project(name, ""));
        let down = project("lander", "");
        let first = config(&(dunwich.clone() + &ferry + &kadath + &down));
        let changes = [
            (
                "the order of the projects",
                dunwich.clone() + &kadath + &ferry + &down,
            ),
            (
                "the prefix a silent project states",
                dunwich.clone() + &ferry + &kadath + &project("lander", "prefix = \"zog\"\n"),
            ),
            ("which projects there are", dunwich + &ferry + &kadath),
        ];
        let trackers =
            || holding(&four_trees_across()).without_the_credential_it_asked_for("lander");
        for (what, later) in changes {
            let mut beside = Beside::drawing(&first, &trackers());
            assert_eq!(
                beside.draws(&config(&later), &trackers(), &[]),
                EVERY_TREE_ACROSS,
                "{what}"
            );
        }
        let mut beside = Beside::drawing(&first, &trackers());
        let alone = first.scoped_to_the_project_holding(Path::new("/srv/work/dunwich"));
        beside.draws(&alone, &trackers(), &[]);
        assert_eq!(beside.view.trees_across().map(BTreeMap::len), Some(1));
    }

    /// A finished bead is the root of a tree only while a pane names it, or
    /// the config does.
    #[test]
    fn a_new_root_has_its_tree_assembled_across_projects_and_no_other() {
        let mut rows = four_trees_across();
        held_in(&mut rows, "dunwich", "dun-5")["status"] = "closed".into();
        let trackers = holding(&rows);
        let cfg = three_projects();

        let mut beside = Beside::drawing(&cfg, &trackers);
        let on_it = [named(pane("w:p1", DUNWICH, PaneStatus::Working), "dun-5")];
        assert_eq!(beside.draws(&cfg, &trackers, &on_it), ["dun-5"]);
        assert_eq!(beside.draws(&cfg, &trackers, &[]), [""; 0]);

        let mut naming = three_projects();
        let roots = &mut naming.roots.explicit;
        roots.insert("dunwich".to_string(), vec!["dun-5".to_string()]);
        assert_eq!(beside.draws(&naming, &trackers, &[]), ["dun-5"]);
    }

    /// Two moves that each draw nothing on a view of `dun-7` are counted once
    /// a third has it draw.
    #[test]
    fn every_move_since_a_tree_across_projects_was_assembled_counts() {
        let cfg = three_projects();
        let mut rows = four_trees_across();
        let mut beside = Beside::drawing(&cfg, &holding(&rows));
        let on = BeadKey {
            project: "dunwich".to_string(),
            id: "dun-7".to_string(),
        };
        beside.view.focus_on([on.clone()]);
        beside.rebuilt.focus_on([on]);
        beside.draws(&cfg, &holding(&rows), &[]);

        held_in(&mut rows, "ferry", "fer-2")["title"] = "said again".into();
        assert_eq!(beside.draws(&cfg, &holding(&rows), &[]), [""; 0]);
        held_in(&mut rows, "ferry", "fer-20")["title"] = "said again".into();
        assert_eq!(beside.draws(&cfg, &holding(&rows), &[]), [""; 0]);
        assert_eq!(beside.view.trees_across(), None, "nothing was drawn again");

        held_in(&mut rows, "dunwich", "dun-7")["title"] = "said again".into();
        assert_eq!(
            beside.draws(&cfg, &holding(&rows), &[]),
            ["dun-1", "dun-7", "dun-8"]
        );
    }

    // ---- the same over a listing kept a while ---------------------------

    /// What `snapshot` says is wrong for want of an agent, or for one that is
    /// there.
    fn blamed_on_agents(snapshot: &Snapshot) -> BTreeSet<String> {
        let on_a_bead = snapshot
            .collected
            .iter()
            .flat_map(|tree| &tree.beads)
            .flat_map(|node| {
                let from_no_pane = match &node.watching {
                    Watching::Known { unreported, .. } if *unreported > 0 => {
                        Some(format!("{unreported} of {:?} in no pane", node.watched_by))
                    }
                    _ => None,
                };
                node.anomalies
                    .iter()
                    .filter(|fired| {
                        !matches!(fired, Anomaly::StaleClaim { .. } | Anomaly::Unwatched)
                    })
                    .map(|fired| format!("{fired:?}"))
                    .chain(from_no_pane)
                    .map(|flag| format!("{:?}: {flag}", node.key()))
            });
        let conflicts = snapshot.conflicts.iter();
        on_a_bead
            .chain(conflicts.map(|conflict| format!("{conflict:?}")))
            .collect()
    }

    /// A view keeping each listing four seconds, over a run of worlds that
    /// change every second, drawn beside one that lists at every collection.
    /// Whatever it newly says is wrong, it says over the agents as they stand,
    /// and so draws what the other does. It draws the same where a listing
    /// falls due. In between it draws what it would with every tree built
    /// again.
    ///
    /// How often each of those happened is held as well, because a view that
    /// always listed would pass the rest.
    #[test]
    fn a_view_keeping_a_listing_newly_flags_nothing_from_it() {
        const WORLDS: u64 = 60;
        const CHANGES: i64 = 12;

        let mut keeping = every_project();
        keeping.tui.agent_refresh_seconds = 4;
        let mut listing = every_project();
        listing.tui.agent_refresh_seconds = 0;
        let (mut kept, mut behind, mut flagged_early) = (0, 0, 0);
        for seed in 1..=WORLDS {
            let mut world = World::of(seed);
            let [mut view, mut rebuilt, mut beside] =
                std::array::from_fn(|_| Collection::default());
            let mut blamed = BTreeSet::new();
            let mut listed_at = None;
            for change in 0..=CHANGES {
                let (trackers, panes) = (world.trackers(), world.panes().listed_by_a_process());
                let at = now() + TimeDelta::seconds(change);
                let drawn_by = |collection: &mut Collection, cfg: &Config| {
                    collection.collect_news_of_every_project(cfg, &panes, &trackers, at)
                };
                rebuilt.forget_every_tree();
                let drawn = drawn_by(&mut view, &keeping);
                let up_to_date = drawn_by(&mut beside, &listing);
                let when = format!("world {seed}, change {change}");
                assert_eq!(drawn, drawn_by(&mut rebuilt, &keeping), "{when}");

                let blames = blamed_on_agents(&drawn);
                let is_new = !blames.is_subset(&blamed);
                let was_due = listed_at.is_none_or(|listed| at - listed >= TimeDelta::seconds(4));
                if is_new || was_due {
                    assert!(drawn.says_the_same_as(&up_to_date), "{when}: {blames:?}");
                } else if drawn.agents_due_at.is_some() {
                    kept += 1;
                    behind += usize::from(!drawn.says_the_same_as(&up_to_date));
                }
                flagged_early += usize::from(is_new && !was_due);
                blamed = blames;
                if drawn.agents_due_at.is_none() {
                    listed_at = Some(at);
                }
                for _ in 0..world.dice.one_of(&[1, 1, 1, 2, 4]) {
                    world.moves();
                }
            }
        }
        let share = |of: usize| of * 100 / (WORLDS as usize * CHANGES as usize);
        assert!(share(kept) >= 30, "a listing stood at {}%", share(kept));
        assert!(share(behind) >= 5, "and was behind at {}%", share(behind));
        assert!(
            share(flagged_early) >= 5,
            "a flag had the agents listed at {}%",
            share(flagged_early)
        );
    }

    /// Agents that come and go in two sessions, one of which goes silent now
    /// and then, and the beads they claim.
    struct Seats {
        dice: Dice,
        panes: Vec<Pane>,
        opened: usize,
        claims: [Value; 4],
        is_silent: bool,
    }

    impl Seats {
        const SILENT: &'static str = "kadath";

        fn of(seed: u64) -> Self {
            let claims = std::array::from_fn(|at| {
                json!({
                    "id": format!("dun-7.{at}"), "title": "as filed", "status": "open",
                    "parent": "dun-7", "metadata": {},
                    "dependencies": [{"depends_on_id": "dun-7", "type": "parent-child"}],
                })
            });
            let mut seats = Self {
                dice: Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
                panes: Vec::new(),
                opened: 0,
                claims,
                is_silent: false,
            };
            seats.a_pane_opens();
            seats
        }

        /// A pane under an id no pane has had, as herdr mints them.
        fn a_pane_opens(&mut self) {
            self.opened += 1;
            let mut opened = pane(&format!("w:p{}", self.opened), DUNWICH, PaneStatus::Working);
            if self.dice.once_in(2) {
                opened = holding_agent(opened, &format!("sess-{}", self.opened));
            }
            if !self.dice.once_in(3) {
                opened = in_session(opened, Self::SILENT);
            }
            self.panes.push(opened);
        }

        fn moves(&mut self, at: DateTime<Utc>) {
            match self.dice.roll(8) {
                0 | 1 => self.a_pane_opens(),
                2 if !self.panes.is_empty() => {
                    let leaving = self.dice.roll(self.panes.len());
                    self.panes.remove(leaving);
                }
                3 => self.is_silent = !self.is_silent,
                4 => {
                    let bead = self.dice.roll(self.claims.len());
                    self.claims[bead]["status"] = "open".into();
                    self.claims[bead]["updated_at"] = at.to_rfc3339().into();
                }
                _ => self.an_agent_claims(at),
            }
        }

        /// The agent opened last claims a bead, or one opened before it.
        fn an_agent_claims(&mut self, at: DateTime<Utc>) {
            let Some(newest) = self.panes.len().checked_sub(1) else {
                return;
            };
            let from = match self.dice.once_in(3) {
                true => self.dice.roll(newest + 1),
                false => newest,
            };
            let agent = &self.panes[from];
            let mut names = json!({ "agent_pane": agent.pane_id });
            if let Some(session) = agent.live_agent_session() {
                if self.dice.once_in(2) {
                    names = json!({});
                }
                names["agent_session"] = session.into();
            }
            let bead = self.dice.roll(self.claims.len());
            self.claims[bead]["status"] = "in_progress".into();
            self.claims[bead]["metadata"] = names;
            self.claims[bead]["updated_at"] = at.to_rfc3339().into();
        }

        /// A claim names its agent and the pane that agent was in, which
        /// another now holds, in the session that always answers.
        fn a_claim_outlives_its_agent(&mut self) {
            self.opened += 2;
            let id = format!("w:p{}", self.opened);
            let [left, took] = [1, 0].map(|back| format!("sess-{}", self.opened - back));
            let held = pane(&id, DUNWICH, PaneStatus::Working);
            self.panes.push(holding_agent(held, &took));
            let bead = self.dice.roll(self.claims.len());
            self.claims[bead]["status"] = "in_progress".into();
            self.claims[bead]["metadata"] = json!({"agent_pane": id, "agent_session": left});
            self.claims[bead]["updated_at"] = now().to_rfc3339().into();
        }

        /// A bead is written over with its claim left as it was, or a pane
        /// passes to another agent.
        fn a_claim_and_its_pane_part(&mut self, at: DateTime<Utc>) {
            if self.panes.is_empty() || self.dice.once_in(2) {
                let bead = self.dice.roll(self.claims.len());
                self.claims[bead]["updated_at"] = at.to_rfc3339().into();
                return;
            }
            let passes = self.dice.roll(self.panes.len());
            let held = self.panes.remove(passes);
            self.opened += 1;
            let taken = holding_agent(held, &format!("sess-{}", self.opened));
            self.panes.insert(passes, taken);
        }

        fn trackers(&self) -> Fakes {
            let mut beads = ["dun-7", "dun-9"]
                .map(|id| json!({"id": id, "title": "as filed", "status": "open"}))
                .to_vec();
            beads.extend(self.claims.iter().cloned());
            let rows = Value::Array(beads).to_string();
            Fakes::default().with(
                "dunwich",
                Fake::holding(super::super::fixtures::beads(&rows)).without_a_fingerprint(),
            )
        }

        fn provider(&self) -> Provider {
            let provider = Provider::holding(self.panes.clone()).listed_by_a_process();
            if !self.is_silent {
                return provider;
            }
            provider.not_answering_for(Self::SILENT, unanswered())
        }
    }

    /// What asking a session that has gone silent for its panes comes to.
    fn unanswered() -> RunFailure {
        RunFailure {
            kind: FailureKind::Unavailable,
            program: "herdr".to_string(),
            detail: "no socket".to_string(),
            unreadable: None,
            ran: None,
        }
    }

    /// A view that keeps its listings a while, beside one that lists at every
    /// collection and so has seen every pane that ever answered. The first
    /// newly flags no claim that the second does not flag, though a session
    /// goes silent with panes only the second had seen.
    ///
    /// How often it held a flag back over a silent session, and how often it
    /// raised one, are held as well: a view that never did either would pass
    /// the rest.
    #[test]
    fn a_silent_session_hides_no_more_from_a_view_keeping_its_listings() {
        const WORLDS: u64 = 100;
        const CHANGES: i64 = 20;

        let mut keeping = crate::app::fixtures::one_project();
        keeping.tui.agent_refresh_seconds = 4;
        let mut listing = keeping.clone();
        listing.tui.agent_refresh_seconds = 0;
        let claims = |snapshot: &Snapshot| -> BTreeSet<Flag> {
            flags::resting_on_a_listing(snapshot, &keeping.join)
                .into_iter()
                .filter(|flag| matches!(flag, Flag::OrphanClaim { .. }))
                .collect()
        };
        let (mut held_back, mut raised) = (0, 0);
        for seed in 1..=WORLDS {
            let mut seats = Seats::of(seed);
            let [mut view, mut beside] = std::array::from_fn(|_| Collection::default());
            let mut flagged = BTreeSet::new();
            for change in 0..=CHANGES {
                let at = now() + TimeDelta::seconds(change);
                let (trackers, provider) = (seats.trackers(), seats.provider());
                let drawn_by = |collection: &mut Collection, cfg: &Config| {
                    claims(&collection.collect_news_of_every_project(cfg, &provider, &trackers, at))
                };
                let drawn = drawn_by(&mut view, &keeping);
                let up_to_date = drawn_by(&mut beside, &listing);
                let newly: BTreeSet<_> = drawn.difference(&flagged).collect();
                assert!(
                    newly.iter().all(|flag| up_to_date.contains(flag)),
                    "seed {seed}, change {change}: {newly:?} beside {up_to_date:?}"
                );
                if seats.is_silent {
                    held_back += usize::from(!up_to_date.is_subset(&drawn));
                    raised += newly.len();
                }
                flagged = drawn;
                for _ in 0..seats.dice.one_of(&[1, 1, 2]) {
                    seats.moves(at + TimeDelta::milliseconds(500));
                }
            }
        }
        assert!(held_back >= 20, "held back {held_back} times");
        assert!(raised >= 20, "raised {raised} flags");
    }

    /// What such a view draws, on everything or on a tree no agent is in, is
    /// what it would draw by building every tree again.
    #[test]
    fn a_view_beside_a_silent_session_draws_as_building_every_tree_again_would() {
        const WORLDS: u64 = 100;
        const CHANGES: i64 = 20;

        let mut cfg = crate::app::fixtures::one_project();
        cfg.tui.agent_refresh_seconds = 4;
        let mut built_nothing = 0;
        for seed in 1..=WORLDS {
            let mut seats = Seats::of(seed);
            let focus = seats.dice.once_in(2).then(|| BeadKey {
                project: "dunwich".to_string(),
                id: "dun-9".to_string(),
            });
            if seats.dice.once_in(2) {
                seats.a_claim_outlives_its_agent();
            }
            let [mut view, mut rebuilt] = std::array::from_fn(|_| {
                let mut collection = Collection::default();
                collection.focus_on(focus.clone());
                collection
            });
            let mut last: Option<Snapshot> = None;
            for change in 0..=CHANGES {
                let at = now() + TimeDelta::seconds(change);
                let (trackers, provider) = (seats.trackers(), seats.provider());
                let drawn_by = |collection: &mut Collection| {
                    collection.collect_news_of_every_project(&cfg, &provider, &trackers, at)
                };
                rebuilt.forget_every_tree();
                let drawn = drawn_by(&mut view);
                assert_eq!(
                    drawn,
                    drawn_by(&mut rebuilt),
                    "world {seed}, change {change}"
                );
                if let Some(last) = &last {
                    built_nothing += usize::from(hands_on_the_trees_of(&drawn, last));
                }
                last = Some(drawn);
                let moves_at = at + TimeDelta::milliseconds(500);
                match seats.dice.once_in(2) {
                    true => seats.moves(moves_at),
                    false => seats.a_claim_and_its_pane_part(moves_at),
                }
            }
        }
        let share = built_nothing * 100 / (WORLDS as usize * CHANGES as usize);
        assert!(share >= 54, "only {share}% of changes built nothing");
    }

    // ---- each kind of change --------------------------------------------

    /// Dunwich's `dun-1` is the tree the view is on. It waits on ferry's
    /// `fer-2`, and is related to `dun-5`, a tree of its own. A finished bead
    /// of each project waited on it, `dun-7` and `fer-7`. Ferry's `fer-3` is worked in one of ferry's panes. The other
    /// is named only by `fer-8`, which is finished and in no tree.
    fn dunwich_and_ferry() -> [Vec<Value>; 2] {
        let bead = |id: &str, edges: Value| {
            json!({
                "id": id, "title": format!("{id} as filed"), "status": "open",
                "dependencies": edges, "metadata": {},
            })
        };
        let under = |parent: &str| json!([{"depends_on_id": parent, "type": "parent-child"}]);
        let waiting_on = |on: &str| json!([{"depends_on_id": on, "type": "blocks"}]);
        let mut worked = bead("fer-3", json!([]));
        worked["metadata"] = json!({"agent_pane": "w:p2"});
        let mut left_behind = bead("fer-8", json!([]));
        left_behind["metadata"] = json!({"agent_pane": "w:p3"});
        let mut beads = [
            vec![
                bead("dun-1", json!([])),
                bead(
                    "dun-1.1",
                    json!([
                        {"depends_on_id": "dun-1", "type": "parent-child"},
                        {"depends_on_id": "fer-2", "type": "blocks"},
                        {"depends_on_id": "dun-5", "type": "related"},
                    ]),
                ),
                bead("dun-5", json!([])),
                bead("dun-5.1", under("dun-5")),
                bead("dun-7", waiting_on("dun-1")),
            ],
            vec![
                bead("fer-2", json!([])),
                worked,
                bead("fer-7", waiting_on("dun-1")),
                left_behind,
                bead("fer-9", json!([])),
            ],
        ];
        for finished in ["dun-7", "fer-7", "fer-8"] {
            row(&mut beads, finished)["status"] = "closed".into();
        }
        for bead in beads.iter_mut().flatten() {
            hangs(bead);
        }
        beads
    }

    /// Say `bead`'s parent as its row does, from its edges.
    fn hangs(bead: &mut Value) {
        let parent = bead["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|edge| edge["type"] == "parent-child")
            .map(|edge| edge["depends_on_id"].clone());
        bead["parent"] = parent.unwrap_or(Value::Null);
    }

    fn held_by(beads: &[Vec<Value>; 2], ready: &[&str]) -> Fakes {
        let holding = |beads: &[Value]| {
            let rows = Value::Array(beads.to_vec()).to_string();
            Fake::holding(super::super::fixtures::beads(&rows))
                .ready(ready.iter().copied())
                .without_a_fingerprint()
        };
        Fakes::default()
            .with("dunwich", holding(&beads[0]))
            .with("ferry", holding(&beads[1]))
    }

    /// What a view on `dun-1`, or on everything, draws of the two projects
    /// and then of `later`, and what it would by building every tree again.
    fn drawn_before_and_after(later: &Fakes, is_focused: bool) -> [Snapshot; 3] {
        let cfg = crate::app::fixtures::two_projects();
        drawn_under(
            &cfg,
            [&held_by(&dunwich_and_ferry(), &[]), later],
            is_focused,
        )
    }

    /// The same of any two readings, under `cfg`.
    fn drawn_under(cfg: &Config, readings: [&Fakes; 2], is_focused: bool) -> [Snapshot; 3] {
        let panes = Provider::holding(vec![
            pane("w:p1", DUNWICH, PaneStatus::Working),
            pane("w:p2", FERRY, PaneStatus::Working),
            pane("w:p3", FERRY, PaneStatus::Working),
            named(pane("w:p4", FERRY, PaneStatus::Working), "fer-12"),
        ]);
        let focus = is_focused.then(|| BeadKey {
            project: "dunwich".to_string(),
            id: "dun-1".to_string(),
        });
        let draw = |collection: &mut Collection, trackers: &Fakes, at| {
            collection.focus_on(focus.clone());
            let wanted = &Wanted::Everything;
            collection.collect(cfg, &panes, trackers, wanted, Filter::All, at)
        };
        let [first, later] = readings;
        let (mut standing, mut rebuilt) = (Collection::default(), Collection::default());
        let at = now() + TimeDelta::seconds(20);
        let before = draw(&mut standing, first, now());
        draw(&mut rebuilt, first, now());
        rebuilt.forget_every_tree();
        [
            before,
            draw(&mut standing, later, at),
            draw(&mut rebuilt, later, at),
        ]
    }

    /// The bead `id` of `beads`, to be written over.
    fn row<'b>(beads: &'b mut [Vec<Value>; 2], id: &str) -> &'b mut Value {
        beads
            .iter_mut()
            .flatten()
            .find(|bead| bead["id"] == id)
            .expect("the bead is there")
    }

    fn files(beads: &mut [Vec<Value>; 2], project: usize, mut bead: Value) {
        bead["title"] = "filed since".into();
        if bead["dependencies"].is_null() {
            bead["dependencies"] = json!([]);
        }
        bead["status"] = "open".into();
        hangs(&mut bead);
        beads[project].push(bead);
    }

    fn waits_on(bead: &mut Value, on: &str) {
        let edges = bead["dependencies"].as_array_mut().expect("the edges");
        edges.push(json!({"depends_on_id": on, "type": "blocks"}));
    }

    type Change = (&'static str, fn(&mut [Vec<Value>; 2]));

    /// Everything outside a tree that alters what a view of it draws is drawn
    /// at the collection that finds it.
    #[test]
    fn a_change_outside_a_tree_that_alters_it_is_drawn_at_once() {
        let changes: [Change; 16] = [
            ("a bead filed under a drawn one", |beads| {
                let under = json!([{"depends_on_id": "dun-1.1", "type": "parent-child"}]);
                files(beads, 0, json!({"id": "dun-1.2", "dependencies": under}));
            }),
            ("a bead that now waits on a drawn one", |beads| {
                waits_on(row(beads, "dun-5.1"), "dun-1.1");
            }),
            (
                "another project's bead that now waits on a drawn one",
                |beads| {
                    waits_on(row(beads, "fer-9"), "dun-1.1");
                },
            ),
            ("a gate a drawn bead now waits on", |beads| {
                files(beads, 0, json!({"id": "dun-8", "issue_type": "gate"}));
                waits_on(row(beads, "dun-1"), "dun-8");
            }),
            ("a bead now beneath one a drawn bead waits on", |beads| {
                waits_on(row(beads, "fer-2"), "fer-9");
            }),
            ("a tree that now holds a finished bead above it", |beads| {
                waits_on(row(beads, "dun-5"), "dun-7");
            }),
            ("another project's tree that does", |beads| {
                waits_on(row(beads, "fer-9"), "fer-7");
            }),
            ("a linked bead's title", |beads| {
                row(beads, "dun-5")["title"] = "said again".into();
            }),
            ("a linked bead's status", |beads| {
                row(beads, "dun-5")["status"] = "closed".into();
            }),
            ("a blocker closing in another project", |beads| {
                row(beads, "fer-2")["status"] = "closed".into();
            }),
            ("a blocker's id held by a second project", |beads| {
                files(beads, 0, json!({"id": "fer-2"}));
            }),
            ("a pane whose finished bead a tree now holds", |beads| {
                waits_on(row(beads, "fer-9"), "fer-8");
            }),
            ("a pane that no tree's bead named taken by one", |beads| {
                row(beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p3"});
            }),
            ("a bead that a pane names, filed", |beads| {
                files(beads, 1, json!({"id": "fer-12"}));
            }),
            ("a pane let go by its bead", |beads| {
                row(beads, "fer-3")["metadata"] = json!({});
            }),
            ("two beads that now name one pane", |beads| {
                row(beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p2"});
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            change(&mut beads);

            let [before, after, rebuilt] = drawn_before_and_after(&held_by(&beads, &[]), true);

            assert_eq!(after, rebuilt, "{what}");
            assert!(!after.says_the_same_as(&before), "{what} is on the screen");
        }
    }

    /// A run of dunwich alone reads ferry for what dunwich's trees reach in
    /// it, whether or not the view is on the tree that does. An agent on a
    /// bead reached so is joined, and here each names a pane of dunwich's,
    /// which is a conflict said on any view.
    #[test]
    fn an_agent_that_a_tree_left_out_now_reaches_is_drawn_at_once() {
        let cfg =
            crate::app::fixtures::two_projects().scoped_to_the_project_holding(Path::new(DUNWICH));
        let changes: [Change; 6] = [
            ("one on a bead its tree now waits on", |beads| {
                waits_on(row(beads, "dun-5"), "ferry:fer-3");
            }),
            ("one taken by a bead reached", |beads| {
                row(beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p1"});
            }),
            ("one on a bead now beneath a bead reached", |beads| {
                waits_on(row(beads, "fer-9"), "fer-3");
            }),
            ("one on a bead filed under an id waited on", |beads| {
                let worked = json!({"agent_pane": "w:p1"});
                files(beads, 1, json!({"id": "fer-10", "metadata": worked}));
            }),
            (
                "one on a bead that takes an id from another project",
                |beads| {
                    let worked = json!({"agent_pane": "w:p1"});
                    files(beads, 1, json!({"id": "dun-6", "metadata": worked}));
                },
            ),
            ("one on a bead whose id its own project lets go", |beads| {
                beads[0].retain(|bead| bead["id"] != "fer-3");
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            row(&mut beads, "fer-3")["metadata"] = json!({"agent_pane": "w:p1"});
            waits_on(row(&mut beads, "dun-5.1"), "ferry:fer-9");
            waits_on(row(&mut beads, "dun-5.1"), "ferry:fer-10");
            waits_on(row(&mut beads, "dun-5"), "zog-1");
            files(&mut beads, 0, json!({"id": "dun-6"}));
            files(&mut beads, 1, json!({"id": "dun-20"}));
            waits_on(row(&mut beads, "fer-9"), "dun-6");
            files(&mut beads, 0, json!({"id": "fer-3"}));
            files(&mut beads, 0, json!({"id": "fer-20"}));
            waits_on(row(&mut beads, "dun-5.1"), "fer-3");
            let first = held_by(&beads, &[]);
            change(&mut beads);

            let [before, after, rebuilt] = drawn_under(&cfg, [&first, &held_by(&beads, &[])], true);

            assert_eq!(after, rebuilt, "{what}");
            assert_eq!(
                (before.conflicts.len(), after.conflicts.len()),
                (0, 1),
                "{what}"
            );
        }
    }

    /// A finished bead in no tree of its own project is still in one that
    /// comes back to it through another project's bead.
    #[test]
    fn an_agent_on_a_bead_reached_by_way_of_another_project_is_drawn_at_once() {
        let cfg =
            crate::app::fixtures::two_projects().scoped_to_the_project_holding(Path::new(DUNWICH));
        let changes: [Change; 3] = [
            ("one taken by the bead come back to", |beads| {
                row(beads, "dun-9")["metadata"] = json!({"agent_pane": "w:p1"});
            }),
            ("one on a bead that one now waits on", |beads| {
                waits_on(row(beads, "dun-9"), "dun-10");
            }),
            ("one on a bead whose id its own project lets go", |beads| {
                beads[0].retain(|bead| bead["id"] != "fer-3");
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            row(&mut beads, "fer-3")["metadata"] = json!({"agent_pane": "w:p1"});
            waits_on(row(&mut beads, "dun-5.1"), "ferry:fer-9");
            waits_on(row(&mut beads, "fer-9"), "dunwich:dun-9");
            for id in ["dun-9", "dun-10", "fer-3", "fer-20"] {
                files(&mut beads, 0, json!({"id": id}));
                beads[0].last_mut().expect("the bead filed")["status"] = "closed".into();
            }
            waits_on(row(&mut beads, "dun-9"), "fer-3");
            row(&mut beads, "dun-10")["metadata"] = json!({"agent_pane": "w:p1"});
            let first = held_by(&beads, &[]);
            change(&mut beads);

            let [before, after, rebuilt] = drawn_under(&cfg, [&first, &held_by(&beads, &[])], true);

            assert_eq!(after, rebuilt, "{what}");
            assert!(
                (&after.unattributed, &after.conflicts)
                    != (&before.unattributed, &before.conflicts),
                "{what}"
            );
        }
    }

    /// And one that only a tree left out reached goes with that tree, or with
    /// the way down to it.
    #[test]
    fn an_agent_that_no_tree_now_reaches_is_drawn_gone_at_once() {
        let cfg =
            crate::app::fixtures::two_projects().scoped_to_the_project_holding(Path::new(DUNWICH));
        let changes: [Change; 2] = [
            ("its tree finished", |beads| {
                row(beads, "dun-8")["status"] = "closed".into();
            }),
            ("a finished bead let go by its tree", |beads| {
                row(beads, "dun-8")["dependencies"] = json!([]);
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            row(&mut beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p1"});
            files(&mut beads, 0, json!({"id": "dun-9"}));
            waits_on(row(&mut beads, "dun-9"), "ferry:fer-9");
            files(&mut beads, 0, json!({"id": "dun-8"}));
            waits_on(row(&mut beads, "dun-8"), "dun-9");
            row(&mut beads, "dun-9")["status"] = "closed".into();
            let first = held_by(&beads, &[]);
            change(&mut beads);

            let [before, after, rebuilt] = drawn_under(&cfg, [&first, &held_by(&beads, &[])], true);

            assert_eq!(after, rebuilt, "{what}");
            assert_eq!(
                (before.conflicts.len(), after.conflicts.len()),
                (1, 0),
                "{what}"
            );
        }
    }

    /// A project the run leaves out is read once any of its trees waits on a
    /// bead that project may hold, the trees left out of the view among them.
    #[test]
    fn a_project_that_a_tree_left_out_now_waits_on_is_read_at_once() {
        let cfg = Config::from_toml(&format!(
            "[[projects]]\nname = \"dunwich\"\npath = \"{DUNWICH}\"\n\
             [[projects]]\nname = \"ferry\"\npath = \"{FERRY}\"\nprefix = \"fer\"\n"
        ))
        .expect("the config parses")
        .scoped_to_the_project_holding(Path::new(DUNWICH));
        let changes: [Change; 2] = [
            ("a tree that now waits on one", |beads| {
                waits_on(row(beads, "dun-5"), "ferry:fer-9");
            }),
            ("a bead of the same id taken away", |beads| {
                beads[0].retain(|bead| bead["id"] != "fer-3");
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            row(&mut beads, "dun-1.1")["dependencies"] =
                json!([{"depends_on_id": "dun-1", "type": "parent-child"}]);
            files(&mut beads, 0, json!({"id": "fer-3"}));
            waits_on(row(&mut beads, "dun-5.1"), "fer-3");
            let first = held_by(&beads, &[]);
            change(&mut beads);

            let [before, after, rebuilt] = drawn_under(&cfg, [&first, &held_by(&beads, &[])], true);

            assert_eq!(after, rebuilt, "{what}");
            assert_eq!(before.projects, ["dunwich"], "{what}");
            assert_eq!(after.projects, ["dunwich", "ferry"], "{what}");
        }
    }

    /// Why no project holds a blocker turns on the prefixes the projects
    /// carry, which a bead nothing names can bring or take away.
    #[test]
    fn a_prefix_new_to_a_project_or_gone_from_it_is_drawn_at_once() {
        let carrying = |carries: bool| {
            let mut beads = dunwich_and_ferry();
            waits_on(row(&mut beads, "dun-1.1"), "zog-1");
            waits_on(row(&mut beads, "dun-1.1"), "ferry:fer-9");
            if carries {
                files(&mut beads, 1, json!({"id": "zog-2"}));
            }
            held_by(&beads, &[])
        };
        let every = crate::app::fixtures::two_projects;
        let dunwich = every().scoped_to_the_project_holding(Path::new(DUNWICH));
        for cfg in [every(), dunwich] {
            for (was, is) in [(false, true), (true, false)] {
                let readings = [&carrying(was), &carrying(is)];

                let [before, after, rebuilt] = drawn_under(&cfg, readings, true);

                assert_eq!(after, rebuilt);
                assert_ne!(after.trees, before.trees);
            }
        }
    }

    /// An id a bead's own project holds is that project's, and another's only
    /// while its own holds none.
    #[test]
    fn an_id_its_own_project_takes_or_lets_go_is_drawn_at_once() {
        let holding = |holds: bool| {
            let mut beads = dunwich_and_ferry();
            if holds {
                files(&mut beads, 0, json!({"id": "fer-2"}));
            }
            held_by(&beads, &[])
        };
        let cfg = crate::app::fixtures::two_projects();
        let reached = |drawn: &Snapshot| {
            let tree = &drawn.trees[0];
            tree.beads
                .iter()
                .find(|bead| bead.id == "fer-2")
                .map(|bead| bead.project.clone())
        };
        for (was, is) in [(false, true), (true, false)] {
            let [before, after, rebuilt] = drawn_under(&cfg, [&holding(was), &holding(is)], true);

            assert_eq!(after, rebuilt);
            assert_ne!(reached(&before), reached(&after));
            let own = if is { "dunwich" } else { "ferry" };
            assert_eq!(reached(&after).as_deref(), Some(own));
        }
    }

    /// An id two projects hold names neither one's bead, until one lets it
    /// go. The bead left has an agent on it, which a tree left out reaches.
    #[test]
    fn an_id_that_one_project_alone_now_holds_is_drawn_at_once() {
        let cfg = Config::from_toml(&format!(
            "[[projects]]\nname = \"dunwich\"\npath = \"{DUNWICH}\"\n\
             [[projects]]\nname = \"ferry\"\npath = \"{FERRY}\"\n\
             [[projects]]\nname = \"kadath\"\npath = \"/srv/work/kadath\"\n"
        ))
        .expect("the config parses")
        .scoped_to_the_project_holding(Path::new(DUNWICH));
        let mut beads = dunwich_and_ferry();
        row(&mut beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p1"});
        waits_on(row(&mut beads, "dun-5.1"), "fer-9");
        waits_on(row(&mut beads, "dun-5.1"), "ferry:fer-2");
        waits_on(row(&mut beads, "dun-5.1"), "kadath:kad-1");
        let kadath = |rows: Value| {
            Fake::holding(crate::app::fixtures::beads(&rows.to_string())).without_a_fingerprint()
        };
        let bead = |id: &str| json!({"id": id, "title": "filed", "status": "open"});
        let two = held_by(&beads, &[]).with(
            "kadath",
            kadath(json!([bead("kad-1"), bead("fer-9"), bead("fer-8")])),
        );
        let one =
            held_by(&beads, &[]).with("kadath", kadath(json!([bead("kad-1"), bead("fer-8")])));

        let [before, after, rebuilt] = drawn_under(&cfg, [&two, &one], true);

        assert_eq!(after, rebuilt);
        assert_eq!((before.conflicts.len(), after.conflicts.len()), (0, 1));
    }

    /// A view can be opened on a bead before it is filed.
    #[test]
    fn a_bead_the_view_is_on_is_drawn_once_it_is_filed() {
        let cfg = crate::app::fixtures::two_projects();
        let panes = Provider::holding(Vec::new());
        let mut standing = Collection::default();
        standing.focus_on([BeadKey {
            project: "ferry".to_string(),
            id: "fer-10".to_string(),
        }]);
        let mut trees = |beads: &[Vec<Value>; 2]| {
            let (trackers, wanted) = (held_by(beads, &[]), &Wanted::Everything);
            let drawn = standing.collect(&cfg, &panes, &trackers, wanted, Filter::All, now());
            drawn.trees.len()
        };
        let mut beads = dunwich_and_ferry();
        assert_eq!(trees(&beads), 0);

        files(&mut beads, 1, json!({"id": "fer-10"}));

        assert_eq!(trees(&beads), 1);
    }

    /// A finished bead that waited on a drawn one is in no tree of its own.
    /// Once a tree left out holds it, or work under it is taken up again, a
    /// second tree holds the bead the view is on.
    #[test]
    fn a_tree_that_now_reaches_the_bead_the_view_is_on_is_drawn_at_once() {
        let changes: [Change; 2] = [
            ("held by a tree left out", |beads| {
                waits_on(row(beads, "dun-5"), "dun-7");
            }),
            ("taken up again two beads down", |beads| {
                row(beads, "dun-7.1.1")["status"] = "open".into();
            }),
        ];
        for (what, change) in changes {
            let cfg = crate::app::fixtures::two_projects();
            let panes = Provider::holding(Vec::new());
            let mut standing = Collection::default();
            standing.focus_on([BeadKey {
                project: "dunwich".to_string(),
                id: "dun-1.1".to_string(),
            }]);
            let mut trees = |beads: &[Vec<Value>; 2]| {
                let (trackers, wanted) = (held_by(beads, &[]), &Wanted::Everything);
                let drawn = standing.collect(&cfg, &panes, &trackers, wanted, Filter::All, now());
                drawn.trees.len()
            };
            let mut beads = dunwich_and_ferry();
            row(&mut beads, "dun-7")["dependencies"] =
                json!([{"depends_on_id": "dun-1.1", "type": "blocks"}]);
            for (id, parent) in [("dun-7.1", "dun-7"), ("dun-7.1.1", "dun-7.1")] {
                let under = json!([{"depends_on_id": parent, "type": "parent-child"}]);
                files(&mut beads, 0, json!({"id": id, "dependencies": under}));
                row(&mut beads, id)["status"] = "closed".into();
            }
            assert_eq!(trees(&beads), 1, "{what}");

            change(&mut beads);

            assert_eq!(trees(&beads), 2, "{what}");
        }
    }

    /// A claim naming a pane that is gone is a finding, except beneath a bead
    /// whose own claim is live, in whatever project and tree that one is. So a
    /// lease let go there changes what is said of the drawn bead, one bead up
    /// or two.
    #[test]
    fn a_lease_let_go_above_a_drawn_bead_is_drawn_at_once() {
        for above in ["dun-7", "dun-9", "fer-7", "fer-13"] {
            let mut beads = a_claim_under_other_trees();
            let covering = row(&mut beads, above);
            covering["status"] = "in_progress".into();
            covering["assignee"] = "Mira Vance".into();
            covering["lease_expires_at"] = "2026-08-30T13:00:00Z".into();
            let first = held_by(&beads, &[]);
            row(&mut beads, above)["lease_expires_at"] = Value::Null;
            let cfg = crate::app::fixtures::two_projects();

            let [before, after, rebuilt] = drawn_under(&cfg, [&first, &held_by(&beads, &[])], true);

            assert_eq!(after, rebuilt, "{above}");
            let findings = |drawn: &Snapshot| drawn.trees[0].counts.anomalies;
            assert_eq!((findings(&before), findings(&after)), (0, 1), "{above}");
        }
    }

    /// What a view on `dun-1` draws of the first reading and then of the
    /// second, once a session last listed three seconds in has gone silent,
    /// and what it would by building every tree again. `answering` are the
    /// panes of the session that still answers.
    fn drawn_once_kadath_is_silent(answering: &[Pane], readings: [&Fakes; 2]) -> [Snapshot; 3] {
        let cfg = crate::app::fixtures::two_projects();
        let in_kadath = in_session(pane("w:p9", DUNWICH, PaneStatus::Working), "kadath");
        let both = Provider::holding([answering, &[in_kadath]].concat()).listed_by_a_process();
        let silent = Provider::holding(answering.to_vec())
            .listed_by_a_process()
            .not_answering_for("kadath", unanswered());
        let draw = |collection: &mut Collection, panes: &Provider, held: &Fakes, after| {
            collection.focus_on(BTreeSet::from([BeadKey {
                project: "dunwich".to_string(),
                id: "dun-1".to_string(),
            }]));
            let at = now() + TimeDelta::seconds(after);
            collection.collect_news_of_every_project(&cfg, panes, held, at)
        };
        let [first, later] = readings;
        let [mut standing, mut rebuilt] = std::array::from_fn(|_| {
            let mut collection = Collection::default();
            draw(&mut collection, &both, first, 0);
            draw(&mut collection, &both, first, 3);
            collection
        });
        let before = draw(&mut standing, &silent, first, 10);
        draw(&mut rebuilt, &silent, first, 10);
        rebuilt.forget_every_tree();
        [
            before,
            draw(&mut standing, &silent, later, 11),
            draw(&mut rebuilt, &silent, later, 11),
        ]
    }

    /// A session has gone silent, and may have opened a pane since it was
    /// last listed. A claim written since then may be held in it, and covers
    /// a drawn bead beneath it, whatever tree the claim is in.
    #[test]
    fn a_claim_a_silent_session_may_hold_above_a_drawn_bead_is_drawn_at_once() {
        for above in ["dun-7", "dun-9", "fer-7", "fer-13"] {
            let mut beads = a_claim_under_other_trees();
            row(&mut beads, "dun-1.1")["updated_at"] = "2026-08-29T12:00:00Z".into();
            let covering = row(&mut beads, above);
            covering["status"] = "in_progress".into();
            covering["updated_at"] = "2026-08-29T12:00:00Z".into();
            covering["metadata"] = json!({"agent_pane": "w:p77"});
            let first = held_by(&beads, &[]);
            row(&mut beads, above)["updated_at"] = "2026-08-30T12:00:05Z".into();
            let later = held_by(&beads, &[]);

            let [before, after, rebuilt] = drawn_once_kadath_is_silent(&[], [&first, &later]);

            assert_eq!(after, rebuilt, "{above}");
            let findings = |drawn: &Snapshot| drawn.trees[0].counts.anomalies;
            assert_eq!((findings(&before), findings(&after)), (1, 0), "{above}");
        }
    }

    /// A claim that names one agent's session and a pane another now holds is a
    /// conflict, said on any view. Written since a session that has gone silent
    /// was last listed, it may name an agent in there, and is none.
    #[test]
    fn a_conflict_a_silent_session_may_settle_is_drawn_settled_at_once() {
        let mut beads = dunwich_and_ferry();
        let claim = row(&mut beads, "dun-5.1");
        claim["metadata"] = json!({"agent_pane": "w:p1", "agent_session": "9a2e"});
        claim["updated_at"] = "2026-08-29T12:00:00Z".into();
        let first = held_by(&beads, &[]);
        row(&mut beads, "dun-5.1")["updated_at"] = "2026-08-30T12:00:05Z".into();
        let later = held_by(&beads, &[]);
        let taken = holding_agent(pane("w:p1", DUNWICH, PaneStatus::Working), "77bf");

        let [before, after, rebuilt] = drawn_once_kadath_is_silent(&[taken], [&first, &later]);

        assert_eq!(after, rebuilt);
        assert_eq!((before.conflicts.len(), after.conflicts.len()), (1, 0));
    }

    /// What the clock alone alters is drawn as it does so where a drawn bead
    /// depends on it, and builds nothing where none does. A claim's age marks
    /// its own bead alone, so one above a drawn bead alters nothing drawn.
    #[test]
    fn the_clock_builds_a_tree_only_where_a_drawn_bead_turns_on_it() {
        let runs_out = json!("2026-08-30T12:00:10Z");
        let turns_stale = json!("2026-07-31T12:00:10Z");
        for (field, at, id, is_drawn) in [
            ("lease_expires_at", &runs_out, "dun-1.1", true),
            ("lease_expires_at", &runs_out, "dun-7", true),
            ("lease_expires_at", &runs_out, "dun-9", true),
            ("lease_expires_at", &runs_out, "fer-7", true),
            ("lease_expires_at", &runs_out, "fer-13", true),
            ("updated_at", &turns_stale, "dun-1.1", true),
            ("lease_expires_at", &runs_out, "dun-5", false),
            ("lease_expires_at", &runs_out, "fer-2", true),
            ("lease_expires_at", &runs_out, "fer-3", false),
            ("updated_at", &turns_stale, "dun-5", false),
            ("updated_at", &turns_stale, "fer-3", false),
            ("updated_at", &turns_stale, "dun-9", false),
        ] {
            let mut beads = a_claim_under_other_trees();
            let turning = row(&mut beads, id);
            turning["status"] = "in_progress".into();
            turning[field] = at.clone();
            let held = held_by(&beads, &[]);
            let cfg = crate::app::fixtures::two_projects();

            let [before, after, rebuilt] = drawn_under(&cfg, [&held, &held], true);

            assert_eq!(after, rebuilt, "{field} of {id}");
            assert_eq!(after.trees != before.trees, is_drawn, "{field} of {id}");
            assert_eq!(
                hands_on_the_trees_of(&after, &before),
                !is_drawn,
                "{field} of {id}"
            );
        }
    }

    /// `dun-1.1`, which the view draws, claimed for a pane that is gone. A
    /// bead of each project waits on it, `dun-7` and `fer-7`, and one more on
    /// each of those, `dun-9` and `fer-13`, in trees the view leaves out.
    fn a_claim_under_other_trees() -> [Vec<Value>; 2] {
        let mut beads = dunwich_and_ferry();
        let claimed = row(&mut beads, "dun-1.1");
        claimed["status"] = "in_progress".into();
        claimed["metadata"] = json!({"agent_pane": "w:gone"});
        for (project, id, on) in [(0, "dun-9", "dun-7"), (1, "fer-13", "fer-7")] {
            let on_a_drawn_bead = json!([{"depends_on_id": "dun-1.1", "type": "blocks"}]);
            row(&mut beads, on)["dependencies"] = on_a_drawn_bead;
            files(&mut beads, project, json!({ "id": id }));
            waits_on(row(&mut beads, id), on);
        }
        beads
    }

    /// What bd says of a drawn bead's readiness can move with no bead of the
    /// tree, nor any it names, having changed.
    #[test]
    fn a_drawn_bead_turning_ready_is_drawn_at_once() {
        let later = held_by(&dunwich_and_ferry(), &["dun-1"]);

        let [before, after, rebuilt] = drawn_before_and_after(&later, true);

        assert_eq!(after, rebuilt);
        assert_ne!(after.trees, before.trees);
    }

    #[test]
    fn a_view_of_every_tree_draws_a_new_root_and_a_count_at_once() {
        let changes: [Change; 2] = [
            ("a new root", |beads| {
                files(beads, 1, json!({"id": "fer-10"}))
            }),
            ("a count of what is finished", |beads| {
                row(beads, "fer-9")["status"] = "closed".into();
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            change(&mut beads);

            let [before, after, rebuilt] = drawn_before_and_after(&held_by(&beads, &[]), false);

            assert_eq!(after, rebuilt, "{what}");
            assert_ne!(after.trees, before.trees, "{what}");
        }
    }

    /// A project that stops answering, and the same one answering again with
    /// nothing in it moved.
    #[test]
    fn a_project_that_fails_and_one_that_recovers_are_drawn_at_once() {
        let failure = crate::app::fixtures::failing(FailureKind::Unavailable);
        let up = || held_by(&dunwich_and_ferry(), &[]);
        let down = || {
            up().with(
                "ferry",
                Fake::holding(Vec::new())
                    .failing(
                        crate::collect::tracker::testing::Asked::All,
                        failure.clone(),
                    )
                    .without_a_fingerprint(),
            )
        };
        let cfg = crate::app::fixtures::two_projects();
        let mut standing = Collection::default();
        let mut failed = |trackers: &Fakes| {
            let (panes, wanted) = (Provider::holding(Vec::new()), &Wanted::Everything);
            let drawn = standing.collect(&cfg, &panes, trackers, wanted, Filter::All, now());
            (drawn.failed_projects.len(), drawn.trees.len())
        };

        assert_eq!(failed(&up()), (0, 5));
        assert_eq!(failed(&down()), (1, 2));
        assert_eq!(failed(&up()), (0, 5));
    }

    /// A change to a bead that reaches nothing drawn leaves the trees as they
    /// were built, and dates its project by the read that found it.
    #[test]
    fn a_change_that_reaches_nothing_drawn_builds_no_tree() {
        let changes: [Change; 15] = [
            ("what a linked bead says beyond its link", |beads| {
                row(beads, "dun-5")["description"] = "more of it".into();
            }),
            (
                "what a bead waiting on a drawn one says beyond its link",
                |beads| {
                    row(beads, "fer-7")["description"] = "more of it".into();
                },
            ),
            ("a title", |beads| {
                row(beads, "fer-9")["title"] = "said again".into();
            }),
            ("what a bead with an agent on it says", |beads| {
                row(beads, "fer-3")["description"] = "more of it".into();
            }),
            ("a status", |beads| {
                row(beads, "dun-5.1")["status"] = "in_progress".into();
            }),
            ("a bead closed, and its tree gone with it", |beads| {
                row(beads, "fer-9")["status"] = "closed".into();
            }),
            ("a bead filed under one left out", |beads| {
                let under = json!([{"depends_on_id": "dun-5.1", "type": "parent-child"}]);
                files(beads, 0, json!({"id": "dun-5.2", "dependencies": under}));
            }),
            ("a root left out", |beads| {
                files(beads, 1, json!({"id": "fer-10"}))
            }),
            ("an edge between two left out", |beads| {
                waits_on(row(beads, "fer-9"), "fer-3");
            }),
            ("a claim naming a pane that is gone", |beads| {
                row(beads, "fer-9")["metadata"] = json!({"agent_pane": "w:gone"});
            }),
            ("an agent let go by a bead left out", |beads| {
                row(beads, "fer-3")["metadata"] = json!({});
            }),
            ("an agent on no bead taken by one left out", |beads| {
                row(beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p3"});
            }),
            ("an agent passed between two left out", |beads| {
                row(beads, "fer-3")["metadata"] = json!({});
                row(beads, "fer-9")["metadata"] = json!({"agent_pane": "w:p2"});
            }),
            ("a bead with an agent on it closed", |beads| {
                row(beads, "fer-3")["status"] = "closed".into();
            }),
            ("a bead with an agent on it taken away", |beads| {
                beads[1].retain(|bead| bead["id"] != "fer-3");
            }),
        ];
        for (what, change) in changes {
            let mut beads = dunwich_and_ferry();
            change(&mut beads);

            let [before, after, rebuilt] = drawn_before_and_after(&held_by(&beads, &[]), true);

            assert!(hands_on_the_trees_of(&after, &before), "{what}");
            assert_eq!(after, rebuilt, "{what}");
            assert_eq!(after.read_at["ferry"], now() + TimeDelta::seconds(20));
        }
    }

    /// The trees left out can run to thousands, and most collections leave
    /// them as they were.
    #[test]
    fn the_trees_left_out_are_listed_again_only_where_one_comes_or_goes() {
        let cfg = crate::app::fixtures::two_projects();
        let panes = Provider::holding(Vec::new());
        let mut standing = Collection::default();
        standing.focus_on([BeadKey {
            project: "dunwich".to_string(),
            id: "dun-1".to_string(),
        }]);
        let mut draw = |beads: &[Vec<Value>; 2], is_read: bool| {
            let trackers = held_by(beads, &[]);
            if is_read {
                let wanted = &Wanted::Everything;
                standing.collect(&cfg, &panes, &trackers, wanted, Filter::All, now())
            } else {
                standing.redraw(&cfg, &panes, &trackers, Filter::All, now())
            }
        };
        let shares_its_list_with = |later: &Snapshot, earlier: &Snapshot| {
            Arc::ptr_eq(&later.out_of_focus, &earlier.out_of_focus)
        };
        let fer_10 = BeadKey {
            project: "ferry".to_string(),
            id: "fer-10".to_string(),
        };

        let mut beads = dunwich_and_ferry();
        let first = draw(&beads, true);
        assert!(!first.out_of_focus.is_empty());
        assert!(shares_its_list_with(&draw(&beads, false), &first));
        row(&mut beads, "fer-9")["title"] = "said again".into();
        assert!(shares_its_list_with(&draw(&beads, true), &first));

        files(&mut beads, 1, json!({"id": "fer-10"}));
        let with_another = draw(&beads, true);
        assert!(hands_on_the_trees_of(&with_another, &first));
        assert!(with_another.out_of_focus.contains(&fer_10));
        assert!(!first.out_of_focus.contains(&fer_10));
        assert!(shares_its_list_with(&draw(&beads, false), &with_another));
    }

    /// When a project is next read turns on the soonest of its beads put off,
    /// which nothing draws and the loop waits for.
    #[test]
    fn a_change_that_builds_no_tree_still_says_when_to_read_next() {
        let mut beads = dunwich_and_ferry();
        row(&mut beads, "fer-9")["status"] = "deferred".into();
        row(&mut beads, "fer-9")["defer_until"] = "2026-08-30T12:30:00Z".into();

        let [before, after, rebuilt] = drawn_before_and_after(&held_by(&beads, &[]), true);

        assert!(hands_on_the_trees_of(&after, &before));
        assert_eq!(before.speaks_until.get("ferry"), None);
        assert_eq!(after.speaks_until["ferry"], now() + TimeDelta::minutes(30));
        assert_eq!(after, rebuilt);
    }

    /// Two changes that each build nothing leave the last trees standing, and
    /// the third is compared with what the second left.
    #[test]
    fn changes_are_told_from_the_last_read_and_not_the_last_drawing() {
        let cfg = crate::app::fixtures::two_projects();
        let panes = Provider::holding(Vec::new());
        let mut standing = Collection::default();
        standing.focus_on([BeadKey {
            project: "dunwich".to_string(),
            id: "dun-1".to_string(),
        }]);
        let mut beads = dunwich_and_ferry();
        let mut draw = |beads: &[Vec<Value>; 2]| {
            let (trackers, wanted) = (held_by(beads, &[]), &Wanted::Everything);
            standing.collect(&cfg, &panes, &trackers, wanted, Filter::All, now())
        };
        let first = draw(&beads);
        files(&mut beads, 1, json!({"id": "fer-10"}));
        draw(&beads);
        row(&mut beads, "fer-10")["title"] = "said again".into();
        assert!(hands_on_the_trees_of(&draw(&beads), &first));

        waits_on(row(&mut beads, "fer-10"), "dun-1.1");
        let reached = draw(&beads);
        let waited_on = crate::app::fixtures::node(&reached.trees[0], "dun-1.1");
        assert_eq!(waited_on.blocks[0].id, "fer-10");
    }

    // ---- each kind of change to a pane ------------------------------------

    /// The panes beside `dunwich_and_ferry`, with an agent at work in each.
    /// The view is on `dun-1`, whose child is worked in `w:p1`, and an agent
    /// session live in `w:p7` watches it. `w:p2`, `w:p5` and `w:p7` are on
    /// beads the view leaves out, `w:p3` is on none, and two of ferry's beads
    /// name `w:p6`. `w:p8` is in a directory no project covers. The agent in
    /// `w:p10` is on no bead and watches the view's own.
    fn panes_at_work() -> Vec<Pane> {
        let working = |id: &str, project: &str| pane(id, project, PaneStatus::Working);
        vec![
            working("w:p1", DUNWICH),
            working("w:p2", FERRY),
            working("w:p3", FERRY),
            working("w:p5", DUNWICH),
            working("w:p6", FERRY),
            working("w:p8", "/srv/elsewhere"),
            holding_agent(working("w:p10", FERRY), "9a2e"),
            holding_agent(working("w:p7", FERRY), "77bf"),
        ]
    }

    /// The beads those panes work, and who watches the view's own.
    fn beads_worked_in_the_panes() -> WatchedBy {
        let mut beads = dunwich_and_ferry();
        files(&mut beads, 1, json!({"id": "fer-10"}));
        files(&mut beads, 1, json!({"id": "fer-11"}));
        for (id, pane) in [
            ("dun-1.1", "w:p1"),
            ("dun-5.1", "w:p5"),
            ("fer-8", "w:gone"),
            ("fer-9", "w:p6"),
            ("fer-10", "w:p6"),
            ("fer-11", "w:p7"),
        ] {
            row(&mut beads, id)["metadata"] = json!({ "agent_pane": pane });
        }
        let watching = BTreeMap::from([(
            "dun-1".to_string(),
            ["77bf", "9a2e"].map(str::to_string).into(),
        )]);
        WatchedBy {
            trackers: held_by(&beads, &[]),
            watches: BTreeMap::from([(
                "dunwich".to_string(),
                Watches {
                    agent_sessions: watching,
                    whole: true,
                },
            )]),
        }
    }

    /// What the view on `dun-1` draws of those panes and then of `later`, and
    /// what it would of `later` by building every tree again.
    fn drawn_of_the_panes(later: Vec<Pane>) -> [Snapshot; 3] {
        let trackers = beads_worked_in_the_panes();
        drawn_of([(&trackers, panes_at_work()), (&trackers, later)])
    }

    /// What the view on `dun-1` draws of the first reading and then of the
    /// second, and what it would of the second by building every tree again.
    fn drawn_of(readings: [(&WatchedBy, Vec<Pane>); 2]) -> [Snapshot; 3] {
        let cfg = crate::app::fixtures::two_projects();
        let draw = |collection: &mut Collection, reading: usize| {
            let (trackers, panes) = &readings[reading];
            collection.focus_on([BeadKey {
                project: "dunwich".to_string(),
                id: "dun-1".to_string(),
            }]);
            let (panes, wanted) = (Provider::holding(panes.clone()), &Wanted::Everything);
            let at = now() + TimeDelta::seconds(20 * reading as i64);
            collection.collect(&cfg, &panes, *trackers, wanted, Filter::All, at)
        };
        let (mut standing, mut rebuilt) = (Collection::default(), Collection::default());
        draw(&mut rebuilt, 0);
        rebuilt.forget_every_tree();
        [
            draw(&mut standing, 0),
            draw(&mut standing, 1),
            draw(&mut rebuilt, 1),
        ]
    }

    /// A session that comes to watch a bead, or stops, is drawn beside the
    /// bead where it is drawn, and builds no tree where it is not.
    #[test]
    fn who_watches_a_bead_builds_a_tree_only_where_the_bead_is_drawn() {
        type Watching = fn(&mut BTreeMap<String, Watches>);
        let changes: [(&str, bool, Watching); 6] = [
            (
                "a session that comes to watch one left out",
                false,
                |watches| {
                    watches
                        .get_mut("dunwich")
                        .expect("dunwich")
                        .agent_sessions
                        .insert("dun-5".to_string(), BTreeSet::from(["9a2e".to_string()]));
                },
            ),
            (
                "a session that comes to watch a drawn one",
                true,
                |watches| {
                    watches
                        .get_mut("dunwich")
                        .expect("dunwich")
                        .agent_sessions
                        .insert("dun-1.1".to_string(), BTreeSet::from(["9a2e".to_string()]));
                },
            ),
            (
                "a session that stops watching a drawn one",
                true,
                |watches| {
                    let watches = watches.get_mut("dunwich").expect("dunwich");
                    watches.agent_sessions.clear();
                },
            ),
            (
                "a watcher that no longer says of every bead",
                true,
                |watches| {
                    watches.get_mut("dunwich").expect("dunwich").whole = false;
                },
            ),
            ("a watcher that stops answering", true, |watches| {
                watches.clear();
            }),
            ("a watcher that starts answering", true, |watches| {
                let whole = Watches {
                    agent_sessions: BTreeMap::new(),
                    whole: true,
                };
                watches.insert("ferry".to_string(), whole);
            }),
        ];
        for (what, is_drawn, change) in changes {
            let before = beads_worked_in_the_panes();
            let mut later = beads_worked_in_the_panes();
            change(&mut later.watches);

            let [before, after, rebuilt] =
                drawn_of([(&before, panes_at_work()), (&later, panes_at_work())]);

            assert_eq!(after, rebuilt, "{what}");
            assert_eq!(!hands_on_the_trees_of(&after, &before), is_drawn, "{what}");
        }
    }

    type PaneChange = (&'static str, fn(&mut Vec<Pane>));

    /// The pane `id` of `panes`, to be written over.
    fn held<'p>(panes: &'p mut [Pane], id: &str) -> &'p mut Pane {
        panes
            .iter_mut()
            .find(|pane| pane.pane_id == id)
            .expect("the pane is there")
    }

    fn says(pane: &mut Pane, said: &str) {
        pane.state_labels
            .insert("working".to_string(), said.to_string());
    }

    /// What an agent says of itself in a pane nothing drawn shows.
    fn said_out_of_sight() -> [PaneChange; 7] {
        [
            ("its status", |panes| {
                held(panes, "w:p2").agent_status = PaneStatus::Blocked;
            }),
            ("its title", |panes| {
                held(panes, "w:p5").title = Some("read the almanac".to_string());
            }),
            ("its label", |panes| says(held(panes, "w:p2"), "mooring")),
            ("its label, in no project", |panes| {
                says(held(panes, "w:p8"), "mooring");
            }),
            ("its title, in no project", |panes| {
                held(panes, "w:p8").title = Some("read the almanac".to_string());
            }),
            ("its label for a state it is not in", |panes| {
                let labels = &mut held(panes, "w:p3").state_labels;
                labels.insert("idle".to_string(), "mooring".to_string());
            }),
            ("all three, in several panes", |panes| {
                for pane in ["w:p2", "w:p5"] {
                    says(held(panes, pane), "mooring");
                    held(panes, pane).title = Some("read the almanac".to_string());
                    held(panes, pane).agent_status = PaneStatus::Idle;
                }
            }),
        ]
    }

    #[test]
    fn what_an_agent_nothing_drawn_shows_says_builds_no_tree() {
        for (what, change) in said_out_of_sight() {
            let mut panes = panes_at_work();
            change(&mut panes);

            let [before, after, rebuilt] = drawn_of_the_panes(panes);

            assert!(hands_on_the_trees_of(&after, &before), "{what}");
            assert_eq!(after, rebuilt, "{what}");
        }
    }

    /// What an agent on no bead says of itself that its own row shows.
    fn said_on_no_bead() -> [PaneChange; 5] {
        [
            ("its status", |panes| {
                held(panes, "w:p3").agent_status = PaneStatus::Blocked;
            }),
            ("its title", |panes| {
                held(panes, "w:p3").title = Some("read the almanac".to_string());
            }),
            ("its label", |panes| says(held(panes, "w:p3"), "mooring")),
            ("its status, in no project", |panes| {
                held(panes, "w:p8").agent_status = PaneStatus::Blocked;
            }),
            ("all of them, beside one out of sight", |panes| {
                for pane in ["w:p2", "w:p3", "w:p8"] {
                    says(held(panes, pane), "mooring");
                    held(panes, pane).title = Some("read the almanac".to_string());
                    held(panes, pane).agent_status = PaneStatus::Idle;
                }
            }),
        ]
    }

    #[test]
    fn what_an_agent_on_no_bead_says_is_drawn_at_once_and_builds_no_tree() {
        for (what, change) in said_on_no_bead() {
            let mut panes = panes_at_work();
            change(&mut panes);

            let [before, after, rebuilt] = drawn_of_the_panes(panes);

            assert!(hands_on_the_trees_of(&after, &before), "{what}");
            assert_eq!(after, rebuilt, "{what}");
            assert!(!after.says_the_same_as(&before), "{what} is on the screen");
        }
    }

    /// What can change in a pane beside what its agent says, with nothing a
    /// tree or a conflict says altered.
    fn changed_out_of_sight() -> [PaneChange; 12] {
        [
            ("one that starts on no bead", |panes| {
                panes.push(pane("w:p9", FERRY, PaneStatus::Working));
            }),
            ("one that starts in no project", |panes| {
                panes.push(pane("w:p9", "/srv/aside", PaneStatus::Working));
            }),
            ("one that ends on no bead", |panes| {
                panes.retain(|pane| pane.pane_id != "w:p3");
            }),
            ("one that ends in no project", |panes| {
                panes.retain(|pane| pane.pane_id != "w:p8");
            }),
            ("one that ends as another starts in its place", |panes| {
                held(panes, "w:p2").pane_id = "w:p9".to_string();
            }),
            ("one on a bead left out that ends", |panes| {
                panes.retain(|pane| pane.pane_id != "w:p5");
            }),
            ("one on no bead that moves to another project", |panes| {
                held(panes, "w:p3").cwd = DUNWICH.into();
            }),
            (
                "one on no bead that comes to name one no project holds",
                |panes| {
                    held(panes, "w:p3").display_agent = Some("Mira Vance".to_string());
                },
            ),
            ("one in no project that moves", |panes| {
                held(panes, "w:p8").cwd = "/srv/aside".into();
            }),
            ("one on no bead that comes to name one left out", |panes| {
                held(panes, "w:p3").display_agent = Some("fer-1".to_string());
            }),
            ("the agent of one on no bead", |panes| {
                held(panes, "w:p3").agent = Some("ferryman".to_string());
            }),
            ("the status of one in a conflict", |panes| {
                held(panes, "w:p6").agent_status = PaneStatus::Blocked;
            }),
        ]
    }

    /// An agent that starts or ends joins no bead drawn far more often than
    /// one, so it gains or loses its row beside the trees as they stand.
    #[test]
    fn a_change_to_a_pane_that_nothing_drawn_shows_is_drawn_at_once_and_builds_no_tree() {
        for (what, change) in changed_out_of_sight() {
            let mut panes = panes_at_work();
            change(&mut panes);

            let [before, after, rebuilt] = drawn_of_the_panes(panes);

            assert!(hands_on_the_trees_of(&after, &before), "{what}");
            assert_eq!(after, rebuilt, "{what}");
        }
    }

    /// What can change in a pane that alters the trees or the conflicts drawn.
    fn changed_in_sight() -> [PaneChange; 12] {
        [
            ("the status of one on a drawn bead", |panes| {
                held(panes, "w:p1").agent_status = PaneStatus::Blocked;
            }),
            ("the title of one on a drawn bead", |panes| {
                held(panes, "w:p1").title = Some("read the almanac".to_string());
            }),
            ("the label of one in a conflict", |panes| {
                says(held(panes, "w:p6"), "mooring");
            }),
            (
                "the label of one on no bead watching a drawn one",
                |panes| {
                    says(held(panes, "w:p10"), "mooring");
                },
            ),
            ("the label of an agent watching a drawn bead", |panes| {
                says(held(panes, "w:p7"), "mooring");
            }),
            ("an agent watching a drawn bead that leaves", |panes| {
                held(panes, "w:p7").agent = None;
            }),
            ("the session of an agent watching a drawn bead", |panes| {
                let watching = panes.pop().expect("the last pane");
                panes.push(holding_agent(watching, "5c1d"));
            }),
            ("one that ends", |panes| {
                panes.retain(|pane| pane.pane_id != "w:p1");
            }),
            ("one that starts on a drawn bead", |panes| {
                let mut started = pane("w:p9", DUNWICH, PaneStatus::Working);
                started.display_agent = Some("dun-1".to_string());
                panes.push(started);
            }),
            ("one that moves to another project", |panes| {
                held(panes, "w:p2").cwd = DUNWICH.into();
            }),
            ("one that comes to name a drawn bead", |panes| {
                held(panes, "w:p2").display_agent = Some("dun-1.1".to_string());
            }),
            ("one that joins a conflict", |panes| {
                held(panes, "w:p3").display_agent = Some("dun-1".to_string());
            }),
        ]
    }

    #[test]
    fn a_change_to_a_pane_that_something_drawn_shows_is_drawn_at_once() {
        for (what, change) in changed_in_sight() {
            let mut panes = panes_at_work();
            change(&mut panes);

            let [before, after, rebuilt] = drawn_of_the_panes(panes);

            assert_eq!(after, rebuilt, "{what}");
            assert!(!after.says_the_same_as(&before), "{what} is on the screen");
            assert!(!hands_on_the_trees_of(&after, &before), "{what}");
        }
    }

    /// What the view on `dun-1` draws of the panes at work, and what each look
    /// after it, a second apart, makes of the next of `later`.
    fn looked_at_the_panes(later: Vec<Vec<Pane>>) -> (Snapshot, Vec<CameBack>) {
        let trackers = beads_worked_in_the_panes();
        let mut cfg = crate::app::fixtures::two_projects();
        cfg.tui.agent_refresh_seconds = 0;
        let mut standing = Collection::default();
        standing.focus_on([BeadKey {
            project: "dunwich".to_string(),
            id: "dun-1".to_string(),
        }]);
        let at_work = Provider::holding(panes_at_work());
        let everything = &Wanted::Everything;
        let first = standing.collect(&cfg, &at_work, &trackers, everything, Filter::All, now());
        let looks = (1..).zip(later).map(|(seconds, panes)| {
            let at = now() + TimeDelta::seconds(seconds);
            standing.look(&cfg, &Provider::holding(panes), &trackers, Filter::All, at)
        });
        let looks = looks.collect();
        (first, looks)
    }

    /// Every agent on the machine says over and over how it is getting on, so
    /// a look that lists them draws only for the ones the view shows, and
    /// builds a tree only for the ones a tree or a conflict does.
    #[test]
    fn a_look_draws_again_only_for_a_pane_that_something_drawn_shows() {
        #[derive(Debug, PartialEq)]
        enum Look {
            DrewNothing,
            BuiltNothing,
            Built,
        }
        let as_said = |changes: Vec<PaneChange>, look: fn() -> Look| {
            changes.into_iter().map(move |change| (change, look()))
        };
        let changes = as_said(said_out_of_sight().into(), || Look::DrewNothing)
            .chain(as_said(said_on_no_bead().into(), || Look::BuiltNothing))
            .chain(as_said(changed_out_of_sight().into(), || {
                Look::BuiltNothing
            }))
            .chain(as_said(changed_in_sight().into(), || Look::Built));
        for ((what, change), expected) in changes {
            let mut panes = panes_at_work();
            change(&mut panes);

            let (first, came) = looked_at_the_panes(vec![panes]);

            let look = match &came[0] {
                CameBack::AsBefore(_) => Look::DrewNothing,
                CameBack::Anew(later) if hands_on_the_trees_of(later, &first) => Look::BuiltNothing,
                CameBack::Anew(_) => Look::Built,
            };
            assert_eq!(look, expected, "{what}");
        }
    }

    /// Each look is told from what the last one drew, so an agent that goes
    /// back to what it first said is drawn doing so.
    #[test]
    fn an_agent_on_no_bead_is_drawn_each_time_it_says_otherwise() {
        let mut blocked = panes_at_work();
        for pane in ["w:p3", "w:p8"] {
            held(&mut blocked, pane).agent_status = PaneStatus::Blocked;
        }
        let later = vec![blocked.clone(), blocked, panes_at_work(), panes_at_work()];

        let (_, came) = looked_at_the_panes(later);

        let drawn: Vec<_> = came
            .iter()
            .map(|look| match look {
                CameBack::AsBefore(_) => None,
                CameBack::Anew(drawn) => {
                    let loose = drawn.unattributed.iter();
                    let loose = loose.map(|row| (&row.pane.id, &row.pane_status));
                    let nowhere = drawn.unconfigured.iter();
                    let nowhere = nowhere.map(|row| (&row.pane.id, &row.pane_status));
                    let status_of = |id: &str| {
                        let mut rows = loose.clone().chain(nowhere.clone());
                        rows.find(|(pane, _)| *pane == id).map(|(_, status)| status)
                    };
                    Some([status_of("w:p3"), status_of("w:p8")])
                }
            })
            .collect();
        assert_eq!(
            drawn,
            [
                Some([Some(&PaneStatus::Blocked); 2]),
                None,
                Some([Some(&PaneStatus::Working); 2]),
                None,
            ]
        );
    }

    /// A run of dunwich alone lists no pane of ferry's as on no bead, and
    /// still quotes one that two beads its trees reach both name.
    #[test]
    fn what_a_pane_in_a_conflict_says_is_drawn_at_once_where_its_project_is_left_out() {
        let cfg =
            crate::app::fixtures::two_projects().scoped_to_the_project_holding(Path::new(DUNWICH));
        let mut beads = dunwich_and_ferry();
        waits_on(row(&mut beads, "dun-1.1"), "ferry:fer-9");
        for contending in ["fer-2", "fer-9"] {
            row(&mut beads, contending)["metadata"] = json!({"agent_pane": "w:p3"});
        }
        let trackers = held_by(&beads, &[]);
        let quiet = vec![pane("w:p3", FERRY, PaneStatus::Working)];
        let mut mooring = quiet.clone();
        says(held(&mut mooring, "w:p3"), "mooring");
        let draw = |collection: &mut Collection, panes: &[Pane]| {
            let (panes, wanted) = (Provider::holding(panes.to_vec()), &Wanted::Everything);
            collection.collect(&cfg, &panes, &trackers, wanted, Filter::All, now())
        };
        let mut standing = Collection::default();

        let before = draw(&mut standing, &quiet);
        let after = draw(&mut standing, &mooring);

        assert_eq!((before.conflicts.len(), before.unattributed.len()), (1, 0));
        assert_ne!(after.conflicts, before.conflicts);
        assert_eq!(after, draw(&mut Collection::default(), &mooring));
    }

    /// What a pane said while nothing drawn showed it is what is drawn of it
    /// once something does.
    #[test]
    fn a_pane_passed_over_is_drawn_as_it_last_was() {
        let cfg = crate::app::fixtures::two_projects();
        let trackers = held_by(&dunwich_and_ferry(), &[]);
        let mut standing = Collection::default();
        let mut on = |project: &str, id: &str, status| {
            standing.focus_on([BeadKey {
                project: project.to_string(),
                id: id.to_string(),
            }]);
            let panes = Provider::holding(vec![pane("w:p2", FERRY, status)]);
            let wanted = &Wanted::Everything;
            standing.collect(&cfg, &panes, &trackers, wanted, Filter::All, now())
        };
        let first = on("dunwich", "dun-1", PaneStatus::Working);
        let passed_over = on("dunwich", "dun-1", PaneStatus::Blocked);
        assert!(hands_on_the_trees_of(&passed_over, &first));

        let moved_to = on("ferry", "fer-3", PaneStatus::Blocked);

        let worked = crate::app::fixtures::node(&moved_to.trees[0], "fer-3");
        let agent = worked.agent.as_ref().expect("the pane is on its bead");
        assert_eq!(agent.pane_status, PaneStatus::Blocked);
    }
}
