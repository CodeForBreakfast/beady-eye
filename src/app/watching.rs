//! What a consumer watches on the watcher's socket, and the lines that tell
//! it what it watches.
//!
//! Every line sent about a watch is one JSON object whose `line` says which
//! kind it is. `docs/design.md`'s *Watching* is the protocol.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;
use serde_json::value::RawValue;

use crate::collect::watched::PROTOCOL;
use crate::config::Reach;
use crate::model::snapshot::{TrackerFailure, TrackerState};
use crate::model::types::Printed;

use super::watcher::{BeadReadiness, Beads, Held, Moved};

/// What one line asks of the watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    Watch(Watch),
    /// `unwatch <project> <id>`: take back the line on this connection that
    /// named the bead, with every agent session it named.
    Unwatch {
        project: String,
        id: String,
    },
}

/// What one line asks the watcher to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watch {
    /// `watch`: every project the watcher reads.
    Everything,
    /// `watch <project>`, or `watch-all <project>`, which starts from the
    /// closed beads too. `watch-all <project> brief` sends each finished
    /// bead without the free text bd's `--brief` leaves out.
    Project {
        project: String,
        closed_too: bool,
        brief: bool,
    },
    /// `watch <project> <id>`, or `watch <project> <id> <agent_session>`, which
    /// says that agent session is watching the bead.
    Bead {
        project: String,
        id: String,
        agent_session: Option<String>,
    },
}

/// Why a watch line was not served.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    /// A project the watcher does not read.
    UnknownProject,
    /// A `watch` or `watch-all` in none of the six forms, or an `unwatch`
    /// naming anything but one bead.
    Malformed,
}

const WATCH: &str = "watch";
const WATCH_ALL: &str = "watch-all";
const UNWATCH: &str = "unwatch";
const BRIEF: &str = "brief";

/// What `line` asks, where it is a watch or unwatch line at all. Any other
/// line is a producer's.
pub fn asked(line: &str) -> Option<Result<Asked, Refusal>> {
    let mut words = line.split_whitespace();
    let first = words.next()?;
    let rest: Vec<&str> = words.collect();
    let watch = match (first, rest.as_slice()) {
        (WATCH, []) => Watch::Everything,
        (WATCH, [project]) => Watch::Project {
            project: project.to_string(),
            closed_too: false,
            brief: false,
        },
        (WATCH_ALL, [project]) => Watch::Project {
            project: project.to_string(),
            closed_too: true,
            brief: false,
        },
        (WATCH_ALL, [project, BRIEF]) => Watch::Project {
            project: project.to_string(),
            closed_too: true,
            brief: true,
        },
        (WATCH, [project, id]) => Watch::Bead {
            project: project.to_string(),
            id: id.to_string(),
            agent_session: None,
        },
        (WATCH, [project, id, agent_session]) => Watch::Bead {
            project: project.to_string(),
            id: id.to_string(),
            agent_session: Some(agent_session.to_string()),
        },
        (UNWATCH, [project, id]) => {
            return Some(Ok(Asked::Unwatch {
                project: project.to_string(),
                id: id.to_string(),
            }));
        }
        (WATCH | WATCH_ALL | UNWATCH, _) => return Some(Err(Refusal::Malformed)),
        _ => return None,
    };
    Some(Ok(Asked::Watch(watch)))
}

/// What one connection watches in one project, and what it has been told of
/// each bead there.
#[derive(Debug, Default)]
pub struct Interest {
    /// Every bead in the project, rather than only those `named`.
    whole: bool,
    /// Where the whole project is watched, whether it starts from the closed
    /// beads too.
    closed_too: bool,
    /// Whether every line watching the whole project asked for each finished
    /// bead without its free text.
    brief: bool,
    named: BTreeSet<String>,
    /// The named beads no read has held or reported gone yet, each with when
    /// it was named. A read that began before that may predate the bead.
    undecided: BTreeMap<String, DateTime<Utc>>,
    known: BTreeMap<Arc<str>, Known>,
    /// The beads the connection was told are gone and that have not been
    /// held since, so a later line does not tell it again.
    told_gone: BTreeSet<String>,
    /// A watch line has widened this since the project's beads were last
    /// caught up with, so the next beads it is given are where that watch
    /// starts rather than a change.
    starting: bool,
    /// The beads named since the project's beads were last caught up with.
    newly_named: BTreeSet<String>,
    /// What `catch_up_at` last caught this up with.
    #[cfg(test)]
    standing: Option<Beads>,
    /// How many beads catching up has looked at, for a test to count.
    #[cfg(test)]
    examined: usize,
}

/// One bead as a connection knows it.
#[derive(Debug)]
struct Known {
    held: Arc<Held>,
    /// Whether the read it was last held from began at or after its
    /// `defer_until`.
    reached: bool,
    /// Whether the connection was sent it. A closed bead a `watch` started
    /// past is known untold, so a later change to it is still sent.
    told: bool,
    /// Whether the last line telling it left out its free text.
    told_briefly: bool,
}

impl Interest {
    pub fn widen(&mut self, watch: &Watch, at: DateTime<Utc>) {
        match watch {
            Watch::Everything => {
                self.whole = true;
                self.brief = false;
                self.starting = true;
            }
            Watch::Project {
                closed_too, brief, ..
            } => {
                self.brief = *brief && (self.brief || !self.whole);
                self.whole = true;
                self.closed_too |= closed_too;
                self.starting = true;
            }
            Watch::Bead { id, .. } => {
                if self.named.insert(id.clone()) {
                    self.undecided.insert(id.clone(), at);
                    self.told_gone.remove(id);
                    self.newly_named.insert(id.clone());
                }
            }
        }
    }

    /// Take back the line that named bead `id`. A whole-project watch still
    /// covers it.
    pub fn narrow(&mut self, id: &str) {
        self.named.remove(id);
        self.newly_named.remove(id);
        self.undecided.remove(id);
        self.told_gone.remove(id);
        if !self.whole {
            self.known.remove(id);
        }
    }

    /// Whether any line on the connection still watches the project.
    pub fn watches_anything(&self) -> bool {
        self.whole || !self.named.is_empty()
    }

    /// Whether a named bead is still waiting on a read that began after it
    /// was named.
    #[cfg(test)]
    pub fn awaits_a_read(&self) -> bool {
        !self.undecided.is_empty()
    }

    /// `catch_up_at` with a read that began after every watch.
    #[cfg(test)]
    pub fn catch_up(&mut self, project: &str, beads: &BTreeMap<String, Held>) -> Vec<String> {
        self.catch_up_at(project, beads, DateTime::<Utc>::MAX_UTC)
    }

    /// The lines a connection is sent once `beads` has replaced what it was
    /// last caught up with, as a hold replaces them.
    #[cfg(test)]
    pub fn catch_up_at(
        &mut self,
        project: &str,
        beads: &BTreeMap<String, Held>,
        as_of: DateTime<Utc>,
    ) -> Vec<String> {
        let (beads, moved) = super::watcher::replaced(self.standing.take(), beads.clone());
        let lines = self.catch_up_moved(project, &beads, &moved, as_of);
        self.standing = Some(beads);
        lines.iter().map(Line::to_string).collect()
    }

    /// The bead and gone lines that bring this connection up to `beads`, the
    /// whole of what `project` holds as of `as_of`. A named bead that `beads`
    /// lacks is gone only once `as_of` is after it was named, because a read
    /// from before then may predate a bead created just ahead of the watch.
    fn catch_up_as_of(&mut self, project: &str, beads: &Beads, as_of: DateTime<Utc>) -> Vec<Line> {
        let starting = std::mem::take(&mut self.starting);
        self.newly_named.clear();
        let mut lines = Vec::new();
        #[cfg(test)]
        {
            self.examined += beads.len();
        }

        let sent_of: Arc<str> = Arc::from(project);
        for (id, held) in beads {
            if self.covers(id) {
                lines.extend(self.catch_up_bead(&sent_of, id, held, as_of, starting));
            }
        }

        let mut gone = BTreeSet::new();
        self.known.retain(|id, known| {
            let held = beads.contains_key(id);
            if !held && known.told {
                gone.insert(id.to_string());
            }
            held
        });
        lines.extend(self.told_of_the_gone(project, beads, as_of, gone));
        lines
    }

    /// As [`Self::catch_up_as_of`], where `beads` has just replaced what this
    /// connection was last caught up with, and `moved` is what that moved. So
    /// only those beads are looked at, and the named ones still undecided.
    pub fn catch_up_moved(
        &mut self,
        project: &str,
        beads: &Beads,
        moved: &Moved,
        as_of: DateTime<Utc>,
    ) -> Vec<Line> {
        if self.starting {
            return self.catch_up_as_of(project, beads, as_of);
        }
        let named = std::mem::take(&mut self.newly_named);
        let looking_at: BTreeSet<&str> = moved
            .beads
            .iter()
            .map(|id| &**id)
            .filter(|id| self.covers(id))
            .chain(named.iter().map(String::as_str))
            .collect();
        #[cfg(test)]
        {
            self.examined += looking_at.len();
        }
        let sent_of: Arc<str> = Arc::from(project);
        let mut lines = Vec::new();
        for id in looking_at {
            if let Some((id, held)) = beads.get_key_value(id) {
                lines.extend(self.catch_up_bead(&sent_of, id, held, as_of, false));
            }
        }
        let gone = moved
            .gone
            .iter()
            .filter(|id| self.known.remove(*id).is_some_and(|known| known.told))
            .map(|id| id.to_string())
            .collect();
        lines.extend(self.told_of_the_gone(project, beads, as_of, gone));
        lines
    }

    /// The gone lines for `gone`, the beads told that `beads` lacks, and for
    /// each named bead it lacks as of `as_of`.
    fn told_of_the_gone(
        &mut self,
        project: &str,
        beads: &Beads,
        as_of: DateTime<Utc>,
        mut gone: BTreeSet<String>,
    ) -> Vec<Line> {
        self.undecided.retain(|id, named_at| {
            let held = beads.contains_key(id.as_str());
            let gone_by_now = !held && *named_at <= as_of;
            if gone_by_now && !self.told_gone.contains(id) {
                gone.insert(id.clone());
            }
            !held && !gone_by_now
        });
        let lines = gone.iter().map(|id| gone_line(project, id)).collect();
        self.told_gone.retain(|id| !beads.contains_key(id.as_str()));
        self.told_gone.extend(gone);
        lines
    }

    /// The lines that bring this connection up to `beads`, the whole of what
    /// `project` holds as of `as_of`, where nothing has moved since it was
    /// last caught up but the lines that widened it. After a line watching
    /// the whole project that is every bead, and otherwise only each bead
    /// named since and each named bead still undecided.
    pub fn catch_up_widened_as_of(
        &mut self,
        project: &str,
        beads: &Beads,
        as_of: DateTime<Utc>,
    ) -> Vec<Line> {
        if self.starting {
            return self.catch_up_as_of(project, beads, as_of);
        }
        let mut named = std::mem::take(&mut self.newly_named);
        named.extend(self.undecided.keys().cloned());
        let mut lines = Vec::new();
        let mut gone = BTreeSet::new();
        let sent_of: Arc<str> = Arc::from(project);
        for id in named {
            #[cfg(test)]
            {
                self.examined += 1;
            }
            if let Some((known_as, held)) = beads.get_key_value(id.as_str()) {
                lines.extend(self.catch_up_bead(&sent_of, known_as, held, as_of, false));
                self.undecided.remove(&id);
                self.told_gone.remove(&id);
                continue;
            }
            if self
                .known
                .remove(id.as_str())
                .is_some_and(|known| known.told)
            {
                gone.insert(id.clone());
            }
            let gone_by_now = self
                .undecided
                .get(&id)
                .is_some_and(|named_at| *named_at <= as_of);
            if gone_by_now {
                self.undecided.remove(&id);
                if !self.told_gone.contains(&id) {
                    gone.insert(id);
                }
            }
        }
        lines.extend(gone.iter().map(|id| gone_line(project, id)));
        self.told_gone.extend(gone);
        lines
    }

    /// Bring what the connection knows of bead `id` up to `held`, and the
    /// line that tells it so, where it is told. A bead it does not know yet
    /// is told where it is new since the watch began, or where the watch
    /// starts from it.
    fn catch_up_bead(
        &mut self,
        project: &Arc<str>,
        id: &Arc<str>,
        held: &Arc<Held>,
        as_of: DateTime<Utc>,
        starting: bool,
    ) -> Option<Line> {
        let starts_from = self.starts_from(id, held);
        let reached = held.bead.defer_until.is_some_and(|until| until <= as_of);
        let briefly = self.brief && held.bead.status.is_finished();
        let (tell, told_before, told_briefly) = match self.known.get(id) {
            None => (!starting || starts_from, false, false),
            Some(known) => (
                differs(&known.held, held, known.told_briefly && briefly)
                    || known.reached != reached
                    || (!known.told && starts_from)
                    || (known.told_briefly && !briefly),
                known.told,
                known.told_briefly,
            ),
        };
        let known = Known {
            held: Arc::clone(held),
            reached,
            told: tell || told_before,
            told_briefly: if tell { briefly } else { told_briefly },
        };
        self.known.insert(Arc::clone(id), known);
        tell.then(|| {
            Line::Bead(Told {
                project: Arc::clone(project),
                held: Arc::clone(held),
                defer_until_reached: reached,
                briefly,
            })
        })
    }

    /// Whether this is a view's `watch-all`, and so is told which agent
    /// sessions watch each bead.
    pub fn watches_all(&self) -> bool {
        self.closed_too
    }

    /// How many beads catching up has looked at.
    #[cfg(test)]
    pub fn examined(&self) -> usize {
        self.examined
    }

    /// Whether this watches bead `id`, and so is sent bd's records about it.
    pub fn covers(&self, id: &str) -> bool {
        self.whole || self.named.contains(id)
    }

    /// Whether a watch starting now is sent this bead.
    fn starts_from(&self, id: &str, held: &Held) -> bool {
        self.closed_too || self.named.contains(id) || !is_closed(held)
    }
}

/// The field a claim's heartbeat writes that nothing a consumer acts on
/// reads. The lease it renews beside it says whether the claim is live.
const HEARTBEAT: &str = "heartbeat_at";

/// Whether `is` tells a connection anything `was` did not, comparing the
/// rows `briefly` where it was sent and would be sent again without free text.
fn differs(was: &Held, is: &Held, briefly: bool) -> bool {
    let (was_row, is_row) = (&was.bead.row, &is.bead.row);
    was.ready != is.ready
        || was.blocked_by != is.blocked_by
        || was.bd != is.bd
        || was_row.brief_differs(is_row, HEARTBEAT)
        || (!briefly && was_row.free_text_differs(is_row))
}

fn is_closed(held: &Held) -> bool {
    held.bead.status.is_closed()
}

/// A `bead` line: bdi's readiness and bd's beside the row bd printed.
#[derive(Serialize)]
struct BeadLine<'a> {
    bd: &'a BeadReadiness,
    blocked_by: &'a [String],
    defer_until_reached: bool,
    line: &'static str,
    project: &'a str,
    ready: bool,
    row: SentRow<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum SentRow<'a> {
    Whole(&'a Printed),
    Briefly(&'a RawValue),
}

/// One line for a connection. A bead line is printed only as it is written,
/// because a connection that starts from every bead of every project is owed
/// far more text than the watcher should hold at once for each of them.
#[derive(Debug)]
pub enum Line {
    Said(String),
    Bead(Told),
}

/// One bead as a connection is told of it.
#[derive(Debug)]
pub struct Told {
    project: Arc<str>,
    held: Arc<Held>,
    defer_until_reached: bool,
    /// Whether the row is sent without its free text.
    briefly: bool,
}

impl Line {
    /// Write this line to `to`, ended.
    pub fn write(&self, to: &mut impl Write) -> io::Result<()> {
        match self {
            Line::Said(said) => to.write_all(said.as_bytes())?,
            Line::Bead(told) => serde_json::to_writer(&mut *to, &told.line())?,
        }
        to.write_all(b"\n")
    }
}

#[cfg(test)]
impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut written = Vec::new();
        self.write(&mut written).expect("a line prints");
        let line = String::from_utf8(written).expect("a line is text");
        f.write_str(line.trim_end_matches('\n'))
    }
}

impl Told {
    fn line(&self) -> BeadLine<'_> {
        let held = &self.held;
        let row = &held.bead.row;
        BeadLine {
            bd: &held.bd,
            blocked_by: &held.blocked_by,
            defer_until_reached: self.defer_until_reached,
            line: "bead",
            project: &self.project,
            ready: held.ready,
            row: if self.briefly {
                SentRow::Briefly(row.brief())
            } else {
                SentRow::Whole(row)
            },
        }
    }
}

fn gone_line(project: &str, id: &str) -> Line {
    Line::Said(json!({ "line": "gone", "project": project, "id": id }).to_string())
}

/// The agent sessions watching bead `id`, every one of them.
pub fn watching_line(project: &str, id: &str, agent_sessions: &BTreeSet<String>) -> String {
    json!({ "line": "watching", "project": project, "id": id, "agent_sessions": agent_sessions })
        .to_string()
}

/// One of bd's event records, passed on as bd printed it.
pub fn event_line(project: &str, record: &serde_json::Value) -> String {
    json!({ "line": "event", "project": project, "event": record }).to_string()
}

/// Whether a consumer of a project is sent bd's event records.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Events {
    /// The project's config does not claim a journal, so none is sent.
    #[default]
    Off,
    Ok,
    /// The last attempt to read the journal failed.
    Unreadable(TrackerFailure),
}

/// How current `project`'s beads are: as of `as_of`, and whether the last
/// attempt to reach its tracker failed, which the watcher reaches as
/// `reach` says, and whether its event records are sent, with the `seq` of
/// its journal that the beads sent are at least as new as, where the
/// journal has been read. It carries the protocol every line about a watch
/// is written in, and whether the consumer it goes to has been sent who
/// watches the project's beads ahead of it.
#[allow(clippy::too_many_arguments)]
pub fn freshness_line(
    project: &str,
    reach: &Reach,
    as_of: Option<DateTime<Utc>>,
    unreachable: Option<&TrackerFailure>,
    lapsed: bool,
    events: &Events,
    seq: Option<u64>,
    watching: bool,
) -> String {
    let tracker = unreachable.map_or(TrackerState::Ok, |failure| {
        TrackerState::Unreachable(failure.clone())
    });
    json!({
        "line": "freshness",
        "project": project,
        "as_of": as_of,
        "tracker": tracker,
        "lapsed": lapsed,
        "events": events,
        "seq": seq,
        "protocol": PROTOCOL,
        "unwatch": true,
        "watching": watching,
        "reach": reach,
    })
    .to_string()
}

pub fn refused_line(asked: &str, refusal: Refusal) -> String {
    json!({ "line": "refused", "asked": asked.trim(), "reason": refusal }).to_string()
}

pub const ALIVE_LINE: &str = r#"{"line":"alive"}"#;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::Value;

    use super::*;
    use crate::collect::bd::bead_of;

    fn a_bead(id: &str, status: &str) -> (String, Held) {
        let row = json!({ "id": id, "title": "", "status": status });
        let Value::Object(row) = row else {
            unreachable!("a row is an object")
        };
        (
            id.to_string(),
            Held {
                bead: Arc::new(bead_of(row).expect("the row reads")),
                ready: false,
                blocked_by: Vec::new(),
                bd: BeadReadiness::default(),
            },
        )
    }

    fn beads(of: &[(&str, &str)]) -> BTreeMap<String, Held> {
        of.iter().map(|(id, status)| a_bead(id, status)).collect()
    }

    /// `held` with `value` written into its row under `field`.
    fn writing(held: &mut Held, field: &str, value: Value) {
        let bead = Arc::make_mut(&mut held.bead);
        let mut fields = bead.row.fields();
        fields.insert(field.to_string(), value);
        bead.row = Printed::of(&fields).expect("the row prints");
    }

    fn watching(watches: &[Watch]) -> Interest {
        let mut interest = Interest::default();
        for watch in watches {
            interest.widen(watch, DateTime::<Utc>::MIN_UTC);
        }
        interest
    }

    fn project(closed_too: bool) -> Watch {
        Watch::Project {
            project: "dunwich".to_string(),
            closed_too,
            brief: false,
        }
    }

    fn briefly() -> Watch {
        Watch::Project {
            project: "dunwich".to_string(),
            closed_too: true,
            brief: true,
        }
    }

    /// `held` with the free text bd's `--brief` leaves out written into its
    /// row, beside a field it keeps.
    fn with_free_text(held: &mut Held) {
        for field in [
            "description",
            "design",
            "acceptance_criteria",
            "notes",
            "payload",
            "waiters",
        ] {
            writing(held, field, json!(format!("the {field}")));
        }
        writing(held, "close_reason", json!("Done."));
    }

    /// The row each bead line carries, by the bead's id.
    fn rows(lines: &[String]) -> BTreeMap<String, Value> {
        lines
            .iter()
            .map(|line| {
                let line: Value = serde_json::from_str(line).expect("each line is JSON");
                let row = line["row"].clone();
                let id = row["id"].as_str().expect("a row has an id").to_string();
                (id, row)
            })
            .collect()
    }

    fn bead(id: &str) -> Watch {
        Watch::Bead {
            project: "dunwich".to_string(),
            id: id.to_string(),
            agent_session: None,
        }
    }

    /// What each line says, as `<kind> <id>`.
    fn said(lines: &[String]) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                let line: Value = serde_json::from_str(line).expect("each line is JSON");
                let id = line["row"]["id"].as_str().or(line["id"].as_str());
                format!(
                    "{} {}",
                    line["line"].as_str().unwrap_or_default(),
                    id.unwrap_or_default()
                )
            })
            .collect()
    }

    #[test]
    fn each_of_the_six_forms_is_a_watch() {
        let watching = |watch| Some(Ok(Asked::Watch(watch)));
        assert_eq!(asked("watch\n"), watching(Watch::Everything));
        assert_eq!(asked("watch dunwich"), watching(project(false)));
        assert_eq!(asked("watch-all dunwich"), watching(project(true)));
        assert_eq!(asked("watch-all dunwich brief"), watching(briefly()));
        assert_eq!(asked("watch dunwich dun-1"), watching(bead("dun-1")));
        assert_eq!(
            asked("watch dunwich dun-1 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952"),
            watching(Watch::Bead {
                project: "dunwich".to_string(),
                id: "dun-1".to_string(),
                agent_session: Some("5a1c9f30-6b28-4d17-9e04-71fb3c8ad952".to_string()),
            })
        );
    }

    #[test]
    fn a_watch_in_none_of_the_forms_is_malformed() {
        for line in [
            "watch-all",
            "watch-all dunwich dun-1",
            "watch-all dunwich dun-1 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952",
            "watch dunwich dun-1 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952 c47e02b6-9d51-4a83-b6f2-08ac5e13d740",
        ] {
            assert_eq!(asked(line), Some(Err(Refusal::Malformed)), "{line}");
        }
    }

    #[test]
    fn unwatch_names_one_bead() {
        assert_eq!(
            asked("unwatch dunwich dun-1\n"),
            Some(Ok(Asked::Unwatch {
                project: "dunwich".to_string(),
                id: "dun-1".to_string(),
            }))
        );
    }

    #[test]
    fn an_unwatch_naming_anything_but_one_bead_is_malformed() {
        for line in [
            "unwatch",
            "unwatch dunwich",
            "unwatch dunwich dun-1 5a1c9f30-6b28-4d17-9e04-71fb3c8ad952",
        ] {
            assert_eq!(asked(line), Some(Err(Refusal::Malformed)), "{line}");
        }
    }

    #[test]
    fn any_other_line_is_a_producers() {
        for line in ["dunwich", "covered dunwich", "watching", ""] {
            assert_eq!(asked(line), None, "{line}");
        }
    }

    #[test]
    fn a_watch_starts_from_the_beads_that_are_not_closed() {
        let mut interest = watching(&[project(false)]);

        let lines = interest.catch_up("dunwich", &beads(&[("dun-1", "open"), ("dun-2", "closed")]));

        assert_eq!(said(&lines), ["bead dun-1"]);
    }

    #[test]
    fn a_watch_all_starts_from_every_bead() {
        let mut interest = watching(&[project(true)]);

        let lines = interest.catch_up("dunwich", &beads(&[("dun-1", "open"), ("dun-2", "closed")]));

        assert_eq!(said(&lines), ["bead dun-1", "bead dun-2"]);
    }

    #[test]
    fn a_brief_watch_all_sends_a_finished_bead_without_its_free_text() {
        let mut held = beads(&[("dun-1", "open"), ("dun-2", "closed"), ("dun-3", "pinned")]);
        held.values_mut().for_each(with_free_text);

        let sent = rows(&watching(&[briefly()]).catch_up("dunwich", &held));

        assert_eq!(
            sent["dun-2"],
            json!({ "id": "dun-2", "title": "", "status": "closed", "close_reason": "Done." })
        );
        assert_eq!(
            sent["dun-3"],
            json!({ "id": "dun-3", "title": "", "status": "pinned", "close_reason": "Done." })
        );
        assert_eq!(sent["dun-1"]["notes"], json!("the notes"));
    }

    #[test]
    fn a_bead_closing_under_a_brief_watch_all_is_sent_without_its_free_text() {
        let mut interest = watching(&[briefly()]);
        let mut open = beads(&[("dun-1", "open")]);
        open.values_mut().for_each(with_free_text);
        interest.catch_up("dunwich", &open);
        let mut closed = beads(&[("dun-1", "closed")]);
        closed.values_mut().for_each(with_free_text);

        let sent = rows(&interest.catch_up("dunwich", &closed));

        assert_eq!(sent["dun-1"].get("notes"), None);
    }

    #[test]
    fn a_whole_project_line_without_brief_has_every_row_sent_whole() {
        let mut held = beads(&[("dun-2", "closed")]);
        held.values_mut().for_each(with_free_text);

        let sent = rows(&watching(&[briefly(), project(true)]).catch_up("dunwich", &held));

        assert_eq!(sent["dun-2"]["notes"], json!("the notes"));
    }

    #[test]
    fn a_finished_bead_sent_briefly_is_sent_whole_once_a_line_asks_for_it_whole() {
        let mut held = beads(&[("dun-1", "open"), ("dun-2", "closed")]);
        held.values_mut().for_each(with_free_text);
        let mut interest = watching(&[briefly()]);
        interest.catch_up("dunwich", &held);

        interest.widen(&project(true), DateTime::<Utc>::MIN_UTC);
        let sent = rows(&interest.catch_up("dunwich", &held));

        assert_eq!(sent.keys().collect::<Vec<_>>(), ["dun-2"]);
        assert_eq!(sent["dun-2"]["notes"], json!("the notes"));
    }

    #[test]
    fn free_text_changing_on_a_finished_bead_sent_briefly_is_not_a_change() {
        let mut interest = watching(&[briefly()]);
        let mut held = beads(&[("dun-2", "closed")]);
        held.values_mut().for_each(with_free_text);
        interest.catch_up("dunwich", &held);
        let noted = held.get_mut("dun-2").expect("held");
        writing(noted, "notes", json!("a later note"));

        assert_eq!(
            said(&interest.catch_up("dunwich", &held)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn free_text_changing_on_a_finished_bead_sent_whole_is_a_change() {
        let mut interest = watching(&[project(true)]);
        let mut held = beads(&[("dun-2", "closed")]);
        held.values_mut().for_each(with_free_text);
        interest.catch_up("dunwich", &held);
        let noted = held.get_mut("dun-2").expect("held");
        writing(noted, "notes", json!("a later note"));

        assert_eq!(said(&interest.catch_up("dunwich", &held)), ["bead dun-2"]);
    }

    #[test]
    fn a_closed_bead_a_watch_started_past_is_sent_when_it_reopens() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-2", "closed")]));

        let lines = interest.catch_up("dunwich", &beads(&[("dun-2", "open")]));

        assert_eq!(said(&lines), ["bead dun-2"]);
    }

    #[test]
    fn a_bead_created_after_the_watch_started_is_sent_whatever_its_status() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[]));

        let lines = interest.catch_up("dunwich", &beads(&[("dun-3", "closed")]));

        assert_eq!(said(&lines), ["bead dun-3"]);
    }

    #[test]
    fn a_bead_whose_row_changes_is_sent_again() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));

        let lines = interest.catch_up("dunwich", &beads(&[("dun-1", "in_progress")]));

        assert_eq!(said(&lines), ["bead dun-1"]);
    }

    /// `watch` starts past closed beads and still sends every change after.
    #[test]
    fn a_closed_bead_that_changes_and_stays_closed_is_sent() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-2", "closed")]));
        let mut commented = beads(&[("dun-2", "closed")]);
        writing(
            commented.get_mut("dun-2").expect("held"),
            "comment_count",
            json!(1),
        );

        assert_eq!(
            said(&interest.catch_up("dunwich", &commented)),
            ["bead dun-2"]
        );
    }

    #[test]
    fn a_blocker_arriving_is_a_change() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        let mut blocked = beads(&[("dun-1", "open")]);
        blocked.get_mut("dun-1").expect("held").blocked_by = vec!["fer-4".to_string()];

        assert_eq!(
            said(&interest.catch_up("dunwich", &blocked)),
            ["bead dun-1"]
        );
    }

    /// bd's own readiness is what a run reading part of the tracker takes, so
    /// it moving is a change even where `bdi`'s does not.
    #[test]
    fn bd_naming_a_blocker_is_a_change() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        let mut blocked = beads(&[("dun-1", "open")]);
        blocked.get_mut("dun-1").expect("held").bd.blocked_by = vec!["dun-4".to_string()];

        assert_eq!(
            said(&interest.catch_up("dunwich", &blocked)),
            ["bead dun-1"]
        );
    }

    #[test]
    fn a_bead_line_carries_bds_readiness_beside_bdis() {
        let mut held = beads(&[("dun-1", "open")]);
        let dun_1 = held.get_mut("dun-1").expect("held");
        dun_1.blocked_by = vec!["fer-4".to_string()];
        dun_1.bd = BeadReadiness {
            ready: true,
            blocked_by: Vec::new(),
        };
        let lines = watching(&[project(false)]).catch_up("dunwich", &held);
        let line: Value = serde_json::from_str(&lines[0]).expect("JSON");

        assert_eq!(
            line,
            json!({ "line": "bead", "project": "dunwich", "ready": false, "blocked_by": ["fer-4"], "bd": { "ready": true, "blocked_by": [] }, "defer_until_reached": false, "row": { "id": "dun-1", "title": "", "status": "open" } })
        );
    }

    #[test]
    fn a_refusal_names_the_line_and_why() {
        let line: Value =
            serde_json::from_str(&refused_line("watch ferry\n", Refusal::UnknownProject))
                .expect("JSON");

        assert_eq!(
            line,
            json!({ "line": "refused", "asked": "watch ferry", "reason": "unknown-project" })
        );
    }

    #[test]
    fn a_bead_nothing_changed_is_not_sent_again() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));

        assert_eq!(
            said(&interest.catch_up("dunwich", &beads(&[("dun-1", "open")]))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn when_a_heartbeat_was_is_not_a_change() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        let mut beating = beads(&[("dun-1", "open")]);
        let held = beating.get_mut("dun-1").expect("held");
        writing(held, "heartbeat_at", json!("2026-08-30T10:21:02Z"));

        assert_eq!(
            said(&interest.catch_up("dunwich", &beating)),
            Vec::<String>::new()
        );
    }

    /// A view reading through the watcher learns a claim is still live only
    /// from the lease it is sent.
    #[test]
    fn a_renewed_lease_is_a_change() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        let mut renewed = beads(&[("dun-1", "open")]);
        let held = renewed.get_mut("dun-1").expect("held");
        writing(held, "heartbeat_at", json!("2026-08-30T10:21:02Z"));
        writing(held, "lease_expires_at", json!("2026-08-30T10:31:02Z"));

        assert_eq!(
            said(&interest.catch_up("dunwich", &renewed)),
            ["bead dun-1"]
        );
    }

    fn deferred_until(until: &str) -> BTreeMap<String, Held> {
        let mut deferred = beads(&[("dun-1", "open")]);
        let held = deferred.get_mut("dun-1").expect("held");
        let mut row = held.bead.row.fields();
        row.insert("defer_until".to_string(), json!(until));
        held.bead = Arc::new(bead_of(row).expect("the row reads"));
        deferred
    }

    fn at(when: &str) -> DateTime<Utc> {
        when.parse().expect("a date")
    }

    fn reached(lines: &[String]) -> Vec<bool> {
        lines
            .iter()
            .map(|line| {
                let line: Value = serde_json::from_str(line).expect("each line is JSON");
                line["defer_until_reached"]
                    .as_bool()
                    .expect("a bead line says whether its date is reached")
            })
            .collect()
    }

    #[test]
    fn a_bead_whose_defer_until_is_reached_is_sent_again_marked_reached() {
        let mut interest = watching(&[project(false)]);
        let deferred = deferred_until("2026-08-30T14:00:00Z");
        let before = interest.catch_up_at("dunwich", &deferred, at("2026-08-30T13:59:00Z"));
        let after = interest.catch_up_at("dunwich", &deferred, at("2026-08-30T14:00:00Z"));

        assert_eq!(reached(&before), [false]);
        assert_eq!(said(&after), ["bead dun-1"]);
        assert_eq!(reached(&after), [true]);
    }

    #[test]
    fn a_bead_whose_defer_until_was_reached_already_is_not_sent_again() {
        let mut interest = watching(&[project(false)]);
        let deferred = deferred_until("2026-08-30T14:00:00Z");
        let first = interest.catch_up_at("dunwich", &deferred, at("2026-08-30T14:00:00Z"));
        let later = interest.catch_up_at("dunwich", &deferred, at("2026-08-30T14:05:00Z"));

        assert_eq!(reached(&first), [true]);
        assert_eq!(said(&later), Vec::<String>::new());
    }

    #[test]
    fn a_bead_deferred_nowhere_has_no_date_to_reach() {
        let mut interest = watching(&[project(false)]);

        assert_eq!(
            reached(&interest.catch_up("dunwich", &beads(&[("dun-1", "open")]))),
            [false]
        );
    }

    #[test]
    fn readiness_changing_is_a_change() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        let mut ready = beads(&[("dun-1", "open")]);
        ready.get_mut("dun-1").expect("held").ready = true;

        assert_eq!(said(&interest.catch_up("dunwich", &ready)), ["bead dun-1"]);
    }

    #[test]
    fn a_bead_sent_and_then_no_longer_held_is_gone() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open"), ("dun-2", "closed")]));

        let lines = interest.catch_up("dunwich", &beads(&[]));

        assert_eq!(said(&lines), ["gone dun-1"]);
    }

    #[test]
    fn a_bead_named_on_its_own_line_is_sent_whatever_its_status() {
        let mut interest = watching(&[bead("dun-2")]);

        let lines = interest.catch_up("dunwich", &beads(&[("dun-1", "open"), ("dun-2", "closed")]));

        assert_eq!(said(&lines), ["bead dun-2"]);
    }

    #[test]
    fn a_bead_named_and_never_held_is_gone_once() {
        let mut interest = watching(&[bead("dun-9")]);

        let first = interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        let then = interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));

        assert_eq!(said(&first), ["gone dun-9"]);
        assert_eq!(said(&then), Vec::<String>::new());
    }

    #[test]
    fn a_bead_told_gone_is_not_told_again_by_a_later_line() {
        let held = beads(&[("dun-1", "open")]);
        let mut interest = watching(&[bead("dun-9")]);
        interest.catch_up("dunwich", &held);

        interest.widen(&bead("dun-1"), DateTime::<Utc>::MIN_UTC);
        let lines = interest.catch_up("dunwich", &held);

        assert_eq!(said(&lines), ["bead dun-1"]);
    }

    /// A line naming a bead is answered by the next read, so a connection
    /// that already heard the bead go hears whether it is still gone.
    #[test]
    fn a_bead_named_after_it_was_told_gone_is_told_again_by_the_next_read() {
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));
        interest.catch_up("dunwich", &beads(&[]));

        interest.widen(&bead("dun-1"), DateTime::<Utc>::MIN_UTC);
        let lines = interest.catch_up("dunwich", &beads(&[]));

        assert_eq!(said(&lines), ["gone dun-1"]);
    }

    #[test]
    fn a_bead_told_gone_that_comes_and_goes_again_is_gone_again() {
        let mut interest = watching(&[bead("dun-9")]);
        interest.catch_up("dunwich", &beads(&[]));
        interest.catch_up("dunwich", &beads(&[("dun-9", "open")]));

        let lines = interest.catch_up("dunwich", &beads(&[]));

        assert_eq!(said(&lines), ["gone dun-9"]);
    }

    /// A bead two lines name is sent once, and a closed bead `watch` started
    /// past is sent when a later line asks for it.
    #[test]
    fn a_later_line_is_sent_only_what_the_connection_was_not() {
        let held = beads(&[("dun-1", "open"), ("dun-2", "closed")]);
        let mut interest = watching(&[project(false)]);
        interest.catch_up("dunwich", &held);

        interest.widen(&bead("dun-1"), DateTime::<Utc>::MIN_UTC);
        let named = interest.catch_up("dunwich", &held);
        interest.widen(&project(true), DateTime::<Utc>::MIN_UTC);
        let everything = interest.catch_up("dunwich", &held);

        assert_eq!(said(&named), Vec::<String>::new());
        assert_eq!(said(&everything), ["bead dun-2"]);
    }

    #[test]
    fn a_bead_unwatched_is_sent_nothing_more() {
        let mut interest = watching(&[bead("dun-1"), bead("dun-2")]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open"), ("dun-2", "open")]));

        interest.narrow("dun-1");
        let lines = interest.catch_up(
            "dunwich",
            &beads(&[("dun-1", "in_progress"), ("dun-2", "in_progress")]),
        );
        let after_it_goes = interest.catch_up("dunwich", &beads(&[("dun-2", "in_progress")]));

        assert_eq!(said(&lines), ["bead dun-2"]);
        assert_eq!(said(&after_it_goes), Vec::<String>::new());
    }

    #[test]
    fn a_bead_unwatched_before_any_read_is_not_told_gone() {
        let mut interest = watching(&[bead("dun-9")]);

        interest.narrow("dun-9");

        assert!(!interest.awaits_a_read());
        assert_eq!(
            said(&interest.catch_up("dunwich", &beads(&[]))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_bead_unwatched_before_it_was_caught_up_is_not_sent() {
        let mut interest = watching(&[bead("dun-9")]);

        interest.narrow("dun-9");

        let (held, _) = super::super::watcher::replaced(None, beads(&[("dun-9", "open")]));
        let lines = interest.catch_up_widened_as_of("dunwich", &held, DateTime::<Utc>::MAX_UTC);
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn a_bead_unwatched_and_watched_again_starts_over() {
        let held = beads(&[("dun-1", "open")]);
        let mut interest = watching(&[bead("dun-1")]);
        interest.catch_up("dunwich", &held);

        interest.narrow("dun-1");
        interest.widen(&bead("dun-1"), DateTime::<Utc>::MIN_UTC);

        assert_eq!(said(&interest.catch_up("dunwich", &held)), ["bead dun-1"]);
    }

    /// An unwatch takes back only the line naming the bead.
    #[test]
    fn a_bead_unwatched_that_the_project_watch_covers_is_still_sent() {
        let mut interest = watching(&[project(false), bead("dun-1")]);
        interest.catch_up("dunwich", &beads(&[("dun-1", "open")]));

        interest.narrow("dun-1");

        assert!(interest.covers("dun-1"));
        assert_eq!(
            said(&interest.catch_up("dunwich", &beads(&[("dun-1", "in_progress")]))),
            ["bead dun-1"]
        );
    }

    #[test]
    fn a_project_whose_last_named_bead_is_unwatched_is_watched_no_more() {
        let mut named = watching(&[bead("dun-1"), bead("dun-2")]);
        let mut whole = watching(&[project(false), bead("dun-1")]);

        named.narrow("dun-1");
        let one_left = named.watches_anything();
        named.narrow("dun-2");
        whole.narrow("dun-1");

        assert!(one_left);
        assert!(!named.watches_anything());
        assert!(whole.watches_anything());
    }

    #[test]
    fn freshness_says_how_the_watcher_reaches_the_tracker() {
        let reach = Reach {
            path: "/srv/work/dunwich".into(),
            environment_command: Some(vec![
                "direnv".to_string(),
                "exec".to_string(),
                ".".to_string(),
            ]),
            server: None,
            address: None,
        };
        let line: Value = serde_json::from_str(&freshness_line(
            "dunwich",
            &reach,
            None,
            None,
            false,
            &Events::Off,
            None,
            true,
        ))
        .expect("JSON");

        assert_eq!(
            line,
            json!({ "line": "freshness", "project": "dunwich", "as_of": null, "tracker": "ok", "lapsed": false, "events": "off", "seq": null, "protocol": 1, "unwatch": true, "watching": true, "reach": { "path": "/srv/work/dunwich", "environment_command": ["direnv", "exec", "."] } })
        );
    }

    #[test]
    fn an_event_line_carries_bds_record_whole() {
        let record = json!({ "seq": 412, "op": "comment", "issue_id": "dun-1", "comment": { "text": "Guard it in the parser." } });
        let line: Value = serde_json::from_str(&event_line("dunwich", &record)).expect("JSON");

        assert_eq!(
            line,
            json!({ "line": "event", "project": "dunwich", "event": record })
        );
    }
}
