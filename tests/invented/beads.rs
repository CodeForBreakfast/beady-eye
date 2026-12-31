//! The trackers: beads in the shape `bd list --json` prints them, and the
//! answers `bd` gives about them.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::Serialize;

use super::chance::Chance;
use super::{the_clock, Past};

const PEOPLE: [&str; 4] = ["Mira Vance", "Tobias Reed", "Ines Calloway", "Oren Pike"];

const VERBS: [&str; 12] = [
    "Re-point", "Relight", "Survey", "Re-fit", "Chart", "Measure", "Retire", "Splice", "Dredge",
    "Label", "Settle", "Record",
];
const ADJECTIVES: [&str; 12] = [
    "northern", "spare", "second", "drifting", "tidal", "borrowed", "sunken", "brass", "outer",
    "unlit", "quiet", "early",
];
const NOUNS: [&str; 20] = [
    "lantern",
    "harbour",
    "ledger",
    "beacon",
    "hull",
    "ferry",
    "chart",
    "bell",
    "mooring",
    "quarry",
    "causeway",
    "signal",
    "tide table",
    "crane",
    "lock",
    "keel",
    "anchor",
    "pier",
    "sounding",
    "winch",
];
const JOINS: [&str; 6] = [
    "before",
    "beside",
    "without moving",
    "so it matches",
    "under",
    "for",
];
const LABELS: [&str; 5] = ["rigging", "survey", "night-shift", "human", "salvage"];

/// The most rows a bead may unroll to and still be waited on from another
/// tree. Without a limit the ways down multiply with every tree added, and
/// only [`Tracker::holds_a_woven_tree`] means them to.
const WAITED_ON_AT_MOST: u64 = 40;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    InProgress,
    Blocked,
    Deferred,
    Closed,
}

#[derive(Clone, Serialize)]
struct Dependency {
    issue_id: String,
    depends_on_id: String,
    #[serde(rename = "type")]
    edge: &'static str,
    created_at: String,
    created_by: &'static str,
    metadata: &'static str,
}

/// A row of `bd list --json`, with its fields in the order bd writes them.
#[derive(Clone, Serialize)]
pub struct Bead {
    pub id: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    pub status: Status,
    priority: u8,
    issue_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignee: Option<&'static str>,
    owner: &'static str,
    pub created_at: String,
    created_by: &'static str,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    closed_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    defer_until: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    labels: Vec<&'static str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    dependencies: Vec<Dependency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ephemeral: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    await_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    await_id: Option<String>,
    dependency_count: usize,
    dependent_count: usize,
    comment_count: usize,
    #[serde(skip)]
    comments: Vec<Comment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent: Option<String>,
}

/// A row of `bd comments <id> --json`.
#[derive(Clone, Serialize)]
struct Comment {
    id: String,
    issue_id: String,
    author: &'static str,
    text: String,
    created_at: String,
}

/// A row of `bd blocked --json`: the bead, and the open beads it waits on.
#[derive(Serialize)]
struct Blocked<'b> {
    #[serde(flatten)]
    bead: &'b Bead,
    blocked_by_count: usize,
    blocked_by: &'b [String],
}

impl Bead {
    pub fn is_finished(&self) -> bool {
        self.status == Status::Closed
    }

    /// Whether an agent could be sat on this bead, rather than on the beads
    /// beneath it or on nothing at all.
    pub fn is_work(&self) -> bool {
        !matches!(self.issue_type, "epic" | "gate")
    }

    fn waits_on(&self) -> impl Iterator<Item = &str> {
        self.dependencies
            .iter()
            .filter(|on| on.edge == "blocks")
            .map(|on| on.depends_on_id.as_str())
    }

    fn depends(&mut self, on: &str, edge: &'static str) {
        self.dependencies.push(Dependency {
            issue_id: self.id.clone(),
            depends_on_id: on.to_string(),
            edge,
            created_at: self.created_at.clone(),
            created_by: self.created_by,
            metadata: "{}",
        });
    }

    fn sits_under(&mut self, parent: &str) {
        self.depends(parent, "parent-child");
        self.parent = Some(parent.to_string());
    }

    fn without_its_text(&self) -> Bead {
        Bead {
            description: None,
            notes: None,
            ..self.clone()
        }
    }
}

pub fn written(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

pub struct Tracker {
    pub project: &'static str,
    prefix: &'static str,
    chance: Chance,
    pub beads: Vec<Bead>,
    wisps: Vec<Bead>,
    ids: HashSet<String>,
}

impl Tracker {
    /// A tracker of `count` beads, planted a tree at a time from the oldest.
    pub fn grown(project: &'static str, prefix: &'static str, count: usize, past: Past) -> Self {
        let mut tracker = Self {
            project,
            prefix,
            chance: Chance::seeded(project),
            beads: Vec::new(),
            wisps: Vec::new(),
            ids: HashSet::new(),
        };
        let mut unrolled: Vec<u64> = Vec::new();
        while tracker.beads.len() < count {
            let left = count - tracker.beads.len();
            let grown = tracker.beads.len() * 100 / count;
            let wanted = match tracker.chance.below(100) {
                0..45 => 1,
                45..80 => tracker.chance.between(2, 6),
                80..97 => tracker.chance.between(7, 25),
                _ => tracker.chance.between(40, 90),
            };
            // However small the tracker, it is several trees.
            let wanted = wanted.min(left).min(count / 4);
            tracker.plants_a_tree(wanted, grown, past, &mut unrolled);
        }
        tracker
    }

    /// One tree of `wanted` beads, `grown` percent of the way through the
    /// tracker's life.
    ///
    /// Nothing planted here leads back to itself. Inside a tree a bead waits
    /// only on the sibling before it, and across trees only on an older one.
    fn plants_a_tree(&mut self, wanted: usize, grown: usize, past: Past, unrolled: &mut Vec<u64>) {
        let settled = grown < past.settled;
        let root = self.beads.len();
        let planted = the_clock() - TimeDelta::days(past.days * (100 - grown as i64) / 100);
        let mut parents = vec![root];
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();

        for at in root..root + wanted {
            let parent = (at > root).then(|| *self.chance.one_of(&parents));
            let id = match parent {
                None => self.a_fresh_id(),
                Some(parent) => {
                    let elder = children.get(&parent).map_or(0, Vec::len);
                    format!("{}.{}", self.beads[parent].id, elder + 1)
                }
            };
            let holds_others = at == root && wanted > 1 || at > root && self.chance.percent(8);
            let mut bead = self.a_bead(id, planted, settled);
            if holds_others {
                bead.issue_type = "epic";
                if at > root {
                    parents.push(at);
                }
            } else if at > root && self.chance.percent(10) {
                self.becomes_a_gate(&mut bead);
            }
            if let Some(parent) = parent {
                bead.sits_under(&self.beads[parent].id.clone());
                let siblings = children.entry(parent).or_default();
                if let Some(elder) = siblings.last() {
                    if self.chance.percent(45) {
                        bead.depends(&self.beads[*elder].id, "blocks");
                    }
                }
                siblings.push(at);
            }
            if root > 0 && self.chance.percent(30) {
                let older = self.chance.between(root.saturating_sub(400), root - 1);
                if unrolled[older] <= WAITED_ON_AT_MOST {
                    bead.depends(&self.beads[older].id, "blocks");
                }
            }
            self.beads.push(bead);
        }

        self.opens_whatever_holds_unfinished_work(root);
        self.counts_the_ways_down(root, &children, unrolled);
    }

    fn opens_whatever_holds_unfinished_work(&mut self, root: usize) {
        for at in (root..self.beads.len()).rev() {
            if self.beads[at].is_finished() {
                continue;
            }
            let Some(parent) = self.beads[at].parent.clone() else {
                continue;
            };
            let parent = self.at(&parent);
            if self.beads[parent].is_finished() {
                let bead = &mut self.beads[parent];
                bead.status = Status::Open;
                bead.closed_at = None;
                bead.close_reason = None;
            }
        }
    }

    /// The rows each bead from `root` on unrolls to, its own included.
    fn counts_the_ways_down(
        &self,
        root: usize,
        children: &HashMap<usize, Vec<usize>>,
        unrolled: &mut Vec<u64>,
    ) {
        fn count(
            tracker: &Tracker,
            at: usize,
            places: &HashMap<&str, usize>,
            children: &HashMap<usize, Vec<usize>>,
            unrolled: &mut [u64],
        ) -> u64 {
            if unrolled[at] > 0 {
                return unrolled[at];
            }
            let blockers = tracker.beads[at].waits_on().map(|id| places[id]);
            let beneath = children.get(&at).into_iter().flatten().copied();
            let rows = 1 + blockers
                .chain(beneath)
                .collect::<Vec<_>>()
                .into_iter()
                .map(|beneath| count(tracker, beneath, places, children, unrolled))
                .sum::<u64>();
            unrolled[at] = rows;
            rows
        }

        unrolled.resize(self.beads.len(), 0);
        let reach = root.saturating_sub(400);
        let places: HashMap<&str, usize> = self.beads[reach..]
            .iter()
            .enumerate()
            .map(|(past, bead)| (bead.id.as_str(), reach + past))
            .collect();
        for at in root..self.beads.len() {
            count(self, at, &places, children, unrolled);
        }
    }

    fn at(&self, id: &str) -> usize {
        self.beads
            .iter()
            .rposition(|bead| bead.id == id)
            .expect("the bead is in this tracker")
    }

    fn a_fresh_id(&mut self) -> String {
        const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        loop {
            let drawn: String = (0..4)
                .map(|_| char::from(*self.chance.one_of(DIGITS)))
                .collect();
            let id = format!("{}-{drawn}", self.prefix);
            if self.ids.insert(id.clone()) {
                return id;
            }
        }
    }

    fn a_title(&mut self) -> String {
        let chance = &mut self.chance;
        let mut title = format!(
            "{} the {} {}",
            chance.one_of(&VERBS),
            chance.one_of(&ADJECTIVES),
            chance.one_of(&NOUNS)
        );
        if chance.percent(70) {
            title.push_str(&format!(
                " {} the {} {}",
                chance.one_of(&JOINS),
                chance.one_of(&ADJECTIVES),
                chance.one_of(&NOUNS)
            ));
        }
        title
    }

    /// About `length` characters of sentences, in paragraphs.
    fn prose(&mut self, length: usize) -> String {
        let mut text = String::with_capacity(length + 100);
        while text.len() < length {
            if !text.is_empty() {
                text.push_str(if self.chance.percent(20) { "\n\n" } else { " " });
            }
            text.push_str(&self.a_title());
            text.push('.');
        }
        text
    }

    fn a_description(&mut self) -> String {
        let length = match self.chance.below(100) {
            0..50 => self.chance.between(200, 900),
            50..85 => self.chance.between(900, 2200),
            85..98 => self.chance.between(2200, 5000),
            _ => self.chance.between(5000, 12000),
        };
        self.prose(length)
    }

    fn a_bead(&mut self, id: String, planted: DateTime<Utc>, settled: bool) -> Bead {
        let status = match (settled, self.chance.below(100)) {
            (true, 0..99) => Status::Closed,
            (true, _) => Status::Open,
            (false, 0..45) => Status::Closed,
            (false, 45..90) => Status::Open,
            (false, 90..94) => Status::InProgress,
            (false, 94..97) => Status::Blocked,
            (false, _) => Status::Deferred,
        };
        let created = planted + TimeDelta::minutes(self.chance.below(48 * 60) as i64);
        let latest = the_clock() - TimeDelta::hours(1);
        let created = created.min(latest - TimeDelta::days(1));
        let updated =
            (created + TimeDelta::minutes(self.chance.between(5, 5 * 24 * 60) as i64)).min(latest);
        let mut bead = Bead {
            id,
            title: self.a_title(),
            description: Some(self.a_description()),
            notes: None,
            status,
            priority: *self.chance.one_of(&[0, 1, 1, 2, 2, 2, 2, 3, 3, 4]),
            issue_type: self
                .chance
                .one_of(&["task", "task", "task", "bug", "bug", "feature", "chore"]),
            assignee: None,
            owner: "seat@example.invalid",
            created_at: written(created),
            created_by: self.chance.one_of(&PEOPLE),
            updated_at: written(updated),
            started_at: None,
            closed_at: None,
            close_reason: None,
            defer_until: None,
            labels: Vec::new(),
            metadata: BTreeMap::new(),
            dependencies: Vec::new(),
            ephemeral: None,
            await_type: None,
            await_id: None,
            dependency_count: 0,
            dependent_count: 0,
            comment_count: 0,
            comments: Vec::new(),
            parent: None,
        };
        if self.chance.percent(27) {
            let length = self.chance.between(100, 2000);
            bead.notes = Some(self.prose(length));
        }
        if self.chance.percent(20) {
            bead.labels.push(self.chance.one_of(&LABELS));
        }
        if self.chance.percent(12) {
            bead.metadata.insert(
                "pull_request",
                format!("example/{}#{}", self.project, self.chance.between(1, 900)),
            );
        }
        if self.chance.percent(20) {
            bead.comment_count = self.chance.between(1, 6);
            bead.comments = self.comments_on(&bead, created, updated);
        }
        match status {
            Status::Closed => {
                bead.closed_at = Some(written(updated));
                let length = self.chance.between(30, 500);
                bead.close_reason = Some(self.prose(length));
            }
            Status::InProgress => self.is_claimed(&mut bead, updated),
            Status::Deferred => {
                let days = self.chance.between(1, 60) as i64;
                bead.defer_until = Some(written(the_clock() + TimeDelta::days(days)));
            }
            Status::Open | Status::Blocked => {}
        }
        bead
    }

    /// As many comments as `bead` counts, spread evenly between `created` and
    /// `updated`. They are drawn from the bead's own seed, so that what they
    /// say moves nothing else in the tracker.
    fn comments_on(
        &mut self,
        bead: &Bead,
        created: DateTime<Utc>,
        updated: DateTime<Utc>,
    ) -> Vec<Comment> {
        let trackers = std::mem::replace(&mut self.chance, Chance::seeded(&bead.id));
        let count = bead.comment_count as i32;
        let comments = (1..=count)
            .map(|nth| {
                let length = self.chance.between(40, 800);
                Comment {
                    id: self.chance.session(),
                    issue_id: bead.id.clone(),
                    author: self.chance.one_of(&PEOPLE),
                    text: self.prose(length),
                    created_at: written(created + (updated - created) * nth / (count + 1)),
                }
            })
            .collect();
        self.chance = trackers;
        comments
    }

    fn is_claimed(&mut self, bead: &mut Bead, at: DateTime<Utc>) {
        bead.assignee = Some(self.chance.one_of(&PEOPLE));
        bead.started_at = Some(written(at));
    }

    fn becomes_a_gate(&mut self, bead: &mut Bead) {
        let number = self.chance.between(1, 900).to_string();
        bead.issue_type = "gate";
        bead.title = format!("Gate: gh:pr {number}");
        bead.await_type = Some("gh:pr");
        bead.await_id = Some(number);
        bead.metadata = BTreeMap::from([("repo", format!("example/{}", self.project))]);
        if !bead.is_finished() {
            bead.status = Status::Open;
            bead.assignee = None;
            bead.started_at = None;
            bead.defer_until = None;
        }
    }

    /// A bead of `planned` work, open and a week old.
    fn an_open_bead(&mut self, id: String, title: &str) -> Bead {
        let mut bead = self.a_bead(id, the_clock() - TimeDelta::days(7), true);
        bead.title = title.to_string();
        bead.status = Status::Open;
        bead.issue_type = "task";
        bead.priority = 1;
        bead.closed_at = None;
        bead.close_reason = None;
        bead
    }

    /// One tree holding each thing a tracker holds now and then, and a wisp
    /// in no tree at all.
    pub fn holds_what_is_out_of_the_ordinary(&mut self) {
        let id = self.a_fresh_id();
        let root = self.an_open_bead(id.clone(), "Reopen the old crossing");
        let beneath = [
            "Wait on the bead that holds this one",
            "Wait on a bead nobody has",
            "Wait on a bead in a tracker nobody reads",
            "Claimed a long time ago",
            "Claimed from a pane that has gone",
            "Claimed twice from one pane, the first",
            "Claimed twice from one pane, the second",
            "船着き場の灯り 🏮 is lit at dusk — naïve façades included",
            "Relight the northern lantern and the second lantern and the tidal lantern and \
             the unlit lantern, in that order, without waking the keeper of the outer pier \
             or anybody asleep beside the quarry",
            "Put off until the autumn",
        ];
        let mut tree = vec![Bead {
            issue_type: "epic",
            ..root
        }];
        for (elder, title) in beneath.into_iter().enumerate() {
            let mut bead = self.an_open_bead(format!("{id}.{}", elder + 1), title);
            bead.sits_under(&id);
            tree.push(bead);
        }

        let gone = format!("{}-gone", self.prefix);
        tree[1].depends(&id, "blocks");
        tree[2].depends(&gone, "blocks");
        tree[3].depends("sar-x1y2", "blocks");
        let months_ago = the_clock() - TimeDelta::days(90);
        let yesterday = the_clock() - TimeDelta::days(1);
        for (at, since) in [
            (4, months_ago),
            (5, yesterday),
            (6, yesterday),
            (7, yesterday),
        ] {
            let bead = &mut tree[at];
            bead.status = Status::InProgress;
            bead.updated_at = written(since);
            self.is_claimed(bead, since);
        }
        tree[4].created_at = written(months_ago);
        tree[5]
            .metadata
            .insert("agent_pane", "wGone:p1".to_string());
        for at in [6, 7] {
            tree[at]
                .metadata
                .insert("agent_pane", super::seats::CLAIMED_TWICE.to_string());
        }
        tree[8].metadata.insert("stage", "review".to_string());
        tree[10].status = Status::Deferred;
        tree[10].defer_until = Some(written(the_clock() + TimeDelta::days(100)));
        self.beads.extend(tree);

        let mut wisp = self.an_open_bead(format!("{}-wisp-7kq", self.prefix), "Watch the tide");
        wisp.ephemeral = Some(true);
        self.wisps.push(wisp);
    }

    /// A tree `deep` rows of `across` beads deep, standing on one bead. Each
    /// bead waits on every bead in the row beneath it.
    pub fn holds_a_woven_tree(&mut self, across: usize, deep: usize) {
        let root = self.a_fresh_id();
        let foot = format!("{root}.foot");
        let mut top = self.an_open_bead(root.clone(), "Raise the whole net at once");
        top.issue_type = "epic";
        let knot = |row: usize, place: usize| format!("{root}.{row}-{place}");
        for place in 0..across {
            top.depends(&knot(0, place), "blocks");
        }
        self.beads.push(top);
        for row in 0..deep {
            for place in 0..across {
                let title = self.a_title();
                let mut bead = self.an_open_bead(knot(row, place), &title);
                if row + 1 == deep {
                    bead.depends(&foot, "blocks");
                } else {
                    for beneath in 0..across {
                        bead.depends(&knot(row + 1, beneath), "blocks");
                    }
                }
                self.beads.push(bead);
            }
        }
        let foot = self.an_open_bead(foot, "Weigh the anchor");
        self.beads.push(foot);
        self.ids.insert(root);
    }

    /// The calls bdi makes to read a tracker, each with what bd says to it.
    pub fn answers(&self) -> Vec<(String, Vec<u8>)> {
        let mut beads = self.beads.clone();
        let mut dependents: HashMap<String, usize> = HashMap::new();
        for bead in &beads {
            for on in bead.waits_on() {
                *dependents.entry(on.to_string()).or_default() += 1;
            }
        }
        for bead in &mut beads {
            bead.dependency_count = bead.waits_on().count();
            bead.dependent_count = dependents.get(&bead.id).copied().unwrap_or_default();
        }
        // bd lists by priority, and the newest first within one.
        beads.sort_by(|a, b| {
            (a.priority, &b.created_at, &a.id).cmp(&(b.priority, &a.created_at, &b.id))
        });

        let held_back = held_back(&beads);
        let blocked: Vec<Blocked> = beads
            .iter()
            .filter_map(|bead| {
                let blocked_by = held_back.get(bead.id.as_str())?;
                Some(Blocked {
                    bead,
                    blocked_by_count: blocked_by.len(),
                    blocked_by,
                })
            })
            .collect();
        let mut ready: Vec<Bead> = beads
            .iter()
            .filter(|bead| bead.status == Status::Open && !held_back.contains_key(bead.id.as_str()))
            .map(Bead::without_its_text)
            .collect();
        // bd offers the oldest first within a priority.
        ready.sort_by(|a, b| {
            (a.priority, &a.created_at, &a.id).cmp(&(b.priority, &b.created_at, &b.id))
        });
        let (gates, work): (Vec<Bead>, Vec<Bead>) = ready
            .into_iter()
            .partition(|bead| bead.issue_type == "gate");

        let unfinished: Vec<&Bead> = beads.iter().filter(|bead| !bead.is_finished()).collect();
        let briefly: Vec<Bead> = beads.iter().map(Bead::without_its_text).collect();

        let mut answers = vec![
            (
                "list --all --include-gates --limit 0 --json".to_string(),
                printed(&beads),
            ),
            (
                "list --include-gates --limit 0 --json".to_string(),
                printed(&unfinished),
            ),
            (
                "list --all --include-gates --brief --limit 0 --json".to_string(),
                printed(&briefly),
            ),
            (
                "query ephemeral=true --all --limit 0 --json".to_string(),
                printed(&self.wisps),
            ),
            ("ready --brief --limit 0 --json".to_string(), printed(&work)),
            (
                "ready --type gate --brief --limit 0 --json".to_string(),
                printed(&gates),
            ),
            ("blocked --json".to_string(), printed(&blocked)),
        ];
        for bead in beads.iter().filter(|bead| !bead.comments.is_empty()) {
            answers.push((
                format!("comments {} --json", bead.id),
                printed(&bead.comments),
            ));
        }
        answers
    }
}

fn printed(rows: &impl Serialize) -> Vec<u8> {
    let mut printed = serde_json::to_vec_pretty(rows).expect("the rows serialise");
    printed.push(b'\n');
    printed
}

/// Every unfinished bead bd holds back, with what it says holds it: the open
/// beads it waits on, or its parent where only the parent waits. bd reads no
/// bead of another tracker, so a wait on one holds nothing back here.
fn held_back(beads: &[Bead]) -> HashMap<&str, Vec<String>> {
    let held: HashMap<&str, &Bead> = beads.iter().map(|bead| (bead.id.as_str(), bead)).collect();
    let unfinished = |id: &str| held.get(id).is_some_and(|bead| !bead.is_finished());
    let waits = |bead: &Bead| -> Vec<String> {
        bead.waits_on()
            .filter(|on| unfinished(on))
            .map(str::to_string)
            .collect()
    };
    let mut held_back = HashMap::new();
    for bead in beads.iter().filter(|bead| !bead.is_finished()) {
        let own = waits(bead);
        if !own.is_empty() {
            held_back.insert(bead.id.as_str(), own);
            continue;
        }
        let mut above = bead.parent.as_deref();
        while let Some(parent) = above.and_then(|id| held.get(id)) {
            if !parent.is_finished() && !waits(parent).is_empty() {
                let nearest = bead.parent.clone().expect("the bead has a parent");
                held_back.insert(bead.id.as_str(), vec![nearest]);
                break;
            }
            above = parent.parent.as_deref();
        }
    }
    held_back
}

/// Some open work in each project waits on open work in the next one along.
pub fn wait_across_projects(trackers: &mut [Tracker]) {
    for at in 1..trackers.len() {
        let (nearer, further) = trackers.split_at_mut(at);
        let waiting = nearer
            .last_mut()
            .expect("there is a tracker before this one");
        let on: Vec<&str> = leaves_still_open(&further[0])
            .map(|bead| bead.id.as_str())
            .collect();
        let here: Vec<String> = leaves_still_open(waiting)
            .map(|bead| bead.id.clone())
            .collect();
        for _ in 0..4 {
            let bead = waiting.chance.one_of(&here).clone();
            let blocker = *waiting.chance.one_of(&on);
            let bead = waiting.at(&bead);
            waiting.beads[bead].depends(blocker, "blocks");
        }
    }
}

/// Date each dependency from when the later of its two beads was created. A
/// bead can be planted before one that it comes to wait on.
pub fn date_the_dependencies(trackers: &mut [Tracker]) {
    let created: HashMap<String, String> = trackers
        .iter()
        .flat_map(|tracker| &tracker.beads)
        .map(|bead| (bead.id.clone(), bead.created_at.clone()))
        .collect();
    let dependencies = trackers
        .iter_mut()
        .flat_map(|tracker| &mut tracker.beads)
        .flat_map(|bead| &mut bead.dependencies);
    for dependency in dependencies {
        // Written alike, so the later instant is the greater text.
        dependency.created_at = [&dependency.issue_id, &dependency.depends_on_id]
            .into_iter()
            .filter_map(|end| created.get(end))
            .max()
            .expect("the bead that waits is in a tracker")
            .clone();
    }
}

fn leaves_still_open(tracker: &Tracker) -> impl Iterator<Item = &Bead> {
    tracker
        .beads
        .iter()
        .filter(|bead| bead.status == Status::Open && bead.issue_type == "task")
}
