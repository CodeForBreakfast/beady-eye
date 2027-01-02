//! What a tracker and a session say, as `bdi` holds it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Open,
    InProgress,
    Blocked,
    Closed,
    Deferred,
    Pinned,
    Hooked,
    #[serde(untagged)]
    Other(String),
}

impl Status {
    /// Render order: work in flight first, finished last.
    pub fn rank(&self) -> u8 {
        match self {
            Status::InProgress => 0,
            Status::Hooked => 1,
            Status::Blocked => 2,
            Status::Open => 3,
            Status::Deferred => 4,
            Status::Pinned => 5,
            Status::Closed => 6,
            Status::Other(_) => 7,
        }
    }

    /// Whether somebody closed it. A pinned bead is never closed.
    pub fn is_closed(&self) -> bool {
        matches!(self, Status::Closed)
    }

    /// Whether it holds no work: closed, or pinned, which bd keeps
    /// indefinitely and leaves out of `bd ready`, `bd blocked` and its default
    /// list, and whose dependents it never blocks.
    pub fn is_finished(&self) -> bool {
        matches!(self, Status::Closed | Status::Pinned)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Edge {
    ParentChild,
    Blocks,
    #[serde(untagged)]
    Other(String),
}

/// One comment on a bead: who wrote it, when, and what it says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comment {
    pub author: String,
    pub text: String,
    pub created_at: DateTime<Utc>,
}

/// One bead this bead depends on, and the kind of that dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub on: String,
    pub edge: Edge,
    /// The project the edge names, where it is written `<project>:<id>`.
    pub project: Option<String>,
}

/// What is known about an answer that would not parse, beyond that it would
/// not: which read was asked for, and what the parser made of what came back.
///
/// Together they are enough to run the read by hand and land on the row that
/// broke it, which is the whole of what a reader can do about one. Neither is
/// the tool's prose — `read` is `bdi`'s own command line, and `cause` is the
/// parser describing `bdi`'s own structs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreadable {
    /// The subcommand whose answer would not parse, as `bdi` spells it on
    /// the command line: `list`, `ready`, `query`, `blocked`, `sql`.
    pub read: String,
    /// The shape that did not match, and where in the answer it was.
    pub cause: String,
}

/// One bead as `bdi` holds it: only the fields it uses, in its own shape.
/// How a tracker spells them on the wire is the adapter's business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bead {
    pub id: String,
    pub title: String,
    pub status: Status,
    pub priority: u8,
    pub issue_type: String,
    /// The bead this one hangs under, or none at the top of a chain.
    pub parent: Option<String>,
    /// Every bead this one depends on, and the kind of each dependency.
    pub dependencies: Vec<Dependency>,
    /// Whatever was written into the bead's metadata, each value as the
    /// text it prints as.
    pub metadata: BTreeMap<String, String>,
    /// The keys of `metadata` whose values were written as JSON other than a
    /// string.
    pub metadata_not_strings: BTreeSet<String>,
    /// The row's `created_by`. The row's `owner` is an address, which no
    /// surface draws, so it is not held.
    pub created_by: Option<String>,
    pub assignee: Option<String>,
    pub labels: Vec<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub closed_at: Option<DateTime<Utc>>,
    /// When the tracker stops holding this bead back. It does not call the
    /// bead ready before this instant and does after, and nothing is written
    /// when it passes — so it is the one thing a tracker says that turns over
    /// on the clock rather than on a write.
    pub defer_until: Option<DateTime<Utc>>,
    pub due_at: Option<DateTime<Utc>>,
    /// When the claim on this bead lapses unless its holder renews it first.
    /// A heartbeat renews it with nothing else written, so like
    /// `defer_until` it turns over on the clock.
    pub lease_expires_at: Option<DateTime<Utc>>,
    /// Whether the row says bd keeps this bead apart from its others.
    pub ephemeral: bool,
    /// The row as the tracker printed it, every field it wrote whether `bdi`
    /// reads it or not. The description and notes, and every value no field
    /// here holds, are read from it rather than held beside it.
    pub row: Printed,
}

impl Bead {
    /// Whether a holder is still renewing the claim on this bead at `now`,
    /// from whichever machine it runs on.
    pub fn claim_is_live(&self, now: DateTime<Utc>) -> bool {
        self.lease_expires_at.is_some_and(|expires| now < expires)
    }

    /// Whether this is a wisp, which bd keeps apart from its other beads.
    pub fn is_wisp(&self) -> bool {
        self.ephemeral
    }

    /// The value the row held under `key`, which is what a badge reads: a
    /// field by its own name, and a member of a field's object by the two
    /// joined with a dot. So a field bd grows is drawable without `bdi`
    /// holding one of its own for it. A text held in a field is no value when
    /// it is empty or spells an object, whose members are values of their
    /// own.
    pub fn value(&self, key: &str) -> Option<Cow<'_, str>> {
        let text = match key {
            "id" => Some(Cow::Borrowed(self.id.as_str())),
            "title" => Some(Cow::Borrowed(self.title.as_str())),
            "issue_type" => Some(Cow::Borrowed(self.issue_type.as_str())),
            "parent" => self.parent.as_deref().map(Cow::Borrowed),
            "created_by" => self.created_by.as_deref().map(Cow::Borrowed),
            "assignee" => self.assignee.as_deref().map(Cow::Borrowed),
            "description" | "notes" => self.row.text(key).map(Cow::Owned),
            _ => {
                return self
                    .row
                    .held_under(key)
                    .find_map(|held| text_of(&held))
                    .or_else(|| self.metadata_value(key.strip_prefix(METADATA)?));
            }
        };
        text.filter(|text| {
            !text.is_empty()
                && serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(text).is_err()
        })
    }

    /// Every value the row held under `key`: the one value where it holds
    /// one, each member of a list, and none where it holds neither.
    pub fn members(&self, key: &str) -> Vec<Cow<'_, str>> {
        if let Some(value) = self.value(key) {
            return vec![value];
        }
        let in_metadata = || {
            let member = key.strip_prefix(METADATA)?;
            let member = self.metadata_not_strings.get(member)?;
            serde_json::from_str(&self.metadata[member]).ok()
        };
        self.row
            .held_under(key)
            .chain(std::iter::once_with(in_metadata).flatten())
            .filter_map(|held| match held {
                serde_json::Value::Array(members) => {
                    Some(members.iter().filter_map(text_of).collect::<Vec<_>>())
                }
                _ => None,
            })
            .find(|members| !members.is_empty())
            .unwrap_or_default()
    }

    /// The one value the metadata holds under `key`, on the terms `text_of`
    /// reads one.
    fn metadata_value(&self, key: &str) -> Option<Cow<'_, str>> {
        let text = self.metadata.get(key)?;
        let is_one_value = if self.metadata_not_strings.contains(key) {
            !text.starts_with(['[', '{']) && text != "null"
        } else {
            !text.is_empty()
        };
        is_one_value.then_some(Cow::Borrowed(text.as_str()))
    }
}

/// What the key naming a member of the metadata begins with.
const METADATA: &str = "metadata.";

/// One value as the text it prints as, or nothing where it is not one value.
///
/// A string, a number and a boolean are each one value. A null and an empty
/// string are both how bd spells something nothing was written to — it writes
/// the top of a chain as an empty parent — and an array is not one value at
/// all. Those are no key, which is where a name no row carries already lands.
/// So is an object, which is what keeps a key naming a whole one from drawing
/// the blob onto a row.
fn text_of(value: &serde_json::Value) -> Option<Cow<'static, str>> {
    match value {
        serde_json::Value::String(text) if !text.is_empty() => Some(Cow::Owned(text.clone())),
        serde_json::Value::Number(_) | serde_json::Value::Bool(_) => {
            Some(Cow::Owned(value.to_string()))
        }
        _ => None,
    }
}

/// The object a value holds, for a value that is one — either written as an
/// object, or written as a string spelling one, which is how bd wrote a bead's
/// metadata until April 2026.
pub(crate) fn object_written_either_way(
    value: &serde_json::Value,
) -> Option<Cow<'_, serde_json::Map<String, serde_json::Value>>> {
    match value {
        serde_json::Value::Object(fields) => Some(Cow::Borrowed(fields)),
        serde_json::Value::String(spelled) => match serde_json::from_str(spelled) {
            Ok(serde_json::Value::Object(fields)) => Some(Cow::Owned(fields)),
            _ => None,
        },
        _ => None,
    }
}

/// One row as the tracker printed it, held as the JSON text its fields write
/// out as, and shared by every copy of the row.
///
/// The free text is held apart from the rest, so that the row can be sent
/// without it and nothing is held twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printed(Arc<Parts>);

#[derive(Debug)]
struct Parts {
    brief: Box<RawValue>,
    /// The fields `FREE_TEXT` names, for a row that holds any.
    free_text: Option<Box<RawValue>>,
}

/// The fields `bd list --brief` leaves out of a row.
const FREE_TEXT: [&str; 6] = [
    "description",
    "design",
    "acceptance_criteria",
    "notes",
    "payload",
    "waiters",
];

/// A row's fields, each as the text it was printed as.
type PrintedFields<'a> = BTreeMap<Cow<'a, str>, &'a RawValue>;

impl Printed {
    pub fn of(fields: &serde_json::Map<String, serde_json::Value>) -> serde_json::Result<Self> {
        type Fields<'a> = BTreeMap<&'a String, &'a serde_json::Value>;
        let (free_text, brief): (Fields, Fields) = fields
            .iter()
            .partition(|(field, _)| FREE_TEXT.contains(&field.as_str()));
        Ok(Self(Arc::new(Parts {
            brief: serde_json::value::to_raw_value(&brief)?,
            free_text: (!free_text.is_empty())
                .then(|| serde_json::value::to_raw_value(&free_text))
                .transpose()?,
        })))
    }

    /// Every field the row holds.
    pub fn fields(&self) -> serde_json::Map<String, serde_json::Value> {
        type Fields = serde_json::Map<String, serde_json::Value>;
        let mut fields: Fields = read_back(&self.0.brief);
        if let Some(free_text) = &self.0.free_text {
            fields.extend(read_back::<Fields>(free_text));
        }
        fields
    }

    /// The row as `bd list --brief` prints it, without its free text.
    pub fn brief(&self) -> &RawValue {
        &self.0.brief
    }

    /// Whether this row and `other` differ in a field outside their free text,
    /// but for the field `ignoring`.
    pub fn brief_differs(&self, other: &Self, ignoring: &str) -> bool {
        let without = |row: &Self| {
            let mut fields: serde_json::Map<String, serde_json::Value> = read_back(&row.0.brief);
            fields.remove(ignoring);
            fields
        };
        !Arc::ptr_eq(&self.0, &other.0)
            && self.0.brief.get() != other.0.brief.get()
            && without(self) != without(other)
    }

    /// Whether this row and `other` differ in their free text.
    pub fn free_text_differs(&self, other: &Self) -> bool {
        self.0.free_text() != other.0.free_text()
    }

    /// A row saying nothing but `description` and `notes`.
    #[cfg(any(test, feature = "testing"))]
    pub fn saying(description: &str, notes: &str) -> Self {
        let serde_json::Value::Object(fields) =
            serde_json::json!({ "description": description, "notes": notes })
        else {
            unreachable!("a row is an object")
        };
        Self::of(&fields).expect("a row of two texts prints")
    }

    /// The text the row holds under `field`, where it holds a string there.
    pub fn text(&self, field: &str) -> Option<String> {
        match self.field(field)? {
            serde_json::Value::String(text) => Some(text),
            _ => None,
        }
    }

    /// What the row holds under `key`: a field by its own name, and a member
    /// of a field's object by the two joined with a dot, the field with the
    /// longest name first. A field whose text spells an object is that
    /// object, and so holds nothing under its own name. A member of the
    /// metadata is left to the bead, which holds each one already.
    fn held_under<'a>(&'a self, key: &'a str) -> impl Iterator<Item = serde_json::Value> + 'a {
        let whole = self
            .field(key)
            .filter(|value| object_written_either_way(value).is_none());
        let members = key
            .rmatch_indices('.')
            .map(|(dot, _)| (&key[..dot], &key[dot + 1..]))
            .filter(|(field, _)| *field != "metadata")
            .filter_map(|(field, member)| {
                let value = self.field(field)?;
                object_written_either_way(&value)?.get(member).cloned()
            });
        whole.into_iter().chain(members)
    }

    /// The field `name`, read alone. A badge asks every row for fields few
    /// rows hold, so a part that never spells the name is not read at all.
    fn field(&self, name: &str) -> Option<serde_json::Value> {
        let part = if FREE_TEXT.contains(&name) {
            self.0.free_text.as_ref()?
        } else {
            &self.0.brief
        };
        let spelled = serde_json::to_string(name).expect("a name prints");
        if !part.get().contains(&spelled) {
            return None;
        }
        let value = read_back::<PrintedFields>(part).remove(name)?;
        Some(serde_json::from_str(value.get()).expect("a field printed from its value reads back"))
    }
}

/// Two printed objects that share no field, as one, without reading either.
fn joined(brief: &str, free_text: &str) -> Box<RawValue> {
    let between = if brief == "{}" { "" } else { "," };
    let whole = format!("{}{between}{}", &brief[..brief.len() - 1], &free_text[1..]);
    RawValue::from_string(whole).expect("two objects join as one")
}

fn read_back<'a, T: Deserialize<'a>>(part: &'a RawValue) -> T {
    serde_json::from_str(part.get()).expect("a row printed from its fields reads back")
}

impl Parts {
    fn free_text(&self) -> Option<&str> {
        self.free_text.as_ref().map(|text| text.get())
    }
}

impl PartialEq for Parts {
    fn eq(&self, other: &Self) -> bool {
        self.brief.get() == other.brief.get() && self.free_text() == other.free_text()
    }
}

impl Eq for Parts {}

impl Serialize for Printed {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self.0.free_text() {
            None => self.0.brief.serialize(s),
            Some(free_text) => joined(self.0.brief.get(), free_text).serialize(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaneStatus {
    Idle,
    Working,
    /// A TTY prompt is waiting — a permission gate, or a pane at a startup
    /// confirmation. A property of the terminal, never of the work.
    Blocked,
    Done,
    #[serde(untagged)]
    Other(String),
}

/// A pane, across every session on this machine. A session mints its own
/// pane ids from `w1` up, so an id on its own does not name a pane: two
/// sessions have held a `w1:p1` at the same instant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct PaneKey {
    pub session: String,
    pub id: String,
}

/// The agent session herdr reports for a pane's agent, as herdr spells it.
/// `kind` says what `value` is, so a reader matches on the kind it uses and
/// leaves a session of any other kind alone.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentSession {
    pub agent: String,
    pub kind: String,
    pub source: String,
    pub value: String,
}

/// One pane as `bdi` holds it: only the fields it uses. The names are
/// herdr's, under the terminology rule, and another provider maps into them.
/// How one spells them on the wire, and which it may leave out, is the
/// adapter's business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    /// The session holding this pane, which the pane's own listing does not
    /// carry: a session answers for its own panes and names itself nowhere.
    pub session: String,
    pub pane_id: String,
    pub cwd: PathBuf,
    /// Which agent the provider detected in the pane, by the provider's own
    /// name for it. `bdi` never reads anything into the name: it is the key
    /// the reader's `[tail.crop]` is written against.
    pub agent: Option<String>,
    /// What the provider calls this agent in the pane — herdr's `name`, the
    /// one a lane is identified by. Distinct from `display_agent`, which is
    /// the pane's own claim about the bead it is working.
    pub name: Option<String>,
    pub agent_session: Option<AgentSession>,
    pub display_agent: Option<String>,
    pub title: Option<String>,
    pub state_labels: BTreeMap<String, String>,
    pub agent_status: PaneStatus,
    /// Where `cwd` sits in the main working tree of its repository, where
    /// `cwd` is in a linked worktree. No provider says anything about it; it
    /// is read off the worktree after the listing, so a pane as a provider
    /// answered it has none.
    cwd_in_the_main_working_tree: Option<PathBuf>,
}

impl Pane {
    /// A pane as a provider answered with it. What it may also have said
    /// about the pane is public and set after.
    pub fn answered(
        session: String,
        pane_id: String,
        cwd: PathBuf,
        agent_status: PaneStatus,
    ) -> Self {
        Self {
            session,
            pane_id,
            cwd,
            agent: None,
            name: None,
            agent_session: None,
            display_agent: None,
            title: None,
            state_labels: BTreeMap::new(),
            agent_status,
            cwd_in_the_main_working_tree: None,
        }
    }

    /// What this pane is known by wherever a pane is named.
    pub fn key(&self) -> PaneKey {
        PaneKey {
            session: self.session.clone(),
            id: self.pane_id.clone(),
        }
    }

    /// The agent session herdr reports for this pane, where it names the
    /// agent by id. herdr keeps it after the agent has left the pane.
    pub fn agent_session_id(&self) -> Option<&str> {
        self.agent_session
            .as_ref()
            .filter(|session| session.kind == "id")
            .map(|session| session.value.as_str())
    }

    /// The agent session of the agent herdr reports in this pane now. A pane
    /// whose agent has left holds none, whatever session it still carries.
    pub fn live_agent_session(&self) -> Option<&str> {
        self.agent.as_ref()?;
        self.agent_session_id()
    }

    /// Whether `other` is this same pane, held by the same agent in the same
    /// place, whatever the agent says of how it is getting on.
    pub fn is_held_as(&self, other: &Pane) -> bool {
        let Pane {
            session,
            pane_id,
            cwd,
            agent,
            agent_session,
            display_agent,
            cwd_in_the_main_working_tree,
            title: _,
            state_labels: _,
            agent_status: _,
        } = self;
        *session == other.session
            && *pane_id == other.pane_id
            && *cwd == other.cwd
            && *agent == other.agent
            && *agent_session == other.agent_session
            && *display_agent == other.display_agent
            && *cwd_in_the_main_working_tree == other.cwd_in_the_main_working_tree
    }

    /// This pane, with where its directory sits in the main working tree.
    pub fn with_cwd_in_the_main_working_tree(mut self, cwd: Option<PathBuf>) -> Self {
        self.cwd_in_the_main_working_tree = cwd;
        self
    }

    /// Where this pane's directory sits in the main working tree of its
    /// repository, where that is somewhere else.
    pub fn cwd_in_the_main_working_tree(&self) -> Option<&Path> {
        self.cwd_in_the_main_working_tree.as_deref()
    }

    /// The line to show for this pane: its state label for the state it is
    /// actually in, falling back to its title.
    pub fn caption(&self) -> Option<&str> {
        let state = match &self.agent_status {
            PaneStatus::Idle => "idle",
            PaneStatus::Working => "working",
            PaneStatus::Blocked => "blocked",
            PaneStatus::Done => "done",
            PaneStatus::Other(s) => s.as_str(),
        };
        self.state_labels
            .get(state)
            .map(String::as_str)
            .or(self.title.as_deref())
    }
}

/// A pane's name as a test writes it, where the test does not care which
/// session holds it. Shared by the tests inside the crate and the ones under
/// `tests/`, which is why it sits behind the feature rather than `cfg(test)`.
#[cfg(feature = "testing")]
pub mod testing {
    use super::{PaneKey, Unreadable};
    use crate::model::snapshot::TrackerFailure;

    /// The session a test's panes are in unless it says otherwise: the one
    /// herdr runs where nothing names another.
    pub const A_SESSION: &str = "default";

    /// A parse failure as one arrives from the collector: the read `bdi`
    /// asked for, and the parser's own account of the row that broke it.
    ///
    /// The cause is what `serde_json` writes for a row whose title bd sent
    /// as an explicit null, measured against `parse_beads`.
    pub fn an_unreadable() -> Unreadable {
        Unreadable {
            read: "list".to_string(),
            cause: "invalid type: null, expected a string at line 1 column 25".to_string(),
        }
    }

    /// The command line a failing bd was run with.
    pub const A_COMMAND: &str = "--readonly list --json";

    /// A bd failing for a reason no phrase places, said over two lines, with
    /// its password already taken out.
    pub fn an_unplaced() -> TrackerFailure {
        TrackerFailure::Unavailable {
            command: Some(A_COMMAND.to_string()),
            said: Some("Error: the ledger is sealed\n(asked with <redacted>)".to_string()),
            unanswered: false,
        }
    }

    /// A tracker that did not answer, as bd says of a server too slow to
    /// take the connection.
    pub fn an_unanswered() -> TrackerFailure {
        TrackerFailure::Unavailable {
            command: Some(A_COMMAND.to_string()),
            said: Some("Error: dial tcp 192.0.2.7:3306: i/o timeout".to_string()),
            unanswered: true,
        }
    }

    /// A bd the operating system would not start, as one without its
    /// execute bit meets it.
    pub fn an_unstarted() -> TrackerFailure {
        TrackerFailure::InstalledUnstartable {
            command: Some(A_COMMAND.to_string()),
            error: Some("Permission denied (os error 13)".to_string()),
        }
    }

    /// A pane in that session, by id.
    pub fn key(id: &str) -> PaneKey {
        PaneKey {
            session: A_SESSION.to_string(),
            id: id.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_is_held_as_it_was_whatever_its_agent_says_and_not_once_it_moves() {
        let at_work = Pane::answered(
            "default".to_string(),
            "w1:p4".to_string(),
            PathBuf::from("/srv/work/dunwich"),
            PaneStatus::Working,
        );
        let mut says_more = at_work.clone();
        says_more.agent_status = PaneStatus::Idle;
        says_more.title = Some("read the almanac".to_string());
        says_more
            .state_labels
            .insert("idle".to_string(), "mooring".to_string());
        assert!(says_more.is_held_as(&at_work));

        let main_tree = Some(PathBuf::from("/srv/work/ferry"));
        let moved: [Pane; 6] = [
            Pane {
                session: "standing-agents".to_string(),
                ..at_work.clone()
            },
            Pane {
                pane_id: "w1:p5".to_string(),
                ..at_work.clone()
            },
            Pane {
                cwd: PathBuf::from("/srv/work/ferry"),
                ..at_work.clone()
            },
            Pane {
                agent: Some("claude".to_string()),
                ..at_work.clone()
            },
            Pane {
                display_agent: Some("dun-1".to_string()),
                ..at_work.clone()
            },
            at_work.clone().with_cwd_in_the_main_working_tree(main_tree),
        ];
        for pane in moved {
            assert!(!pane.is_held_as(&at_work), "{pane:?}");
        }
    }

    #[test]
    fn work_in_flight_ranks_ahead_of_work_that_is_finished() {
        let mut statuses = vec![
            Status::Closed,
            Status::Open,
            Status::Other("marinating".to_string()),
            Status::InProgress,
            Status::Deferred,
            Status::Pinned,
            Status::Blocked,
            Status::Hooked,
        ];
        statuses.sort_by_key(Status::rank);

        assert_eq!(
            statuses,
            vec![
                Status::InProgress,
                Status::Hooked,
                Status::Blocked,
                Status::Open,
                Status::Deferred,
                Status::Pinned,
                Status::Closed,
                Status::Other("marinating".to_string()),
            ]
        );
        assert!(Status::Closed.is_closed());
        assert!(!Status::Open.is_closed());
        assert!(!Status::Pinned.is_closed());
        assert!(!Status::Hooked.is_closed());
    }

    #[test]
    fn a_pinned_bead_is_finished_without_being_closed() {
        assert!(Status::Closed.is_finished());
        assert!(Status::Pinned.is_finished());
        for live in [
            Status::Open,
            Status::InProgress,
            Status::Blocked,
            Status::Deferred,
            Status::Hooked,
            Status::Other("marinating".to_string()),
        ] {
            assert!(!live.is_finished(), "{live:?}");
        }
    }
}
