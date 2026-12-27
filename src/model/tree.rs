//! What nests what, in one answer's worth of bd rows: the tree a root draws,
//! the beads no edge places, and where a tree that reaches one of those has
//! to start.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use anyhow::bail;
use serde::Serialize;

use crate::model::types::{Bead, Dependency, Edge};

/// Compare two ids the way a reader would: a run of digits compares by its
/// value rather than character by character, so `t.2` sorts before `t.10`.
/// Everything else — letters, punctuation, digit runs of equal value —
/// compares as written.
pub(crate) fn numeric_id_order(a: &str, b: &str) -> Ordering {
    // Bytes rather than chars: UTF-8 orders as the chars it encodes, and no
    // byte of a multi-byte char is an ASCII digit.
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        let order = match (a.first(), b.first()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (a_digits, a_rest) = digit_run(a);
                let (b_digits, b_rest) = digit_run(b);
                (a, b) = (a_rest, b_rest);
                digits_value(a_digits)
                    .cmp(&digits_value(b_digits))
                    .then_with(|| a_digits.cmp(b_digits))
            }
            (Some(x), Some(y)) => {
                (a, b) = (&a[1..], &b[1..]);
                x.cmp(y)
            }
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// The run of ASCII digits `id` starts with, and what follows it.
fn digit_run(id: &[u8]) -> (&[u8], &[u8]) {
    let end = id
        .iter()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(id.len());
    id.split_at(end)
}

/// The value of a run of ASCII digits, or the largest there is where it
/// will not fit.
fn digits_value(digits: &[u8]) -> u128 {
    digits
        .iter()
        .try_fold(0u128, |value, digit| {
            value.checked_mul(10)?.checked_add(u128::from(digit - b'0'))
        })
        .unwrap_or(u128::MAX)
}

/// One way down from a bead to a bead beneath it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The bead beneath, by its place among the tree's beads.
    pub bead: usize,
    /// The kind of edge that hangs it there.
    pub edge: Edge,
    /// Whether this is the way the walk first reached the bead. A bead is
    /// drawn once for every way down to it, and the first of those lines is
    /// the one that stands for the work: it is the line whose every link
    /// down from the root is one of these.
    pub first: bool,
}

/// One row of the tree unrolled into render order: a bead, at the depth one
/// way down puts it, hung there by one kind of edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub bead: usize,
    pub depth: u16,
    /// The kind of edge this copy was reached by, and `None` on the root.
    pub edge: Option<Edge>,
}

/// One root's tree: each bead it reaches held once, and the ways down to it,
/// with every departure from a clean tree named rather than dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assembled {
    /// Every bead the root reaches, once each: the root first, then the rest
    /// in the order the walk first reaches them. Each is the bead the answer
    /// holds, and not a copy of it.
    pub beads: Vec<Arc<Bead>>,
    /// The beads another project's answer holds, by their place in `beads`,
    /// and that project. A tree reaches them through what bd calls an
    /// external dependency, and each is keyed on its own project wherever it
    /// is drawn. Every other bead is the root's project's.
    pub external: BTreeMap<usize, String>,
    /// The beads beneath each of `beads`, in render order. A bead reached
    /// several ways is linked from each of the beads that reach it.
    pub children: Vec<Vec<Link>>,
    /// Ids in `beads` naming a bead they depend on that the answer does not
    /// hold. A bead the root does not reach is in another tree and is not
    /// reported here, however incomplete its own dependencies are.
    pub orphaned_dependencies: Vec<String>,
    /// The blockers no answer holds a bead for, beneath each of `beads`
    /// waiting on one, by its place in `beads`. Each is drawn where the
    /// blocker would have hung, saying why it is not there.
    pub orphaned: BTreeMap<usize, Vec<OrphanedDependency>>,
    /// Ids whose own descendants lead back to them. Each is kept in `beads`,
    /// and drawn where the loop was cut.
    pub cycles: Vec<String>,
}

/// A blocker a bead waits on that no answer holds a bead for, beads' orphaned
/// dependency, and why it is not there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrphanedDependency {
    pub id: String,
    #[serde(flatten)]
    pub why: Unreachable,
    /// Whether the blocker may be an unfinished bead: one a project that gave
    /// no answer may hold, or one of several holders that is not finished.
    /// A blocker no configured tracker holds blocks nothing, as a dependency
    /// on a bead that does not exist blocks nothing in bd.
    #[serde(skip)]
    pub may_block: bool,
}

/// Why no answer holds the bead an orphaned dependency names.
///
/// A dependency names an id and no project, and a tracker's beads carry its
/// prefix — the id up to its first `-`, as bd reads one — so the prefix is
/// what says whose the bead would be. A tracker that gave no answer carries
/// a prefix nothing here can learn, so only its config can state it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum Unreachable {
    /// The trackers whose beads carry the id's prefix answered, and none of
    /// them holds it.
    NotHeld { projects: Vec<String> },
    /// More than one tracker holds a bead by the id, and nothing in the row
    /// picks between them.
    HeldBySeveral { projects: Vec<String> },
    /// No tracker that answered carries the id's prefix, and these
    /// configured projects gave no answer and may hold it: the several whose
    /// config states the prefix, or else every one stating none.
    NotRead { projects: Vec<String> },
    /// No tracker that answered carries the id's prefix, and this configured
    /// project, which gave no answer, is the one whose config states it.
    HeldByUnread { project: String },
    /// No tracker that answered carries the id's prefix, and no configured
    /// project that gave no answer may hold it.
    Unconfigured,
}

impl Unreachable {
    /// Whether the bead is missing because a project that may hold it was
    /// not read, so nothing read says whether it is finished.
    pub fn is_unread(&self) -> bool {
        matches!(
            self,
            Unreachable::NotRead { .. } | Unreachable::HeldByUnread { .. }
        )
    }
}

/// The prefix a tracker gives the ids of its beads, read as bd reads it.
pub(crate) fn prefix_of(id: &str) -> &str {
    id.find('-').map_or("", |dash| &id[..=dash])
}

/// Whether a config stating `stated` as its project's prefix states the
/// prefix of `id`. bd trims the dashes off a prefix it is given, so a config
/// may state one either way.
pub(crate) fn states_the_prefix_of(stated: &str, id: &str) -> bool {
    prefix_of(id).strip_suffix('-') == Some(stated.trim_end_matches('-'))
}

/// One answer's beads, each found by its id.
pub struct ById {
    /// In id order, so a bead's place among them sorts as its id does.
    beads: Vec<Arc<Bead>>,
    /// Every prefix one of them carries.
    prefixes: BTreeSet<String>,
}

impl ById {
    fn of(beads: &[Arc<Bead>]) -> Self {
        // Last first, so that of two rows of one id the later is kept.
        let mut beads: Vec<Arc<Bead>> = beads.iter().rev().cloned().collect();
        beads.sort_by(|a, b| a.id.cmp(&b.id));
        beads.dedup_by(|later, kept| later.id == kept.id);
        let mut prefixes: BTreeSet<String> = BTreeSet::new();
        for bead in &beads {
            let prefix = prefix_of(&bead.id);
            if !prefixes.contains(prefix) {
                prefixes.insert(prefix.to_string());
            }
        }
        Self { beads, prefixes }
    }

    fn place_of(&self, id: &str) -> Option<usize> {
        self.beads
            .binary_search_by(|bead| bead.id.as_str().cmp(id))
            .ok()
    }

    fn holds(&self, id: &str) -> bool {
        self.place_of(id).is_some()
    }
}

/// What one answer's edges do, read once for every tree drawn from it: the
/// same edges nest the same beads whichever root is being drawn, and an edge
/// naming a bead the answer does not hold is gone from every tree alike.
///
/// A bead's descendants are the things that must complete before it can, which
/// beads says with two edge kinds running opposite ways: a parent cannot
/// finish until its children do, so a child sits under its parent; a bead
/// cannot finish until its blockers do, so a blocker sits under the bead it
/// blocks. An edge kind beads may add later has no settled direction against
/// completion, so it nests nothing.
///
/// It borrows nothing, so a project's is kept for as long as the answer it
/// was read from stands. Every bead here is named by its place in `by_id`.
pub struct Nesting {
    by_id: Arc<ById>,
    /// The beads beneath each bead, in render order: siblings sort by state,
    /// then priority, then id in numeric order — so `.2` comes before `.10`
    /// on an epic with more than nine children.
    children: Vec<Vec<usize>>,
    /// The beads each bead sits beneath: `children` read the other way.
    over: Vec<Vec<usize>>,
    /// Beads naming a dependency the answer does not hold, of any kind.
    waiting_on_the_absent: BTreeSet<usize>,
    /// Of those, the ones whose absent dependency would have placed them. An
    /// edge kind that nests nothing takes no place away by going missing.
    lost_their_place: BTreeSet<usize>,
}

#[cfg(test)]
thread_local! {
    static NESTINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times this thread has read an answer's edges, so a test can say
/// what one read of a tracker costs.
#[cfg(test)]
pub(crate) fn nestings_on_this_thread() -> usize {
    NESTINGS.with(std::cell::Cell::get)
}

impl Nesting {
    /// Read every edge in the answer once, in the one place that says which
    /// way each kind runs — so a kind beads adds later is answered here and
    /// nowhere else.
    pub fn of(beads: &[Arc<Bead>]) -> Self {
        #[cfg(test)]
        NESTINGS.with(|count| count.set(count.get() + 1));

        let by_id = ById::of(beads);
        let beads = &by_id.beads;
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); beads.len()];
        let mut waiting_on_the_absent = BTreeSet::new();
        let mut lost_their_place = BTreeSet::new();

        for (at, bead) in beads.iter().enumerate() {
            for edge in &bead.dependencies {
                let named = by_id.place_of(&edge.on).filter(|_| edge.project.is_none());
                let Some(named) = named else {
                    waiting_on_the_absent.insert(at);
                    // Only the end that would have hung *under* the absent
                    // bead lost anything by it going. A blocker the answer no
                    // longer holds would have been drawn beneath the bead
                    // waiting on it, and takes nothing away from where that
                    // bead itself is drawn.
                    if edge.edge == Edge::ParentChild {
                        lost_their_place.insert(at);
                    }
                    continue;
                };
                // Which bead this edge draws under which. An edge kind beads
                // may add later has no settled direction against completion,
                // so it nests nothing.
                match edge.edge {
                    Edge::ParentChild => children[named].push(at),
                    Edge::Blocks => children[at].push(named),
                    Edge::Other(_) => {}
                }
            }
        }

        let mut over: Vec<Vec<usize>> = vec![Vec::new(); beads.len()];
        for (parent, kids) in children.iter_mut().enumerate() {
            kids.sort_unstable();
            kids.dedup();
            kids.sort_by(|&a, &b| render_order(&beads[a], &beads[b]));
            for &kid in kids.iter() {
                over[kid].push(parent);
            }
        }

        Nesting {
            by_id: Arc::new(by_id),
            children,
            over,
            waiting_on_the_absent,
            lost_their_place,
        }
    }

    /// The answer's bead by `id`, where it holds one.
    pub fn bead(&self, id: &str) -> Option<&Arc<Bead>> {
        Some(&self.by_id.beads[self.by_id.place_of(id)?])
    }

    /// Every bead an edge that nests ties to any of `ids`, once each, in id
    /// order.
    pub fn tied_to<'i>(
        &self,
        ids: impl IntoIterator<Item = &'i str>,
    ) -> impl Iterator<Item = &Arc<Bead>> {
        let tied: BTreeSet<usize> = ids
            .into_iter()
            .filter_map(|id| self.by_id.place_of(id))
            .flat_map(|at| self.children[at].iter().chain(&self.over[at]))
            .copied()
            .collect();
        tied.into_iter().map(|at| &self.by_id.beads[at])
    }

    /// The beads the one by `id` hangs beneath in this answer.
    pub fn over<'s>(&'s self, id: &str) -> impl Iterator<Item = &'s Arc<Bead>> + 's {
        self.by_id
            .place_of(id)
            .into_iter()
            .flat_map(|at| &self.over[at])
            .map(|&over| &self.by_id.beads[over])
    }

    /// Whether any bead of the answer carries the prefix `id` does.
    pub fn carries_the_prefix_of(&self, id: &str) -> bool {
        self.by_id.prefixes.contains(prefix_of(id))
    }

    /// Order the answer into a tree under one root.
    ///
    /// A bead has as many places as there are ways down to it, and is drawn
    /// at each — but it is held once, and each way down points at it. Depth
    /// is a property of a way down rather than of a bead, and is counted by
    /// whoever walks the tree rather than taken from bd, which flattens it
    /// under `--max-depth`.
    ///
    /// Why a blocker is missing takes every project's answer to say, which
    /// `Across` reads, so a tree assembled from one answer draws no orphaned
    /// dependency beneath a bead.
    pub fn assemble(&self, root: &str) -> anyhow::Result<Assembled> {
        let Some(root) = self.by_id.place_of(root) else {
            bail!("bd's answer holds no bead {root} to draw a tree from");
        };
        Ok(assemble(
            root,
            |at| self.beneath(at),
            |at| (&self.by_id.beads[at], None),
            |at| self.waiting_on_the_absent.contains(&at),
            |_| Vec::new(),
        ))
    }

    /// The beads beneath the one at `at` in this answer, in render order,
    /// each with the kind of edge that hangs it there.
    fn beneath(&self, at: usize) -> Vec<(usize, Edge)> {
        let beads = &self.by_id.beads;
        self.children[at]
            .iter()
            .map(|&child| (child, edge_between(&beads[child], &beads[at].id)))
            .collect()
    }

    /// The beads that lost the edge that would have placed them.
    ///
    /// A tree reports the beads it drew, so a bead no tree draws is a bead no
    /// tree reports. Each of these is the evidence that the answer lost
    /// something, and `top_of` says where a tree that reaches it starts.
    pub fn adrift(&self) -> Vec<String> {
        self.lost_their_place
            .iter()
            .map(|&at| self.by_id.beads[at].id.clone())
            .collect()
    }

    /// Where a tree that draws `id` has to start: climb every edge that still
    /// nests it, and answer with the roots that put everything the climb
    /// reached on the screen.
    ///
    /// This is how far the roots rule goes, and the line is that it goes
    /// exactly as far as the damage. It climbs only from a bead the answer
    /// left with no way down to it, so a component holding no such bead is
    /// drawn only where discovery named a root in it — rules 1 to 3 still say
    /// what unfinished work is. Stopping instead at "is anything nesting it"
    /// left whole components off the screen: a bead that lost one placing
    /// edge and kept another is nested, and the bead that kept it lost
    /// nothing and so was never discovered either.
    ///
    /// A bead can hang under more than one, so this is a set rather than one
    /// id.
    pub fn top_of(&self, id: &str) -> Vec<String> {
        let Some(at) = self.by_id.place_of(id) else {
            return vec![id.to_string()];
        };
        let mut above: BTreeSet<usize> = BTreeSet::new();
        let mut climbing: Vec<usize> = vec![at];
        while let Some(reached) = climbing.pop() {
            if !above.insert(reached) {
                continue;
            }
            climbing.extend(&self.over[reached]);
        }

        // A bead nothing nests is where a tree starts, and a loop has no such
        // bead — so where a loop is all that stands over something the climb
        // reached, one of its own beads has to stand for it. Any of them
        // draws the whole loop, `assemble` cutting it where it comes back
        // round, so which one is arbitrary and has only to be the same every
        // time. Adding one and asking again covers a component with more
        // than one loop over it.
        let mut tops: BTreeSet<usize> = above
            .iter()
            .copied()
            .filter(|&reached| self.over[reached].is_empty())
            .collect();
        loop {
            let drawn = under(tops.iter().copied(), &self.children);
            let Some(&left) = above.iter().find(|reached| !drawn.contains(*reached)) else {
                break;
            };
            tops.insert(left);
        }

        // And the fewest of them that still does. A bead added to reach a
        // loop can turn out to sit under one added after it, and a tree that
        // another tree already draws puts every bead in it on the screen
        // twice.
        for top in tops.clone() {
            let without: BTreeSet<usize> =
                tops.iter().copied().filter(|kept| *kept != top).collect();
            let drawn = under(without.iter().copied(), &self.children);
            if above.iter().all(|reached| drawn.contains(reached)) {
                tops.remove(&top);
            }
        }

        tops.into_iter()
            .map(|top| self.by_id.beads[top].id.clone())
            .collect()
    }
}

/// Every bead a walk down from `from` reaches, a bead already reached ending
/// the branch it repeats on.
fn under(from: impl IntoIterator<Item = usize>, children: &[Vec<usize>]) -> BTreeSet<usize> {
    let mut reached: BTreeSet<usize> = BTreeSet::new();
    let mut going: Vec<usize> = from.into_iter().collect();
    while let Some(bead) = going.pop() {
        if !reached.insert(bead) {
            continue;
        }
        going.extend(&children[bead]);
    }
    reached
}

/// What one walk down from the root found: every bead it reached, in the
/// order it first reached them, and the ways down between them.
struct Reached<K> {
    order: Vec<K>,
    children: Vec<Vec<Link>>,
    /// Whether any way down led back to a bead still above it. A loop is
    /// cut there, and where this is false nothing is.
    looped: bool,
}

/// Siblings sort by state, then priority, then id in numeric order — so
/// `.2` comes before `.10` on an epic with more than nine children.
fn render_order(a: &Bead, b: &Bead) -> Ordering {
    a.status
        .rank()
        .cmp(&b.status.rank())
        .then(a.priority.cmp(&b.priority))
        .then_with(|| numeric_id_order(&a.id, &b.id))
}

/// The kind of edge that hangs `child` beneath `over`: the parent-child edge
/// where `child` names `over` as its parent, and otherwise the blocks edge
/// `over` holds on it.
fn edge_between(child: &Bead, over: &str) -> Edge {
    if child
        .dependencies
        .iter()
        .any(|d| d.on == over && d.project.is_none() && d.edge == Edge::ParentChild)
    {
        Edge::ParentChild
    } else {
        Edge::Blocks
    }
}

/// The tree under `root`, walked by `beneath`, and reported as an orphaned
/// dependency where a bead it reaches is `unheld`: waiting on something no
/// answer holds.
/// `held` is each bead, with its project where that is not the root's, and
/// `orphaned` the blockers no answer holds beneath it.
fn assemble<'a, K: Copy + Ord>(
    root: K,
    beneath: impl Fn(K) -> Vec<(K, Edge)>,
    held: impl Fn(K) -> (&'a Arc<Bead>, Option<&'a str>),
    unheld: impl Fn(K) -> bool,
    orphaned: impl Fn(K) -> Vec<OrphanedDependency>,
) -> Assembled {
    let Reached {
        order,
        children,
        looped,
    } = reach(root, &beneath);
    let id = |key: K| held(key).0.id.clone();

    // Only what this tree drew. A bead whose parent the tracker no longer
    // holds is top of its own graph, and reporting it against a root that
    // never reached it names it in every tree there is.
    let orphaned_dependencies: Vec<String> = order
        .iter()
        .filter(|key| unheld(**key))
        .map(|key| id(*key))
        .collect();

    // A walk that found no way back up found no loop to cut, and a tree
    // with none is what most trees are — so saying where the loops are
    // cut costs only the trees that have any.
    let cycles = if looped {
        cuts(&children)
            .into_iter()
            .map(|bead| id(order[bead]))
            .collect()
    } else {
        Vec::new()
    };

    let orphaned = order
        .iter()
        .enumerate()
        .map(|(at, key)| (at, orphaned(*key)))
        .filter(|(_, beneath)| !beneath.is_empty())
        .collect();

    let beads = order.iter().map(|key| Arc::clone(held(*key).0)).collect();
    let external = order
        .iter()
        .enumerate()
        .filter_map(|(at, key)| Some((at, held(*key).1?.to_string())))
        .collect();
    Assembled {
        beads,
        external,
        children,
        orphaned_dependencies,
        orphaned,
        cycles,
    }
}

/// Walk down from the root, placing each bead the first time it is reached
/// and linking every later way down to the place it already has.
///
/// The order the beads are first reached in is the order the first copy of
/// each is drawn in. A walk that drew a bead once for every way down to it
/// would reach nothing new on the second way, because everything under the
/// bead was reached under it the first time or was already above it.
fn reach<K: Copy + Ord>(root: K, beneath: &impl Fn(K) -> Vec<(K, Edge)>) -> Reached<K> {
    let mut found = Reached {
        order: vec![root],
        children: vec![Vec::new()],
        looped: false,
    };
    let mut placed: BTreeMap<K, usize> = BTreeMap::from([(root, 0)]);
    // The way down to the bead being walked, each with the beads beneath it
    // still to walk. A stack of its own rather than the call stack, which a
    // tracker nested deep enough would overflow.
    let mut going = vec![(0, beneath(root).into_iter())];
    let mut on_the_way_down = vec![true];
    while let Some((at, kids)) = going.last_mut() {
        let at = *at;
        let Some((child, edge)) = kids.next() else {
            on_the_way_down[at] = false;
            going.pop();
            continue;
        };
        let (bead, first) = match placed.get(&child) {
            Some(&bead) => {
                found.looped |= on_the_way_down[bead];
                (bead, false)
            }
            None => {
                let bead = found.order.len();
                found.order.push(child);
                found.children.push(Vec::new());
                on_the_way_down.push(true);
                placed.insert(child, bead);
                (bead, true)
            }
        };
        found.children[at].push(Link { bead, edge, first });
        if first {
            going.push((bead, beneath(child).into_iter()));
        }
    }
    found
}

/// A bead in one of several projects' answers: which answer, and its place
/// there.
type Held = (usize, usize);

/// Several projects' answers read together, to say what a bead waits on that
/// its own project's answer does not hold.
///
/// A dependency written `<project>:<id>` is looked for in that project's
/// answer alone. One written as a bare id is looked for in the
/// bead's own answer first, and only an id that answer lacks is looked for
/// elsewhere — where it is another project's bead only if exactly one other
/// answer holds it, because prefixes are uncoordinated and nothing the row
/// says picks between two. Only a blocks edge crosses: a blocker is drawn
/// beneath the bead waiting on it, whereas a parent in another project would
/// put this project's bead inside that project's trees.
pub struct Answers<'a> {
    /// The project each of `by_id` is the answer of.
    projects: Vec<&'a str>,
    by_id: Vec<Arc<ById>>,
    /// The configured projects that gave no answer, each with the prefix its
    /// config states, where it states one.
    not_read: Vec<(&'a str, Option<&'a str>)>,
}

impl<'a> Answers<'a> {
    /// Every project's answer, by its project, and the configured projects
    /// that gave none, each with the prefix its config states.
    pub fn of(
        answers: impl IntoIterator<Item = (&'a str, &'a [Arc<Bead>])>,
        not_read: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        let answers = answers
            .into_iter()
            .map(|(project, beads)| (project, Arc::new(ById::of(beads))));
        Self::by_id(answers, not_read)
    }

    fn by_id(
        answers: impl IntoIterator<Item = (&'a str, Arc<ById>)>,
        not_read: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        let (projects, by_id) = answers.into_iter().unzip();
        Self {
            projects,
            by_id,
            not_read: not_read.into_iter().collect(),
        }
    }

    fn bead(&self, (answer, at): Held) -> &Arc<Bead> {
        &self.by_id[answer].beads[at]
    }

    /// The answers that hold a bead by `id`, each with that bead.
    fn holding<'s>(&'s self, id: &'s str) -> impl Iterator<Item = Held> + 's {
        #[cfg(test)]
        ASKED_OF_EVERY_PROJECT.with(|asked| asked.borrow_mut().push(id.to_string()));

        self.by_id
            .iter()
            .enumerate()
            .filter_map(move |(answer, by_id)| Some((answer, by_id.place_of(id)?)))
    }

    fn place_of(&self, project: &str) -> Option<usize> {
        self.projects.iter().position(|answer| *answer == project)
    }

    /// What keeps `project`'s `bead` waiting that bd, which reads that
    /// project's tracker alone, cannot see.
    pub fn beyond(&self, project: &str, bead: &Bead) -> Beyond {
        let Some(at) = self.place_of(project) else {
            return Beyond::default();
        };
        if bead.status.is_finished() {
            return Beyond::default();
        }
        let mut held: Vec<&Arc<Bead>> = self
            .held_elsewhere(at, bead)
            .into_iter()
            .map(|held| self.bead(held))
            .collect();
        held.sort_by(|a, b| render_order(a, b));
        Beyond::of(
            bead,
            held.into_iter().map(|blocker| &**blocker),
            &self.orphaned(at, bead),
        )
    }

    /// The bead in another project's answer that `dependency` of a bead in
    /// answer `at` waits on, where it waits on one.
    fn elsewhere(&self, at: usize, dependency: &Dependency) -> Option<Held> {
        self.named_elsewhere(at, dependency)
            .filter(|_| dependency.edge == Edge::Blocks)
    }

    /// The bead in another project's answer that `dependency` of a bead in
    /// answer `at` names, by an edge of any kind.
    fn named_elsewhere(&self, at: usize, dependency: &Dependency) -> Option<Held> {
        let held = match &dependency.project {
            Some(project) => {
                let named = self.place_of(project)?;
                (named, self.by_id[named].place_of(&dependency.on)?)
            }
            None => {
                let mut holding = self.holding(&dependency.on);
                holding.next().filter(|_| holding.next().is_none())?
            }
        };
        (held.0 != at).then_some(held)
    }

    /// Every bead of another project that `bead`, in answer `at`, waits on.
    fn held_elsewhere(&self, at: usize, bead: &Bead) -> BTreeSet<Held> {
        bead.dependencies
            .iter()
            .filter(|dependency| !self.held_by(at, dependency))
            .filter_map(|dependency| self.elsewhere(at, dependency))
            .collect()
    }

    /// Whether answer `at` holds what `dependency` of one of its own beads
    /// names.
    fn held_by(&self, at: usize, dependency: &Dependency) -> bool {
        dependency
            .project
            .as_deref()
            .is_none_or(|project| project == self.projects[at])
            && self.by_id[at].holds(&dependency.on)
    }

    /// Whether the bead waits on something no answer holds for it.
    fn unheld(&self, at: usize, bead: &Bead) -> bool {
        bead.dependencies.iter().any(|dependency| {
            !self.held_by(at, dependency) && self.elsewhere(at, dependency).is_none()
        })
    }

    /// The blockers the bead waits on that no answer holds for it, in id
    /// order, each with why.
    fn orphaned(&self, at: usize, bead: &Bead) -> Vec<OrphanedDependency> {
        let absent: BTreeSet<(&str, Option<&str>)> = bead
            .dependencies
            .iter()
            .filter(|dependency| {
                dependency.edge == Edge::Blocks
                    && !self.held_by(at, dependency)
                    && self.elsewhere(at, dependency).is_none()
            })
            .map(|dependency| (dependency.on.as_str(), dependency.project.as_deref()))
            .collect();
        let mut orphaned: Vec<OrphanedDependency> = absent
            .into_iter()
            .map(|(id, project)| {
                let why = self.unreachable(id, project);
                let may_block = match why {
                    Unreachable::NotRead { .. } | Unreachable::HeldByUnread { .. } => true,
                    Unreachable::HeldBySeveral { .. } => self
                        .holding(id)
                        .any(|held| !self.bead(held).status.is_finished()),
                    Unreachable::NotHeld { .. } | Unreachable::Unconfigured => false,
                };
                OrphanedDependency {
                    id: id.to_string(),
                    why,
                    may_block,
                }
            })
            .collect();
        orphaned.sort_by(|a, b| numeric_id_order(&a.id, &b.id));
        orphaned
    }

    /// Why no answer holds a bead by `id` for the bead waiting on it, where
    /// the edge names `project` if it names one.
    fn unreachable(&self, id: &str, project: Option<&str>) -> Unreachable {
        if let Some(project) = project {
            if self.projects.contains(&project) {
                return Unreachable::NotHeld {
                    projects: vec![project.to_string()],
                };
            }
            if self
                .not_read
                .iter()
                .any(|(not_read, _)| *not_read == project)
            {
                return Unreachable::HeldByUnread {
                    project: project.to_string(),
                };
            }
            return Unreachable::Unconfigured;
        }
        let named = |answers: &mut dyn Iterator<Item = usize>| -> Vec<String> {
            answers.map(|at| self.projects[at].to_string()).collect()
        };
        let holders = named(&mut self.holding(id).map(|(answer, _)| answer));
        if holders.len() > 1 {
            return Unreachable::HeldBySeveral { projects: holders };
        }
        let carriers = named(
            &mut (0..self.by_id.len())
                .filter(|&at| self.by_id[at].prefixes.contains(prefix_of(id))),
        );
        if !carriers.is_empty() {
            return Unreachable::NotHeld { projects: carriers };
        }
        let not_read_stating = |wanted: &dyn Fn(Option<&str>) -> bool| -> Vec<String> {
            self.not_read
                .iter()
                .filter(|(_, stated)| wanted(*stated))
                .map(|(project, _)| project.to_string())
                .collect()
        };
        let stating = not_read_stating(&|stated| {
            stated.is_some_and(|stated| states_the_prefix_of(stated, id))
        });
        let may_hold = match stating.as_slice() {
            [project] => {
                return Unreachable::HeldByUnread {
                    project: project.clone(),
                };
            }
            [] => not_read_stating(&|stated| stated.is_none()),
            _ => stating,
        };
        if may_hold.is_empty() {
            Unreachable::Unconfigured
        } else {
            Unreachable::NotRead { projects: may_hold }
        }
    }
}

/// What keeps a bead waiting that its own project's tracker cannot see.
#[derive(Debug, Default)]
pub struct Beyond {
    /// The beads that block it, or may, in the order a tree draws them.
    blockers: Vec<String>,
    /// The blockers held by a project that gave no answer.
    unread: Vec<String>,
}

impl Beyond {
    /// What `bead` waits on among `held`, the beads of other projects it
    /// names as blockers, and `orphaned`, the blockers no answer holds.
    pub fn of<'b>(
        bead: &Bead,
        held: impl Iterator<Item = &'b Bead>,
        orphaned: &[OrphanedDependency],
    ) -> Self {
        let waiting = !bead.status.is_finished();
        let held = held
            .filter(|blocker| !blocker.status.is_finished())
            .map(|blocker| blocker.id.clone());
        let unheld = orphaned
            .iter()
            .filter(|orphaned| orphaned.may_block)
            .map(|orphaned| orphaned.id.clone());
        Self {
            blockers: held.chain(unheld).filter(|_| waiting).collect(),
            unread: orphaned
                .iter()
                .filter(|orphaned| orphaned.why.is_unread())
                .map(|orphaned| orphaned.id.clone())
                .collect(),
        }
    }

    /// Whether a bead is ready, and the beads blocking it, where bd says it
    /// is `ready` and `blocked_by` those.
    pub fn beside(self, ready: bool, mut blocked_by: Vec<String>) -> (bool, Vec<String>) {
        let unseen_by_bd: Vec<String> = self
            .blockers
            .into_iter()
            .filter(|id| !blocked_by.contains(id))
            .collect();
        let ready = ready && unseen_by_bd.is_empty();
        blocked_by.extend(unseen_by_bd);
        blocked_by.retain(|id| !self.unread.contains(id));
        (ready, blocked_by)
    }
}

/// Several projects' answers read as one, so that a bead waiting on another
/// project's bead holds it beneath itself as it would a bead of its own.
pub struct Across<'a> {
    answers: Answers<'a>,
    nestings: Vec<Arc<Nesting>>,
}

impl<'a> Across<'a> {
    /// Every project's answer, by its project, and the configured projects
    /// that gave none, each with the prefix its config states.
    pub fn of(
        answers: impl IntoIterator<Item = (&'a str, impl Into<Arc<Nesting>>)>,
        not_read: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
    ) -> Self {
        let (projects, nestings): (Vec<&str>, Vec<Arc<Nesting>>) = answers
            .into_iter()
            .map(|(project, nesting)| (project, nesting.into()))
            .unzip();
        let by_id = nestings.iter().map(|nesting| Arc::clone(&nesting.by_id));
        Across {
            answers: Answers::by_id(projects.into_iter().zip(by_id), not_read),
            nestings,
        }
    }

    /// Order the answers into a tree under `project`'s bead `root`.
    pub fn assemble(&self, project: &str, root: &str) -> anyhow::Result<Assembled> {
        #[cfg(test)]
        ASSEMBLED_ACROSS.with(|roots| roots.borrow_mut().push(root.to_string()));

        let Some(root) = self
            .answers
            .place_of(project)
            .and_then(|at| Some((at, self.nestings[at].by_id.place_of(root)?)))
        else {
            bail!("{project}'s answer holds no bead {root} to draw a tree from");
        };
        Ok(assemble(
            root,
            |key| self.beneath(key),
            |held| {
                let external = (held.0 != root.0).then_some(self.answers.projects[held.0]);
                (self.answers.bead(held), external)
            },
            |held| self.answers.unheld(held.0, self.answers.bead(held)),
            |held| self.answers.orphaned(held.0, self.answers.bead(held)),
        ))
    }

    /// Each edge of any kind that names a bead another project's answer
    /// holds: the project and the bead it is an edge of, the edge, and the
    /// project and the bead it names.
    ///
    /// Only a bead naming something its own answer lacks can have one.
    pub fn crossing(&self) -> impl Iterator<Item = Crossing<'_>> {
        self.nestings
            .iter()
            .enumerate()
            .flat_map(move |(at, nesting)| {
                nesting
                    .waiting_on_the_absent
                    .iter()
                    .map(|&waiting| &nesting.by_id.beads[waiting])
                    .flat_map(move |bead| bead.dependencies.iter().map(move |edge| (bead, edge)))
                    .filter(move |(_, dependency)| !self.answers.held_by(at, dependency))
                    .filter_map(move |(bead, dependency)| {
                        let held = self.answers.named_elsewhere(at, dependency)?;
                        Some(Crossing {
                            from: (self.answers.projects[at], bead),
                            dependency,
                            to: (self.answers.projects[held.0], self.answers.bead(held)),
                        })
                    })
            })
    }

    /// The beads beneath one, its own answer's and every other project's
    /// bead it waits on, in one render order.
    fn beneath(&self, (at, bead): Held) -> Vec<(Held, Edge)> {
        let mut kids: Vec<(Held, Edge)> = self.nestings[at]
            .beneath(bead)
            .into_iter()
            .map(|(kid, edge)| ((at, kid), edge))
            .collect();
        let elsewhere = self
            .answers
            .held_elsewhere(at, self.answers.bead((at, bead)));
        if !elsewhere.is_empty() {
            kids.extend(elsewhere.into_iter().map(|held| (held, Edge::Blocks)));
            kids.sort_by(|(a, _), (b, _)| {
                render_order(self.answers.bead(*a), self.answers.bead(*b))
            });
        }
        kids
    }
}

/// What has moved in the answers a set of trees was assembled across, for
/// telling which of the trees it may have altered.
///
/// A tree is made from the beads it holds, from what hangs beneath each, and
/// from which answers hold an id one of them names. So a bead it does not
/// hold alters it only by coming or going under such an id, by coming to hang
/// beneath a bead it holds, or as one of several under an id it waits on.
///
/// Beads are told apart by id alone, though two projects can hold beads of
/// one id, so this errs towards assembling a tree again.
#[derive(Default)]
pub struct Moved {
    /// Every bead that changed, came or went.
    beads: HashSet<String>,
    /// The ones that came or went.
    came_or_went: HashSet<String>,
    /// Every bead that one of `beads` names as its parent, before or since.
    parents: HashSet<String>,
    /// Whether any tree may be altered, whatever it holds.
    everything: bool,
}

impl Moved {
    pub fn everything() -> Self {
        Self {
            everything: true,
            ..Self::default()
        }
    }

    /// Count in what moved as one project's answer went from `was` to `now`.
    ///
    /// Why no answer holds a bead turns on the prefixes each answer carries,
    /// so an answer that carries others may alter any tree.
    pub fn count_in(&mut self, was: &Nesting, now: &Nesting) {
        self.everything |= was.by_id.prefixes != now.by_id.prefixes;
        let mut before = was.by_id.beads.iter().peekable();
        let mut after = now.by_id.beads.iter().peekable();
        loop {
            let first = match (before.peek(), after.peek()) {
                (None, None) => return,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(was), Some(now)) => was.id.cmp(&now.id),
            };
            let was = before.next_if(|_| first.is_le());
            let now = after.next_if(|_| first.is_ge());
            if was.map(Arc::as_ptr) == now.map(Arc::as_ptr) {
                continue;
            }
            for bead in was.into_iter().chain(now) {
                self.beads.insert(bead.id.clone());
                if first.is_ne() {
                    self.came_or_went.insert(bead.id.clone());
                }
                let parents = bead
                    .dependencies
                    .iter()
                    .filter(|named| named.edge == Edge::ParentChild);
                self.parents.extend(parents.map(|named| named.on.clone()));
            }
        }
    }

    /// Whether `tree` may no longer be what assembling it again would make.
    pub fn may_alter(&self, tree: &Assembled) -> bool {
        let is_altered = |bead: &Arc<Bead>| {
            self.beads.contains(&bead.id)
                || self.parents.contains(&bead.id)
                || bead
                    .dependencies
                    .iter()
                    .any(|named| self.came_or_went.contains(&named.on))
        };
        self.everything
            || tree.beads.iter().any(is_altered)
            || tree
                .orphaned
                .values()
                .flatten()
                .any(|awaited| self.beads.contains(&awaited.id))
    }
}

#[cfg(test)]
thread_local! {
    static ASSEMBLED_ACROSS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The root of each tree this thread has assembled across projects since it
/// was last asked this, so a test can say what a move costs.
#[cfg(test)]
pub(crate) fn assembled_across_projects() -> Vec<String> {
    ASSEMBLED_ACROSS.with(|roots| roots.take())
}

#[cfg(test)]
thread_local! {
    static ASKED_OF_EVERY_PROJECT: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The ids this thread has asked every project's answer for since it was last
/// asked this, so a test can say what a search costs.
#[cfg(test)]
pub(crate) fn asked_of_every_project() -> Vec<String> {
    ASKED_OF_EVERY_PROJECT.with(std::cell::RefCell::take)
}

/// One edge from a bead in one project's answer to a bead in another's.
pub struct Crossing<'a> {
    pub from: (&'a str, &'a Bead),
    pub dependency: &'a Dependency,
    pub to: (&'a str, &'a Arc<Bead>),
}

/// The beads at which a walk drawing every way down cuts a loop: each is
/// reached, then reached again from beneath itself, and the second time is
/// where the walk stops rather than going round again.
///
/// Which beads those are depends on the order the walk takes, and not only
/// on which beads sit on a loop: one the walk meets above the loop is cut
/// when the loop comes back to it, and one it meets only from inside the
/// loop never is. So this asks the same walk the same question — every way
/// down, each stopped where it meets a bead already above it — and remembers
/// each answer by what it can depend on. From one bead, the answer depends
/// on which of the beads above it are among the ones it can reach, and on
/// nothing else; a bead that reaches nothing above it gets one answer for
/// every way down to it, which is what keeps this from being the unrolling
/// it is asking about.
fn cuts(children: &[Vec<Link>]) -> BTreeSet<usize> {
    let mut in_links = vec![0usize; children.len()];
    for link in children.iter().flatten() {
        in_links[link.bead] += 1;
    }
    let mut walk = CutWalk {
        children,
        component: components(children),
        shared: in_links.iter().map(|&n| n > 1).collect(),
        is_above: vec![false; children.len()],
        answered: BTreeMap::new(),
    };
    walk.down_from_root()
}

/// The strongly connected component each bead is in, numbered so that two
/// beads share a number only if each can reach the other.
fn components(children: &[Vec<Link>]) -> Vec<usize> {
    const UNVISITED: usize = usize::MAX;
    let n = children.len();
    let mut index = vec![UNVISITED; n];
    let mut lowlink = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut component = vec![UNVISITED; n];
    let mut stack = Vec::new();
    let mut counter = 0;
    let mut found = 0;
    for start in 0..n {
        if index[start] != UNVISITED {
            continue;
        }
        index[start] = counter;
        lowlink[start] = counter;
        counter += 1;
        stack.push(start);
        on_stack[start] = true;
        let mut going = vec![(start, 0usize)];
        while let Some(&(at, next)) = going.last() {
            if let Some(link) = children[at].get(next) {
                going.last_mut().expect("going is not empty").1 += 1;
                let to = link.bead;
                if index[to] == UNVISITED {
                    index[to] = counter;
                    lowlink[to] = counter;
                    counter += 1;
                    stack.push(to);
                    on_stack[to] = true;
                    going.push((to, 0));
                } else if on_stack[to] {
                    lowlink[at] = lowlink[at].min(index[to]);
                }
                continue;
            }
            going.pop();
            if let Some(&(over, _)) = going.last() {
                lowlink[over] = lowlink[over].min(lowlink[at]);
            }
            if lowlink[at] == index[at] {
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    component[member] = found;
                    if member == at {
                        break;
                    }
                }
                found += 1;
            }
        }
    }
    component
}

struct CutWalk<'a> {
    children: &'a [Vec<Link>],
    component: Vec<usize>,
    /// Whether more than one link leads to the bead. One reached by a single
    /// link is only ever walked from the bead above it, so remembering its
    /// answer saves nothing that bead's own answer does not.
    shared: Vec<bool>,
    is_above: Vec<bool>,
    answered: BTreeMap<(usize, Vec<usize>), BTreeSet<usize>>,
}

/// A bead the walk is beneath: which of the beads above it it can reach,
/// how many of its links it has walked, and where they were cut.
struct Visit {
    at: usize,
    seen: Vec<usize>,
    walked: usize,
    cut: BTreeSet<usize>,
}

impl CutWalk<'_> {
    /// Where the walk down from the root cuts its loops. The way down is a
    /// stack of its own rather than the call stack, which a tracker nested
    /// deep enough would overflow.
    fn down_from_root(&mut self) -> BTreeSet<usize> {
        let children = self.children;
        let mut going = Vec::new();
        if let Some(cut) = self.enter(0, &mut going) {
            return cut;
        }
        while let Some(visit) = going.last_mut() {
            if let Some(link) = children[visit.at].get(visit.walked).map(|link| link.bead) {
                visit.walked += 1;
                if self.is_above[link] {
                    visit.cut.insert(link);
                } else if let Some(cut) = self.enter(link, &mut going) {
                    going.last_mut().expect("the bead over it").cut.extend(cut);
                }
                continue;
            }
            let cut = self.leave(going.pop().expect("the bead it walked"));
            match going.last_mut() {
                Some(over) => over.cut.extend(cut),
                None => return cut,
            }
        }
        unreachable!("the root is left only by returning its cuts")
    }

    /// The cuts beneath `at`, if its answer is already known for the way
    /// down `going` took to it, or else a visit to it on top of `going`.
    fn enter(&mut self, at: usize, going: &mut Vec<Visit>) -> Option<BTreeSet<usize>> {
        // Every bead above `at` reaches it, so `at` reaches one of them only
        // if they are in one component.
        let seen: Vec<usize> = if self.shared[at] {
            going
                .iter()
                .map(|visit| visit.at)
                .filter(|&bead| self.component[bead] == self.component[at])
                .collect()
        } else {
            Vec::new()
        };
        if let Some(cut) = self.shared[at]
            .then(|| self.answered.get(&(at, seen.clone())))
            .flatten()
        {
            return Some(cut.clone());
        }
        self.is_above[at] = true;
        going.push(Visit {
            at,
            seen,
            walked: 0,
            cut: BTreeSet::new(),
        });
        None
    }

    /// The cuts beneath a bead whose links have all been walked.
    fn leave(&mut self, visit: Visit) -> BTreeSet<usize> {
        self.is_above[visit.at] = false;
        if self.shared[visit.at] {
            self.answered
                .insert((visit.at, visit.seen), visit.cut.clone());
        }
        visit.cut
    }
}

/// The ways down from `at` that a walk takes, `above` being the beads it
/// came down through to reach `at`. A way back to one of those, or to `at`
/// itself, is where a loop is cut: the walk does not take it.
pub fn links_from<'a>(children: &'a [Vec<Link>], at: usize, above: &[usize]) -> Vec<&'a Link> {
    children[at]
        .iter()
        .filter(|link| link.bead != at && !above.contains(&link.bead))
        .collect()
}

/// Every bead a walk down from `at` reaches, `at` itself excluded, each once
/// and in no order worth relying on. `above` is the way down to `at`, and is
/// where the walk's loops are cut.
pub fn beneath(children: &[Vec<Link>], at: usize, above: &[usize]) -> Vec<usize> {
    let mut reached: Vec<bool> = vec![false; children.len()];
    reached[at] = true;
    for bead in above {
        reached[*bead] = true;
    }
    let mut found = Vec::new();
    let mut going = vec![at];
    while let Some(bead) = going.pop() {
        for link in &children[bead] {
            if !reached[link.bead] {
                reached[link.bead] = true;
                found.push(link.bead);
                going.push(link.bead);
            }
        }
    }
    found
}

/// The tree unrolled into render order: one row for every way down to a
/// bead, each loop cut where the way down comes back on itself.
///
/// This is the shape the tree is drawn in and the shape `--json` writes, and
/// it can be very much larger than the tree: a bead reached several ways is
/// a row for each, and so is everything beneath it, compounding down the
/// tree. So nothing asks for it per keystroke; it is walked once, when the
/// whole of it is what is wanted.
pub fn unroll(children: &[Vec<Link>]) -> Vec<Placed> {
    let mut rows = Vec::new();
    if children.is_empty() {
        return rows;
    }
    rows.push(Placed {
        bead: 0,
        depth: 0,
        edge: None,
    });
    // The way down to the bead being unrolled, each with the links beneath
    // it still to unroll. A stack of its own rather than the call stack,
    // which a tracker nested deep enough would overflow.
    let mut above = vec![0];
    let mut going = vec![links_from(children, 0, &[]).into_iter()];
    while let Some(links) = going.last_mut() {
        let Some(link) = links.next() else {
            going.pop();
            above.pop();
            continue;
        };
        rows.push(Placed {
            bead: link.bead,
            depth: u16::try_from(going.len()).expect("a tree no deeper than a row can say"),
            edge: Some(link.edge.clone()),
        });
        going.push(links_from(children, link.bead, &above).into_iter());
        above.push(link.bead);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The root of every hand-written tree below.
    const ROOT: &str = "r";
    use crate::collect::bd::parse_shared_beads;
    use crate::model::types::Edge;

    #[test]
    fn ids_compare_as_a_reader_reads_them() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let huge = "9".repeat(40);
        let (beyond, further) = (format!("t.{huge}0"), format!("t.{huge}1"));
        let cases = [
            ("t.2", "t.10", Less),
            ("t.10", "t.2", Greater),
            ("t.10", "t.10", Equal),
            ("t", "t.1", Less),
            ("t.1a", "t.1b", Less),
            ("t.01", "t.1", Less),
            ("é.2", "é.10", Less),
            ("a.1", "é.1", Less),
            (beyond.as_str(), further.as_str(), Less),
        ];
        for (a, b, order) in cases {
            assert_eq!(numeric_id_order(a, b), order, "{a} against {b}");
        }
    }

    /// A slice of this project's own tracker as `bd list --all --json`
    /// writes it: one open root, one bead in flight, and closed beads whose
    /// blocks edges cross between them.
    const FIXTURE: &str = include_str!("../../tests/fixtures/bd_list.json");
    const FIXTURE_ROOT: &str = "bdi-2bb";

    fn assembled(json: &str, root: &str) -> Assembled {
        let beads = parse_shared_beads(json).expect("the rows parse");
        Nesting::of(&beads)
            .assemble(root)
            .expect("the rows assemble")
    }

    /// The tree as it is drawn: one row per way down to a bead.
    fn rows(a: &Assembled) -> Vec<(&str, u16, Option<Edge>)> {
        unroll(&a.children)
            .into_iter()
            .map(|p| (a.beads[p.bead].id.as_str(), p.depth, p.edge))
            .collect()
    }

    fn ids(a: &Assembled) -> Vec<&str> {
        rows(a).into_iter().map(|(id, _, _)| id).collect()
    }

    fn drawn(a: &Assembled, id: &str) -> usize {
        ids(a).into_iter().filter(|drawn| *drawn == id).count()
    }

    fn depth_of(a: &Assembled, id: &str) -> u16 {
        rows(a)
            .into_iter()
            .find(|(drawn, _, _)| *drawn == id)
            .unwrap_or_else(|| panic!("{id} is in the rows"))
            .1
    }

    fn index_of(a: &Assembled, id: &str) -> usize {
        a.beads
            .iter()
            .position(|b| b.id == id)
            .unwrap_or_else(|| panic!("{id} is among the beads"))
    }

    /// One bead depending on another, in the shape `bd list --json` writes.
    fn dep(on: &str, kind: &str) -> String {
        format!(r#"{{"depends_on_id":"{on}","type":"{kind}"}}"#)
    }

    fn bead(id: &str, status: &str, deps: &[String]) -> String {
        format!(
            r#"{{"id":"{id}","title":"{id}","status":"{status}","dependencies":[{}]}}"#,
            deps.join(",")
        )
    }

    fn tracker(beads: &[String]) -> String {
        format!("[{}]", beads.join(","))
    }

    /// The bead the first row of `id` hangs under.
    fn parent_of(a: &Assembled, id: &str) -> Option<String> {
        let rows = rows(a);
        let at = rows.iter().position(|(drawn, _, _)| *drawn == id)?;
        let depth = rows[at].1;
        rows[..at]
            .iter()
            .rev()
            .find(|(_, above, _)| *above < depth)
            .map(|(parent, _, _)| (*parent).to_string())
    }

    /// The beads each row of `id` hangs under, one per row.
    fn parents_of(a: &Assembled, id: &str) -> Vec<String> {
        let rows = rows(a);
        rows.iter()
            .enumerate()
            .filter(|(_, (drawn, _, _))| *drawn == id)
            .map(|(at, (_, depth, _))| {
                rows[..at]
                    .iter()
                    .rev()
                    .find(|(_, above, _)| above < depth)
                    .map(|(parent, _, _)| (*parent).to_string())
                    .expect("every row but the root hangs under one")
            })
            .collect()
    }

    #[test]
    fn a_blocker_is_drawn_beneath_the_bead_it_blocks() {
        // `late` cannot finish until `early` does, so `early` is what stands
        // between `late` and done — which is what a nesting now means.
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "late",
                "open",
                &[dep("r", "parent-child"), dep("early", "blocks")],
            ),
            bead("early", "closed", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);

        assert_eq!(parent_of(&a, "early").as_deref(), Some("late"));
    }

    #[test]
    fn a_child_stays_beneath_its_own_parent() {
        // The other half of the rule: a parent cannot finish until its child
        // does, so completion runs against the edge and the nesting does not
        // move.
        let json = tracker(&[
            bead("r", "open", &[]),
            bead("r.1", "open", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);

        assert_eq!(parent_of(&a, "r.1").as_deref(), Some("r"));
    }

    #[test]
    fn a_blocker_of_several_beads_is_drawn_under_each_of_them() {
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "a",
                "open",
                &[dep("r", "parent-child"), dep("done", "blocks")],
            ),
            bead(
                "b",
                "open",
                &[dep("r", "parent-child"), dep("done", "blocks")],
            ),
            bead("done", "closed", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);

        assert_eq!(
            drawn(&a, "done"),
            3,
            "once under the root, once under each waiter"
        );
        let under = parents_of(&a, "done");
        assert!(under.contains(&"a".to_string()));
        assert!(under.contains(&"b".to_string()));
    }

    #[test]
    fn a_bead_drawn_several_ways_is_held_once_and_each_way_down_points_at_it() {
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "a",
                "open",
                &[dep("r", "parent-child"), dep("done", "blocks")],
            ),
            bead(
                "b",
                "open",
                &[dep("r", "parent-child"), dep("done", "blocks")],
            ),
            bead("done", "closed", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);

        let held: Vec<&str> = a.beads.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(
            held,
            vec!["r", "a", "done", "b"],
            "once each, as first reached"
        );

        let done = index_of(&a, "done");
        let linked_from: Vec<&str> = a
            .children
            .iter()
            .enumerate()
            .filter(|(_, links)| links.iter().any(|link| link.bead == done))
            .map(|(from, _)| a.beads[from].id.as_str())
            .collect();
        assert_eq!(linked_from, vec!["r", "a", "b"]);
    }

    #[test]
    fn a_closed_blocker_is_a_leaf_rather_than_a_branch_over_what_waited_on_it() {
        // The reported defect: `done` is finished, and the beads queued behind
        // it were being drawn as its subtree and counted into its fraction.
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "waited",
                "open",
                &[dep("r", "parent-child"), dep("done", "blocks")],
            ),
            bead("done", "closed", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);

        assert!(
            a.children[index_of(&a, "done")].is_empty(),
            "a closed blocker has nothing beneath it"
        );
    }

    /// The first line drawn of a bead is the one that stands for the work,
    /// and it is the line whose every link down from the root is a first
    /// link. Here `r.2` is met under `r.1` before it is met under the root,
    /// so the deeper way down is the first one.
    #[test]
    fn the_first_link_to_a_bead_is_the_way_the_walk_first_reached_it() {
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "r.1",
                "open",
                &[dep("r", "parent-child"), dep("r.2", "blocks")],
            ),
            bead("r.2", "open", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);
        let (r_1, r_2) = (index_of(&a, "r.1"), index_of(&a, "r.2"));

        let firsts: Vec<(usize, usize, bool)> = a
            .children
            .iter()
            .enumerate()
            .flat_map(|(from, links)| links.iter().map(move |l| (from, l.bead, l.first)))
            .collect();
        assert_eq!(
            firsts,
            vec![(0, r_1, true), (0, r_2, false), (r_1, r_2, true)]
        );
        assert_eq!(
            rows(&a)[..3]
                .iter()
                .map(|(id, depth, _)| (*id, *depth))
                .collect::<Vec<_>>(),
            vec![("r", 0), ("r.1", 1), ("r.2", 2)],
            "which is the way down its first row takes"
        );
    }

    #[test]
    fn a_link_carries_the_kind_of_edge_that_hangs_the_bead_there() {
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "r.1",
                "open",
                &[dep("r", "parent-child"), dep("r.2", "blocks")],
            ),
            bead("r.2", "open", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);
        let r_1 = index_of(&a, "r.1");

        assert_eq!(a.children[0][0].edge, Edge::ParentChild);
        assert_eq!(a.children[r_1][0].edge, Edge::Blocks);
        assert_eq!(
            rows(&a),
            vec![
                ("r", 0, None),
                ("r.1", 1, Some(Edge::ParentChild)),
                ("r.2", 2, Some(Edge::Blocks)),
                ("r.2", 1, Some(Edge::ParentChild)),
            ]
        );
    }

    #[test]
    fn a_bead_blocked_by_one_of_its_own_forebears_is_reported_and_its_beads_kept() {
        // The shape the rule makes reachable, and one beads permits: `r.1`
        // depends on `r` twice, once by hanging under it and once by being
        // blocked by it. The first draws `r.1` under `r`, the second draws
        // `r` back under `r.1`.
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "r.1",
                "open",
                &[dep("r", "parent-child"), dep("r", "blocks")],
            ),
        ]);
        let a = assembled(&json, ROOT);

        assert_eq!(a.cycles, vec!["r".to_string()]);
        assert_eq!(ids(&a), vec!["r", "r.1"], "both are kept");
    }

    /// The link back up is held — it is a way down from `r.1`, and the
    /// tree says so — and every walk cuts it: the beads beneath `r.1` are
    /// none, because the only one is the one it came down from.
    #[test]
    fn a_loop_is_cut_where_the_way_down_comes_back_on_itself() {
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "r.1",
                "open",
                &[dep("r", "parent-child"), dep("r", "blocks")],
            ),
        ]);
        let a = assembled(&json, ROOT);
        let r_1 = index_of(&a, "r.1");

        assert_eq!(a.children[r_1].len(), 1, "the way back up is held");
        assert!(links_from(&a.children, r_1, &[0]).is_empty());
        assert_eq!(beneath(&a.children, r_1, &[0]), Vec::<usize>::new());
        assert_eq!(beneath(&a.children, 0, &[]), vec![r_1]);
    }

    /// A walk that draws every way down, stopping where it meets a bead
    /// already above it: the definition `cycles` is measured against.
    fn every_way_down(children: &[Vec<Link>]) -> BTreeSet<usize> {
        fn walk(
            at: usize,
            above: &mut Vec<usize>,
            children: &[Vec<Link>],
            cut: &mut BTreeSet<usize>,
        ) {
            above.push(at);
            for link in &children[at] {
                if above.contains(&link.bead) {
                    cut.insert(link.bead);
                } else {
                    walk(link.bead, above, children, cut);
                }
            }
            above.pop();
        }
        let mut cut = BTreeSet::new();
        walk(0, &mut Vec::new(), children, &mut cut);
        cut
    }

    /// Which beads a loop is cut at depends on the way the walk goes, and
    /// not only on which beads are on the loop: `c` and `x` are on one loop
    /// here and only `x`, met first, is where it is cut. Every shape below
    /// is answered the way a walk over every way down answers it — the
    /// last two are where remembering answers could go wrong, a loop
    /// reached under two beads that share it and a bead under itself.
    #[test]
    fn a_loop_is_reported_at_the_beads_a_walk_over_every_way_down_would_cut_it_at() {
        let met_from_above = tracker(&[
            bead("r", "open", &[]),
            bead("x", "open", &[dep("r", "parent-child"), dep("c", "blocks")]),
            bead("c", "open", &[dep("x", "blocks")]),
        ]);
        let both_ways_round = tracker(&[
            bead("r", "open", &[]),
            bead("a", "open", &[dep("r", "parent-child"), dep("b", "blocks")]),
            bead("b", "open", &[dep("r", "parent-child"), dep("a", "blocks")]),
        ]);
        let shared_above = tracker(&[
            bead("r", "open", &[]),
            bead("p", "open", &[dep("r", "parent-child"), dep("m", "blocks")]),
            bead("q", "open", &[dep("r", "parent-child"), dep("m", "blocks")]),
            bead("m", "open", &[dep("n", "blocks")]),
            bead("n", "open", &[dep("m", "blocks")]),
        ]);
        let under_itself = tracker(&[
            bead("r", "open", &[]),
            bead("s", "open", &[dep("r", "parent-child"), dep("s", "blocks")]),
        ]);

        for (json, expected) in [
            (met_from_above, vec!["x"]),
            (both_ways_round, vec!["a", "b"]),
            (shared_above, vec!["m"]),
            (under_itself, vec!["s"]),
        ] {
            let a = assembled(&json, ROOT);
            let reference: Vec<&str> = every_way_down(&a.children)
                .into_iter()
                .map(|bead| a.beads[bead].id.as_str())
                .collect();
            assert_eq!(a.cycles, expected, "{json}");
            assert_eq!(a.cycles, reference, "{json}");
        }
    }

    #[test]
    fn a_tree_with_no_loop_reports_none() {
        assert!(assembled(FIXTURE, FIXTURE_ROOT).cycles.is_empty());
    }

    #[test]
    fn an_edge_kind_bdi_does_not_know_nests_nothing() {
        // Only the two kinds beads defines have a settled direction against
        // completion. A third says nothing about what must finish first, and
        // guessing one would draw a nesting that means something else.
        let json = tracker(&[
            bead("r", "open", &[]),
            bead(
                "r.1",
                "open",
                &[dep("r", "parent-child"), dep("r.2", "discovered-by")],
            ),
            bead("r.2", "open", &[dep("r", "parent-child")]),
        ]);
        let a = assembled(&json, ROOT);

        assert_eq!(parent_of(&a, "r.2").as_deref(), Some("r"));
        assert_eq!(drawn(&a, "r.2"), 1);
    }

    #[test]
    fn depth_counts_the_parent_chain_rather_than_what_bd_reported() {
        // bd flattens `depth` under --max-depth, so these values are wrong on
        // purpose: an implementation that trusts them cannot pass.
        let json = r#"[
          {"id":"r","title":"root","status":"open","depth":7},
          {"id":"r.1","title":"child","status":"open",
           "dependencies":[{"depends_on_id":"r","type":"parent-child"}],"depth":7},
          {"id":"r.1.1","title":"grandchild","status":"open",
           "dependencies":[{"depends_on_id":"r.1","type":"parent-child"}],"depth":0}
        ]"#;
        let a = assembled(json, ROOT);

        assert_eq!(depth_of(&a, "r"), 0);
        assert_eq!(depth_of(&a, "r.1"), 1);
        assert_eq!(depth_of(&a, "r.1.1"), 2);
    }

    #[test]
    fn a_root_depending_on_nothing_is_not_reported_as_an_orphaned_dependency() {
        let json = r#"[
          {"id":"r","title":"root","status":"open"},
          {"id":"r.1","title":"child","status":"open",
           "dependencies":[{"depends_on_id":"r","type":"parent-child"}]}
        ]"#;
        let a = assembled(json, ROOT);

        assert_eq!(a.beads[0].id, "r");
        assert!(
            a.orphaned_dependencies.is_empty(),
            "the root is not an orphaned dependency"
        );
    }

    #[test]
    fn siblings_order_by_state_then_priority_then_id() {
        // Every tie-break is decisive here: `d` is in flight at the worst
        // priority, `c` and `a` share a state and differ only by priority,
        // `a` and `b` share both and differ only by id.
        let json = r#"[
          {"id":"t","title":"root","status":"open"},
          {"id":"t.a","title":"a","status":"open","priority":1,
           "dependencies":[{"depends_on_id":"t","type":"parent-child"}]},
          {"id":"t.b","title":"b","status":"open","priority":1,
           "dependencies":[{"depends_on_id":"t","type":"parent-child"}]},
          {"id":"t.c","title":"c","status":"open","priority":0,
           "dependencies":[{"depends_on_id":"t","type":"parent-child"}]},
          {"id":"t.d","title":"d","status":"in_progress","priority":9,
           "dependencies":[{"depends_on_id":"t","type":"parent-child"}]},
          {"id":"t.e","title":"e","status":"closed","priority":0,
           "dependencies":[{"depends_on_id":"t","type":"parent-child"}]},
          {"id":"t.f","title":"f","status":"blocked","priority":5,
           "dependencies":[{"depends_on_id":"t","type":"parent-child"}]}
        ]"#;
        let a = assembled(json, "t");

        assert_eq!(ids(&a), vec!["t", "t.d", "t.f", "t.c", "t.a", "t.b", "t.e"]);
    }

    #[test]
    fn siblings_with_the_same_state_and_priority_order_numerically_by_id() {
        // String order puts "t.10" and "t.100" before "t.2"; a hundred-step
        // epic wants them numeric.
        let json = tracker(&[
            bead("t", "open", &[]),
            bead("t.2", "open", &[dep("t", "parent-child")]),
            bead("t.10", "open", &[dep("t", "parent-child")]),
            bead("t.100", "open", &[dep("t", "parent-child")]),
        ]);
        let a = assembled(&json, "t");

        assert_eq!(ids(&a), vec!["t", "t.2", "t.10", "t.100"]);
    }

    #[test]
    fn a_bead_whose_parent_is_absent_is_reported_and_kept() {
        let json = r#"[
          {"id":"r","title":"root","status":"open"},
          {"id":"r.9","title":"orphan","status":"open",
           "dependencies":[{"depends_on_id":"r.404","type":"parent-child"}]}
        ]"#;

        // Nothing above it survives, so the tree it belongs to is its own.
        let its_own = assembled(json, "r.9");
        assert_eq!(
            ids(&its_own),
            vec!["r.9"],
            "the orphan is kept, not dropped"
        );
        assert_eq!(its_own.orphaned_dependencies, vec!["r.9".to_string()]);
        assert_eq!(depth_of(&its_own, "r.9"), 0);
        assert!(its_own.cycles.is_empty());

        // And `r` never named it, so `r` neither draws it nor reports it.
        let elsewhere = assembled(json, ROOT);
        assert_eq!(ids(&elsewhere), vec!["r"]);
        assert!(elsewhere.orphaned_dependencies.is_empty());
    }

    /// The answer is the whole tracker, so "hang it off the root" hangs it off
    /// every root there is. Measured against a real tracker on 2026-08-31: two
    /// closed beads with a deleted parent reached all 562 trees, and each drew
    /// a warning saying two beads were waiting on work outside that tree.
    #[test]
    fn an_orphan_does_not_join_a_tree_that_never_named_it() {
        let json = r#"[
          {"id":"one","title":"one","status":"open"},
          {"id":"two","title":"two","status":"open"},
          {"id":"lost","title":"its parent was deleted","status":"closed",
           "dependencies":[{"depends_on_id":"gone","type":"parent-child"}]}
        ]"#;

        assert_eq!(ids(&assembled(json, "one")), vec!["one"]);
        assert_eq!(ids(&assembled(json, "two")), vec!["two"]);
    }

    #[test]
    fn a_root_the_answer_does_not_hold_is_a_loud_failure() {
        let json = r#"[
          {"id":"one","title":"one","status":"open"},
          {"id":"two","title":"two","status":"open"}
        ]"#;
        let beads = parse_shared_beads(json).unwrap();
        let err = Nesting::of(&beads)
            .assemble("three")
            .expect_err("no bead three to draw from")
            .to_string();

        assert!(err.contains("three"), "names the root asked for: {err}");
        assert!(
            Nesting::of(&[]).assemble("one").is_err(),
            "an empty answer holds no root"
        );
    }

    #[test]
    fn a_bead_the_root_does_not_reach_belongs_to_another_tree_and_is_not_drawn() {
        // Two unrelated roots in one answer, which is the ordinary shape of a
        // whole tracker. Drawing `two` under `one` would put every other
        // effort's work inside this one.
        let json = r#"[
          {"id":"one","title":"one","status":"open"},
          {"id":"one.1","title":"child","status":"open",
           "dependencies":[{"depends_on_id":"one","type":"parent-child"}]},
          {"id":"two","title":"two","status":"open"},
          {"id":"two.1","title":"child","status":"open",
           "dependencies":[{"depends_on_id":"two","type":"parent-child"}]}
        ]"#;
        let a = assembled(json, "one");

        assert_eq!(ids(&a), vec!["one", "one.1"]);
    }

    #[test]
    fn nothing_is_unrolled_from_no_tree() {
        assert!(unroll(&[]).is_empty());
    }

    // ---- across projects -----------------------------------------------

    /// Each project's answer as a tracker writes it, read as one, with every
    /// configured project among them.
    fn across<'a>(answers: &'a [(&'a str, Vec<Arc<Bead>>)]) -> Across<'a> {
        across_without(answers, &[])
    }

    /// The same, with configured projects whose trackers gave no answer, each
    /// with the prefix its config states, where it states one.
    fn across_without<'a>(
        answers: &'a [(&'a str, Vec<Arc<Bead>>)],
        not_read: &[(&'a str, Option<&'a str>)],
    ) -> Across<'a> {
        Across::of(
            answers
                .iter()
                .map(|(project, beads)| (*project, Nesting::of(beads))),
            not_read.iter().copied(),
        )
    }

    /// The orphaned dependencies drawn beneath `id`.
    fn orphaned_beneath<'a>(a: &'a Assembled, id: &str) -> &'a [OrphanedDependency] {
        a.orphaned.get(&index_of(a, id)).map_or(&[], Vec::as_slice)
    }

    /// An orphaned dependency whose holders, where it has several, are open.
    fn orphaned(id: &str, why: Unreachable) -> OrphanedDependency {
        let may_block = matches!(
            why,
            Unreachable::NotRead { .. }
                | Unreachable::HeldByUnread { .. }
                | Unreachable::HeldBySeveral { .. }
        );
        OrphanedDependency {
            id: id.to_string(),
            why,
            may_block,
        }
    }

    fn projects(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// A tracker holds the beads carrying its prefix, so an id carrying one
    /// that a tracker answered with and holding no bead there is a bead
    /// that tracker does not hold.
    #[test]
    fn a_blocker_another_answer_should_hold_and_does_not_is_drawn_as_not_held_there() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("dun-404", "blocks")])],
            ),
            answer("dunwich", &[bead("dun-7", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(keyed(&a), vec![("arkham", "ark-1", 0)]);
        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "dun-404",
                Unreachable::NotHeld {
                    projects: projects(&["dunwich"])
                }
            )]
        );
        assert_eq!(a.orphaned_dependencies, vec!["ark-1".to_string()]);
    }

    /// The bead's own tracker is one of the answers like any other.
    #[test]
    fn a_blocker_its_own_tracker_does_not_hold_is_drawn_as_not_held_there() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("ark-9", "blocks")])],
        )];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "ark-9",
                Unreachable::NotHeld {
                    projects: projects(&["arkham"])
                }
            )]
        );
    }

    /// Several missing blockers are in id order, the way beads are.
    #[test]
    fn missing_blockers_are_in_id_order() {
        let answers = [answer(
            "arkham",
            &[bead(
                "ark-1",
                "open",
                &[dep("ark-10", "blocks"), dep("ark-9", "blocks")],
            )],
        )];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1")
                .iter()
                .map(|orphaned| orphaned.id.as_str())
                .collect::<Vec<_>>(),
            ["ark-9", "ark-10"]
        );
    }

    /// A prefix no answer carries belongs to a project bdi was not given,
    /// when every project it was given answered.
    #[test]
    fn a_blocker_whose_prefix_no_project_carries_is_drawn_as_unconfigured() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("inn-4", "blocks")])],
            ),
            answer("dunwich", &[bead("dun-7", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned("inn-4", Unreachable::Unconfigured)]
        );
    }

    /// A tracker that gave no answer carries a prefix nothing can learn, so
    /// a prefix no answer carries may be its.
    #[test]
    fn a_blocker_whose_prefix_no_answer_carries_names_the_projects_not_read() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("fer-2", "blocks")])],
        )];
        let a = across_without(&answers, &[("ferry", None)])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "fer-2",
                Unreachable::NotRead {
                    projects: projects(&["ferry"])
                }
            )]
        );
    }

    /// A project's config can say what its beads carry before its tracker
    /// has answered, so the one project stating the prefix is the one that
    /// holds the blocker.
    #[test]
    fn a_blocker_whose_prefix_an_unread_project_states_is_held_by_that_project() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("fer-2", "blocks")])],
        )];
        let a = across_without(&answers, &[("dunwich", None), ("ferry", Some("fer"))])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "fer-2",
                Unreachable::HeldByUnread {
                    project: "ferry".to_string()
                }
            )]
        );
    }

    /// bd trims the dashes off a prefix it is given, so a config stating one
    /// the way an id spells it means the same prefix.
    #[test]
    fn a_stated_prefix_ending_in_a_dash_is_the_prefix_without_it() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("fer-2", "blocks")])],
        )];
        let a = across_without(&answers, &[("ferry", Some("fer-"))])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "fer-2",
                Unreachable::HeldByUnread {
                    project: "ferry".to_string()
                }
            )]
        );
    }

    /// Prefixes are uncoordinated, so two configs may state the same one,
    /// and then nothing picks between the two.
    #[test]
    fn a_blocker_whose_prefix_two_unread_projects_state_names_both() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("fer-2", "blocks")])],
        )];
        let a = across_without(
            &answers,
            &[
                ("dunwich", None),
                ("ferry", Some("fer")),
                ("innsmouth", Some("fer")),
            ],
        )
        .assemble("arkham", "ark-1")
        .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "fer-2",
                Unreachable::NotRead {
                    projects: projects(&["ferry", "innsmouth"])
                }
            )]
        );
    }

    /// A project whose config states another prefix does not hold the
    /// blocker, so only the unread projects stating none may.
    #[test]
    fn an_unread_project_stating_another_prefix_is_not_named() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("inn-4", "blocks")])],
        )];
        let a = across_without(&answers, &[("dunwich", None), ("ferry", Some("fer"))])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "inn-4",
                Unreachable::NotRead {
                    projects: projects(&["dunwich"])
                }
            )]
        );
    }

    /// Where every unread project states a prefix and none is the blocker's,
    /// no configured project can hold it.
    #[test]
    fn a_blocker_whose_prefix_no_project_carries_or_states_is_unconfigured() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("inn-4", "blocks")])],
        )];
        let a = across_without(&answers, &[("ferry", Some("fer"))])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned("inn-4", Unreachable::Unconfigured)]
        );
    }

    /// A prefix an answer carries says whose the blocker is before any
    /// config does.
    #[test]
    fn a_prefix_an_answer_carries_outranks_one_an_unread_project_states() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("dun-9", "blocks")])],
            ),
            answer("dunwich", &[bead("dun-7", "open", &[])]),
        ];
        let a = across_without(&answers, &[("ferry", Some("dun"))])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "dun-9",
                Unreachable::NotHeld {
                    projects: projects(&["dunwich"])
                }
            )]
        );
    }

    #[test]
    fn a_blocker_two_other_projects_hold_is_drawn_as_held_by_both() {
        let answers = [
            answer("arkham", &[bead("ark-1", "open", &[dep("x-1", "blocks")])]),
            answer("dunwich", &[bead("x-1", "open", &[])]),
            answer("ferry", &[bead("x-1", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "x-1",
                Unreachable::HeldBySeveral {
                    projects: projects(&["dunwich", "ferry"])
                }
            )]
        );
    }

    /// A missing parent would have been drawn above the bead rather than
    /// beneath it, so it has no edge beneath the bead to be drawn at.
    #[test]
    fn a_parent_no_answer_holds_is_reported_but_not_drawn_beneath_the_bead() {
        let answers = [answer(
            "arkham",
            &[bead("ark-1", "open", &[dep("inn-4", "parent-child")])],
        )];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(orphaned_beneath(&a, "ark-1"), []);
        assert_eq!(a.orphaned_dependencies, vec!["ark-1".to_string()]);
    }

    /// Every copy of the bead waiting on it draws the report, beneath
    /// whichever bead it is drawn under.
    #[test]
    fn a_blocker_no_answer_holds_is_drawn_beneath_a_bead_deep_in_the_tree() {
        let answers = [answer(
            "arkham",
            &[
                bead("ark-1", "open", &[]),
                bead(
                    "ark-1.1",
                    "open",
                    &[dep("ark-1", "parent-child"), dep("inn-4", "blocks")],
                ),
            ],
        )];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(orphaned_beneath(&a, "ark-1"), []);
        assert_eq!(
            orphaned_beneath(&a, "ark-1.1"),
            [orphaned("inn-4", Unreachable::Unconfigured)]
        );
    }

    fn answer<'a>(project: &'a str, beads: &[String]) -> (&'a str, Vec<Arc<Bead>>) {
        (
            project,
            parse_shared_beads(&tracker(beads)).expect("the rows parse"),
        )
    }

    /// The tree as it is drawn from a root of arkham's, each row naming the
    /// project it is keyed on.
    fn keyed(a: &Assembled) -> Vec<(&str, &str, u16)> {
        unroll(&a.children)
            .into_iter()
            .map(|p| {
                (
                    a.external.get(&p.bead).map_or("arkham", String::as_str),
                    a.beads[p.bead].id.as_str(),
                    p.depth,
                )
            })
            .collect()
    }

    #[test]
    fn a_bead_waiting_on_another_projects_bead_holds_it_and_its_subtree() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("dun-7", "blocks")])],
            ),
            answer(
                "dunwich",
                &[
                    bead("dun-7", "open", &[]),
                    bead("dun-7.1", "open", &[dep("dun-7", "parent-child")]),
                ],
            ),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            keyed(&a),
            vec![
                ("arkham", "ark-1", 0),
                ("dunwich", "dun-7", 1),
                ("dunwich", "dun-7.1", 2),
            ]
        );
        assert_eq!(a.children[0][0].edge, Edge::Blocks);
        assert_eq!(a.orphaned_dependencies, Vec::<String>::new());
    }

    /// A bead keeps its own project's answer first: an id it holds is its
    /// own bead, whatever another tracker also holds under that id.
    #[test]
    fn an_id_a_beads_own_project_holds_is_its_own_projects_bead() {
        let answers = [
            answer(
                "arkham",
                &[
                    bead("ark-1", "open", &[dep("x-1", "blocks")]),
                    bead("x-1", "open", &[]),
                ],
            ),
            answer("dunwich", &[bead("x-1", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            keyed(&a),
            vec![("arkham", "ark-1", 0), ("arkham", "x-1", 1)]
        );
    }

    /// Prefixes are uncoordinated, so two other trackers can hold the id. A
    /// bead named that way is neither of theirs, and it stays work the
    /// answer does not hold.
    #[test]
    fn an_id_two_other_projects_hold_is_held_by_neither() {
        let answers = [
            answer("arkham", &[bead("ark-1", "open", &[dep("x-1", "blocks")])]),
            answer("dunwich", &[bead("x-1", "open", &[])]),
            answer("ferry", &[bead("x-1", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(keyed(&a), vec![("arkham", "ark-1", 0)]);
        assert_eq!(a.orphaned_dependencies, vec!["ark-1".to_string()]);
    }

    /// The walk goes on from the other project's bead as it would from any:
    /// a dependency it holds on a third project is followed there too.
    #[test]
    fn a_dependency_in_the_other_project_is_followed_into_a_third() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("dun-7", "blocks")])],
            ),
            answer(
                "dunwich",
                &[bead("dun-7", "open", &[dep("fer-2", "blocks")])],
            ),
            answer("ferry", &[bead("fer-2", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            keyed(&a),
            vec![
                ("arkham", "ark-1", 0),
                ("dunwich", "dun-7", 1),
                ("ferry", "fer-2", 2),
            ]
        );
    }

    /// Two projects waiting on each other are a loop like any other, and it
    /// is cut where the walk comes back round.
    #[test]
    fn a_loop_across_projects_is_cut_where_it_comes_back_round() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("dun-7", "blocks")])],
            ),
            answer(
                "dunwich",
                &[bead("dun-7", "open", &[dep("ark-1", "blocks")])],
            ),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            keyed(&a),
            vec![("arkham", "ark-1", 0), ("dunwich", "dun-7", 1)]
        );
        assert_eq!(a.cycles, vec!["ark-1".to_string()]);
    }

    /// Only a bead's blockers cross. A parent in another project would put
    /// this project's bead inside that project's trees, which is not the
    /// bead waiting on it holding it.
    #[test]
    fn a_parent_in_another_project_is_not_held() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("dun-7", "parent-child")])],
            ),
            answer("dunwich", &[bead("dun-7", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(keyed(&a), vec![("arkham", "ark-1", 0)]);
        assert_eq!(a.orphaned_dependencies, vec!["ark-1".to_string()]);
    }

    /// An edge written `<project>:<id>` means that project's bead, even where
    /// the waiting bead's own project, or a third, holds the same bare id.
    #[test]
    fn a_blocker_written_with_its_project_is_that_projects_bead_whatever_else_holds_the_id() {
        let answers = [
            answer(
                "arkham",
                &[
                    bead("ark-1", "open", &[dep("innsmouth:sh-1", "blocks")]),
                    bead("sh-1", "closed", &[]),
                ],
            ),
            answer("dunwich", &[bead("sh-1", "closed", &[])]),
            answer("innsmouth", &[bead("sh-1", "in_progress", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            keyed(&a),
            vec![("arkham", "ark-1", 0), ("innsmouth", "sh-1", 1)]
        );
        assert!(a.orphaned_dependencies.is_empty());
    }

    /// A parent-child edge written to another project's bead is not the link
    /// that hangs the waiting bead beneath a local bead of the same id.
    #[test]
    fn a_parent_in_another_project_does_not_make_a_local_blocker_a_parent() {
        let answers = [
            answer(
                "arkham",
                &[
                    bead("ark-1", "open", &[dep("sh-1", "blocks")]),
                    bead("sh-1", "open", &[dep("innsmouth:ark-1", "parent-child")]),
                ],
            ),
            answer("innsmouth", &[bead("ark-1", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(a.children[0][0].edge, Edge::Blocks);
    }

    /// A project that gave no answer holds nothing to draw, and no bead of
    /// that id elsewhere stands in for it.
    #[test]
    fn a_blocker_written_with_a_project_that_gave_no_answer_is_held_by_that_unread_project() {
        let answers = [answer(
            "arkham",
            &[
                bead("ark-1", "open", &[dep("pier:sh-1", "blocks")]),
                bead("sh-1", "closed", &[]),
            ],
        )];
        let a = across_without(&answers, &[("pier", None)])
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(keyed(&a), vec![("arkham", "ark-1", 0)]);
        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "sh-1",
                Unreachable::HeldByUnread {
                    project: "pier".to_string()
                }
            )]
        );
    }

    /// A project the config does not name is not asked, whoever else holds
    /// the id.
    #[test]
    fn a_blocker_written_with_a_project_nobody_configured_is_unconfigured() {
        let answers = [
            answer(
                "arkham",
                &[bead("ark-1", "open", &[dep("pier:sh-1", "blocks")])],
            ),
            answer("dunwich", &[bead("sh-1", "open", &[])]),
            answer("innsmouth", &[bead("sh-1", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned("sh-1", Unreachable::Unconfigured)]
        );
    }

    /// The same edge, where the project it names does not hold the id, is
    /// not rescued by another project that does.
    #[test]
    fn a_blocker_written_with_its_project_is_not_found_in_another() {
        let answers = [
            answer(
                "arkham",
                &[
                    bead("ark-1", "open", &[dep("innsmouth:sh-1", "blocks")]),
                    bead("sh-1", "closed", &[]),
                ],
            ),
            answer("dunwich", &[bead("sh-1", "open", &[])]),
            answer("innsmouth", &[bead("in-7", "open", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(keyed(&a), vec![("arkham", "ark-1", 0)]);
        assert_eq!(a.orphaned_dependencies, vec!["ark-1".to_string()]);
        assert_eq!(
            orphaned_beneath(&a, "ark-1"),
            [orphaned(
                "sh-1",
                Unreachable::NotHeld {
                    projects: projects(&["innsmouth"])
                }
            )],
            "other projects holding the id do not make it held, or blocking"
        );
    }

    /// Siblings from two projects take one order, as siblings from one do.
    #[test]
    fn another_projects_blocker_takes_its_place_among_the_siblings() {
        let answers = [
            answer(
                "arkham",
                &[
                    bead("ark-1", "open", &[dep("dun-7", "blocks")]),
                    bead("ark-1.1", "closed", &[dep("ark-1", "parent-child")]),
                ],
            ),
            answer("dunwich", &[bead("dun-7", "in_progress", &[])]),
        ];
        let a = across(&answers)
            .assemble("arkham", "ark-1")
            .expect("the rows assemble");

        assert_eq!(
            keyed(&a),
            vec![
                ("arkham", "ark-1", 0),
                ("dunwich", "dun-7", 1),
                ("arkham", "ark-1.1", 1),
            ]
        );
    }

    /// Small random trackers, each with beads nested under the root and
    /// blocking one another any way round, answered as a walk over every way
    /// down answers them.
    #[test]
    fn loops_in_random_small_trackers_are_cut_where_a_walk_over_every_way_down_cuts_them() {
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        for _ in 0..2000 {
            let size = 2 + next(7) as usize;
            let mut beads = vec![bead("r", "open", &[])];
            for at in 0..size {
                let mut deps = Vec::new();
                if next(3) != 0 {
                    deps.push(dep("r", "parent-child"));
                } else if at > 0 {
                    deps.push(dep(&format!("b{}", next(at as u64)), "parent-child"));
                }
                for _ in 0..next(4) {
                    deps.push(dep(&format!("b{}", next(size as u64)), "blocks"));
                }
                beads.push(bead(&format!("b{at}"), "open", &deps));
            }
            let json = tracker(&beads);
            let a = assembled(&json, ROOT);
            let reference: Vec<&str> = every_way_down(&a.children)
                .into_iter()
                .map(|bead| a.beads[bead].id.as_str())
                .collect();
            assert_eq!(a.cycles, reference, "{json}");
        }
    }

    /// The processor time this thread has used, which stands still while
    /// other work on the machine keeps the thread waiting.
    fn processor_time() -> std::time::Duration {
        let mut used = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `clock_gettime` writes only the struct it is handed.
        let answered = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut used) };
        assert_eq!(answered, 0);
        std::time::Duration::new(used.tv_sec as u64, used.tv_nsec as u32)
    }

    /// Every bead of a long chain of nesting is blocked by the root of the
    /// chain, so every one of them can reach every other. Assembling it must
    /// cost what the chain's length does, not its square, so it is held to a
    /// multiple of what reading the chain's rows costs.
    #[test]
    fn a_long_nesting_whose_every_bead_is_blocked_by_its_root_is_assembled_in_bounded_time() {
        const DEPTH: usize = 6000;
        let mut beads = vec![bead("r", "open", &[])];
        for at in 0..DEPTH {
            let parent = if at == 0 {
                "r".to_string()
            } else {
                format!("n{}", at - 1)
            };
            beads.push(bead(
                &format!("n{at}"),
                "open",
                &[dep(&parent, "parent-child"), dep("r", "blocks")],
            ));
        }
        let json = tracker(&beads);

        let started = processor_time();
        let beads = parse_shared_beads(&json).expect("the rows parse");
        let reading = processor_time() - started;
        let started = processor_time();
        let a = Nesting::of(&beads)
            .assemble(ROOT)
            .expect("the rows assemble");
        let took = processor_time() - started;

        assert_eq!(a.cycles, vec!["r".to_string()]);
        assert_eq!(a.beads.len(), DEPTH + 1);
        assert!(
            took < reading * 10,
            "took {took:?}, and reading {reading:?}"
        );
    }
}
